//! `niki update`: find a newer release and replace this binary with it.
//!
//! The work is split so the parts that decide can be tested without a network,
//! a terminal, or a release:
//!
//! - [`Release`] parses the feed.
//! - [`plan`] decides whether the release is newer and which archive belongs to
//!   this machine.
//! - [`install`] verifies the archive against the release's `SHA256SUMS` and
//!   replaces the running executable.
//!
//! Every byte that crosses the network does so through [`Fetch`], so a test
//! drives the whole path against a loopback server instead of standing in for
//! the HTTP client.

#![forbid(unsafe_code)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use semver::Version;
use sha2::{Digest, Sha256};

/// The repository whose releases are installed.
pub const REPOSITORY: &str = "RavaniRoshan/niki";

/// Where the release feed is read from unless [`API_ENV`] overrides it.
pub const DEFAULT_API: &str = "https://api.github.com/repos/RavaniRoshan/niki";

/// The environment variable that points the feed at another server.
///
/// A mirror, a test and a release rehearsal all use this; nothing else reads it.
pub const API_ENV: &str = "NIKI_UPDATE_API";

/// The asset holding every archive's digest.
pub const SUMS: &str = "SHA256SUMS";

/// The version this binary was built as.
///
/// # Panics
///
/// Never in a release build: the value is `Cargo.toml`'s, parsed at compile
/// time by the crate that embeds it.
#[must_use]
pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the workspace version is semantic")
}

/// The feed base URL, from [`API_ENV`] or the default.
#[must_use]
pub fn api_base() -> String {
    match std::env::var(API_ENV) {
        Ok(value) if !value.trim().is_empty() => value.trim().trim_end_matches('/').to_owned(),
        _ => DEFAULT_API.to_owned(),
    }
}

/// The operating system a release archive is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    /// Linux.
    Linux,
    /// macOS.
    Macos,
    /// Windows.
    Windows,
}

impl Os {
    /// The word the release names this operating system.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
        }
    }
}

/// The word size a release archive is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    /// 64-bit Intel or AMD.
    X86_64,
    /// 64-bit ARM.
    Aarch64,
}

impl Arch {
    /// The word the release names this architecture.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}

/// One published combination of operating system and architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// The operating system.
    pub os: Os,
    /// The architecture.
    pub arch: Arch,
}

impl Target {
    /// The target this binary was built for.
    ///
    /// # Errors
    ///
    /// Returns an error on a platform the release publishes nothing for; there
    /// is no archive to name, so there is nothing to download.
    pub fn current() -> Result<Self> {
        let os = if cfg!(target_os = "linux") {
            Os::Linux
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else if cfg!(target_os = "windows") {
            Os::Windows
        } else {
            bail!("releases are published for linux, macos and windows only");
        };
        let arch = if cfg!(target_arch = "x86_64") {
            Arch::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Arch::Aarch64
        } else {
            bail!("releases are published for x86_64 and aarch64 only");
        };
        Ok(Self { os, arch })
    }

    /// `linux-x86_64`, as the release spells it.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}-{}", self.os.label(), self.arch.label())
    }

    /// The archive extension the release uses for this target.
    #[must_use]
    pub fn extension(&self) -> &'static str {
        if self.os == Os::Windows {
            "zip"
        } else {
            "tar.gz"
        }
    }

    /// The asset name this target ships under, for example
    /// `niki-2.8.0-linux-x86_64.tar.gz`.
    #[must_use]
    pub fn archive(&self, version: &Version) -> String {
        format!("niki-{version}-{}.{}", self.label(), self.extension())
    }

    /// The executable's file name inside the archive.
    #[must_use]
    pub fn binary(&self) -> &'static str {
        if self.os == Os::Windows {
            "niki.exe"
        } else {
            "niki"
        }
    }
}

/// One file published with a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// The file name, which is what [`plan`] matches on.
    pub name: String,
    /// Where the file is downloaded from.
    pub url: String,
}

/// A published release, as the feed describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The tag exactly as published, for example `v2.8.0`.
    pub tag: String,
    /// The tag as a comparable version.
    pub version: Version,
    /// Every published file.
    pub assets: Vec<Asset>,
}

#[derive(serde::Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(serde::Deserialize)]
struct RawAsset {
    name: String,
    browser_download_url: String,
}

