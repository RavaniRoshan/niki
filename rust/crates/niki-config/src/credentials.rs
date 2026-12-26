//! Provider API keys stored beside `config.toml`.
//!
//! A key a person pastes in the connect screen goes here, never into
//! `config.toml`: that file is meant to be readable and shareable, and a key is
//! neither. The file holds one `[keys]` table, keyed by provider name.
//!
//! Writes are atomic and private. The new text lands in a fresh temporary file
//! beside the original, restricted to its owner (`0600` on Unix, an owner-only
//! ACL on Windows), synced, and renamed over the old file. A reader sees either
//! the old file or the new one; an existing permissive file is replaced by a
//! restrictive one; and a symbolic link or reparse point in the file's place is
//! refused rather than followed. Concurrent writers serialize on a lock file
//! beside the credentials file, so two saves cannot lose one another's keys. A
//! load failure is treated as "no stored keys" so a damaged file cannot stop
//! the agent from starting.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// How long a writer waits for another writer's lock before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(3);
/// A lock file older than this belongs to a writer that died; it is removed.
const LOCK_STALE: Duration = Duration::from_secs(5);
/// How often a waiting writer retries the lock.
const LOCK_POLL: Duration = Duration::from_millis(10);
/// How long a writer keeps retrying Windows sharing errors (a file name that
/// is still delete-pending or a destination another handle has open).
const TRANSIENT_WAIT: Duration = Duration::from_millis(500);
/// Temporary files older than this are leftovers from an interrupted write.
const STALE_TEMP_AGE: Duration = Duration::from_secs(60 * 60);
/// Distinguishes concurrent temporary files created by one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The credentials file that belongs beside `config_path`.
#[must_use]
pub fn path_for(config_path: &Path) -> PathBuf {
    config_path.with_file_name("credentials.toml")
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct RawCredentials {
    #[serde(default)]
    keys: BTreeMap<String, String>,
}

/// Read every stored key.
///
/// A missing, unreadable or malformed file yields no keys: credentials are an
/// enhancement, and refusing to start over one would be worse than asking for
/// the key again. A symbolic link or reparse point in the file's place is not
/// read through.
#[must_use]
pub fn load(path: &Path) -> BTreeMap<String, String> {
    read_keys(path)
}

fn read_keys(path: &Path) -> BTreeMap<String, String> {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return BTreeMap::new();
    };
    if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
        return BTreeMap::new();
    }
    let Ok(text) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    toml::from_str::<RawCredentials>(&text)
        .map(|raw| raw.keys)
        .unwrap_or_default()
}

/// Store one key, replacing any earlier value for the same provider.
///
/// The read, edit and write happen under the write lock so a concurrent
/// writer's provider is never dropped.
///
/// # Errors
///
/// Returns the write error when the file or its directory cannot be written,
/// the path is a symbolic link or reparse point, or the write lock stays busy.
pub fn set(path: &Path, provider: &str, key: &str) -> io::Result<()> {
    let _lock = Lock::acquire(path)?;
    let mut keys = read_keys(path);
    if key.trim().is_empty() {
        keys.remove(provider);
    } else {
        keys.insert(provider.to_owned(), key.trim().to_owned());
    }
    save_unlocked(path, &keys)
}

/// Write the whole key set, replacing any previous file atomically and
/// restricting the new file to its owner.
///
/// # Errors
///
/// Returns the write error when the file or its directory cannot be written,
/// the path is a symbolic link or reparse point, or the write lock stays busy.
pub fn save(path: &Path, keys: &BTreeMap<String, String>) -> io::Result<()> {
    let _lock = Lock::acquire(path)?;
    save_unlocked(path, keys)
}

fn save_unlocked(path: &Path, keys: &BTreeMap<String, String>) -> io::Result<()> {
    let raw = RawCredentials { keys: keys.clone() };
    let text = toml::to_string(&raw).map_err(io::Error::other)?;
    write_private(path, text.as_bytes())
}

/// Serializes credential writers within and across processes.
struct Lock {
    path: PathBuf,
}

