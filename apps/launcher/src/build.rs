//! Building victory.exe from a source tree: what is there to build with,
//! the build itself with its output as it comes, progress and errors.
//! Nothing here runs unless asked (the Build page's buttons).

use crate::config::TARGET;
use crate::detect::{output, which};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Release,
    Diag,
    ReleaseLto,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Release, Profile::Diag, Profile::ReleaseLto];

    /// The folder under target/ (and the profile's name).
    pub fn dir(self) -> &'static str {
        match self {
            Profile::Release => "release",
            Profile::Diag => "diag",
            Profile::ReleaseLto => "release-lto",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Profile::Release => "Build release",
            Profile::Diag => "Build diagnostics",
            Profile::ReleaseLto => "Build release-lto",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Profile::Release => "What the measurements are made with. A few minutes.",
            Profile::Diag => {
                "--profile diag --features diagnostics: DRED, the profiler, extra checks."
            }
            Profile::ReleaseLto => "Fat LTO, one unit: slower to build, maybe a little faster.",
        }
    }

    pub fn flags(self) -> &'static [&'static str] {
        match self {
            Profile::Release => &["--release"],
            Profile::Diag => &["--profile", "diag", "--features", "diagnostics"],
            Profile::ReleaseLto => &["--profile", "release-lto"],
        }
    }
}

