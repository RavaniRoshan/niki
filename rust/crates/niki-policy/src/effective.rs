//! One effective-policy resolver and the guarded local-command classifier.
//!
//! Every entry point resolves its policy through [`resolve_policy`], so the
//! built-in guarded Auto default, explicit user pins, configured or
//! organization caps, project restrictions, read-only limits and execution
//! profiles combine the same way everywhere and carry provenance naming what
//! each input changed.
//!
//! Restricted inputs are caps: they can narrow the chosen mode and never
//! elevate it. A project file therefore cannot grant permissions by itself.
//! Model assessments are handled separately by [`EffectivePolicy::assess`],
//! which can only request review (narrow to Manual) and never loosen a
//! decision, a write restriction or claim user intent.

use crate::{Mode, WriteAccess};

/// Where one policy input came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicySource {
    /// The built-in guarded Auto default for a new session.
    BuiltInDefault,
    /// An explicit user choice: `--mode`, `/manual`, `/auto` or `/yolo`.
    ExplicitUser,
    /// A pin restored from a saved session.
    SessionPin,
    /// A stricter ACP client contract for the session.
    AcpClient,
    /// A configured organization policy cap from `[permissions].mode`.
    Organization,
    /// A configured policy cap from `[permissions].mode`.
    Config,
    /// A project file in the workspace (`.niki/permissions.toml`).
    Project,
    /// The explicit `--read-only` write restriction.
    ReadOnly,
    /// The restricted execution profile, retained as provenance.
    ExecutionProfile,
    /// An additional model assessment that requested review.
    ModelAssessment,
}

impl PolicySource {
    /// The lowercase word provenance and diagnostics use.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::BuiltInDefault => "default",
            Self::ExplicitUser => "user",
            Self::SessionPin => "session",
            Self::AcpClient => "acp",
            Self::Organization => "organization",
            Self::Config => "config",
            Self::Project => "project",
            Self::ReadOnly => "read-only",
            Self::ExecutionProfile => "execution",
            Self::ModelAssessment => "model",
        }
    }
}

/// What one input asked for and what it actually did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    /// Which layer produced this entry.
    pub source: PolicySource,
    /// The mode the layer requested, when any.
    pub requested: Option<Mode>,
    /// Whether this layer determined the effective mode or write access.
    pub applied: bool,
    /// A short human-readable explanation of the effect.
    pub detail: String,
}

/// Every input the resolver consults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyInputs {
    /// Configured policy cap (`[permissions].mode`).
    pub config_mode: Option<Mode>,
    /// Stricter organization policy cap, when one is supplied.
    pub organization_mode: Option<Mode>,
    /// Mode requested by a project file; accepted only when stricter.
    pub project_mode: Option<Mode>,
    /// Project file read-only restriction; accepted only when it restricts.
    pub project_read_only: bool,
    /// A pin restored from a saved session.
    pub session_pin: Option<Mode>,
    /// An explicit user choice from the CLI or interactive command.
    pub explicit_mode: Option<Mode>,
    /// A client-requested mode in the ACP session contract.
    pub acp_mode: Option<Mode>,
    /// Explicit `--read-only`.
    pub read_only: bool,
    /// Whether the restricted execution profile is active.
    pub restricted_execution: bool,
}

/// The resolved policy with provenance for every input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePolicy {
    /// The effective approval mode.
    pub mode: Mode,
    /// The effective write axis.
    pub writes: WriteAccess,
    /// One entry per consulted input, in resolution order.
    pub provenance: Vec<Provenance>,
}

/// An additional assessment from a model can only ask for stricter review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelAssessment {
    /// Leave the policy as resolved.
    Proceed,
    /// Narrow to Manual so a person reviews before anything runs.
    RequestReview,
}

