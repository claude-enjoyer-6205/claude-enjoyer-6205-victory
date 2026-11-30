//! Updates: the launcher checks the public repository's GitHub releases,
//! downloads the archive for this system with the release's SHA256SUMS,
//! verifies it, and puts the new launcher in place of itself (keeping the
//! old one as `<name>.old`). Nothing in the data folder (settings.cfg,
//! launcher.toml, saves) is touched. See docs/launcher.md, "Updates".
//!
//! The requests carry nothing about the machine or the user: a generic
//! User-Agent (`VIctory-Launcher/<version>`), no cookies, no tokens.

use anyhow::{Context as _, Result, bail};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The public repository the releases come from.
pub const REPO: &str = "claude-enjoyer-6205/claude-enjoyer-6205-victory";
pub const REPO_URL: &str = "https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory";
pub const RELEASES_URL: &str =
    "https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory/releases";
const API: &str = "https://api.github.com/repos/claude-enjoyer-6205/claude-enjoyer-6205-victory";
/// The checksum file every release carries.
pub const SUMS: &str = "SHA256SUMS";
/// Automatic checks: at most this often.
pub const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;
/// The staging folder's prefix, next to the launcher.
const STAGING: &str = ".victory-update-";

const MAX_JSON: u64 = 4 << 20;
const MAX_SUMS: u64 = 64 << 10;
const MAX_ARCHIVE: u64 = 512 << 20;
const MAX_BINARY: u64 = 256 << 20;

/// The launcher's executable's name on this system.
pub fn bin_name() -> &'static str {
    if cfg!(windows) {
        "victory-launcher.exe"
    } else {
        "victory-launcher"
    }
}

pub fn user_agent() -> String {
    format!("VIctory-Launcher/{}", env!("CARGO_PKG_VERSION"))
}

/// This launcher's version.
pub fn current() -> Version {
    parse_version(env!("CARGO_PKG_VERSION")).unwrap_or_else(|| Version::new(0, 0, 0))
}

/// A tag or version as semver: `v3.1` is 3.1.0, `v4.0-beta.1` is
/// 4.0.0-beta.1, `4.0.0` is itself. None when it is not a version.
pub fn parse_version(tag: &str) -> Option<Version> {
    let t = tag.trim();
    let t = t
        .strip_prefix('v')
        .or_else(|| t.strip_prefix('V'))
        .unwrap_or(t);
    let t = t.split('+').next()?;
    let (core, pre) = match t.split_once('-') {
        Some((c, p)) => (c, p),
        None => (t, ""),
    };
    let mut nums = [0u64; 3];
    let parts: Vec<&str> = core.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums[i] = p.parse().ok()?;
    }
    let mut v = Version::new(nums[0], nums[1], nums[2]);
    if !pre.is_empty() {
        v.pre = semver::Prerelease::new(pre).ok()?;
    }
    Some(v)
}

/// Which releases count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Published, non-prerelease releases (GitHub's "latest").
    Stable,
    /// Prereleases too.
    Beta,
}

impl Channel {
    pub fn from_config(s: Option<&str>) -> Channel {
        match s.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("beta") => Channel::Beta,
            _ => Channel::Stable,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn version(&self) -> Option<Version> {
        parse_version(&self.tag_name)
    }

    /// The release page (only ever on the public repository).
    pub fn page(&self) -> String {
        if self.html_url.starts_with(REPO_URL) {
            self.html_url.clone()
        } else {
            format!("{RELEASES_URL}/tag/{}", self.tag_name)
        }
    }

    /// The release notes as plain text.
    pub fn notes(&self) -> String {
        markdown_to_text(self.body.as_deref().unwrap_or(""))
    }
}

/// The newest release newer than `current`: no drafts, prereleases only on
/// the beta channel, not the skipped tag.
pub fn pick(
    releases: &[Release],
    channel: Channel,
    current: &Version,
    skip: Option<&str>,
) -> Option<Release> {
    releases
        .iter()
        .filter(|r| !r.draft && (channel == Channel::Beta || !r.prerelease))
        .filter(|r| skip != Some(r.tag_name.as_str()))
        .filter_map(|r| Some((r.version()?, r)))
        .filter(|(v, _)| v > current)
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r.clone())
}

// ---- HTTP -----------------------------------------------------------------

fn agent(api: bool) -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .https_only(true)
        .user_agent(user_agent())
        .http_status_as_error(false)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(30)));
    let cfg = if api {
        cfg.timeout_global(Some(Duration::from_secs(20)))
    } else {
        cfg
    };
    ureq::Agent::new_with_config(cfg.build())
}

fn transport_error(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::Timeout(_) => anyhow::anyhow!("GitHub did not answer in time (timed out)"),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => {
            anyhow::anyhow!("GitHub could not be reached (offline?): {e}")
        }
        other => anyhow::anyhow!("the request failed: {other}"),
    }
}