impl Release {
    /// Parse the feed's body.
    ///
    /// Unknown fields are ignored, so a new field on the feed cannot break an
    /// older binary.
    ///
    /// # Errors
    ///
    /// Returns an error when the body is not a release object or its tag is not
    /// a semantic version; both mean there is nothing to compare against.
    pub fn from_json(body: &str) -> Result<Self> {
        let raw: RawRelease =
            serde_json::from_str(body).context("the release feed did not answer with a release")?;
        let version = parse_tag(&raw.tag_name)?;
        Ok(Self {
            tag: raw.tag_name,
            version,
            assets: raw
                .assets
                .into_iter()
                .map(|asset| Asset {
                    name: asset.name,
                    url: asset.browser_download_url,
                })
                .collect(),
        })
    }

    /// The asset published under `name`.
    #[must_use]
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// `v2.8.0` and `2.8.0` are the same version; anything else is an error.
fn parse_tag(tag: &str) -> Result<Version> {
    let trimmed = tag.trim();
    let bare = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    Version::parse(bare)
        .with_context(|| format!("release tag {trimmed:?} is not a semantic version"))
}

/// Everything needed to download one verified archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The version being installed.
    pub version: Version,
    /// The archive asset's name.
    pub archive: String,
    /// Where the archive is downloaded from.
    pub archive_url: String,
    /// Where the release's digests are downloaded from.
    pub sums_url: String,
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to install; the feed's newest release is not newer.
    UpToDate {
        /// The newest published version.
        latest: Version,
    },
    /// A newer release, ready to install.
    Newer(Plan),
}

/// Decide whether `release` is newer than `current`, and how to install it.
///
/// An equal version is up to date: a release re-cut from the same tag installs
/// nothing, so `/update` pressed twice is harmless.
///
/// # Errors
///
/// Returns an error when a newer release is missing this machine's archive or
/// the `SHA256SUMS` that verifies it. Installing either would be unverifiable,
/// so the check refuses instead.
pub fn plan(current: &Version, release: &Release, target: &Target) -> Result<Outcome> {
    // Build metadata is not part of precedence, and the release names no asset
    // after it, so it is dropped before anything is compared or named.
    let published = without_build(&release.version);
    if published <= *current {
        return Ok(Outcome::UpToDate { latest: published });
    }
    let archive = target.archive(&published);
    let asset = release.asset(&archive).with_context(|| {
        format!(
            "release {} publishes no {archive}; this build cannot update itself",
            release.tag
        )
    })?;
    let sums = release
        .asset(SUMS)
        .with_context(|| format!("release {} publishes no {SUMS}", release.tag))?;
    Ok(Outcome::Newer(Plan {
        version: published,
        archive,
        archive_url: asset.url.clone(),
        sums_url: sums.url.clone(),
    }))
}

/// The version without its build metadata.
fn without_build(version: &Version) -> Version {
    Version {
        build: semver::BuildMetadata::EMPTY,
        ..version.clone()
    }
}

/// Reads a URL into memory.
///
/// The whole path goes through this one method, so a test swaps the network for
/// a loopback server without standing in for the HTTP client.
pub trait Fetch {
    /// The body at `url`.
    ///
    /// # Errors
    ///
    /// Returns an error for a transport failure or a non-success status.
    fn get(&self, url: &str) -> Result<Vec<u8>>;
}

/// The real fetcher: `reqwest` on a runtime this value owns.
///
/// It blocks, because both callers are synchronous — the CLI's `niki update`
/// and the screen's worker thread. The runtime is created here rather than
/// borrowed, so neither caller has to be inside one.
pub struct HttpFetch {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
}

impl HttpFetch {
    /// Build the client.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime or the TLS configuration cannot be
    /// built, which means no download could succeed anyway.
    pub fn new() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("start the runtime the download needs")?;
        let client = reqwest::Client::builder()
            .user_agent(format!("niki/{}", current_version()))
            .timeout(Duration::from_secs(120))
            .build()
            .context("build the HTTP client")?;
        Ok(Self { runtime, client })
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        self.runtime.block_on(async {
            let response = self
                .client
                .get(url)
                .send()
                .await
                .with_context(|| format!("download {url}"))?;
            let status = response.status();
            if !status.is_success() {
                bail!("{url} answered {status}");
            }
            response
                .bytes()
                .await
                .map(|body| body.to_vec())
                .with_context(|| format!("read {url}"))
        })
    }
}

/// Read the newest release from `api`.
///
/// # Errors
///
/// Returns an error when the feed cannot be downloaded or parsed.
pub fn latest(fetch: &dyn Fetch, api: &str) -> Result<Release> {
    let url = format!("{}/releases/latest", api.trim_end_matches('/'));
    let body = fetch.get(&url)?;
    let text = String::from_utf8(body).context("the release feed is not UTF-8")?;
    Release::from_json(&text)
}