impl EffectivePolicy {
    /// The notice shown once when the built-in Auto default selected the mode.
    #[must_use]
    pub fn migration_notice(&self) -> Option<&'static str> {
        let default_applied = self
            .provenance
            .iter()
            .any(|entry| entry.source == PolicySource::BuiltInDefault && entry.applied);
        default_applied.then_some(
            "guarded auto is now the default approval mode; use --mode manual or /manual to ask before each action",
        )
    }

    /// Apply an extra model assessment.
    ///
    /// The assessment may narrow the mode to Manual to request review. It
    /// cannot loosen a restriction, turn a denial into an allow, change a
    /// budget or stand in for explicit user intent.
    #[must_use]
    pub fn assess(&self, assessment: ModelAssessment) -> Self {
        let mut policy = self.clone();
        let requested = match assessment {
            ModelAssessment::Proceed => None,
            ModelAssessment::RequestReview => Some(Mode::Manual),
        };
        let mut applied = false;
        if let Some(mode) = requested
            && strictest(policy.mode, mode) == mode
            && policy.mode != mode
        {
            policy.mode = mode;
            applied = true;
        }
        let detail = match assessment {
            ModelAssessment::Proceed => "no change requested".to_owned(),
            ModelAssessment::RequestReview if applied => "narrowed to manual for review".to_owned(),
            ModelAssessment::RequestReview => {
                format!(
                    "review requested; effective mode {} is already stricter or equal",
                    policy.mode.label()
                )
            }
        };
        policy.provenance.push(Provenance {
            source: PolicySource::ModelAssessment,
            requested,
            applied,
            detail,
        });
        policy
    }

    /// A one-line provenance summary for diagnostics.
    #[must_use]
    pub fn explain(&self) -> String {
        self.provenance
            .iter()
            .map(|entry| {
                let requested = entry
                    .requested
                    .map_or_else(|| "-".to_owned(), |mode| mode.label().to_owned());
                format!(
                    "{}:{}:{}:{}",
                    entry.source.label(),
                    requested,
                    if entry.applied { "applied" } else { "kept" },
                    entry.detail
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// The stricter of two modes: Manual is strictest, then Auto, then YOLO.
#[must_use]
pub fn strictest(left: Mode, right: Mode) -> Mode {
    if rank(left) <= rank(right) {
        left
    } else {
        right
    }
}

fn rank(mode: Mode) -> u8 {
    match mode {
        Mode::Manual => 0,
        Mode::Auto => 1,
        Mode::Yolo => 2,
    }
}

/// Resolve every policy input into one effective policy with provenance.
///
/// The chosen mode starts from an explicit user mode, else a saved session
/// pin, else guarded Auto. Config, organization, project and ACP client
/// inputs are caps applied afterwards: each can only make the policy stricter.
/// Read-only always denies writes.
#[must_use]
pub fn resolve_policy(inputs: &PolicyInputs) -> EffectivePolicy {
    let mut provenance = Vec::with_capacity(10);
    let (mut mode, basis) = match (inputs.explicit_mode, inputs.session_pin) {
        (Some(mode), _) => (mode, PolicySource::ExplicitUser),
        (None, Some(mode)) => (mode, PolicySource::SessionPin),
        (None, None) => (Mode::Auto, PolicySource::BuiltInDefault),
    };
    provenance.push(Provenance {
        source: PolicySource::ExplicitUser,
        requested: inputs.explicit_mode,
        applied: basis == PolicySource::ExplicitUser,
        detail: match (inputs.explicit_mode, basis) {
            (None, _) => "not set".to_owned(),
            (Some(_), PolicySource::ExplicitUser) => "selected the mode".to_owned(),
            (Some(_), _) => "overridden by a stricter cap".to_owned(),
        },
    });
    provenance.push(Provenance {
        source: PolicySource::SessionPin,
        requested: inputs.session_pin,
        applied: basis == PolicySource::SessionPin,
        detail: match (inputs.session_pin, inputs.explicit_mode, basis) {
            (None, _, _) => "not set".to_owned(),
            (Some(_), _, PolicySource::SessionPin) => "restored the pinned mode".to_owned(),
            (Some(_), Some(_), _) => "overridden by the explicit user mode".to_owned(),
            (Some(_), None, _) => "overridden by a stricter cap".to_owned(),
        },
    });
    provenance.push(Provenance {
        source: PolicySource::BuiltInDefault,
        requested: None,
        applied: basis == PolicySource::BuiltInDefault,
        detail: "guarded auto for a new session".to_owned(),
    });
    apply_cap(
        &mut mode,
        &mut provenance,
        PolicySource::Organization,
        inputs.organization_mode,
    );
    apply_cap(
        &mut mode,
        &mut provenance,
        PolicySource::Config,
        inputs.config_mode,
    );
    apply_cap(
        &mut mode,
        &mut provenance,
        PolicySource::Project,
        inputs.project_mode,
    );
    apply_cap(
        &mut mode,
        &mut provenance,
        PolicySource::AcpClient,
        inputs.acp_mode,
    );

    let writes = if inputs.read_only || inputs.project_read_only {
        WriteAccess::Deny
    } else {
        WriteAccess::Ask
    };
    provenance.push(Provenance {
        source: PolicySource::ReadOnly,
        requested: None,
        applied: inputs.read_only,
        detail: if inputs.read_only {
            "writes denied".to_owned()
        } else {
            "not set".to_owned()
        },
    });
    provenance.push(Provenance {
        source: PolicySource::Project,
        requested: None,
        applied: inputs.project_read_only,
        detail: if inputs.project_read_only {
            "project file requested read-only".to_owned()
        } else {
            "no write restriction from the project".to_owned()
        },
    });
    provenance.push(Provenance {
        source: PolicySource::ExecutionProfile,
        requested: None,
        applied: inputs.restricted_execution,
        detail: if inputs.restricted_execution {
            "restricted execution profile retained".to_owned()
        } else {
            "host execution profile".to_owned()
        },
    });
    EffectivePolicy {
        mode,
        writes,
        provenance,
    }
}

fn apply_cap(
    mode: &mut Mode,
    provenance: &mut Vec<Provenance>,
    source: PolicySource,
    cap: Option<Mode>,
) {
    let mut applied = false;
    let detail = match cap {
        None => "not set".to_owned(),
        Some(requested) => {
            let stricter = strictest(*mode, requested);
            if stricter == requested && requested != *mode {
                let previous = *mode;
                *mode = requested;
                applied = true;
                format!("narrowed {} to {}", previous.label(), requested.label())
            } else if stricter == requested {
                "matches the current mode".to_owned()
            } else {
                format!(
                    "ignored: {} cannot elevate {} to {}",
                    source.label(),
                    mode.label(),
                    requested.label()
                )
            }
        }
    };
    provenance.push(Provenance {
        source,
        requested: cap,
        applied,
        detail,
    });
}

/// Parse one mode word (`manual`, `auto` or `yolo`).
#[must_use]
pub fn parse_mode(raw: &str) -> Option<Mode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "manual" => Some(Mode::Manual),
        "auto" => Some(Mode::Auto),
        "yolo" => Some(Mode::Yolo),
        _ => None,
    }
}

/// Whether guarded local checks may run without an approval prompt.
///
/// A local check runs the workspace's own build scripts and tests, so the
/// command's syntax cannot make it safe by itself. Auto runs a classified
/// check unattended only when the workspace is trusted or the restricted
/// execution profile confines the whole process tree; every other case asks
/// like Manual.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalCheckGate {
    /// Ask before running a classified local check.
    #[default]
    Ask,
    /// A trusted workspace or a verified sandbox: Auto may run the check.
    Allow,
}

impl LocalCheckGate {
    /// Resolve the gate from the two conditions that open it: a trusted
    /// workspace, or a verified restricted sandbox that confines the whole
    /// process tree. Either one opens the gate; neither leaves it asking.
    #[must_use]
    pub fn resolve(trusted: bool, sandbox_ready: bool) -> Self {
        if trusted || sandbox_ready {
            Self::Allow
        } else {
            Self::Ask
        }
    }
}

/// What kind of guarded local check a command performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCheckKind {
    /// A test run.
    Test,
    /// A formatting run.
    Format,
    /// A check or lint run.
    Check,
    /// A local build.
    Build,
}

