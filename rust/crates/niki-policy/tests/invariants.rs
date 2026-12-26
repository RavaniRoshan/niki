//! Property-style invariants over generated policy inputs.
//!
//! Seeded and deterministic: a small xorshift generator explores combinations
//! the hand-written truth-table tests do not enumerate, without adding a
//! property-testing dependency.

use niki_policy::{
    ActionClass, AllowList, Decision, LocalCheckGate, Mode, ModelAssessment, PolicyInputs,
    WriteAccess, capability_for, classify_local_check, decide, ensure_within, resolve_policy,
    strictest,
};
use std::path::PathBuf;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() as usize) % limit
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn option_mode(&mut self, percent: usize) -> Option<Mode> {
        self.chance(percent).then(|| all_modes()[self.below(3)])
    }
}

fn all_modes() -> [Mode; 3] {
    [Mode::Manual, Mode::Auto, Mode::Yolo]
}

fn rank(mode: Mode) -> u8 {
    match mode {
        Mode::Manual => 0,
        Mode::Auto => 1,
        Mode::Yolo => 2,
    }
}

#[test]
fn mode_lattice_is_commutative_associative_and_idempotent() {
    for left in all_modes() {
        assert_eq!(strictest(left, left), left);
        for right in all_modes() {
            assert_eq!(strictest(left, right), strictest(right, left));
            for third in all_modes() {
                assert_eq!(
                    strictest(strictest(left, right), third),
                    strictest(left, strictest(right, third))
                );
            }
        }
    }
}

#[test]
fn caps_and_assessments_never_loosen_the_effective_mode() {
    let mut rng = Rng(0x5eed_1234_abcd_ef01);
    for _ in 0..4000 {
        let inputs = PolicyInputs {
            config_mode: rng.option_mode(50),
            organization_mode: rng.option_mode(40),
            project_mode: rng.option_mode(50),
            project_read_only: rng.chance(25),
            session_pin: rng.option_mode(50),
            explicit_mode: rng.option_mode(50),
            acp_mode: rng.option_mode(50),
            read_only: rng.chance(30),
            restricted_execution: rng.chance(50),
        };
        let resolved = resolve_policy(&inputs);
        let base = inputs
            .explicit_mode
            .or(inputs.session_pin)
            .unwrap_or(Mode::Auto);
        assert!(
            rank(resolved.mode) <= rank(base),
            "a cap or assessment elevated the mode: {inputs:?} -> {resolved:?}"
        );
        for cap in [
            inputs.config_mode,
            inputs.organization_mode,
            inputs.project_mode,
            inputs.acp_mode,
        ]
        .into_iter()
        .flatten()
        {
            assert!(
                rank(resolved.mode) <= rank(cap),
                "effective mode is looser than a cap: {inputs:?} -> {resolved:?}"
            );
        }
        let assessed = resolved.assess(ModelAssessment::RequestReview);
        assert!(rank(assessed.mode) <= rank(resolved.mode));
        assert_eq!(
            resolved.assess(ModelAssessment::Proceed).mode,
            resolved.mode
        );
        let expected_writes = if inputs.read_only || inputs.project_read_only {
            WriteAccess::Deny
        } else {
            WriteAccess::Ask
        };
        assert_eq!(resolved.writes, expected_writes);

        // Adding a cap can only narrow, never widen, the result.
        let mut without = inputs.clone();
        without.organization_mode = None;
        let no_org = resolve_policy(&without);
        assert!(rank(resolved.mode) <= rank(no_org.mode));
    }
}

#[test]
fn blank_command_is_denied_in_every_mode_and_gate() {
    let allow = AllowList::parse("all");
    for mode in all_modes() {
        for gate in [LocalCheckGate::Ask, LocalCheckGate::Allow] {
            for line in ["", "   ", "\t\n"] {
                assert_eq!(
                    decide(mode, &allow, line, gate),
                    Decision::Deny,
                    "mode {mode:?} gate {gate:?} line {line:?}"
                );
            }
        }
    }
}

#[test]
fn manual_and_auto_only_allow_listed_or_gated_local_checks() {
    let mut rng = Rng(0x1357_9bdf_2468_ace0);
    let bases = [
        "echo hi",
        "cargo test",
        "cargo test --workspace --locked",
        "cargo build --release",
        "git status",
        "rm -rf /tmp/x",
    ];
    let suffixes = [
        "",
        " && echo pwned",
        " ; echo pwned",
        " | cat",
        " > out.txt",
        " $(echo pwned)",
        " `echo pwned`",
        " --manifest-path /tmp/x/Cargo.toml",
    ];
    for _ in 0..3000 {
        let command = format!(
            "{}{}",
            bases[rng.below(bases.len())],
            suffixes[rng.below(suffixes.len())]
        );
        let allow = AllowList::parse("echo *");
        let gate = if rng.chance(50) {
            LocalCheckGate::Allow
        } else {
            LocalCheckGate::Ask
        };
        let manual = decide(Mode::Manual, &allow, &command, gate);
        assert!(
            matches!(manual, Decision::Ask | Decision::Allow),
            "{command:?} unexpectedly denied"
        );
        if manual == Decision::Allow {
            assert!(
                allow.permits(&command),
                "Manual allowed an unlisted command: {command:?}"
            );
        }
        let auto = decide(Mode::Auto, &allow, &command, gate);
        if auto == Decision::Allow {
            assert!(
                allow.permits(&command)
                    || (gate == LocalCheckGate::Allow && classify_local_check(&command).is_some()),
                "Auto allowed an unlisted non-classified command: {command:?}"
            );
        }
        assert_eq!(
            decide(Mode::Yolo, &allow, &command, gate),
            if command.trim().is_empty() {
                Decision::Deny
            } else {
                Decision::Allow
            }
        );
    }
}