impl Lock {
    fn acquire(target: &Path) -> io::Result<Self> {
        ensure_parent(target)?;
        let path = sibling(target, ".lock")?;
        let deadline = Instant::now() + LOCK_WAIT;
        let mut transient_since: Option<Instant> = None;
        loop {
            match open_private_new(&path) {
                Ok(_) => return Ok(Self { path }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    transient_since = None;
                    if is_stale_lock(&path) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!(
                                "credentials are locked by another writer at {}",
                                path.display()
                            ),
                        ));
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Err(error) if is_transient_sharing_error(&error) => {
                    let started = *transient_since.get_or_insert_with(Instant::now);
                    if started.elapsed() >= TRANSIENT_WAIT {
                        return Err(error);
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        remove_lock(&self.path);
    }
}

/// Delete the lock file, retrying the short sharing errors Windows reports
/// while a competing writer is probing the same name.
fn remove_lock(path: &Path) {
    let deadline = Instant::now() + TRANSIENT_WAIT;
    loop {
        match fs::remove_file(path) {
            Ok(()) => return,
            Err(error) if is_transient_sharing_error(&error) && Instant::now() < deadline => {
                std::thread::sleep(LOCK_POLL);
            }
            Err(_) => return,
        }
    }
}

/// Windows reports access-denied or sharing-violation while a file name is
/// delete-pending or a destination has an open handle; both clear on their own.
fn is_transient_sharing_error(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(error.raw_os_error(), Some(5 | 32 | 33))
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

fn is_stale_lock(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    metadata
        .modified()
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > LOCK_STALE)
}

fn ensure_parent(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// `.<name><suffix>` beside the credentials file.
fn sibling(target: &Path, suffix: &str) -> io::Result<PathBuf> {
    let Some(name) = target.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "credentials path has no file name",
        ));
    };
    let file = format!(".{}{suffix}", name.to_string_lossy());
    Ok(
        match target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => parent.join(file),
            None => PathBuf::from(file),
        },
    )
}

/// A fresh sibling name for one write attempt.
fn temporary_path(target: &Path) -> io::Result<PathBuf> {
    let Some(name) = target.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "credentials path has no file name",
        ));
    };
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file = format!(
        ".{}.{}.{counter}.tmp",
        name.to_string_lossy(),
        std::process::id()
    );
    Ok(
        match target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => parent.join(file),
            None => PathBuf::from(file),
        },
    )
}

fn open_private_new(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    refuse_link_or_reparse(path)?;
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let result = (|| {
        let (temporary, mut file) = create_temporary(path)?;
        let outcome = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            seal_private(&temporary)?;
            replace_file(&temporary, path)?;
            // Make the rename durable where the platform supports syncing a
            // directory; a failure here does not undo the write.
            if let Ok(dir) = fs::File::open(directory) {
                let _ = dir.sync_all();
            }
            Ok(())
        })();
        if outcome.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        outcome
    })();
    if result.is_ok() {
        cleanup_stale_temps(path);
    }
    result
}

/// Rename over the destination, retrying the transient sharing errors Windows
/// reports while another handle has the target open.
fn replace_file(temporary: &Path, path: &Path) -> io::Result<()> {
    let deadline = Instant::now() + TRANSIENT_WAIT;
    loop {
        match fs::rename(temporary, path) {
            Ok(()) => return Ok(()),
            Err(error) if is_transient_sharing_error(&error) && Instant::now() < deadline => {
                std::thread::sleep(LOCK_POLL);
            }
            Err(error) => return Err(error),
        }
    }
}

fn create_temporary(path: &Path) -> io::Result<(PathBuf, fs::File)> {
    for _ in 0..1024 {
        let candidate = temporary_path(path)?;
        match open_private_new(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a temporary credentials file",
    ))
}