/// Where cargo runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Runner {
    /// On this system (Windows: cargo and MSVC; Linux: cargo-xwin).
    Host,
    /// Inside a distrobox (Linux).
    Distrobox(String),
    /// Inside a toolbox (Linux).
    Toolbox(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toolchain {
    pub cargo: Option<String>,
    /// cargo-xwin (Linux) or the MSVC build tools (Windows).
    pub cross: Option<String>,
    pub runner: Option<Runner>,
    /// What is missing, and the one line that fixes it.
    pub missing: Vec<(String, String)>,
    /// Containers found (Linux).
    pub boxes: Vec<String>,
    /// No container yet, but distrobox is there to make one.
    pub can_create_box: bool,
}

impl Toolchain {
    pub fn ready(&self) -> bool {
        self.runner.is_some() && self.missing.is_empty()
    }

    /// Something the installer can put right.
    pub fn installable(&self) -> bool {
        !self.missing.is_empty()
    }
}

/// What there is to build with. Slow on Linux when it looks inside a box
/// (a second or two): call it from a thread.
pub fn check(preferred_box: Option<&str>) -> Toolchain {
    let mut t = Toolchain {
        cargo: output("cargo", &["--version"]).map(|s| s.trim().to_owned()),
        ..Default::default()
    };
    if cfg!(windows) {
        let vs = vswhere();
        t.cross = vs
            .as_ref()
            .map(|p| format!("MSVC build tools in {}", p.display()));
        if t.cargo.is_none() {
            t.missing.push((
                "Rust (cargo)".into(),
                "winget install Rustlang.Rustup".into(),
            ));
        }
        if vs.is_none() {
            t.missing.push((
                "MSVC build tools".into(),
                "winget install Microsoft.VisualStudio.2022.BuildTools --override \"--quiet --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended\"".into(),
            ));
        }
        t.runner = Some(Runner::Host);
        return t;
    }
    // Linux: the whole toolchain here, else in a container.
    let probe_line = PROBE;
    let host_ok = Command::new("bash")
        .args([
            "-lc",
            &format!("source ~/.cargo/env 2>/dev/null; rustup default >/dev/null 2>&1 || export RUSTUP_TOOLCHAIN=\"$(rustup toolchain list 2>/dev/null | head -n1 | cut -d' ' -f1)\"; {probe_line}"),
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success());
    if let Some(o) = host_ok {
        t.cross = Some(
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("cargo-xwin")
                .trim()
                .to_owned(),
        );
        t.runner = Some(Runner::Host);
        return t;
    }
    let mut boxes: Vec<Runner> = Vec::new();
    if which("distrobox").is_some()
        && let Some(list) = output("distrobox", &["list", "--no-color"])
    {
        boxes.extend(
            parse_distrobox_list(&list)
                .into_iter()
                .map(Runner::Distrobox),
        );
    }
    if boxes.is_empty()
        && which("toolbox").is_some()
        && let Some(list) = output("toolbox", &["list", "--containers"])
    {
        for line in list.lines().skip(1) {
            if let Some(name) = line.split_whitespace().nth(1) {
                boxes.push(Runner::Toolbox(name.to_owned()));
            }
        }
    }
    t.boxes = boxes.iter().map(|b| box_name(b).to_owned()).collect();
    t.can_create_box = boxes.is_empty() && which("distrobox").is_some();
    let pick = boxes
        .iter()
        .find(|b| Some(box_name(b)) == preferred_box)
        .or_else(|| boxes.iter().find(|b| box_name(b) == BOX_NAME))
        .or_else(|| boxes.first())
        .cloned();
    match pick {
        Some(b) => {
            let probe = in_box(&b, probe_line);
            match Command::new(&probe.0).args(&probe.1).stdin(Stdio::null()).stderr(Stdio::null()).output() {
                Ok(o) if o.status.success() => {
                    let v = String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("cargo-xwin").trim().to_owned();
                    t.cross = Some(format!("{v} (in {})", box_name(&b)));
                    t.cargo.get_or_insert_with(|| format!("cargo in {}", box_name(&b)));
                }
                _ => t.missing.push((
                    format!("Rust, cargo-xwin, clang and lld in {}", box_name(&b)),
                    "Install toolchain (below), or by hand: rustup, cargo install --locked cargo-xwin, clang lld llvm".into(),
                )),
            }
            t.runner = Some(b);
        }
        None if t.can_create_box => t.missing.push((
            "a build container".into(),
            format!(
                "Install toolchain (below) makes one: distrobox create -n {BOX_NAME} -i {BOX_IMAGE}"
            ),
        )),
        None => {
            t.runner = Some(Runner::Host);
            if t.cargo.is_none() {
                t.missing.push((
                    "Rust (cargo)".into(),
                    "curl -sSf https://sh.rustup.rs | sh".into(),
                ));
            }
            t.missing.push((
                "cargo-xwin".into(),
                "cargo install --locked cargo-xwin".into(),
            ));
            t.missing.push((
                format!("Rust target {TARGET}"),
                format!("rustup target add {TARGET}"),
            ));
            t.missing.push((
                "clang, lld, llvm".into(),
                "your package manager: e.g. sudo dnf install clang lld llvm".into(),
            ));
        }
    }
    t
}

/// The names in `distrobox list --no-color` (`ID | NAME | STATUS | IMAGE`).
pub fn parse_distrobox_list(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            l.split('|')
                .nth(1)
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

/// What a working Linux toolchain answers to (cargo-xwin, and the clang-cl
/// and lld-link it compiles C parts and links with).
const PROBE: &str =
    "cargo xwin --version && command -v clang-cl >/dev/null && command -v lld-link >/dev/null";
/// The container the installer makes where none is (immutable systems:
/// Bazzite, SteamOS, Silverblue).
pub const BOX_NAME: &str = "victory-build";
pub const BOX_IMAGE: &str = "registry.fedoraproject.org/fedora-toolbox:43";

/// The installer's script for Linux, run on the system or in a container.
/// Every step only if needed; everything goes to stderr so it streams.
pub fn install_script(tree: &Path) -> String {
    format!(
        r#"exec 1>&2
set -e
echo "==> clang, lld and llvm"
if ! command -v clang-cl >/dev/null || ! command -v lld-link >/dev/null; then
  if command -v dnf >/dev/null; then sudo -n dnf install -y clang lld llvm
  elif command -v apt-get >/dev/null; then sudo -n apt-get update && sudo -n apt-get install -y clang lld llvm
  elif command -v pacman >/dev/null; then sudo -n pacman -S --noconfirm --needed clang lld llvm
  elif command -v zypper >/dev/null; then sudo -n zypper --non-interactive install clang lld llvm
  else echo "error: no known package manager: install clang, lld and llvm yourself"; exit 1; fi
  command -v clang-cl >/dev/null || {{ echo "error: clang-cl still missing (on Debian/Ubuntu: link clang-cl-NN to clang-cl)"; exit 1; }}
else echo "already there"; fi
echo "==> rustup"
if [ ! -x "$HOME/.cargo/bin/rustup" ] && ! command -v rustup >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
else echo "already there"; fi
. "$HOME/.cargo/env"
echo "==> the tree's pinned toolchain (rust-toolchain.toml)"
cd '{tree}'
rustup toolchain install 2>/dev/null || rustup show active-toolchain
echo "==> target {TARGET}"
rustup target add {TARGET}
echo "==> cargo-xwin"
if ! cargo xwin --version >/dev/null 2>&1; then cargo install --locked cargo-xwin; else echo "already there"; fi
cargo xwin --version
echo "==> done"
"#,
        tree = tree.display()
    )
}

/// The installer's steps: each a label and a command, run in order until
/// one fails. Downloads; run only when the user presses Install.
pub fn install_steps(tree: &Path, t: &Toolchain) -> Vec<(String, Command)> {
    let mut steps = Vec::new();
    let piped = |mut c: Command| {
        c.current_dir(tree)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    };
    if cfg!(windows) {
        let winget = |id: &str, extra: &[&str]| {
            let mut c = Command::new("winget");
            c.args([
                "install",
                "--id",
                id,
                "-e",
                "--accept-source-agreements",
                "--accept-package-agreements",
            ])
            .args(extra);
            c
        };
        if t.cargo.is_none() {
            steps.push((
                "Rustup (winget)".to_owned(),
                piped(winget("Rustlang.Rustup", &["--silent"])),
            ));
        }
        if t.cross.is_none() {
            steps.push((
                "MSVC build tools (winget; Windows asks for administrator rights)".to_owned(),
                piped(winget(
                    "Microsoft.VisualStudio.2022.BuildTools",
                    &["--override", "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"],
                )),
            ));
        }
        let rustup = std::env::var_os("USERPROFILE")
            .map(|h| Path::new(&h).join(".cargo").join("bin").join("rustup.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("rustup"));
        let mut c = Command::new(&rustup);
        c.arg("show");
        steps.push((
            "The tree's pinned toolchain (rust-toolchain.toml)".to_owned(),
            piped(c),
        ));
        return steps;
    }
    let runner = match &t.runner {
        Some(r) => r.clone(),
        None if t.can_create_box => {
            let mut c = Command::new("distrobox");
            c.args(["create", "--yes", "--name", BOX_NAME, "--image", BOX_IMAGE]);
            steps.push((
                format!("Create the container {BOX_NAME} ({BOX_IMAGE})"),
                piped(c),
            ));
            Runner::Distrobox(BOX_NAME.into())
        }
        None => Runner::Host,
    };
    let (p, a) = in_box(&runner, &install_script(tree));
    let mut c = Command::new(p);
    c.args(a);
    let place = if runner == Runner::Host {
        "on this system".to_owned()
    } else {
        format!("in {}", box_name(&runner))
    };
    steps.push((
        format!("clang/lld, rustup, the pinned Rust, {TARGET}, cargo-xwin {place}"),
        piped(c),
    ));
    steps
}

fn box_name(r: &Runner) -> &str {
    match r {
        Runner::Host => "host",
        Runner::Distrobox(n) | Runner::Toolbox(n) => n,
    }
}

/// A shell line run inside a container: program and arguments.
fn in_box(r: &Runner, line: &str) -> (String, Vec<String>) {
    // With no default toolchain (only the pinned one installed), cargo asked
    // outside the source tree has no version to run: use the first installed.
    let script = format!("source ~/.cargo/env 2>/dev/null; rustup default >/dev/null 2>&1 || export RUSTUP_TOOLCHAIN=\"$(rustup toolchain list 2>/dev/null | head -n1 | cut -d' ' -f1)\"; {line}");
    match r {
        Runner::Host => ("bash".into(), vec!["-lc".into(), script]),
        Runner::Distrobox(n) => (
            "distrobox".into(),
            vec![
                "enter".into(),
                "--no-tty".into(),
                n.clone(),
                "--".into(),
                "bash".into(),
                "-lc".into(),
                script,
            ],
        ),
        Runner::Toolbox(n) => (
            "toolbox".into(),
            vec![
                "run".into(),
                "-c".into(),
                n.clone(),
                "bash".into(),
                "-lc".into(),
                script,
            ],
        ),
    }
}

/// vswhere's answer: a Visual Studio with the C++ build tools.
fn vswhere() -> Option<PathBuf> {
    let pf = std::env::var_os("ProgramFiles(x86)")?;
    let exe = Path::new(&pf).join("Microsoft Visual Studio/Installer/vswhere.exe");
    let exe = exe.to_str()?;
    let out = output(
        exe,
        &[
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ],
    )?;
    let p = out.lines().next()?.trim();
    (!p.is_empty()).then(|| PathBuf::from(p))
}

/// The build's command.
/// `accept_licence`: XWIN_ACCEPT_LICENSE=1, the user's acceptance of
/// Microsoft's licence for the SDK files cargo-xwin downloads.
pub fn command(tree: &Path, profile: Profile, runner: &Runner, accept_licence: bool) -> Command {
    let flags = profile.flags().join(" ");
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cargo");
        c.arg("build").args(profile.flags()).args(["-p", "victory"]);
        c
    } else {
        let line = format!(
            "cd '{}' && {}CARGO_TERM_PROGRESS_WHEN=always CARGO_TERM_PROGRESS_WIDTH=100 CARGO_TERM_COLOR=never cargo xwin build {flags} -p victory --target {TARGET}",
            tree.display(),
            if accept_licence {
                "XWIN_ACCEPT_LICENSE=1 "
            } else {
                ""
            }
        );
        let (p, a) = in_box(runner, &line);
        let mut c = Command::new(p);
        c.args(a);
        c
    };
    cmd.current_dir(tree)
        .env("CARGO_TERM_PROGRESS_WHEN", "always")
        .env("CARGO_TERM_PROGRESS_WIDTH", "100")
        .env("CARGO_TERM_COLOR", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Normal,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BuildEvent {
    Line(String, LineKind),
    /// Crates built of all.
    Progress(u32, u32),
    Done {
        ok: bool,
    },
}

/// `n/m` from cargo's progress bar ("Building [====>  ] 120/300: ...").
pub fn parse_progress(line: &str) -> Option<(u32, u32)> {
    let rest = &line[line.find("Building")?..];
    let after = &rest[rest.find(']')? + 1..];
    let frac = after.trim_start().split([':', ' ']).next()?;
    let (n, m) = frac.split_once('/')?;
    Some((n.parse().ok()?, m.parse().ok()?))
}

pub fn classify(line: &str) -> LineKind {
    let t = line.trim_start();
    if t.starts_with("error") {
        LineKind::Error
    } else if t.starts_with("warning") {
        LineKind::Warning
    } else {
        LineKind::Normal
    }
}

/// Runs the build, telling `on_event` each line and the progress.
pub fn run(mut cmd: Command, mut on_event: impl FnMut(BuildEvent) + Send) -> bool {
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            on_event(BuildEvent::Line(
                format!("could not start the build: {e}"),
                LineKind::Error,
            ));
            on_event(BuildEvent::Done { ok: false });
            return false;
        }
    };
    let mut stdout = child.stdout.take();
    let out_thread = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_string(&mut text);
        }
        text
    });
    // stderr carries cargo's lines and its progress bar (ended by \r).
    if let Some(mut err) = child.stderr.take() {
        let mut buf = [0u8; 4096];
        let mut line = Vec::new();
        let mut in_error = false;
        loop {
            let n = match err.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for &b in &buf[..n] {
                if b == b'\n' || b == b'\r' {
                    let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                    line.clear();
                    if text.is_empty() {
                        in_error = false;
                        continue;
                    }
                    if let Some((done, all)) = parse_progress(&text) {
                        on_event(BuildEvent::Progress(done, all));
                        continue;
                    }
                    let mut kind = classify(&text);
                    if kind == LineKind::Error {
                        in_error = true;
                    } else if in_error && kind == LineKind::Normal {
                        // The lines under an error (its code and notes) belong to it.
                        kind = LineKind::Error;
                    }
                    on_event(BuildEvent::Line(text, kind));
                } else {
                    line.push(b);
                }
            }
        }
    }
    let rest = out_thread.join().unwrap_or_default();
    for l in rest.lines().filter(|l| !l.trim().is_empty()) {
        on_event(BuildEvent::Line(l.to_owned(), classify(l)));
    }
    let ok = child.wait().map(|s| s.success()).unwrap_or(false);
    on_event(BuildEvent::Done { ok });
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_bar() {
        assert_eq!(
            parse_progress("    Building [=======>       ] 120/300: victory-gpu, victory-hle"),
            Some((120, 300))
        );
        assert_eq!(parse_progress("   Compiling victory v0.1.0"), None);
    }

    #[test]
    fn lines_are_classified() {
        assert_eq!(classify("error[E0308]: mismatched types"), LineKind::Error);
        assert_eq!(classify("warning: unused variable"), LineKind::Warning);
        assert_eq!(classify("   Compiling foo"), LineKind::Normal);
    }

    #[test]
    fn install_script_covers_everything() {
        let s = install_script(Path::new("/src/tree"));
        for needed in [
            "clang",
            "lld",
            "rustup",
            "rust-toolchain.toml",
            "target add",
            "cargo install --locked cargo-xwin",
            "cd '/src/tree'",
        ] {
            assert!(s.contains(needed), "{needed}");
        }
        // Never a password prompt: sudo -n only.
        assert!(!s.contains("sudo dnf") && !s.contains("sudo apt"));
    }

    #[test]
    fn distrobox_list() {
        let text = "ID           | NAME                 | STATUS             | IMAGE\n0123abcd     | victory-build        | Up 2 hours         | registry.fedoraproject.org/fedora-toolbox:43\n4567ef01     | other                | Exited             | docker.io/library/ubuntu:24.04\n";
        assert_eq!(parse_distrobox_list(text), vec!["victory-build", "other"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn licence_reaches_the_build_line() {
        let line = |accept| {
            let c = command(
                Path::new("/t"),
                Profile::Diag,
                &Runner::Distrobox("b".into()),
                accept,
            );
            c.get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert!(line(true).contains("XWIN_ACCEPT_LICENSE=1 "));
        assert!(!line(false).contains("XWIN_ACCEPT_LICENSE"));
        assert!(line(false).contains(
            "--profile diag --features diagnostics -p victory --target x86_64-pc-windows-msvc"
        ));
        assert!(line(false).starts_with("enter --no-tty b -- bash -lc"));
    }

    #[test]
    fn diag_profile_flags() {
        assert_eq!(
            Profile::Diag.flags(),
            &["--profile", "diag", "--features", "diagnostics"]
        );
    }
}