/// GET into memory, at most `limit` bytes; `progress` gets (bytes, total).
fn get(
    url: &str,
    api: bool,
    limit: u64,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let mut req = agent(api).get(url);
    if api {
        req = req
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
    }
    let mut resp = req.call().map_err(transport_error)?;
    let status = resp.status().as_u16();
    if status != 200 {
        let h = |n: &str| {
            resp.headers()
                .get(n)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        if (status == 403 || status == 429)
            && (h("x-ratelimit-remaining").as_deref() == Some("0") || h("retry-after").is_some())
        {
            let when = h("x-ratelimit-reset")
                .and_then(|r| r.parse::<u64>().ok())
                .map(|reset| {
                    let mins = reset.saturating_sub(now_secs()).div_ceil(60);
                    format!(" (in about {mins} min)")
                })
                .unwrap_or_default();
            bail!(
                "GitHub's limit for requests from this network was reached; try again later{when}"
            );
        }
        if status == 404 {
            bail!("no published release was found");
        }
        bail!("GitHub answered {status}");
    }
    let total = resp.body().content_length();
    if total.is_some_and(|t| t > limit) {
        bail!("the download is larger than expected");
    }
    let mut reader = resp.body_mut().with_config().limit(limit).reader();
    let mut out = Vec::with_capacity(total.unwrap_or(0).min(limit) as usize);
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| anyhow::anyhow!("the download broke off: {e}"))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        progress(out.len() as u64, total);
    }
    Ok(out)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The releases to choose from: GitHub's latest (never a draft or a
/// prerelease) on the stable channel, the recent list on beta.
pub fn fetch(channel: Channel) -> Result<Vec<Release>> {
    let parse = |bytes: &[u8]| -> Result<Vec<Release>> {
        Ok(match channel {
            Channel::Stable => vec![serde_json::from_slice::<Release>(bytes)?],
            Channel::Beta => serde_json::from_slice::<Vec<Release>>(bytes)?,
        })
    };
    let url = match channel {
        Channel::Stable => format!("{API}/releases/latest"),
        Channel::Beta => format!("{API}/releases?per_page=20"),
    };
    let bytes = get(&url, true, MAX_JSON, |_, _| {})?;
    parse(&bytes).context("GitHub's answer could not be read")
}

/// What a check found.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    /// Nothing newer; the newest tag seen, if any.
    UpToDate(Option<String>),
    Newer(Release),
}

/// Checks for a newer release than this launcher.
pub fn check(channel: Channel, skip: Option<&str>) -> Result<Found> {
    let releases = fetch(channel)?;
    Ok(match pick(&releases, channel, &current(), skip) {
        Some(r) => Found::Newer(r),
        None => Found::UpToDate(
            releases
                .iter()
                .filter(|r| !r.draft)
                .filter_map(|r| Some((r.version()?, &r.tag_name)))
                .max()
                .map(|(_, t)| t.clone()),
        ),
    })
}

// ---- Assets and checksums -------------------------------------------------

/// The archive suffix for a system: `linux-x86_64.tar.gz`,
/// `windows-x86_64.zip`.
pub fn platform_suffix(os: &str, arch: &str) -> String {
    let ext = if os == "windows" { "zip" } else { "tar.gz" };
    format!("{os}-{arch}.{ext}")
}

/// The release's launcher archive for this system:
/// `victory-launcher-<tag>-<os>-<arch>.<ext>`, else any launcher archive for
/// the system.
pub fn select_asset<'a>(rel: &'a Release, os: &str, arch: &str) -> Option<&'a Asset> {
    let suffix = platform_suffix(os, arch);
    let exact = format!("victory-launcher-{}-{suffix}", rel.tag_name);
    rel.assets.iter().find(|a| a.name == exact).or_else(|| {
        rel.assets.iter().find(|a| {
            a.name.starts_with("victory-launcher-") && a.name.ends_with(&format!("-{suffix}"))
        })
    })
}

pub fn select_here(rel: &Release) -> Option<&Asset> {
    select_asset(rel, std::env::consts::OS, std::env::consts::ARCH)
}