#[test]
fn local_check_gate_truth_table_and_write_denial() {
    for trusted in [false, true] {
        for sandbox in [false, true] {
            assert_eq!(
                LocalCheckGate::resolve(trusted, sandbox) == LocalCheckGate::Allow,
                trusted || sandbox
            );
        }
    }
    let allow = AllowList::default();
    for mode in all_modes() {
        for writes in [WriteAccess::Ask, WriteAccess::Deny] {
            for class in ActionClass::all() {
                let capability = capability_for(
                    mode,
                    writes,
                    &allow,
                    *class,
                    Some("echo hi"),
                    LocalCheckGate::Allow,
                );
                if *class == ActionClass::Write && writes.is_denied() {
                    assert_eq!(capability, niki_policy::Capability::Denied);
                }
            }
        }
    }
}

#[test]
fn prefix_allow_entries_never_permit_chained_or_substituted_commands() {
    let mut rng = Rng(0x0bad_c0de_dead_beef);
    let operators = [
        " ; echo other",
        " && echo other",
        " || echo other",
        " | cat",
        " > file",
        " >> file",
        " $(echo other)",
        " `echo other`",
        "\n echo other",
    ];
    let simple = ["echo one", "echo", "echo two words", "git status"];
    for _ in 0..2000 {
        let base = simple[rng.below(simple.len())];
        let allowed = AllowList::parse(&format!("{base}*"));
        for operator in operators {
            let chained = format!("{base}{operator}");
            assert!(
                !allowed.permits(&chained),
                "prefix entry {base:?}* permitted chained command {chained:?}"
            );
            // Adding another entry must never retract a permission already held.
            let mut extended = allowed.clone();
            let before = allowed.permits(base);
            extended.add("echo");
            assert!(before == extended.permits(base));
        }
        assert!(
            allowed.permits(base),
            "the exact base command stays permitted"
        );
    }
}

#[test]
fn classifier_rejects_operator_bearing_generated_lines() {
    let mut rng = Rng(0xcafe_f00d_1234_5678);
    let tokens = [
        "cargo",
        "test",
        "build",
        "check",
        "clippy",
        "fmt",
        "--workspace",
        "--locked",
        "--manifest-path",
        "/tmp/x",
        "foo/bar",
        "&&",
        ";",
        "|",
        ">",
        "<",
        "$(x)",
        "`x`",
        "'x'",
        "\"x\"",
        "\\",
        "--features",
        "a,b",
        "--jobs=2",
        "--",
        "--release",
    ];
    for _ in 0..5000 {
        let count = 1 + rng.below(6);
        let mut parts = Vec::with_capacity(count);
        for _ in 0..count {
            parts.push(tokens[rng.below(tokens.len())]);
        }
        let line = parts.join(if rng.chance(10) { "\n" } else { " " });
        if classify_local_check(&line).is_some() {
            assert!(
                !line.chars().any(|c| "'\"`\\;&|<>$".contains(c)) && !line.contains('\n'),
                "classified a line with shell syntax: {line:?}"
            );
            assert!(line.trim_start().starts_with("cargo "), "{line:?}");
            assert_eq!(decision_for_check(&line), Decision::Allow);
        }
    }
}

fn decision_for_check(line: &str) -> Decision {
    decide(
        Mode::Auto,
        &AllowList::default(),
        line,
        LocalCheckGate::Allow,
    )
}

#[test]
fn ensure_within_confines_generated_paths_and_refuses_escapes() {
    let root: PathBuf = std::env::temp_dir().join(format!(
        "niki-policy-invariants-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
    ));
    std::fs::create_dir_all(root.join("a/b")).expect("root");
    std::fs::write(root.join("a/file.txt"), "inside").expect("file");
    let canonical_root = root.canonicalize().expect("canonical root");
    let mut rng = Rng(0xfeed_face_0000_1111);
    let components = ["a", "b", "file.txt", "new.txt", ".", ".."];
    for _ in 0..2000 {
        let count = 1 + rng.below(5);
        let mut path = root.clone();
        for _ in 0..count {
            path.push(components[rng.below(components.len())]);
        }
        if let Ok(resolved) = ensure_within(&root, &path) {
            assert!(
                resolved == canonical_root || resolved.starts_with(&canonical_root),
                "resolved path escaped the root: {} not under {}",
                resolved.display(),
                canonical_root.display()
            );
        }
    }
    // A symlink pointing out of the root is always refused, existing or not.
    let outside = root
        .parent()
        .expect("parent")
        .join(format!("niki-policy-outside-{}", std::process::id()));
    std::fs::write(&outside, "outside").expect("outside");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = root.join("link-out");
        symlink(&outside, &link).expect("symlink");
        assert!(ensure_within(&root, &link).is_err());
        let dangling = root.join("dangling");
        symlink(root.join("does-not-exist"), &dangling).expect("dangling");
        assert!(ensure_within(&root, &dangling).is_err());
    }
    std::fs::remove_dir_all(&root).expect("cleanup root");
    let _ = std::fs::remove_file(&outside);
}
