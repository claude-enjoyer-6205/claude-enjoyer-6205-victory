//! Victory Launcher by Claude Enjoyer.
//!
//! Detects the machine, recommends settings (a preset and a few overrides,
//! each with its reason), writes them into settings.cfg through
//! `victory_settings`, builds victory.exe if asked, and starts the runtime:
//! natively on Windows, through Proton (tools/linux/play.sh) on Linux and
//! SteamOS. A window by default (with a Steam Deck mode); `--auto` does it
//! all without one. See docs/launcher.md.

// No console window behind the launcher's own on Windows (release builds).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod build;
mod config;
mod detect;
mod gamepad;
mod gui;
mod launch;
mod logs;
mod profiles;
mod recommend;
mod settings_io;
mod theme;

use anyhow::{Context as _, Result};
use clap::Parser;
use std::path::PathBuf;

pub const TITLE: &str = "Victory Launcher by Claude Enjoyer";

#[derive(Parser, Debug, Clone, Default)]
#[command(name = "victory-launcher", version, about = TITLE)]
pub struct Cli {
    /// No window: detect, write the recommended settings and launch.
    #[arg(long)]
    pub auto: bool,
    /// With --auto: print what would be written and run; change nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// With --auto: write the settings but do not start the game.
    #[arg(long)]
    pub no_launch: bool,
    /// With --auto: keep settings.cfg as it is (only launch).
    #[arg(long)]
    pub keep_settings: bool,
    /// With --auto: translate the shaders ahead (the exe's `shaders`) instead of playing.
    #[arg(long)]
    pub warm: bool,
    /// With --auto: write this named profile (steam-deck) instead of the
    /// recommendation.
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
    /// With --auto: a diagnostics run: crash, profile, pacing or verbose.
    #[arg(long, value_name = "MODE")]
    pub diag: Option<String>,
    /// Check the build toolchain and print what Install toolchain would do
    /// (nothing is installed).
    #[arg(long)]
    pub toolchain: bool,
    /// Download and install what the build toolchain is missing (the Build
    /// page's Install toolchain, without a window).
    #[arg(long)]
    pub install_toolchain: bool,
    /// With --install-toolchain: run every step even if nothing is missing.
    #[arg(long, hide = true)]
    pub force: bool,
    /// Print the Logs page's "Copy for sharing" report of the last run
    /// (personal paths taken out).
    #[arg(long)]
    pub report: bool,
    /// Steam Deck mode on (big, controller-driven window).
    #[arg(long, conflicts_with = "no_deck")]
    pub deck: bool,
    /// Steam Deck mode off, even on a Deck.
    #[arg(long)]
    pub no_deck: bool,
    /// Fullscreen window (the default in Deck mode on a Deck).
    #[arg(long)]
    pub fullscreen: bool,
    /// Open on this page: play, settings, system, build, logs, about.
    #[arg(long, value_name = "PAGE")]
    pub page: Option<String>,
    /// Pretend to be another machine (deck, strix-halo, x3d-9070, laptop):
    /// to see the rules' choices. Detection is skipped.
    #[arg(long, value_name = "MACHINE", hide = true)]
    pub sample: Option<String>,
    /// The data folder (settings.cfg, launcher.toml). Default: the runtime's.
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// The dump folder (remembered).
    #[arg(long, value_name = "DIR")]
    pub game: Option<PathBuf>,
    /// victory.exe (remembered).
    #[arg(long, value_name = "FILE")]
    pub exe: Option<PathBuf>,
}

/// What every mode starts from.
pub struct Context {
    pub cfg: config::Config,
    pub paths: config::Paths,
    pub specs: detect::Specs,
}

impl Context {
    pub fn settings_path(&self) -> PathBuf {
        self.cfg
            .settings_file
            .clone()
            .unwrap_or_else(|| self.paths.data.join(victory_settings::FILE_NAME))
    }

    /// What Play (or Warm, or a diagnostics run) starts: the launch command
    /// if launcher.toml has one, else victory.exe / play.sh.
    pub fn plan(&self, settings_text: &str, mode: launch::Mode) -> Result<launch::Plan> {
        match self.cfg.command() {
            Some(cmd) => Ok(launch::command_plan(
                cmd,
                &self.settings_path(),
                self.cfg.launch_log.as_deref(),
                mode,
            )),
            None => launch::plan(
                &self.paths,
                settings_text,
                mode,
                self.specs.patched_radv.as_deref(),
            ),
        }
    }

