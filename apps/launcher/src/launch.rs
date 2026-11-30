//! Starting the runtime: what to run with which environment, on Windows
//! natively (as Play-VIctory.cmd does) and on Linux through
//! tools/linux/play.sh (Proton via umu); then waiting for it and starting it
//! again when it asks to (auto_restart: restart.request or exit code 75).

use crate::config::{self, Paths};
use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// tools/linux/play.sh, built in: written out when no copy is beside the
/// launcher, so one file says how the runtime runs under Proton.
#[cfg(not(windows))]
const PLAY_SH: &str = include_str!("../../../tools/linux/play.sh");

/// Diagnostics runs. The switches are the runtime's own (docs/switches.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diag {
    CrashReport,
    Profile,
    PacingLog,
    Verbose,
}

impl Diag {
    pub const ALL: [Diag; 4] = [
        Diag::CrashReport,
        Diag::Profile,
        Diag::PacingLog,
        Diag::Verbose,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Diag::CrashReport => "Crash report",
            Diag::Profile => "Performance profile",
            Diag::PacingLog => "Frame pacing log",
            Diag::Verbose => "Verbose log",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Diag::CrashReport => {
                "GPU-fault breadcrumbs (D3D12 DRED, light) in the log: run until it crashes, then copy the log."
            }
            Diag::Profile => {
                "The built-in sampling profiler: 20 s from 150 s in; its report ends the log."
            }
            Diag::PacingLog => {
                "Every frame's time, split by phase, in the log (works in any build)."
            }
            Diag::Verbose => {
                "Everything the runtime logs (debug level); large and a little slower."
            }
        }
    }

    pub fn env(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Diag::CrashReport => &[("VICTORY_D3D12_DRED", "light"), ("VICTORY_LOG", "info")],
            Diag::Profile => &[("VICTORY_PROFILE", "150,20"), ("VICTORY_LOG", "info")],
            Diag::PacingLog => &[("VICTORY_PACING_LOG", "1"), ("VICTORY_LOG", "info")],
            Diag::Verbose => &[("VICTORY_LOG", "debug")],
        }
    }

    /// DRED and the profiler exist only in the diagnostics build
    /// (`--profile diag --features diagnostics`).
    pub fn needs_diag_build(self) -> bool {
        matches!(self, Diag::CrashReport | Diag::Profile)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Play,
    Warm,
    Diag(Diag),
}

/// One run: program, arguments, environment, where its log goes.
#[derive(Clone, Debug)]
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
    /// The runtime's log.
    pub log: PathBuf,
    /// On Windows the launcher writes the log itself (stdout and stderr).
    pub redirect: bool,
    pub marker: PathBuf,
    pub exe: PathBuf,
}

impl Plan {
    /// As a shell line, for --dry-run and the Play page.
    pub fn command_line(&self) -> String {
        let mut s = String::new();
        for (k, v) in &self.env {
            s += &format!("{k}={v} ");
        }
        s += &self.program.display().to_string();
        for a in &self.args {
            s += &format!(" {}", a.to_string_lossy());
        }
        s
    }
}