impl LocalCheckKind {
    /// The word diagnostics use for this operation.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Format => "format",
            Self::Check => "check",
            Self::Build => "build",
        }
    }
}

/// Classify a shell line as a guarded local test/format/check/build command.
///
/// The classifier looks at the actual program, subcommand and arguments, not
/// the command's familiar name: shell operators, environment assignments,
/// explicit manifests or target directories, path-like operands and anything
/// other than the small set of cargo check verbs return `None` and keep the
/// normal approval path. Classification only says a line belongs to this
/// family; whether Auto runs it unattended is decided by
/// [`LocalCheckGate`], because building or testing executes workspace code.
#[must_use]
pub fn classify_local_check(command: &str) -> Option<LocalCheckKind> {
    let trimmed = command.trim();
    if trimmed.is_empty() || !crate::is_single_command(trimmed) {
        return None;
    }
    // Quoting could hide an operand from this word-level classifier.
    if trimmed
        .chars()
        .any(|character| matches!(character, '"' | '\'' | '`' | '\\'))
    {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.first().copied() != Some("cargo") {
        return None;
    }
    let kind = match tokens.get(1).copied()? {
        "test" => LocalCheckKind::Test,
        "fmt" => LocalCheckKind::Format,
        "check" | "clippy" => LocalCheckKind::Check,
        "build" => LocalCheckKind::Build,
        _ => return None,
    };
    let mut after_separator = false;
    let mut expect_value = false;
    for token in &tokens[2..] {
        if expect_value {
            if !safe_value(token) {
                return None;
            }
            expect_value = false;
            continue;
        }
        if token.starts_with("--") && token.contains('=') {
            let (flag, value) = token.split_once('=')?;
            let takes_value = matches!(
                flag,
                "--package" | "--exclude" | "--jobs" | "--features" | "--target" | "--color"
            );
            if !takes_value || !safe_value(value) {
                return None;
            }
            continue;
        }
        if *token == "--" {
            if after_separator {
                return None;
            }
            after_separator = true;
            continue;
        }
        if after_separator {
            if !safe_operand(token) {
                return None;
            }
            continue;
        }
        match *token {
            "--workspace"
            | "--all"
            | "--all-targets"
            | "--all-features"
            | "--no-default-features"
            | "--locked"
            | "--offline"
            | "--frozen"
            | "--quiet"
            | "--verbose"
            | "-q"
            | "-v"
            | "--release"
            | "--lib"
            | "--bins"
            | "--tests"
            | "--benches"
            | "--examples"
            | "--check"
            | "--keep-going" => {}
            "-p" | "--package" | "--exclude" | "-j" | "--jobs" | "--features" | "--target"
            | "--color" => expect_value = true,
            other => {
                if kind == LocalCheckKind::Test
                    && !other.starts_with('-')
                    && !other.contains("..")
                    && !other.contains(['/', '\\', '~', '$', ';', '|', '&', '>', '<'])
                    && other.chars().all(|character| {
                        character.is_ascii_alphanumeric() || "_:,-".contains(character)
                    })
                {
                    continue;
                }
                return None;
            }
        }
    }
    if expect_value {
        return None;
    }
    Some(kind)
}

fn safe_value(value: &str) -> bool {
    !value.is_empty()
        && !value.contains("..")
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | ':' | ',')
        })
}