    pub fn load(cli: &Cli) -> Context {
        let data = cli.data_dir.clone().unwrap_or_else(config::data_dir);
        let mut cfg = config::Config::load(&data);
        let mut remember = false;
        if let Some(g) = &cli.game {
            cfg.game_dir = Some(g.clone());
            remember = true;
        }
        if let Some(e) = &cli.exe {
            cfg.exe = Some(e.clone());
            remember = true;
        }
        if remember && !cli.dry_run {
            let _ = cfg.save(&data);
        }
        let paths = config::Paths::resolve(&data, &cfg);
        let specs = match cli.sample.as_deref().and_then(recommend::fake::by_name) {
            Some(sample) => sample,
            None => {
                let mut specs = detect::detect(cfg.radv_icd.as_deref());
                specs.fsr_libs = launch::fsr_libs(paths.exe.as_deref());
                specs
            }
        };
        Context { cfg, paths, specs }
    }
}

fn diag_mode(name: &str) -> Result<launch::Diag> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "crash" | "crash-report" => launch::Diag::CrashReport,
        "profile" | "performance" => launch::Diag::Profile,
        "pacing" | "frame-pacing" => launch::Diag::PacingLog,
        "verbose" | "debug" => launch::Diag::Verbose,
        other => anyhow::bail!("--diag {other}: one of crash, profile, pacing, verbose"),
    })
}

fn show_path(label: &str, p: &Option<PathBuf>) {
    match p {
        Some(p) => println!("  {label:<12} {}", p.display()),
        None => println!("  {label:<12} (not found)"),
    }
}

fn auto(cli: &Cli) -> Result<()> {
    let ctx = Context::load(cli);
    println!("{TITLE} {}\n", env!("CARGO_PKG_VERSION"));
    println!("Detected:");
    for (k, v) in ctx.specs.lines() {
        println!("  {k:<12} {v}");
    }
    let mut rec = recommend::recommend(&ctx.specs);
    if let Some(name) = &cli.profile {
        let p = profiles::by_id(name)
            .with_context(|| format!("--profile {name}: one of steam-deck"))?;
        rec.profile = Some(p);
        rec.preset_why = format!("{} profile (asked for): {}", p.name, p.about);
        rec.overrides.clear();
        rec.expected_ms = p.measured_ms;
    }
    println!(
        "\nRecommended ({} tier, ~{:.0} ms a frame expected, ~{:.0} fps):",
        rec.tier.name(),
        rec.expected_ms,
        1000.0 / rec.expected_ms
    );
    for (what, why) in rec.why_lines() {
        println!("  {what:<30} {why}");
    }
    let settings_path = ctx.settings_path();
    let text = settings_io::read(&settings_path);
    let mut state = settings_io::state(&text);
    if !cli.keep_settings {
        let skipped = if rec.profile.is_some() {
            settings_io::apply_exact(&mut state, &rec.pairs())
        } else {
            settings_io::apply(&mut state, &rec.pairs())
        };
        for s in skipped {
            println!("  (skipped: {s})");
        }
    }
    let new_text = state.text();
    println!(
        "\nSettings changed from the defaults (as written to {}):",
        settings_path.display()
    );
    for (k, v) in settings_io::changed(&state) {
        println!("  {k} = {v}");
    }
    println!("\nPaths:");
    println!("  {:<12} {}", "data", ctx.paths.data.display());
    show_path("dump", &ctx.paths.game);
    show_path("victory.exe", &ctx.paths.exe);
    show_path("diag exe", &ctx.paths.diag_exe);
    show_path("source", &ctx.paths.source);

    let mode = if cli.warm {
        launch::Mode::Warm
    } else if let Some(d) = &cli.diag {
        launch::Mode::Diag(diag_mode(d)?)
    } else {
        launch::Mode::Play
    };
    let plan = ctx.plan(&new_text, mode);
    match &plan {
        Ok(p) => {
            println!("\nLaunch ({mode:?}):\n  {}", p.command_line());
            println!("  log: {}", p.log.display());
        }
        Err(e) => println!("\nLaunch: not possible yet: {e}"),
    }
    if cli.dry_run {
        println!("\n(dry run: nothing written, nothing started)");
        return Ok(());
    }
    if !cli.keep_settings && new_text != text {
        settings_io::write(&settings_path, &new_text)?;
        println!("\nWrote {}", settings_path.display());
    }
    if cli.no_launch {
        return Ok(());
    }
    let plan = plan?;
    let handle = launch::Handle::default();
    let code = launch::run(&plan, &handle, |e| match e {
        launch::Event::Started { pid } => {
            println!("==> started (pid {pid}); log: {}", plan.log.display())
        }
        launch::Event::Exited { code, seconds } => {
            println!("==> exited after {seconds} s, code {code:?}")
        }
        launch::Event::Restarting { count } => {
            println!("==> auto restart {count} to apply changed settings")
        }
        launch::Event::Failed(m) => eprintln!("!! {m}"),
    })?;
    if mode == launch::Mode::Warm && code == Some(0) {
        let mut cfg = ctx.cfg.clone();
        cfg.warmed_exe = config::exe_stamp(&plan.exe);
        cfg.warmed_translator = ctx
            .paths
            .source
            .as_deref()
            .and_then(config::translator_version);
        cfg.save(&ctx.paths.data)?;
    }
    println!("log: {}", plan.log.display());
    std::process::exit(code.unwrap_or(1));
}