/// Read the newest release and decide what to do about it.
///
/// # Errors
///
/// Returns an error when the feed cannot be read or the plan cannot be formed.
pub fn check(current: &Version, fetch: &dyn Fetch, api: &str, target: &Target) -> Result<Outcome> {
    let release = latest(fetch, api)?;
    plan(current, &release, target)
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installation {
    /// The running executable was replaced; the next start runs the new build.
    Replaced {
        /// The version now on disk.
        version: Version,
        /// The executable that was replaced.
        path: PathBuf,
    },
    /// The verified binary was written beside the running one and still has to
    /// be moved over it by hand.
    Staged {
        /// The version staged.
        version: Version,
        /// Where the verified binary was written.
        path: PathBuf,
    },
}

impl Installation {
    /// The message to show the person.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Replaced { version, path } => format!(
                "updated to niki {version} at {}; restart niki to run it",
                path.display()
            ),
            Self::Staged { version, path } => format!(
                "downloaded niki {version} to {}; move it over the running binary and restart",
                path.display()
            ),
        }
    }
}

/// Download, verify and install `plan` over `executable`.
///
/// The archive's digest is checked against the release's `SHA256SUMS` before a
/// single byte is written, and the replacement is one `rename`, so a power cut
/// leaves either the old binary or the new one, never a half-written file.
///
/// # Errors
///
/// Returns an error when a download fails, the archive does not match its
/// digest, the archive has no executable in it, or the replacement cannot be
/// written. A `.zip` archive is refused with the instruction that unpacks it:
/// this build unpacks `tar.gz` only.
pub fn install(plan: &Plan, fetch: &dyn Fetch, executable: &Path) -> Result<Installation> {
    if !plan.archive.ends_with(".tar.gz") {
        bail!(
            "{} is a zip archive; download it from https://github.com/{REPOSITORY}/releases/tag/v{} \
             and unpack it over {}",
            plan.archive,
            plan.version,
            executable.display()
        );
    }
    let sums = fetch.get(&plan.sums_url)?;
    let expected = digest_for(&sums, &plan.archive)?;
    let archive = fetch.get(&plan.archive_url)?;
    let actual = hex(&Sha256::digest(&archive));
    if actual != expected {
        bail!(
            "{} failed its checksum: expected {expected}, downloaded {actual}",
            plan.archive
        );
    }
    let binary = extract(&archive)?;

    let staged = sibling(executable, ".new");
    std::fs::write(&staged, &binary).with_context(|| format!("write {}", staged.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("make {} executable", staged.display()))?;
    }

    // A running executable can be replaced by rename on unix: the inode stays
    // alive for this process, and the next start reads the new one. Windows
    // locks the file, so the verified binary is left beside it instead.
    if cfg!(windows) {
        return Ok(Installation::Staged {
            version: plan.version.clone(),
            path: staged,
        });
    }
    std::fs::rename(&staged, executable).with_context(|| {
        format!(
            "replace {} with {}; move the file yourself if this keeps failing",
            executable.display(),
            staged.display()
        )
    })?;
    Ok(Installation::Replaced {
        version: plan.version.clone(),
        path: executable.to_path_buf(),
    })
}