fn safe_operand(token: &str) -> bool {
    !token.is_empty()
        && !token.contains("..")
        && token.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || matches!(character, '_' | '-' | '=' | ':' | ',' | '.' | '/')
        })
        && !token.contains('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PolicySource;

    #[test]
    fn missing_inputs_select_guarded_auto_with_a_migration_notice() {
        let policy = resolve_policy(&PolicyInputs::default());
        assert_eq!(policy.mode, Mode::Auto);
        assert_eq!(policy.writes, WriteAccess::Ask);
        assert!(policy.migration_notice().is_some());
        assert!(
            policy
                .provenance
                .iter()
                .any(|entry| entry.source == PolicySource::BuiltInDefault && entry.applied)
        );
    }

    #[test]
    fn explicit_user_modes_are_retained_and_suppress_the_default_notice() {
        for mode in [Mode::Manual, Mode::Auto, Mode::Yolo] {
            let policy = resolve_policy(&PolicyInputs {
                explicit_mode: Some(mode),
                ..PolicyInputs::default()
            });
            assert_eq!(policy.mode, mode);
            assert!(policy.migration_notice().is_none());
        }
    }

    #[test]
    fn a_pinned_manual_session_stays_manual() {
        let policy = resolve_policy(&PolicyInputs {
            session_pin: Some(Mode::Manual),
            ..PolicyInputs::default()
        });
        assert_eq!(policy.mode, Mode::Manual);
        assert!(
            policy
                .provenance
                .iter()
                .any(|entry| entry.source == PolicySource::SessionPin && entry.applied)
        );
    }

    #[test]
    fn a_stricter_organization_or_config_cap_narrows_and_cannot_be_loosened() {
        let manual = resolve_policy(&PolicyInputs {
            organization_mode: Some(Mode::Manual),
            explicit_mode: Some(Mode::Yolo),
            ..PolicyInputs::default()
        });
        assert_eq!(manual.mode, Mode::Manual);
        let manual_org = manual
            .provenance
            .iter()
            .find(|entry| entry.source == PolicySource::Organization)
            .expect("organization provenance");
        assert!(manual_org.applied);

        let configured = resolve_policy(&PolicyInputs {
            config_mode: Some(Mode::Manual),
            explicit_mode: Some(Mode::Auto),
            ..PolicyInputs::default()
        });
        assert_eq!(configured.mode, Mode::Manual);
    }

    #[test]
    fn config_alone_does_not_elevate_the_built_in_default() {
        let policy = resolve_policy(&PolicyInputs {
            config_mode: Some(Mode::Yolo),
            ..PolicyInputs::default()
        });
        assert_eq!(
            policy.mode,
            Mode::Auto,
            "a config cap cannot widen the default"
        );
        let entry = policy
            .provenance
            .iter()
            .find(|entry| entry.source == PolicySource::Config)
            .expect("config provenance");
        assert!(!entry.applied);
        assert!(entry.detail.contains("cannot elevate"), "{}", entry.detail);
    }

    #[test]
    fn a_project_file_can_narrow_but_cannot_elevate() {
        let narrowed = resolve_policy(&PolicyInputs {
            project_mode: Some(Mode::Manual),
            ..PolicyInputs::default()
        });
        assert_eq!(narrowed.mode, Mode::Manual);

        let elevated = resolve_policy(&PolicyInputs {
            project_mode: Some(Mode::Yolo),
            ..PolicyInputs::default()
        });
        assert_eq!(elevated.mode, Mode::Auto);
        let entry = elevated
            .provenance
            .iter()
            .find(|entry| entry.source == PolicySource::Project && entry.requested.is_some())
            .expect("project mode provenance");
        assert!(!entry.applied);
        assert!(entry.detail.contains("cannot elevate"), "{}", entry.detail);
    }

    #[test]
    fn read_only_and_project_read_only_always_deny_writes() {
        for inputs in [
            PolicyInputs {
                read_only: true,
                explicit_mode: Some(Mode::Yolo),
                ..PolicyInputs::default()
            },
            PolicyInputs {
                project_read_only: true,
                explicit_mode: Some(Mode::Yolo),
                ..PolicyInputs::default()
            },
        ] {
            let policy = resolve_policy(&inputs);
            assert_eq!(policy.writes, WriteAccess::Deny);
            assert_eq!(policy.mode, Mode::Yolo, "read-only does not alter the mode");
        }
    }

    #[test]
    fn restricted_execution_leaves_provenance() {
        let policy = resolve_policy(&PolicyInputs {
            restricted_execution: true,
            ..PolicyInputs::default()
        });
        assert!(
            policy
                .provenance
                .iter()
                .any(|entry| entry.source == PolicySource::ExecutionProfile && entry.applied)
        );
        assert!(policy.explain().contains("execution"));
    }

    #[test]
    fn acp_client_contract_can_only_narrow_the_default() {
        let stricter = resolve_policy(&PolicyInputs {
            acp_mode: Some(Mode::Manual),
            ..PolicyInputs::default()
        });
        assert_eq!(stricter.mode, Mode::Manual);
        let looser = resolve_policy(&PolicyInputs {
            acp_mode: Some(Mode::Yolo),
            ..PolicyInputs::default()
        });
        assert_eq!(looser.mode, Mode::Auto);
    }

    #[test]
    fn model_assessment_can_request_review_but_never_loosen() {
        let yolo = resolve_policy(&PolicyInputs {
            explicit_mode: Some(Mode::Yolo),
            read_only: true,
            ..PolicyInputs::default()
        });
        let reviewed = yolo.assess(ModelAssessment::RequestReview);
        assert_eq!(reviewed.mode, Mode::Manual);
        assert_eq!(reviewed.writes, WriteAccess::Deny);
        let proceeded = yolo.assess(ModelAssessment::Proceed);
        assert_eq!(proceeded.mode, Mode::Yolo);
        let manual = resolve_policy(&PolicyInputs {
            explicit_mode: Some(Mode::Manual),
            ..PolicyInputs::default()
        });
        assert_eq!(manual.assess(ModelAssessment::Proceed).mode, Mode::Manual);
        assert_eq!(
            manual.assess(ModelAssessment::RequestReview).mode,
            Mode::Manual
        );
    }

    #[test]
    fn local_check_classifier_accepts_safe_cargo_checks() {
        assert_eq!(
            classify_local_check("cargo test"),
            Some(LocalCheckKind::Test)
        );
        assert_eq!(
            classify_local_check("cargo test -p niki-policy --lib duo"),
            Some(LocalCheckKind::Test)
        );
        assert_eq!(
            classify_local_check("cargo fmt --all -- --check"),
            Some(LocalCheckKind::Format)
        );
        assert_eq!(
            classify_local_check("cargo clippy -j 2 --workspace --all-targets -- -D warnings"),
            Some(LocalCheckKind::Check)
        );
        assert_eq!(
            classify_local_check("cargo build --release"),
            Some(LocalCheckKind::Build)
        );
    }

    #[test]
    fn local_check_classifier_rejects_other_programs_and_unsafe_lines() {
        for command in [
            "",
            "ls",
            "npm test",
            "cargo run",
            "cargo publish",
            "cargo install ripgrep",
            "cargo +nightly test",
            "cargo test; rm -rf .",
            "cargo test && rm -rf .",
            "cargo test | sh",
            "cargo test $(id)",
            "FOO=1 cargo test",
            "cargo test --manifest-path /tmp/Cargo.toml",
            "cargo test --manifest-path=/tmp/Cargo.toml",
            "cargo test --config net.offline=false",
            "cargo test --target-dir /tmp",
            "cargo test ../escape",
            "cargo test \"quoted\"",
        ] {
            assert_eq!(classify_local_check(command), None, "{command:?}");
        }
    }

    #[test]
    fn guarded_auto_runs_local_checks_and_manual_still_asks() {
        let empty = crate::AllowList::parse("");
        assert_eq!(
            crate::decide(Mode::Auto, &empty, "cargo test", LocalCheckGate::Allow),
            crate::Decision::Allow
        );
        assert_eq!(
            crate::decide(Mode::Auto, &empty, "cargo test", LocalCheckGate::Ask),
            crate::Decision::Ask,
            "an untrusted host workspace cannot run repository code unattended"
        );
        assert_eq!(
            crate::decide(Mode::Manual, &empty, "cargo test", LocalCheckGate::Allow),
            crate::Decision::Ask,
            "the gate never loosens Manual"
        );
        assert_eq!(
            crate::decide(
                Mode::Auto,
                &empty,
                "cargo test; rm -rf .",
                LocalCheckGate::Allow
            ),
            crate::Decision::Ask
        );
        assert_eq!(
            crate::decide(
                Mode::Auto,
                &empty,
                "curl https://example.com",
                LocalCheckGate::Allow
            ),
            crate::Decision::Ask
        );
    }

    #[test]
    fn the_local_check_gate_opens_only_for_trust_or_a_ready_sandbox() {
        assert_eq!(LocalCheckGate::resolve(false, false), LocalCheckGate::Ask);
        assert_eq!(
            LocalCheckGate::resolve(true, false),
            LocalCheckGate::Allow,
            "a trusted workspace opens the gate"
        );
        assert_eq!(
            LocalCheckGate::resolve(false, true),
            LocalCheckGate::Allow,
            "a verified sandbox opens the gate"
        );
        assert_eq!(LocalCheckGate::resolve(true, true), LocalCheckGate::Allow);
        assert_eq!(LocalCheckGate::default(), LocalCheckGate::Ask);
    }

    #[test]
    fn parse_mode_reads_the_three_words_case_insensitively() {
        assert_eq!(parse_mode("manual"), Some(Mode::Manual));
        assert_eq!(parse_mode(" AUTO "), Some(Mode::Auto));
        assert_eq!(parse_mode("Yolo"), Some(Mode::Yolo));
        assert_eq!(parse_mode("always"), None);
    }
}