/// Play-VIctory.cmd's defaults, set unless the environment has them
/// (named in VICTORY_SETTINGS_DEFAULTED so settings.cfg still decides).
#[cfg(windows)]
const WINDOWS_DEFAULTS: &[(&str, &str)] = &[
    ("VICTORY_AMBIENT_AIR", "1.5"),
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    ("VICTORY_RELAY", "2"),
    ("VICTORY_WIDE_BACK", "1"),
    ("VICTORY_CARD_REHASH_RUNS", "1"),
    ("VICTORY_JOIN_COPIES", "1"),
    ("VICTORY_INDIRECT_WINDOW", "1"),
    ("VICTORY_RELAY_COPY", "1"),
    ("VICTORY_CARD_STEPS", "2"),
    ("VICTORY_CARD_STEPS_LEAN", "1"),
    ("VICTORY_CARD_STEPS_BESIDE", "1"),
    ("VICTORY_INDIRECT_BATCH", "2"),
    ("VICTORY_MAP_THREADS", "1"),
    ("VICTORY_CARD_AWAKE", "1"),
    ("VICTORY_SHOW_AFTER", "1"),
    ("VICTORY_AMBIENT", "estimate:0.8"),
    ("VICTORY_THIN", "1"),
    ("VICTORY_JOIN_PARTS", "8"),
    ("VICTORY_UPLOAD_AHEAD", "1"),
    ("VICTORY_LEVELS_ON_DEMAND", "1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "64"),
];

/// The settings file's value of `key` as the launcher must decide it
/// before the runtime starts.
#[cfg(windows)]
fn setting(settings_text: &str, key: &str) -> Option<String> {
    let st = crate::settings_io::state(settings_text);
    crate::settings_io::value(&st, key)
}

fn exe_for(paths: &Paths, mode: Mode) -> Result<PathBuf> {
    match mode {
        Mode::Diag(d) if d.needs_diag_build() => paths.diag_exe.clone().with_context(|| {
            format!(
                "{} needs the diagnostics build (Build page: Build diagnostics)",
                d.label()
            )
        }),
        _ => paths
            .exe
            .clone()
            .context("no victory.exe: build it (Build page) or pick it (System page)"),
    }
}

pub fn plan(
    paths: &Paths,
    settings_text: &str,
    mode: Mode,
    radv: Option<&Path>,
    specs: &crate::detect::Specs,
) -> Result<Plan> {
    let exe = exe_for(paths, mode)?;
    let game = paths.game.clone().context(
        "no dump folder: pick the folder holding game_scarlett_master.exe (System page)",
    )?;
    if !game.join(config::TITLE_EXE).is_file() {
        bail!("{} has no {}", game.display(), config::TITLE_EXE);
    }
    let diag_env: Vec<(String, String)> = match mode {
        Mode::Diag(d) => d
            .env()
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        _ => Vec::new(),
    };
    let marker = paths.data.join(victory_settings::RESTART_MARKER);
    platform_plan(
        paths,
        settings_text,
        mode,
        radv,
        specs,
        exe,
        game,
        diag_env,
        marker,
    )
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn platform_plan(
    paths: &Paths,
    settings_text: &str,
    mode: Mode,
    _radv: Option<&Path>,
    _specs: &crate::detect::Specs,
    exe: PathBuf,
    game: PathBuf,
    diag_env: Vec<(String, String)>,
    marker: PathBuf,
) -> Result<Plan> {
    let mut env: Vec<(String, String)> = Vec::new();
    let mut defaulted: Vec<String> = std::env::var(victory_settings::DEFAULTED)
        .unwrap_or_default()
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let mut default = |env: &mut Vec<(String, String)>, k: &str, v: &str| {
        if std::env::var_os(k).is_none() && !env.iter().any(|(e, _)| e == k) {
            env.push((k.to_owned(), v.to_owned()));
            defaulted.push(k.to_owned());
        }
    };
    env.push(("VICTORY_GAME_DIR".into(), game.display().to_string()));
    env.push(("VICTORY_DATA_DIR".into(), paths.data.display().to_string()));
    if let Some(c) = &paths.cache {
        env.push(("VICTORY_CACHE_DIR".into(), c.display().to_string()));
    }
    for (k, v) in diag_env {
        env.push((k, v));
    }
    if std::env::var_os("VICTORY_LOG").is_none()
        && std::env::var_os("RUST_LOG").is_none()
        && !env.iter().any(|(k, _)| k == "VICTORY_LOG")
    {
        env.push(("VICTORY_LOG".into(), "info".into()));
    }
    for (k, v) in WINDOWS_DEFAULTS {
        default(&mut env, k, v);
    }
    let logs = config::logs_dir();
    let (args, log): (Vec<OsString>, PathBuf) = if mode == Mode::Warm {
        (
            vec!["shaders".into(), game.join("shaders.rpf").into()],
            logs.join("warm.log"),
        )
    } else {
        // The console: performance is the Series S path (tested), quality the Series X one.
        let quality = std::env::var("VICTORY_UPSCALE_MODE")
            .ok()
            .or_else(|| setting(settings_text, "upscale_mode"))
            .as_deref()
            == Some("quality");
        let mut a: Vec<OsString> = vec![
            "run".into(),
            game.join(config::TITLE_EXE).into(),
            "--execute".into(),
            "--console".into(),
            if quality { "series-x" } else { "series-s" }.into(),
        ];
        let skip = setting(settings_text, "skip_intro").as_deref() != Some("off");
        if skip {
            a.push("--".into());
            a.push("-skipToIIS".into());
        }
        default(
            &mut env,
            "VICTORY_AUTO_ENGAGE",
            if skip { "1" } else { "0" },
        );
        (a, logs.join("victory.log"))
    };
    env.push((victory_settings::DEFAULTED.into(), defaulted.join(",")));
    Ok(Plan {
        program: exe.clone(),
        args,
        env,
        cwd: exe.parent().map(Path::to_path_buf),
        log,
        redirect: true,
        marker,
        exe,
    })
}

/// A launch command of the user's own (launcher.toml `launch_command`):
/// run through the shell, with the diagnostics switches. Its restart
/// marker is beside the settings file it reads.
pub fn command_plan(command: &str, settings_file: &Path, log: Option<&Path>, mode: Mode) -> Plan {
    let line = if mode == Mode::Warm {
        format!("{command} --warm")
    } else {
        command.to_owned()
    };
    let env = match mode {
        Mode::Diag(d) => d
            .env()
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        _ => Vec::new(),
    };
    let (program, flag) = if cfg!(windows) {
        ("cmd", "/C")
    } else {
        ("sh", "-c")
    };
    let marker = settings_file
        .parent()
        .unwrap_or(Path::new("."))
        .join(victory_settings::RESTART_MARKER);
    Plan {
        program: program.into(),
        args: vec![flag.into(), line.into()],
        env,
        cwd: None,
        log: log.map_or_else(|| config::logs_dir().join("command.log"), Path::to_path_buf),
        // Its own log: leave its output alone; else keep it.
        redirect: log.is_none(),
        marker,
        exe: PathBuf::new(),
    }
}

/// play.sh: the source tree's or one beside the launcher, else the built-in
/// copy written to the launcher's folder.
#[cfg(not(windows))]
pub fn play_sh(paths: &Paths) -> Result<PathBuf> {
    let mut tries = Vec::new();
    if let Some(t) = &paths.source {
        tries.push(t.join("tools/linux/play.sh"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        tries.push(dir.join("play.sh"));
        tries.push(dir.join("tools/linux/play.sh"));
    }
    if let Some(found) = tries.into_iter().find(|p| p.is_file()) {
        return Ok(found);
    }
    use std::os::unix::fs::PermissionsExt;
    let dir = config::share_dir().join("launcher");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("play.sh");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(PLAY_SH) {
        std::fs::write(&path, PLAY_SH)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(path)
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
fn platform_plan(
    paths: &Paths,
    _settings_text: &str,
    mode: Mode,
    radv: Option<&Path>,
    specs: &crate::detect::Specs,
    exe: PathBuf,
    game: PathBuf,
    diag_env: Vec<(String, String)>,
    _marker: PathBuf,
) -> Result<Plan> {
    if crate::detect::which("umu-run").is_none() {
        bail!(
            "umu-run is not installed: install umu-launcher (your distribution's package, or github.com/Open-Wine-Components/umu-launcher)"
        );
    }
    let script = play_sh(paths)?;
    // play.sh keeps everything under $XDG_DATA_HOME/victory: data/, logs/.
    let share = config::share_dir();
    let mut env = vec![("VICTORY_EXE".to_owned(), exe.display().to_string())];
    if let Some(icd) = radv {
        env.push(("VICTORY_RADV_ICD".into(), icd.display().to_string()));
    }
    // What the card is, as the launcher found it (the driver's own word
    // where vulkaninfo is there): play.sh keeps unified memory to APUs.
    if let Some(gpu) = specs.gpu() {
        let kind = match (gpu.vendor, gpu.kind) {
            (crate::detect::Vendor::Amd, crate::detect::GpuKind::Integrated) => "amd-integrated",
            (crate::detect::Vendor::Amd, crate::detect::GpuKind::Discrete) => "amd-discrete",
            _ => "other",
        };
        if std::env::var_os("VICTORY_GPU_KIND").is_none() {
            env.push(("VICTORY_GPU_KIND".into(), kind.into()));
        }
    }
    // With an APU's graphics beside a discrete Radeon, the game goes to
    // the discrete one (Mesa's device selection), unless you chose already.
    if std::env::var_os("MESA_VK_DEVICE_SELECT").is_none()
        && std::env::var_os("DRI_PRIME").is_none()
        && let Some(select) = crate::support::device_select(specs)
    {
        env.push(("MESA_VK_DEVICE_SELECT".into(), select));
    }
    env.extend(diag_env);
    let mut args: Vec<OsString> = vec![script.into()];
    let log = if mode == Mode::Warm {
        args.push("--warm".into());
        share.join("logs/warm.log")
    } else {
        share.join("logs/victory.log")
    };
    args.push(game.into());
    Ok(Plan {
        program: "bash".into(),
        args,
        env,
        cwd: None,
        log,
        redirect: false,
        marker: share.join("data").join(victory_settings::RESTART_MARKER),
        exe,
    })
}

/// What a run tells whoever watches it.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Started { pid: u32 },
    Exited { code: Option<i32>, seconds: u64 },
    Restarting { count: usize },
    Failed(String),
}

/// The running child, to stop it.
#[derive(Clone, Default)]
pub struct Handle(Arc<Mutex<Option<u32>>>, Arc<std::sync::atomic::AtomicBool>);

impl Handle {
    pub fn running(&self) -> bool {
        self.0.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    /// Stop was asked for since the last [`Handle::clear_stopped`]: the run
    /// ended by the user's hand, not by a crash.
    pub fn stopped(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn clear_stopped(&self) {
        self.1.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn stop(&self) {
        let Some(pid) = self.0.lock().ok().and_then(|g| *g) else {
            return;
        };
        self.1.store(true, std::sync::atomic::Ordering::Relaxed);
        #[cfg(windows)]
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status();
        // SIGTERM: play.sh's trap then stops the game's systemd scope.
        #[cfg(not(windows))]
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
}

/// Runs the plan to its end, again while it asks for a restart (at most 5
/// restarts in 2 minutes, as the other launchers).
pub fn run(plan: &Plan, handle: &Handle, mut on_event: impl FnMut(Event)) -> Result<Option<i32>> {
    let _ = std::fs::remove_file(&plan.marker);
    if let Some(dir) = plan.log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut restarts: Vec<Instant> = Vec::new();
    loop {
        let mut cmd = std::process::Command::new(&plan.program);
        cmd.args(&plan.args).stdin(std::process::Stdio::null());
        for (k, v) in &plan.env {
            cmd.env(k, v);
        }
        if let Some(d) = &plan.cwd {
            cmd.current_dir(d);
        }
        if plan.redirect {
            let f = std::fs::File::create(&plan.log)
                .with_context(|| format!("creating {}", plan.log.display()))?;
            cmd.stdout(f.try_clone()?).stderr(f);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let started = Instant::now();
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                on_event(Event::Failed(format!("{}: {e}", plan.program.display())));
                return Err(e.into());
            }
        };
        *handle.0.lock().unwrap() = Some(child.id());
        on_event(Event::Started { pid: child.id() });
        let status = child.wait();
        *handle.0.lock().unwrap() = None;
        let code = status.ok().and_then(|s| s.code());
        on_event(Event::Exited {
            code,
            seconds: started.elapsed().as_secs(),
        });
        let asked =
            plan.marker.is_file() || code == Some(victory_settings::RESTART_EXIT_CODE as i32);
        if !asked {
            return Ok(code);
        }
        let _ = std::fs::remove_file(&plan.marker);
        let now = Instant::now();
        restarts.retain(|t| now.duration_since(*t) < Duration::from_secs(120));
        if restarts.len() >= 5 {
            on_event(Event::Failed(
                "auto restart: 5 restarts in 2 minutes, stopping".into(),
            ));
            return Ok(code);
        }
        restarts.push(now);
        on_event(Event::Restarting {
            count: restarts.len(),
        });
    }
}

/// AMD's FidelityFX libraries where the runtime (or play.sh) looks.
pub fn fsr_libs(exe: Option<&Path>) -> bool {
    let dll = "amd_fidelityfx_loader_dx12.dll";
    if let Some(d) = std::env::var_os("VICTORY_FSR_DIR").filter(|d| !d.is_empty())
        && Path::new(&d).join(dll).is_file()
    {
        return true;
    }
    if cfg!(windows) {
        exe.and_then(Path::parent)
            .is_some_and(|d| d.join("fsr").join(dll).is_file())
    } else {
        config::share_dir().join("fsr").join(dll).is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diag_switches_are_the_runtimes() {
        // The names docs/switches.md (and the pacing module) give.
        let known = [
            "VICTORY_D3D12_DRED",
            "VICTORY_LOG",
            "VICTORY_PROFILE",
            "VICTORY_PACING_LOG",
        ];
        for d in Diag::ALL {
            assert!(d.env().iter().all(|(k, _)| known.contains(k)), "{d:?}");
            assert!(!d.description().contains('\n'));
        }
        assert!(Diag::CrashReport.needs_diag_build() && !Diag::PacingLog.needs_diag_build());
    }

    #[test]
    fn launch_command_override() {
        let p = command_plan(
            "my-launcher --x",
            Path::new("/data/settings.cfg"),
            None,
            Mode::Warm,
        );
        assert_eq!(
            p.args.last().unwrap().to_string_lossy(),
            "my-launcher --x --warm"
        );
        assert_eq!(p.marker, Path::new("/data/restart.request"));
        assert!(p.redirect);
        let p = command_plan(
            "x",
            Path::new("/d/settings.cfg"),
            Some(Path::new("/d/x.log")),
            Mode::Diag(Diag::PacingLog),
        );
        assert!(!p.redirect && p.env.iter().any(|(k, _)| k == "VICTORY_PACING_LOG"));
    }

    #[test]
    fn restart_marker_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("restart.request");
        let count = dir.path().join("count");
        // A "runtime" that asks for a restart the first time only.
        #[cfg(not(windows))]
        let (program, args) = (
            PathBuf::from("sh"),
            vec![
                OsString::from("-c"),
                OsString::from(format!(
                    "if [ -f '{c}' ]; then exit 3; else touch '{c}' '{m}'; exit 0; fi",
                    c = count.display(),
                    m = marker.display()
                )),
            ],
        );
        #[cfg(windows)]
        let (program, args) = (
            PathBuf::from("cmd"),
            vec![
                OsString::from("/c"),
                OsString::from(format!(
                    "if exist \"{c}\" (exit 3) else (type nul > \"{c}\" & type nul > \"{m}\" & exit 0)",
                    c = count.display(),
                    m = marker.display()
                )),
            ],
        );
        let plan = Plan {
            program,
            args,
            env: vec![],
            cwd: None,
            log: dir.path().join("log.txt"),
            redirect: true,
            marker: marker.clone(),
            exe: PathBuf::new(),
        };
        let mut events = Vec::new();
        let code = run(&plan, &Handle::default(), |e| events.push(e)).unwrap();
        assert_eq!(code, Some(3));
        assert!(events.contains(&Event::Restarting { count: 1 }));
        assert!(!marker.exists());
    }
}