fn refuse_link_or_reparse(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to replace credentials at {}: it is a symbolic link or reparse point",
                path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

/// Restrict the newly written file to its owner.
#[cfg(unix)]
fn seal_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    // The create mode is masked by the umask; setting the mode explicitly
    // guarantees owner-only permissions whatever the umask is.
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

/// Restrict the newly written file to its owner with an explicit ACL.
///
/// Windows has no mode bits; the current user's SID is read with `whoami` and
/// `icacls` removes inherited ACEs and replaces the explicit grants with full
/// control for that user alone. A new temporary file carries no explicit ACEs
/// of its own, so replacing the previous file also discards any permissive ACL
/// that file had.
#[cfg(windows)]
fn seal_private(path: &Path) -> io::Result<()> {
    let sid = current_user_sid()?;
    let output = system_command("icacls")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("*{sid}:F"))
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "could not restrict credentials to the current user: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[cfg(windows)]
fn current_user_sid() -> io::Result<String> {
    let output = system_command("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let sid = output
        .status
        .success()
        .then(|| text.lines().next())
        .flatten()
        .and_then(|line| line.rsplit_once(','))
        .map(|(_, sid)| sid.trim().trim_matches('"').to_owned())
        .filter(|sid| {
            sid.starts_with("S-1-")
                && sid
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        .ok_or_else(|| io::Error::other("could not determine the current user's SID"))?;
    Ok(sid)
}

#[cfg(windows)]
fn system_command(program: &str) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.stdin(std::process::Stdio::null());
    niki_exec::filter_host_env(&mut command);
    command
}

/// Remove temporary files left behind by interrupted writes long ago.
fn cleanup_stale_temps(path: &Path) {
    let Some(name) = path.file_name() else {
        return;
    };
    let prefix = format!(".{}.", name.to_string_lossy());
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !file_name.starts_with(&prefix) || !file_name.ends_with(".tmp") {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > STALE_TEMP_AGE);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn leftovers(directory: &Path) -> Vec<String> {
        fs::read_dir(directory)
            .expect("read_dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp") || name.ends_with(".lock"))
            .collect()
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    #[test]
    fn a_key_round_trips_and_an_empty_one_removes_it() {
        let directory = tempdir();
        let path = path_for(&directory.path().join("config.toml"));

        set(&path, "groq", "  gsk_test  ").expect("set");
        assert_eq!(
            load(&path).get("groq").map(String::as_str),
            Some("gsk_test")
        );

        set(&path, "groq", "   ").expect("clear");
        assert!(load(&path).is_empty());
    }

    #[test]
    fn a_malformed_file_reads_as_empty_rather_than_failing() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        fs::write(&path, "keys = [").expect("write");
        assert!(load(&path).is_empty());
    }

    #[test]
    fn repeated_sets_keep_the_other_providers() {
        let directory = tempdir();
        let path = path_for(&directory.path().join("config.toml"));
        set(&path, "groq", "one").expect("set");
        set(&path, "openai", "two").expect("set");
        let keys = load(&path);
        assert_eq!(keys.get("groq").map(String::as_str), Some("one"));
        assert_eq!(keys.get("openai").map(String::as_str), Some("two"));
    }

    #[test]
    fn a_save_creates_missing_parent_directories() {
        let directory = tempdir();
        let path = directory
            .path()
            .join("nested")
            .join("config")
            .join("credentials.toml");
        set(&path, "groq", "one").expect("set");
        assert_eq!(load(&path).get("groq").map(String::as_str), Some("one"));
        #[cfg(unix)]
        assert_eq!(mode_of(&path), 0o600);
        assert!(leftovers(path.parent().expect("parent")).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_saved_file_is_owner_only() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        set(&path, "groq", "gsk_test").expect("set");
        assert_eq!(mode_of(&path), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_preexisting_permissive_file_is_replaced_with_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        fs::write(&path, "keys = { groq = \"old\" }\n").expect("fixture");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        assert_eq!(mode_of(&path), 0o644);

        set(&path, "openai", "new").expect("set");
        assert_eq!(mode_of(&path), 0o600, "set must tighten the existing file");
        let keys = load(&path);
        assert_eq!(keys.get("groq").map(String::as_str), Some("old"));
        assert_eq!(keys.get("openai").map(String::as_str), Some("new"));

        // `save` replaces the whole file with the same guarantee, even when
        // the previous file was group- and world-readable.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).expect("chmod");
        save(
            &path,
            &BTreeMap::from([("groq".to_owned(), "saved".to_owned())]),
        )
        .expect("save");
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(load(&path).get("groq").map(String::as_str), Some("saved"));
        assert!(leftovers(directory.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_place_of_the_file_is_refused_and_never_followed() {
        use std::os::unix::fs::symlink;
        let directory = tempdir();
        let victim = directory.path().join("victim.txt");
        fs::write(&victim, "not credentials").expect("fixture");
        let path = directory.path().join("credentials.toml");
        symlink(&victim, &path).expect("symlink");

        assert!(load(&path).is_empty(), "a symlinked store is not read");
        let error = set(&path, "groq", "gsk_test").expect_err("symlink must be refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(
            fs::read_to_string(&victim).expect("victim intact"),
            "not credentials"
        );
        assert!(
            fs::symlink_metadata(&path)
                .expect("link still there")
                .file_type()
                .is_symlink()
        );
        assert!(leftovers(directory.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_or_symlink_in_place_of_the_file_is_refused() {
        let directory = tempdir();
        let victim = directory.path().join("victim");
        fs::create_dir(&victim).expect("victim dir");
        fs::write(victim.join("keep.txt"), "not credentials").expect("victim file");
        let path = directory.path().join("credentials.toml");

        // A directory junction is a reparse point every Windows user can make
        // without the symlink privilege; it must be refused as a reparse point.
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&path)
            .arg(&victim)
            .status()
            .expect("mklink");
        if !status.success() {
            return;
        }
        let error = set(&path, "groq", "gsk_test").expect_err("junction must be refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert!(load(&path).is_empty());
        assert_eq!(
            fs::read_to_string(victim.join("keep.txt")).expect("victim intact"),
            "not credentials"
        );
        assert!(leftovers(directory.path()).is_empty());
    }

    #[test]
    fn a_directory_in_place_of_the_file_is_an_error_with_no_leftovers() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        fs::create_dir(&path).expect("directory");
        let error = save(
            &path,
            &BTreeMap::from([("groq".to_owned(), "gsk_test".to_owned())]),
        )
        .expect_err("a directory cannot be replaced");
        assert!(!error.to_string().is_empty());
        assert!(path.is_dir(), "the directory was not replaced");
        assert!(leftovers(directory.path()).is_empty());
    }

    #[test]
    fn concurrent_sets_keep_every_provider() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|index| {
                let path = path.clone();
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    set(&path, &format!("provider{index}"), &format!("key-{index}"))
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("thread").expect("set");
        }
        let keys = load(&path);
        for index in 0..8 {
            assert_eq!(
                keys.get(&format!("provider{index}")).map(String::as_str),
                Some(format!("key-{index}").as_str()),
                "{keys:?}"
            );
        }
        assert!(leftovers(directory.path()).is_empty());
        #[cfg(unix)]
        assert_eq!(mode_of(&path), 0o600);
    }

    #[test]
    fn repeated_concurrent_rounds_never_lose_a_provider() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier};

        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        let rounds = 4u32;
        let writers = 8u32;
        for round in 0..rounds {
            let barrier = Arc::new(Barrier::new(writers as usize + 1));
            let stop = Arc::new(AtomicBool::new(false));
            let reader = {
                let path = path.clone();
                let barrier = Arc::clone(&barrier);
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    barrier.wait();
                    while !stop.load(Ordering::Relaxed) {
                        let seen = load(&path);
                        assert!(
                            seen.values().all(|value| value.starts_with("key-")),
                            "a reader saw a partial file: {seen:?}"
                        );
                    }
                })
            };
            let handles: Vec<_> = (0..writers)
                .map(|index| {
                    let path = path.clone();
                    let barrier = Arc::clone(&barrier);
                    std::thread::spawn(move || {
                        barrier.wait();
                        set(
                            &path,
                            &format!("round{round}_provider{index}"),
                            &format!("key-{round}-{index}"),
                        )
                    })
                })
                .collect();
            for handle in handles {
                handle.join().expect("thread").expect("set");
            }
            stop.store(true, Ordering::Relaxed);
            reader.join().expect("reader");
        }
        let keys = load(&path);
        for round in 0..rounds {
            for index in 0..writers {
                assert_eq!(
                    keys.get(&format!("round{round}_provider{index}"))
                        .map(String::as_str),
                    Some(format!("key-{round}-{index}").as_str()),
                    "{keys:?}"
                );
            }
        }
        assert!(leftovers(directory.path()).is_empty());
    }

    #[test]
    fn a_stale_lock_from_a_dead_writer_is_recovered() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        let lock = sibling(&path, ".lock").expect("lock path");
        let file = fs::File::create(&lock).expect("lock fixture");
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(60);
        file.set_modified(long_ago).expect("age the lock");
        drop(file);

        set(&path, "groq", "gsk_test").expect("stale lock is cleared");
        assert_eq!(
            load(&path).get("groq").map(String::as_str),
            Some("gsk_test")
        );
        assert!(!lock.exists());
        assert!(leftovers(directory.path()).is_empty());
    }

    #[test]
    fn a_writer_waits_for_a_live_lock_and_then_merges() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        set(&path, "groq", "first").expect("seed");
        let lock = sibling(&path, ".lock").expect("lock path");
        fs::File::create(&lock).expect("hold the lock");

        let writer = {
            let path = path.clone();
            std::thread::spawn(move || set(&path, "openai", "second"))
        };
        std::thread::sleep(Duration::from_millis(150));
        fs::remove_file(&lock).expect("release");
        writer.join().expect("thread").expect("set after release");

        let keys = load(&path);
        assert_eq!(keys.get("groq").map(String::as_str), Some("first"));
        assert_eq!(keys.get("openai").map(String::as_str), Some("second"));
        assert!(leftovers(directory.path()).is_empty());
    }

    #[test]
    fn a_partial_temporary_file_does_not_damage_the_stored_keys() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        set(&path, "groq", "good").expect("seed");
        let partial = directory.path().join(".credentials.toml.999999.0.tmp");
        fs::write(&partial, "keys = { groq = \"trunc").expect("partial fixture");
        assert_eq!(load(&path).get("groq").map(String::as_str), Some("good"));

        set(&path, "openai", "second").expect("set");
        let keys = load(&path);
        assert_eq!(keys.get("groq").map(String::as_str), Some("good"));
        assert_eq!(keys.get("openai").map(String::as_str), Some("second"));
    }

    #[test]
    fn an_old_temporary_file_is_cleaned_up_on_the_next_save() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        let stale = directory.path().join(".credentials.toml.999999.7.tmp");
        let file = fs::File::create(&stale).expect("stale temp");
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60))
            .expect("age the temp");
        drop(file);
        let fresh = directory.path().join(".credentials.toml.999999.8.tmp");
        fs::File::create(&fresh).expect("fresh temp");

        set(&path, "groq", "gsk_test").expect("set");
        assert!(!stale.exists(), "the stale temp file was removed");
        assert!(fresh.exists(), "a fresh writer's temp file is left alone");
        fs::remove_file(&fresh).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_the_previous_file_intact() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        set(&path, "groq", "old").expect("seed");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o500)).expect("chmod");

        // Root (or a capability-holding container) can write regardless of the
        // directory mode; the check below then has nothing to prove.
        let probe = directory.path().join(".probe");
        let root_like = fs::write(&probe, "x").is_ok();
        if root_like {
            let _ = fs::remove_file(&probe);
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
                .expect("chmod");
            return;
        }

        let error = set(&path, "groq", "new").expect_err("a read-only directory refuses writes");
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) || error.raw_os_error() == Some(30),
            "{error}"
        );
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
        assert_eq!(load(&path).get("groq").map(String::as_str), Some("old"));
        assert!(leftovers(directory.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_saved_file_has_an_owner_only_acl() {
        let directory = tempdir();
        let path = directory.path().join("credentials.toml");
        fs::write(&path, "keys = { groq = \"old\" }\n").expect("fixture");
        // Make the existing file permissive first: grant Everyone read by SID.
        let status = std::process::Command::new("icacls")
            .arg(&path)
            .arg("/grant")
            .arg("*S-1-1-0:R")
            .status()
            .expect("icacls grant");
        assert!(status.success(), "fixture could not grant Everyone");

        set(&path, "groq", "gsk_test").expect("set");
        let output = std::process::Command::new("icacls")
            .arg(&path)
            .output()
            .expect("icacls");
        assert!(output.status.success());
        let acl = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
        assert!(!acl.contains("everyone"), "{acl}");
        assert!(!acl.contains("builtin\\users"), "{acl}");
        let user = std::env::var("USERNAME")
            .expect("USERNAME is set on Windows")
            .to_ascii_lowercase();
        assert!(acl.contains(&user), "the owner keeps access: {acl}");
    }
}