fn toolchain(cli: &Cli) -> Result<()> {
    let data = cli.data_dir.clone().unwrap_or_else(config::data_dir);
    let cfg = config::Config::load(&data);
    let paths = config::Paths::resolve(&data, &cfg);
    let t = build::check(cfg.build_box.as_deref());
    println!("cargo:      {}", t.cargo.as_deref().unwrap_or("missing"));
    println!(
        "{:<11} {}",
        if cfg!(windows) {
            "MSVC:"
        } else {
            "cargo-xwin:"
        },
        t.cross.as_deref().unwrap_or("missing")
    );
    println!("runner:     {:?}", t.runner);
    if !t.boxes.is_empty() {
        println!("containers: {}", t.boxes.join(", "));
    }
    for (what, fix) in &t.missing {
        println!("missing {what}: {fix}");
    }
    println!("ready:      {}", t.ready());
    match &paths.source {
        Some(tree) if t.installable() => {
            println!("\nInstall toolchain would run:");
            for (n, (label, cmd)) in build::install_steps(tree, &t).iter().enumerate() {
                println!(
                    "  {}. {label}\n     {} ...",
                    n + 1,
                    cmd.get_program().to_string_lossy()
                );
            }
        }
        Some(_) => println!("\nNothing to install."),
        None => println!("\nNo source tree found."),
    }
    Ok(())
}

fn install_toolchain(cli: &Cli) -> Result<()> {
    let data = cli.data_dir.clone().unwrap_or_else(config::data_dir);
    let cfg = config::Config::load(&data);
    let paths = config::Paths::resolve(&data, &cfg);
    let tree = paths.source.context(
        "no source tree found: run it from the tree, or set source_dir in launcher.toml",
    )?;
    let t = build::check(cfg.build_box.as_deref());
    if !t.installable() && !cli.force {
        println!("Nothing missing.");
        return Ok(());
    }
    for (label, cmd) in build::install_steps(&tree, &t) {
        println!("==> {label}");
        let ok = build::run(cmd, |e| match e {
            build::BuildEvent::Line(l, _) => println!("{l}"),
            build::BuildEvent::Progress(n, m) => println!("({n}/{m})"),
            build::BuildEvent::Done { .. } => {}
        });
        if !ok {
            anyhow::bail!("step failed: {label}");
        }
    }
    let t = build::check(cfg.build_box.as_deref());
    println!("ready: {}", t.ready());
    Ok(())
}

fn main() -> Result<()> {
    #[cfg(windows)]
    if std::env::args().len() > 1 {
        // A window program has no console: print into the one it was started from.
        // SAFETY: no arguments to get wrong.
        unsafe {
            windows_sys::Win32::System::Console::AttachConsole(
                windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
    }
    let cli = Cli::parse();
    if cli.install_toolchain {
        return install_toolchain(&cli);
    }
    if cli.report {
        let ctx = Context::load(&cli);
        let log_path = match ctx.cfg.command() {
            Some(_) => ctx
                .cfg
                .launch_log
                .clone()
                .unwrap_or_else(|| config::logs_dir().join("command.log")),
            None => config::logs_dir().join("victory.log"),
        };
        let log = logs::tail(&log_path, 4 << 20)
            .with_context(|| format!("no log at {}", log_path.display()))?;
        let state = settings_io::state(&settings_io::read(&ctx.settings_path()));
        let changed = settings_io::changed(&state);
        let profile = ctx
            .paths
            .exe
            .as_ref()
            .and_then(|e| e.parent()?.file_name())
            .map_or("unknown".into(), |n| n.to_string_lossy().into_owned());
        let name = log_path
            .file_name()
            .map_or("log".into(), |n| n.to_string_lossy().into_owned());
        print!(
            "{}",
            logs::report(
                &logs::ReportInput {
                    hardware: &ctx.specs.lines(),
                    changed: &changed,
                    profile: &profile,
                    log_name: &name,
                    log: &log
                },
                &logs::Personal::here()
            )
        );
        return Ok(());
    }
    if cli.toolchain {
        return toolchain(&cli);
    }
    if cli.auto {
        return auto(&cli);
    }
    gui::run(cli)
}