/// `sha256sum`'s output: file name to lower-case hex digest.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((hash, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = rest.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        let name = name.strip_prefix("./").unwrap_or(name);
        if !name.is_empty() {
            out.insert(name.to_owned(), hash.to_ascii_lowercase());
        }
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// A verified download.
pub struct Download {
    pub name: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

/// Downloads this system's archive and SHA256SUMS, and refuses an archive
/// whose SHA-256 does not match.
pub fn download(rel: &Release, progress: impl FnMut(u64, Option<u64>)) -> Result<Download> {
    let asset = select_here(rel).with_context(|| {
        format!(
            "{} has no launcher for {} {}",
            rel.tag_name,
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let sums_asset = rel
        .assets
        .iter()
        .find(|a| a.name == SUMS)
        .with_context(|| format!("{} has no {SUMS}: not installing it", rel.tag_name))?;
    for a in [asset, sums_asset] {
        if !a.browser_download_url.starts_with("https://") {
            bail!("{} is not offered over HTTPS", a.name);
        }
    }
    let sums = get(&sums_asset.browser_download_url, false, MAX_SUMS, |_, _| {})?;
    let sums = parse_sums(&String::from_utf8_lossy(&sums));
    let expected = sums
        .get(&asset.name)
        .with_context(|| format!("{SUMS} does not list {}", asset.name))?
        .clone();
    let bytes = get(&asset.browser_download_url, false, MAX_ARCHIVE, progress)?;
    verify(&bytes, &expected, &asset.name)?;
    Ok(Download {
        name: asset.name.clone(),
        bytes,
        sha256: expected,
    })
}

pub fn verify(bytes: &[u8], expected: &str, name: &str) -> Result<()> {
    let got = sha256_hex(bytes);
    if !got.eq_ignore_ascii_case(expected) {
        bail!(
            "{name}: SHA-256 mismatch (expected {expected}, got {got}); the download was refused"
        );
    }
    Ok(())
}

// ---- Extracting -----------------------------------------------------------

/// A relative path with only normal components (no `..`, no root).
fn safe_relative(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn write_limited(mut r: impl Read, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = std::fs::File::create(to)?;
    let n = std::io::copy(&mut r.by_ref().take(MAX_BINARY + 1), &mut f)?;
    if n > MAX_BINARY {
        bail!("{} is larger than expected", to.display());
    }
    Ok(())
}

/// Unpacks the archive's regular files into `dest` (nothing outside it,
/// no links) and returns the launcher's path in it.
pub fn extract(archive_name: &str, bytes: &[u8], dest: &Path, bin: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dest)?;
    let mut found = None;
    if archive_name.ends_with(".tar.gz") || archive_name.ends_with(".tgz") {
        let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        for entry in ar.entries()? {
            let entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let Some(rel) = safe_relative(&entry.path()?) else {
                continue;
            };
            let to = dest.join(&rel);
            write_limited(entry, &to)?;
            if rel.file_name().is_some_and(|n| n == bin) && rel.components().count() <= 2 {
                found = Some(to);
            }
        }
    } else if archive_name.ends_with(".zip") {
        let mut ar = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
        for i in 0..ar.len() {
            let file = ar.by_index(i)?;
            if !file.is_file() {
                continue;
            }
            let Some(rel) = file.enclosed_name().as_deref().and_then(safe_relative) else {
                continue;
            };
            let to = dest.join(&rel);
            write_limited(file, &to)?;
            if rel.file_name().is_some_and(|n| n == bin) && rel.components().count() <= 2 {
                found = Some(to);
            }
        }
    } else {
        bail!("{archive_name}: not a .tar.gz or .zip");
    }
    let bin_path = found.with_context(|| format!("{archive_name} has no {bin}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(bin_path)
}

// ---- Where it is installed ------------------------------------------------

/// Whether this launcher may replace itself, and if not, why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// A folder of its own the user can write: self-update.
    Replaceable,
    /// Show the download link instead, with the reason.
    Manual(String),
}

/// The environment `classify` looks at, apart from the file system. The
/// variables alone are not enough (a launcher started from a terminal of an
/// AppImage or Snap program inherits them): the exe must be inside.
#[derive(Clone, Debug, Default)]
pub struct Sandbox {
    /// Inside a Flatpak sandbox (`/.flatpak-info` exists only there).
    pub flatpak: bool,
    /// `$SNAP`: the snap's mount.
    pub snap: Option<PathBuf>,
    /// `$APPDIR`: the mounted AppImage.
    pub appdir: Option<PathBuf>,
}

impl Sandbox {
    pub fn here() -> Sandbox {
        let path = |n: &str| {
            std::env::var_os(n)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Sandbox {
            flatpak: Path::new("/.flatpak-info").exists(),
            snap: path("SNAP"),
            appdir: path("APPDIR"),
        }
    }
}

/// A build in a source tree: a `target` folder above it whose parent has a
/// Cargo.toml.
pub fn dev_build_tree(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .find(|d| {
            d.file_name().is_some_and(|n| n == "target")
                && d.parent().is_some_and(|p| p.join("Cargo.toml").is_file())
        })
        .and_then(|t| t.parent().map(Path::to_path_buf))
}

fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!("{STAGING}probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn classify(exe: &Path, sb: &Sandbox) -> Install {
    let manual = |s: &str| Install::Manual(s.to_owned());
    if sb.flatpak {
        return manual("it runs as a Flatpak: update it through Flatpak");
    }
    if sb.snap.as_deref().is_some_and(|d| exe.starts_with(d)) {
        return manual("it runs as a Snap: update it through Snap");
    }
    if sb.appdir.as_deref().is_some_and(|d| exe.starts_with(d)) {
        return manual("it runs as an AppImage: download the new one");
    }
    if cfg!(unix) {
        for sys in ["/usr/", "/bin/", "/sbin/", "/nix/store/", "/lib/"] {
            if exe.starts_with(sys) {
                return manual("it is installed in a system folder: update it with its package");
            }
        }
    }
    if let Some(tree) = dev_build_tree(exe) {
        return Install::Manual(format!(
            "it is a build in a source tree ({}): update and rebuild the tree",
            tree.display()
        ));
    }
    let Some(dir) = exe.parent() else {
        return manual("its folder is unknown");
    };
    if !dir_writable(dir) {
        return manual("its folder is not writable");
    }
    Install::Replaceable
}

/// This launcher's own path (links resolved) and whether it can replace itself.
pub fn install_here() -> (Option<PathBuf>, Install) {
    match std::env::current_exe().and_then(|e| e.canonicalize()) {
        Ok(exe) => {
            let kind = classify(&exe, &Sandbox::here());
            (Some(exe), kind)
        }
        Err(_) => (None, Install::Manual("its own path is unknown".into())),
    }
}

// ---- Replacing itself -----------------------------------------------------

/// `victory-launcher` -> `victory-launcher.old`,
/// `victory-launcher.exe` -> `victory-launcher.exe.old`.
pub fn old_path(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// Puts `new` in place of `exe`, keeping the previous one as `.old`. Both
/// must be on the same file system (the staging folder is next to `exe`).
///
/// Linux: the previous binary is linked as `.old` and the new one renamed
/// over it, one atomic step: there is never a moment without a launcher
/// (where hard links fail, it is renamed aside first). Windows: a running
/// exe cannot be overwritten but can be renamed, so it goes to `.old` and
/// the new one takes its name. Either way a failure puts the old one back.
pub fn replace(exe: &Path, new: &Path) -> Result<()> {
    let old = old_path(exe);
    if old.exists() || old.symlink_metadata().is_ok() {
        std::fs::remove_file(&old)
            .with_context(|| format!("{} is in use; close it and try again", old.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(new, std::fs::Permissions::from_mode(0o755))?;
        if std::fs::hard_link(exe, &old).is_ok() {
            if let Err(e) = std::fs::rename(new, exe) {
                let _ = std::fs::remove_file(&old);
                return Err(e).with_context(|| format!("could not replace {}", exe.display()));
            }
            return Ok(());
        }
    }
    std::fs::rename(exe, &old)
        .with_context(|| format!("could not move {} aside", exe.display()))?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e).with_context(|| format!("could not replace {}", exe.display()));
    }
    Ok(())
}

/// Puts `.old` back in place of `exe` (the new one becomes `.old`).
pub fn rollback(exe: &Path) -> Result<()> {
    let old = old_path(exe);
    if !old.is_file() {
        bail!("there is no {} to go back to", old.display());
    }
    let tmp = exe.with_file_name(format!("{STAGING}rollback-{}", std::process::id()));
    std::fs::rename(exe, &tmp)?;
    if let Err(e) = std::fs::rename(&old, exe) {
        let _ = std::fs::rename(&tmp, exe);
        return Err(e.into());
    }
    std::fs::rename(&tmp, &old)?;
    Ok(())
}

/// At start-up: removes staging folders left by an interrupted update, and on
/// Windows the `.old` exe of the last one (on Linux `.old` is kept for
/// rollback until the next update).
pub fn cleanup(exe: &Path) {
    let Some(dir) = exe.parent() else { return };
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(STAGING) {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    if cfg!(windows) {
        let _ = std::fs::remove_file(old_path(exe));
    }
}

/// Downloads, verifies, extracts next to `exe` and replaces it.
pub fn install(
    rel: &Release,
    exe: &Path,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<Download> {
    let dl = download(rel, progress)?;
    install_archive(&dl, exe)?;
    Ok(dl)
}

/// Extracts a verified archive next to `exe` and replaces it.
pub fn install_archive(dl: &Download, exe: &Path) -> Result<()> {
    let dir = exe.parent().context("the launcher's folder is unknown")?;
    let staging = dir.join(format!("{STAGING}{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let res = (|| {
        let new = extract(&dl.name, &dl.bytes, &staging, bin_name())?;
        replace(exe, &new)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    res
}

/// Starts the new launcher with the same arguments: in place of this process
/// on Linux, as a new one on Windows (this one then exits).
pub fn restart(exe: &Path) -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let e = Command::new(exe).args(&args).exec();
        Err(e).context("could not start the new launcher")
    }
    #[cfg(not(unix))]
    {
        Command::new(exe)
            .args(&args)
            .spawn()
            .context("could not start the new launcher")?;
        std::process::exit(0);
    }
}

// ---- The game runtime's source tree ---------------------------------------

/// Whether a remote URL is the public repository (https or ssh).
pub fn is_public_url(url: &str) -> bool {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u).to_ascii_lowercase();
    let path = u
        .strip_prefix("https://github.com/")
        .or_else(|| u.strip_prefix("ssh://git@github.com/"))
        .or_else(|| u.strip_prefix("git@github.com:"));
    path == Some(REPO)
}

/// What can be done with the source tree after an update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tree {
    /// A clean checkout of the public repository's main, nothing else:
    /// `git pull --ff-only` and a rebuild are safe.
    PublicMain,
    /// Anything else (other branches or remotes, local changes, no git):
    /// the user updates it.
    Other(String),
}

fn git(tree: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(tree).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Judges a source tree from git's answers (pure, for the tests).
pub fn judge_tree(
    head: Option<&str>,
    branches: &[&str],
    remotes: &[(&str, &str)],
    status: &str,
) -> Tree {
    let other = |s: &str| Tree::Other(s.to_owned());
    if head != Some("main") {
        return other("it is not on main");
    }
    if branches != ["main"] {
        return other("it has branches other than main");
    }
    match remotes {
        [(_, url)] if is_public_url(url) => {}
        [_] => return other("its remote is not the public repository"),
        [] => return other("it has no remote"),
        _ => return other("it has more than one remote"),
    }
    if !status.trim().is_empty() {
        return other("it has local changes");
    }
    Tree::PublicMain
}

pub fn tree_state(tree: &Path) -> Tree {
    if git(tree, &["--version"]).is_none() {
        return Tree::Other("git is not installed".into());
    }
    let Some(top) = git(tree, &["rev-parse", "--show-toplevel"]) else {
        return Tree::Other("it is not a git checkout".into());
    };
    let same = |a: &Path, b: &Path| {
        a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .is_some_and(|(a, b)| a == b)
    };
    if !same(Path::new(&top), tree) {
        return Tree::Other("it is inside another checkout".into());
    }
    let head = git(tree, &["symbolic-ref", "--short", "-q", "HEAD"]);
    let branches = git(
        tree,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
    .unwrap_or_default();
    let branches: Vec<&str> = branches
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let names = git(tree, &["remote"]).unwrap_or_default();
    let urls: Vec<(String, String)> = names
        .lines()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| {
            (
                n.to_owned(),
                git(tree, &["remote", "get-url", n]).unwrap_or_default(),
            )
        })
        .collect();
    let remotes: Vec<(&str, &str)> = urls.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let Some(status) = git(tree, &["status", "--porcelain"]) else {
        return Tree::Other("git status failed".into());
    };
    judge_tree(head.as_deref(), &branches, &remotes, &status)
}

/// `git pull --ff-only` in the tree, its output piped (for build::run).
pub fn pull_command(tree: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(tree)
        .args(["pull", "--ff-only", "--progress"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

// ---- Release notes --------------------------------------------------------

/// Markdown as readable plain text: no `#`, `**` or backticks, links as
/// `text (url)`, tables as columns.
pub fn markdown_to_text(md: &str) -> String {
    // (line, verbatim): inline formatting is undone once lines are joined.
    let mut out: Vec<(String, bool)> = Vec::new();
    // The last line is prose that a hard-wrapped next line continues.
    let mut joinable = false;
    let mut code = false;
    for line in md.lines() {
        let t = line.trim_end();
        let trimmed = t.trim_start();
        if trimmed.starts_with("```") {
            code = !code;
            joinable = false;
            continue;
        }
        if code {
            out.push((t.to_owned(), true));
            continue;
        }
        if trimmed.is_empty() {
            out.push((String::new(), false));
            joinable = false;
            continue;
        }
        if trimmed.starts_with('|') {
            joinable = false;
            if trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
                continue;
            }
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(str::trim)
                .collect();
            out.push((cells.join("   "), false));
            continue;
        }
        if trimmed.starts_with('#') {
            out.push((
                trimmed.trim_start_matches('#').trim_start().to_owned(),
                false,
            ));
            joinable = false;
            continue;
        }
        let item = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "));
        match item {
            Some(rest) => {
                let indent = t.len() - trimmed.len();
                out.push((format!("{}• {rest}", " ".repeat(indent)), false));
            }
            None if joinable => {
                let last = out.last_mut().expect("joinable follows a line");
                last.0.push(' ');
                last.0.push_str(trimmed);
            }
            None => out.push((t.to_owned(), false)),
        }
        joinable = true;
    }
    out.iter()
        .map(|(l, verbatim)| if *verbatim { l.clone() } else { inline(l) })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn inline(s: &str) -> String {
    let s = s.replace("**", "").replace("__", "").replace('`', "");
    // [text](url) -> text (url)
    let mut out = String::new();
    let mut rest = s.as_str();
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        if let Some(close) = after.find("](")
            && let Some(end) = after[close + 2..].find(')')
        {
            let text = &after[..close];
            let url = &after[close + 2..close + 2 + end];
            out.push_str(&rest[..open]);
            out.push_str(text);
            if url != text {
                out.push_str(&format!(" ({url})"));
            }
            rest = &after[close + 2 + end + 1..];
            continue;
        }
        out.push_str(&rest[..=open]);
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, draft: bool, pre: bool) -> Release {
        Release {
            tag_name: tag.into(),
            name: None,
            body: None,
            draft,
            prerelease: pre,
            html_url: format!("{RELEASES_URL}/tag/{tag}"),
            assets: Vec::new(),
        }
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            browser_download_url: format!("{RELEASES_URL}/download/x/{name}"),
            size: 1,
        }
    }

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("v3.1"), Some(Version::new(3, 1, 0)));
        assert_eq!(parse_version("v4"), Some(Version::new(4, 0, 0)));
        assert_eq!(parse_version("4.0.0"), Some(Version::new(4, 0, 0)));
        assert_eq!(parse_version(" V10.2.3 "), Some(Version::new(10, 2, 3)));
        assert_eq!(
            parse_version("v4.0-beta.1").unwrap().to_string(),
            "4.0.0-beta.1"
        );
        assert_eq!(parse_version("v4.0.1+build5"), Some(Version::new(4, 0, 1)));
        for bad in ["", "v", "latest", "v1.2.3.4", "v1..2", "v1.x", "v-1"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn versions_compare() {
        let v = |s| parse_version(s).unwrap();
        assert!(v("v3.1") > v("3.0.0"));
        assert!(v("v3.1") == v("3.1.0"));
        assert!(v("v3.10") > v("v3.9"));
        assert!(v("v4.0") > v("3.99.99"));
        assert!(v("v4.0-beta.1") < v("v4.0"));
        assert!(v("v4.0-beta.2") > v("v4.0-beta.1"));
        assert!(v("v4.0-beta.1") > v("v3.1"));
    }

    #[test]
    fn pick_skips_drafts_prereleases_and_skipped() {
        let cur = Version::new(3, 0, 0);
        let list = vec![
            rel("v3.1", false, false),
            rel("v4.0", true, false),
            rel("v4.1-beta.1", false, true),
            rel("v2.0", false, false),
            rel("nightly", false, false),
        ];
        assert_eq!(
            pick(&list, Channel::Stable, &cur, None).unwrap().tag_name,
            "v3.1"
        );
        assert_eq!(
            pick(&list, Channel::Beta, &cur, None).unwrap().tag_name,
            "v4.1-beta.1"
        );
        assert_eq!(pick(&list, Channel::Stable, &cur, Some("v3.1")), None);
        assert_eq!(
            pick(&list, Channel::Stable, &Version::new(3, 1, 0), None),
            None
        );
        assert_eq!(Channel::from_config(Some("Beta")), Channel::Beta);
        assert_eq!(Channel::from_config(Some("stable")), Channel::Stable);
        assert_eq!(Channel::from_config(None), Channel::Stable);
    }

    #[test]
    fn assets_per_platform() {
        let mut r = rel("v3.1", false, false);
        r.assets = vec![
            asset("SHA256SUMS"),
            asset("victory-launcher-v3.1-linux-x86_64.tar.gz"),
            asset("victory-launcher-v3.1-windows-x86_64.zip"),
        ];
        assert_eq!(
            select_asset(&r, "linux", "x86_64").unwrap().name,
            "victory-launcher-v3.1-linux-x86_64.tar.gz"
        );
        assert_eq!(
            select_asset(&r, "windows", "x86_64").unwrap().name,
            "victory-launcher-v3.1-windows-x86_64.zip"
        );
        assert_eq!(select_asset(&r, "linux", "aarch64"), None);
        assert_eq!(select_asset(&r, "macos", "x86_64"), None);
        // A differently spelled tag in the name still matches the system.
        r.assets = vec![asset("victory-launcher-v3.1.0-linux-x86_64.tar.gz")];
        assert!(select_asset(&r, "linux", "x86_64").is_some());
    }

    #[test]
    fn sums_parse() {
        let a = "17e65ea7c769d1257bd60a1c2e8fa678eb959ad5b66c8c4447c4bc30ea53c655";
        let b = "7A677EA87F9D4568DC6A78DC23E6AD9F56DC0B8D229325A0D439B0DD6F3A9F2D";
        let text = format!(
            "{a}  victory-launcher-v3.1-linux-x86_64.tar.gz\n{b} *./victory-launcher-v3.1-windows-x86_64.zip\r\n# comment\nnot a line\nabc  short.zip\n\n"
        );
        let m = parse_sums(&text);
        assert_eq!(m.len(), 2);
        assert_eq!(m["victory-launcher-v3.1-linux-x86_64.tar.gz"], a);
        assert_eq!(
            m["victory-launcher-v3.1-windows-x86_64.zip"],
            b.to_ascii_lowercase()
        );
    }

    #[test]
    fn verify_refuses_mismatch() {
        let h = sha256_hex(b"abc");
        assert_eq!(
            h,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(verify(b"abc", &h, "x").is_ok());
        assert!(verify(b"abd", &h, "x").is_err());
    }

    fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            // Written raw so a `..` name can be tested too.
            let bytes = name.as_bytes();
            h.as_old_mut().name[..bytes.len()].copy_from_slice(bytes);
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        let tar = b.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn extract_tar_gz_safely() {
        let dir = tempfile::tempdir().unwrap();
        let ar = tar_gz(&[
            ("victory-launcher-v9.9-linux-x86_64/LICENSE", b"gpl"),
            (
                "victory-launcher-v9.9-linux-x86_64/victory-launcher",
                b"NEW",
            ),
            ("../escape", b"bad"),
        ]);
        let dest = dir.path().join("stage");
        let bin = extract(
            "victory-launcher-v9.9-linux-x86_64.tar.gz",
            &ar,
            &dest,
            "victory-launcher",
        )
        .unwrap();
        assert_eq!(std::fs::read(&bin).unwrap(), b"NEW");
        assert!(bin.starts_with(&dest));
        assert!(!dir.path().join("escape").exists());
        let none = tar_gz(&[("x/README", b"r")]);
        assert!(
            extract(
                "a.tar.gz",
                &none,
                &dir.path().join("s2"),
                "victory-launcher"
            )
            .is_err()
        );
    }

    #[test]
    fn extract_zip() {
        let dir = tempfile::tempdir().unwrap();
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            z.start_file(
                "victory-launcher-v9.9-windows-x86_64/victory-launcher.exe",
                o,
            )
            .unwrap();
            std::io::Write::write_all(&mut z, b"EXE").unwrap();
            z.finish().unwrap();
        }
        let bin = extract(
            "v.zip",
            buf.get_ref(),
            &dir.path().join("s"),
            "victory-launcher.exe",
        )
        .unwrap();
        assert_eq!(std::fs::read(bin).unwrap(), b"EXE");
    }

    #[test]
    fn replace_keeps_old_and_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("victory-launcher");
        std::fs::write(&exe, b"OLD").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        std::fs::write(data.join("launcher.toml"), b"keep").unwrap();
        let new = dir.path().join(".victory-update-1/victory-launcher");
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::write(&new, b"NEW").unwrap();

        replace(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW");
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"OLD");
        assert!(!new.exists());
        assert_eq!(std::fs::read(data.join("launcher.toml")).unwrap(), b"keep");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&exe).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }

        // A second update replaces the earlier .old.
        std::fs::write(&new, b"NEWER").unwrap();
        replace(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEWER");
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"NEW");

        rollback(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW");
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"NEWER");

        // A failed move leaves the running one as it was.
        assert!(replace(&exe, &dir.path().join("missing")).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW");

        cleanup(&exe);
        assert!(!dir.path().join(".victory-update-1").exists());
        assert!(data.join("launcher.toml").exists());
    }

    #[test]
    fn install_archive_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join(bin_name());
        std::fs::write(&exe, b"OLD").unwrap();
        let name = format!(
            "victory-launcher-v9.9-{}",
            platform_suffix("linux", "x86_64")
        );
        let bytes = tar_gz(&[(
            &format!("victory-launcher-v9.9-linux-x86_64/{}", bin_name()),
            b"NEW",
        )]);
        let dl = Download {
            sha256: sha256_hex(&bytes),
            name,
            bytes,
        };
        install_archive(&dl, &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW");
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
    }

    #[test]
    fn where_installed() {
        let dir = tempfile::tempdir().unwrap();
        let none = Sandbox::default();
        let exe = dir.path().join("app/victory-launcher");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(classify(&exe, &none), Install::Replaceable);
        let fp = Sandbox {
            flatpak: true,
            ..Default::default()
        };
        assert!(matches!(classify(&exe, &fp), Install::Manual(_)));
        // Started from inside an AppImage: link only. Merely inheriting
        // $APPDIR from another AppImage program (a terminal in it) is not.
        let inside = Sandbox {
            appdir: Some(dir.path().join("app")),
            ..Default::default()
        };
        assert!(matches!(classify(&exe, &inside), Install::Manual(m) if m.contains("AppImage")));
        let elsewhere = Sandbox {
            appdir: Some("/tmp/.mount_Other".into()),
            snap: Some("/snap/other/1".into()),
            ..Default::default()
        };
        assert_eq!(classify(&exe, &elsewhere), Install::Replaceable);
        // cargo's target folder in a source tree.
        let tree = dir.path().join("tree");
        std::fs::create_dir_all(tree.join("target/release")).unwrap();
        std::fs::write(tree.join("Cargo.toml"), "").unwrap();
        let dev = tree.join("target/release/victory-launcher");
        assert!(matches!(classify(&dev, &none), Install::Manual(m) if m.contains("source tree")));
        assert_eq!(dev_build_tree(&dev).as_deref(), Some(tree.as_path()));
        // A folder named target with no Cargo.toml above it is not a tree.
        let plain = dir.path().join("games/target/victory-launcher");
        std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
        assert_eq!(classify(&plain, &none), Install::Replaceable);
        #[cfg(unix)]
        {
            assert!(matches!(
                classify(Path::new("/usr/bin/victory-launcher"), &none),
                Install::Manual(_)
            ));
            use std::os::unix::fs::PermissionsExt;
            let ro = dir.path().join("ro");
            std::fs::create_dir(&ro).unwrap();
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
            // root can write anywhere; the check only means something for users.
            if !dir_writable(&ro) {
                assert!(matches!(
                    classify(&ro.join("victory-launcher"), &none),
                    Install::Manual(_)
                ));
            }
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn public_urls() {
        for u in [
            "https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory",
            "https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory.git",
            "https://github.com/Claude-Enjoyer-6205/claude-enjoyer-6205-victory/",
            "git@github.com:claude-enjoyer-6205/claude-enjoyer-6205-victory.git",
            "ssh://git@github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory",
        ] {
            assert!(is_public_url(u), "{u}");
        }
        for u in [
            "https://github.com/someone/claude-enjoyer-6205-victory",
            "https://example.com/claude-enjoyer-6205/claude-enjoyer-6205-victory",
            "/home/x/victory",
        ] {
            assert!(!is_public_url(u), "{u}");
        }
    }

    #[test]
    fn tree_judgement() {
        let url = "https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory.git";
        let ok = [("origin", url)];
        assert_eq!(
            judge_tree(Some("main"), &["main"], &ok, ""),
            Tree::PublicMain
        );
        assert!(matches!(
            judge_tree(Some("work"), &["main"], &ok, ""),
            Tree::Other(_)
        ));
        assert!(matches!(
            judge_tree(Some("main"), &["main", "dev"], &ok, ""),
            Tree::Other(_)
        ));
        assert!(matches!(
            judge_tree(
                Some("main"),
                &["main"],
                &[("origin", url), ("fork", "x")],
                ""
            ),
            Tree::Other(_)
        ));
        assert!(matches!(
            judge_tree(Some("main"), &["main"], &[("origin", "/local/tree")], ""),
            Tree::Other(_)
        ));
        assert!(matches!(
            judge_tree(Some("main"), &["main"], &ok, " M Cargo.toml"),
            Tree::Other(_)
        ));
        assert!(matches!(
            judge_tree(None, &["main"], &ok, ""),
            Tree::Other(_)
        ));
    }

    #[test]
    fn tree_state_on_real_git() {
        if git(Path::new("."), &["--version"]).is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path();
        let run = |args: &[&str]| assert!(git(t, args).is_some(), "{args:?}");
        run(&["init", "-q", "-b", "main"]);
        run(&[
            "remote",
            "add",
            "origin",
            "https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory.git",
        ]);
        std::fs::write(t.join("f"), "x").unwrap();
        run(&["add", "f"]);
        run(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "c",
        ]);
        assert_eq!(tree_state(t), Tree::PublicMain);
        std::fs::write(t.join("f"), "y").unwrap();
        assert!(matches!(tree_state(t), Tree::Other(_)));
        run(&["checkout", "-q", "f"]);
        run(&["branch", "dev"]);
        assert!(matches!(tree_state(t), Tree::Other(_)));
    }

    #[test]
    fn notes_as_text() {
        let md = "# VIctory v3.1\n\nA **fix** for `v3.0`: see [the\nnotes](https://x/y).\nSame paragraph.\n\n- one,\n  wrapped\n  - two\n\n```\nkeep  this\nas is\n```\n| File | SHA-256 |\n|---|---|\n| `a.zip` | `abc` |\n";
        let t = markdown_to_text(md);
        assert_eq!(
            t,
            "VIctory v3.1\n\nA fix for v3.0: see the notes (https://x/y). Same paragraph.\n\n• one, wrapped\n  • two\n\nkeep  this\nas is\nFile   SHA-256\na.zip   abc"
        );
    }

    #[test]
    fn real_release_json() {
        let json = r#"{"tag_name":"v3.1","name":"VIctory v3.1","draft":false,"prerelease":false,
            "html_url":"https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory/releases/tag/v3.1",
            "body":"x","assets":[{"name":"SHA256SUMS","size":215,"browser_download_url":"https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory/releases/download/v3.1/SHA256SUMS","extra":1}],"other":true}"#;
        let r: Release = serde_json::from_str(json).unwrap();
        assert_eq!(r.version(), Some(Version::new(3, 1, 0)));
        assert_eq!(r.assets[0].size, 215);
        assert!(r.page().ends_with("/tag/v3.1"));
        assert!(user_agent().starts_with("VIctory-Launcher/"));
    }
}