/// `path` with `suffix` appended to its file name.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// The digest `sums` records for `name`.
///
/// The file is `sha256sum`'s own format: a lowercase digest, two spaces, then
/// the file's name, which may carry a binary-mode `*`. Matching on the base
/// name lets a sums file written beside full paths still apply.
fn digest_for(sums: &[u8], name: &str) -> Result<String> {
    let text = String::from_utf8_lossy(sums);
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(digest) = fields.next() else {
            continue;
        };
        let Some(entry) = fields.next() else { continue };
        let entry = entry.strip_prefix('*').unwrap_or(entry);
        let base = Path::new(entry)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(entry);
        if base != name {
            continue;
        }
        let digest = digest.to_ascii_lowercase();
        if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("{SUMS} records {digest:?} for {name}, which is not a SHA-256 digest");
        }
        return Ok(digest);
    }
    bail!("{SUMS} has no entry for {name}")
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// The executable out of a `.tar.gz`, by file name at any depth.
fn extract(archive: &[u8]) -> Result<Vec<u8>> {
    let decoder = flate2::read::GzDecoder::new(archive);
    let mut tar = tar::Archive::new(decoder);
    let wanted = ["niki", "niki.exe"];
    for entry in tar.entries().context("read the archive")? {
        let mut entry = entry.context("read an archive entry")?;
        let path = entry
            .path()
            .context("read an archive entry's name")?
            .into_owned();
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !wanted.contains(&name) {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let mut binary = Vec::new();
        entry
            .read_to_end(&mut binary)
            .context("read the executable out of the archive")?;
        return Ok(binary);
    }
    bail!("the archive holds no niki executable")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: Target = Target {
        os: Os::Linux,
        arch: Arch::X86_64,
    };

    fn version(text: &str) -> Version {
        Version::parse(text).expect("test version")
    }

    fn feed(version: &str, archive: &str) -> String {
        format!(
            r#"{{
                "tag_name": "v{version}",
                "name": "Niki Agent v{version}",
                "draft": false,
                "assets": [
                    {{"name": "{archive}", "browser_download_url": "https://example.invalid/{archive}"}},
                    {{"name": "SHA256SUMS", "browser_download_url": "https://example.invalid/SHA256SUMS"}}
                ]
            }}"#
        )
    }

    #[test]
    fn a_newer_tag_is_an_update() {
        let release =
            Release::from_json(&feed("2.8.0", "niki-2.8.0-linux-x86_64.tar.gz")).expect("parse");
        let outcome = plan(&version("2.7.0"), &release, &TARGET).expect("plan");
        let Outcome::Newer(plan) = outcome else {
            panic!("2.8.0 over 2.7.0 must plan an install, got {outcome:?}");
        };
        assert_eq!(plan.version, version("2.8.0"));
        assert_eq!(plan.archive, "niki-2.8.0-linux-x86_64.tar.gz");
        assert_eq!(
            plan.archive_url,
            "https://example.invalid/niki-2.8.0-linux-x86_64.tar.gz"
        );
        assert_eq!(plan.sums_url, "https://example.invalid/SHA256SUMS");
    }

    #[test]
    fn the_same_version_is_up_to_date() {
        let release =
            Release::from_json(&feed("2.7.0", "niki-2.7.0-linux-x86_64.tar.gz")).expect("parse");
        let outcome = plan(&version("2.7.0"), &release, &TARGET).expect("plan");
        assert_eq!(
            outcome,
            Outcome::UpToDate {
                latest: version("2.7.0")
            }
        );
    }

    #[test]
    fn a_range_of_precedence_cases_hold() {
        // Newer: any release above the running version, including a different
        // major, minor or patch.
        for newer in ["2.8.0", "2.7.1", "3.0.0"] {
            let release =
                Release::from_json(&feed(newer, &format!("niki-{newer}-linux-x86_64.tar.gz")))
                    .expect("parse");
            assert!(
                matches!(
                    plan(&version("2.7.0"), &release, &TARGET),
                    Ok(Outcome::Newer(_))
                ),
                "{newer} is newer than 2.7.0"
            );
        }
        // Not newer: equal, older, and a prerelease of the running version.
        for (running, published) in [
            ("2.7.0", "2.7.0"),
            ("2.7.0", "2.6.9"),
            ("2.8.0", "2.8.0-rc.1"),
        ] {
            let release = Release::from_json(&feed(
                published,
                &format!("niki-{published}-linux-x86_64.tar.gz"),
            ))
            .expect("parse");
            assert!(
                matches!(
                    plan(&version(running), &release, &TARGET),
                    Ok(Outcome::UpToDate { .. })
                ),
                "{published} is not newer than {running}"
            );
        }
    }

    #[test]
    fn build_metadata_does_not_make_a_release_newer() {
        let release = Release::from_json(&feed("2.7.0+local", "niki-2.7.0-linux-x86_64.tar.gz"))
            .expect("parse");
        assert!(matches!(
            plan(&version("2.7.0"), &release, &TARGET),
            Ok(Outcome::UpToDate { .. })
        ));
    }

    #[test]
    fn the_tag_may_or_may_not_carry_a_v() {
        for tag in ["v2.8.0", "2.8.0"] {
            let release = Release::from_json(&format!(r#"{{"tag_name": "{tag}", "assets": []}}"#))
                .expect("parse");
            assert_eq!(release.version, version("2.8.0"), "{tag}");
        }
    }

    #[test]
    fn a_tag_that_is_not_a_version_is_refused() {
        let error = Release::from_json(r#"{"tag_name": "nightly", "assets": []}"#)
            .expect_err("must refuse");
        assert!(format!("{error:#}").contains("nightly"), "{error:#}");
    }

    #[test]
    fn each_target_names_the_archive_the_release_publishes() {
        let cases = [
            (Os::Linux, Arch::X86_64, "niki-2.8.0-linux-x86_64.tar.gz"),
            (Os::Linux, Arch::Aarch64, "niki-2.8.0-linux-aarch64.tar.gz"),
            (Os::Macos, Arch::Aarch64, "niki-2.8.0-macos-aarch64.tar.gz"),
            (Os::Macos, Arch::X86_64, "niki-2.8.0-macos-x86_64.tar.gz"),
            (Os::Windows, Arch::X86_64, "niki-2.8.0-windows-x86_64.zip"),
        ];
        for (os, arch, archive) in cases {
            let target = Target { os, arch };
            assert_eq!(target.archive(&version("2.8.0")), archive);
        }
    }

    #[test]
    fn the_current_target_is_one_the_release_covers() {
        let target = Target::current().expect("this platform is covered");
        assert!(["linux", "macos", "windows"].contains(&target.os.label()));
        assert!(["x86_64", "aarch64"].contains(&target.arch.label()));
    }

    #[test]
    fn a_release_without_this_archive_is_refused() {
        let release =
            Release::from_json(&feed("2.8.0", "niki-2.8.0-macos-aarch64.tar.gz")).expect("parse");
        let error = plan(&version("2.7.0"), &release, &TARGET).expect_err("must refuse");
        assert!(
            format!("{error:#}").contains("niki-2.8.0-linux-x86_64.tar.gz"),
            "{error:#}"
        );
    }

    #[test]
    fn a_release_without_checksums_is_refused() {
        let body = r#"{
            "tag_name": "v2.8.0",
            "assets": [
                {"name": "niki-2.8.0-linux-x86_64.tar.gz", "browser_download_url": "https://example.invalid/a"}
            ]
        }"#;
        let release = Release::from_json(body).expect("parse");
        let error = plan(&version("2.7.0"), &release, &TARGET).expect_err("must refuse");
        assert!(format!("{error:#}").contains("SHA256SUMS"), "{error:#}");
    }

    #[test]
    fn the_sums_file_matches_on_the_base_name() {
        let digest = "a".repeat(64);
        let sums = format!(
            "{digest}  ./out/niki-2.8.0-linux-x86_64.tar.gz\n{d}  other.tar.gz\n",
            d = "b".repeat(64)
        );
        assert_eq!(
            digest_for(sums.as_bytes(), "niki-2.8.0-linux-x86_64.tar.gz").expect("found"),
            digest
        );
    }

    #[test]
    fn a_missing_or_malformed_sum_is_refused() {
        let error = digest_for(b"abc  other.tar.gz\n", "niki.tar.gz").expect_err("missing");
        assert!(format!("{error}").contains("no entry"), "{error}");

        let error = digest_for(b"not-a-digest  niki.tar.gz\n", "niki.tar.gz").expect_err("bad");
        assert!(format!("{error}").contains("SHA-256"), "{error}");
    }

    #[test]
    fn the_executable_is_found_below_the_archive_root() {
        let archive = archive_with(&[("niki-2.8.0-linux-x86_64/niki", b"new binary".as_slice())]);
        assert_eq!(extract(&archive).expect("found"), b"new binary");
    }

    #[test]
    fn an_archive_without_the_executable_is_refused() {
        let archive = archive_with(&[("niki-2.8.0-linux-x86_64/README.md", b"readme".as_slice())]);
        let error = extract(&archive).expect_err("must refuse");
        assert!(format!("{error}").contains("no niki executable"), "{error}");
    }

    fn archive_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let encoder = flate2::write::GzEncoder::new(&mut out, flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            for (name, body) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder
                    .append_data(&mut header, name, *body)
                    .expect("append");
            }
            builder.finish().expect("finish");
        }
        out
    }

    #[test]
    fn the_sibling_name_keeps_the_directory() {
        let staged = sibling(Path::new("/opt/niki/bin/niki"), ".new");
        assert_eq!(staged, Path::new("/opt/niki/bin/niki.new"));
    }

    #[test]
    fn a_staged_install_describes_how_to_finish_it() {
        let installation = Installation::Staged {
            version: version("2.8.0"),
            path: PathBuf::from("/opt/niki/bin/niki.new"),
        };
        let text = installation.describe();
        assert!(text.contains("2.8.0"), "{text}");
        assert!(text.contains("/opt/niki/bin/niki.new"), "{text}");
    }
}
