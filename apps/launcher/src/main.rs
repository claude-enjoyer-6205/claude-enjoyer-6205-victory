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
mod dumpcheck;
mod gamepad;
mod gui;
mod launch;
mod logs;
mod profiles;
mod recommend;
mod recovery;
mod safety;
mod settings_io;
mod support;
mod theme;
mod update;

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
    /// With --auto: start even below the minimum, or with a dump check
    /// that failed. With --install-toolchain: run every step even if
    /// nothing is missing.
    #[arg(long)]
    pub force: bool,
    /// With --auto: Safe mode, as offered after a crash: every setting at
    /// its default, then a light preset, no frame generation, no unified
    /// memory (settings.cfg is kept as settings.cfg.before-safe-mode).
    #[arg(long)]
    pub safe_mode: bool,
    /// Check the dump (its entry files; from the first good run on, every
    /// file against the names and sizes noted then), and exit.
    #[arg(long)]
    pub check_dump: bool,
    /// With --check-dump: read every byte too (SHA-256 kept in the data
    /// folder; a later full check names files that changed).
    #[arg(long)]
    pub full: bool,
    /// Write the names and sizes of the files in DIR (your own dump, as the
    /// dump check notes them) to standard output, and exit.
    #[arg(long, value_name = "DIR", hide = true)]
    pub make_manifest: Option<PathBuf>,
    /// Print the safety rules and the hard minimum (Markdown), and exit.
    #[arg(long)]
    pub safety_rules: bool,
    /// Window: save a PNG of it once drawn, then close (for the docs).
    #[arg(long, value_name = "FILE", hide = true)]
    pub screenshot: Option<PathBuf>,
    /// With --screenshot: scroll the page down this many points first.
    #[arg(long, value_name = "POINTS", hide = true)]
    pub screenshot_scroll: Option<f32>,
    /// Window: open as if Play had been pressed where it asks first (below
    /// the minimum, a failed dump check); nothing is started.
    #[arg(long, hide = true)]
    pub preview_confirm: bool,
    /// Print the Logs page's "Copy for sharing" report of the last run
    /// (personal paths taken out).
    #[arg(long)]
    pub report: bool,
    /// Check GitHub for a newer launcher and print what was found.
    #[arg(long)]
    pub check_update: bool,
    /// Download, verify and install the newest launcher in place of this one
    /// (no window, no restart).
    #[arg(long)]
    pub update: bool,
    /// With --check-update / --update: include prereleases (the beta channel).
    #[arg(long)]
    pub beta: bool,
    /// Put the launcher from before the last update back (`<name>.old`).
    #[arg(long)]
    pub rollback_update: bool,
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
    /// Pretend to be another machine (deck, strix-halo, x3d-9070, r9700, rx580, rx6600-16gb, rx6500-12gb, laptop):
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
    /// The next start is in Safe mode (its switches go into the plan).
    pub safe_mode: bool,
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
        let mut plan = self.plan_only(settings_text, mode)?;
        // The safety rules' switches (and Safe mode's), unless the
        // environment has them already.
        let mut extra: Vec<(&str, &str)> = safety::env(&self.specs, &self.cfg.safety_off)
            .into_iter()
            .map(|(k, v, _)| (k, v))
            .collect();
        if self.safe_mode {
            extra.extend(recovery::SAFE_ENV.iter().copied());
        }
        for (k, v) in extra {
            if std::env::var_os(k).is_none() && !plan.env.iter().any(|(e, _)| e == k) {
                plan.env.push((k.to_owned(), v.to_owned()));
            }
        }
        Ok(plan)
    }

    fn plan_only(&self, settings_text: &str, mode: launch::Mode) -> Result<launch::Plan> {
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
                &self.specs,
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
                specs.disks = disks(&paths);
                specs
            }
        };
        Context {
            cfg,
            paths,
            specs,
            safe_mode: false,
        }
    }

    /// The dump folder's quick check, if there is one: against what was
    /// noted of it at a good run here (names, sizes, holes), else the entry
    /// files alone.
    pub fn dump_check(&self) -> Option<dumpcheck::Report> {
        let game = self.paths.game.as_ref()?;
        Some(dumpcheck::quick_known(&self.paths.data, game))
    }

    /// Writes Safe mode's settings (keeping the file as it was beside it).
    pub fn write_safe_mode(&self) -> Result<String> {
        let path = self.settings_path();
        if path.is_file() {
            let mut backup = path.clone().into_os_string();
            backup.push(recovery::BACKUP_SUFFIX);
            std::fs::copy(&path, &backup)?;
        }
        let mut state = settings_io::state(&settings_io::read(&path));
        settings_io::apply_exact(&mut state, &recovery::safe_pairs());
        let text = state.text();
        settings_io::write(&path, &text)?;
        Ok(text)
    }
}

/// Where the game needs room: the dump, the shader cache, the data folder.
fn disks(paths: &config::Paths) -> Vec<detect::Disk> {
    let mut out = Vec::new();
    let mut add = |what: &'static str, p: Option<PathBuf>| {
        if let Some(path) = p {
            out.push(detect::Disk {
                what,
                free_mb: detect::free_mb(&path),
                path,
            });
        }
    };
    add("dump", paths.game.clone());
    add(
        "cache",
        Some(
            paths
                .cache
                .clone()
                .unwrap_or_else(|| config::share_dir().join("cache")),
        ),
    );
    add("data", Some(paths.data.clone()));
    out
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
    let safety = safety::apply(&mut rec, &ctx.specs, &ctx.cfg.safety_off);
    let below = safety::below_minimum(&ctx.specs);
    if !below.is_empty() {
        println!("\n!! BELOW THE MINIMUM:");
        for (_, why) in &below {
            println!("   - {why}");
        }
    }
    if let Some(last) = &ctx.cfg.last_run
        && last.offer_safe_mode()
    {
        println!("\n!! {}.", last.headline());
        if let Some(line) = &last.key_line {
            println!("   {line}");
        }
        if !cli.safe_mode {
            println!("   --safe-mode starts with lighter settings (no frame generation, no unified memory).");
        }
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
    if !safety.hits.is_empty() {
        println!("\nSafety rules (launcher.toml safety_off = [...] turns one off):");
        for h in &safety.hits {
            let state = if h.off {
                " (turned off)"
            } else if h.warning && h.changes.is_empty() {
                " (warning)"
            } else {
                ""
            };
            println!("  {}{state}: {}", h.id, h.reason);
            for c in &h.changes {
                println!("      {c}");
            }
        }
    }
    let settings_path = ctx.settings_path();
    let text = settings_io::read(&settings_path);
    let mut state = settings_io::state(&text);
    if cli.safe_mode {
        println!("\nSafe mode: every setting at its default, preset {}, no frame generation, no unified memory.", recovery::SAFE_PRESET);
        settings_io::apply_exact(&mut state, &recovery::safe_pairs());
    } else if !cli.keep_settings {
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
    for note in safety::check_settings(&state, &ctx.specs) {
        println!("!! {note}");
    }
    // What will happen with title memory, from the setting as it now is.
    let um_setting = settings_io::value(&state, "unified_memory").unwrap_or_else(|| "auto".into());
    let (um_way, um_why) = support::unified(&ctx.specs, &um_setting);
    println!("\nUnified memory (unified_memory = {um_setting}): {}", um_way.name());
    println!("  {um_why}");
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
    let mut ctx = ctx;
    ctx.safe_mode = cli.safe_mode;
    let plan = ctx.plan(&new_text, mode);
    match &plan {
        Ok(p) => {
            println!("\nLaunch ({mode:?}):\n  {}", p.command_line());
            println!("  log: {}", p.log.display());
        }
        Err(e) => println!("\nLaunch: not possible yet: {e}"),
    }
    let dump = ctx.dump_check();
    if let Some(r) = &dump {
        println!("\nDump check: {}", r.summary());
        for p in &r.problems {
            println!("  - {}", p.line());
        }
    }
    if cli.dry_run {
        println!("\n(dry run: nothing written, nothing started)");
        return Ok(());
    }
    if cli.safe_mode && new_text != text {
        ctx.write_safe_mode()?;
        println!("\nWrote Safe mode settings to {} (the old file is beside it, {})", settings_path.display(), recovery::BACKUP_SUFFIX);
    } else if !cli.keep_settings && new_text != text {
        settings_io::write(&settings_path, &new_text)?;
        println!("\nWrote {}", settings_path.display());
    }
    if cli.no_launch {
        return Ok(());
    }
    if !below.is_empty() && !cli.force {
        eprintln!("\nBELOW THE MINIMUM: not started (it would most likely crash).");
        for (_, why) in &below {
            eprintln!("  - {why}");
        }
        eprintln!("--force starts it anyway.");
        std::process::exit(2);
    }
    if mode != launch::Mode::Warm
        && let Some(r) = &dump
        && !r.ok()
        && !cli.force
    {
        eprintln!("\nThe dump check failed: not started (the game would crash on the damaged files).");
        eprintln!("Copy the files named above again, or --force to start anyway.");
        std::process::exit(3);
    }
    let plan = plan?;
    let handle = launch::Handle::default();
    let mut seconds = 0;
    let code = launch::run(&plan, &handle, |e| match e {
        launch::Event::Started { pid } => {
            println!("==> started (pid {pid}); log: {}", plan.log.display())
        }
        launch::Event::Exited { code, seconds: s } => {
            seconds = s;
            println!("==> exited after {s} s, code {code:?}")
        }
        launch::Event::Restarting { count } => {
            println!("==> auto restart {count} to apply changed settings")
        }
        launch::Event::Failed(m) => eprintln!("!! {m}"),
    })?;
    if mode == launch::Mode::Play {
        let log = logs::tail(&plan.log, 4 << 20).unwrap_or_default();
        let last = recovery::judge(&log, code, seconds, false, cli.safe_mode);
        println!("==> {}", last.headline());
        if let Some(l) = &last.key_line {
            println!("    {l}");
        }
        // A run that went well: the dump's names and sizes are noted here,
        // on this computer, for later checks.
        if last.outcome == recovery::Outcome::Ok
            && last.reached_world
            && let Some(game) = &ctx.paths.game
            && dumpcheck::learn(&ctx.paths.data, game).unwrap_or(false)
        {
            println!("==> the dump's files noted for later checks ({})", dumpcheck::LOCAL_FILE);
        }
        let mut cfg = config::Config::load(&ctx.paths.data);
        cfg.last_run = Some(last);
        let _ = cfg.save(&ctx.paths.data);
    }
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

/// `--check-dump [--full]`.
fn check_dump(cli: &Cli) -> Result<()> {
    let ctx = Context::load(cli);
    let game = ctx
        .paths
        .game
        .clone()
        .context("no dump folder: give it with --game <DIR>")?;
    let noted = dumpcheck::known(&ctx.paths.data, &game).noted;
    let entries = if cli.full {
        dumpcheck::for_full(&ctx.paths.data, &game)
    } else {
        dumpcheck::known(&ctx.paths.data, &game).entries
    };
    println!("Dump: {}", game.display());
    println!(
        "{}",
        if noted {
            "Checked against the dump as it was when the game last ran well here."
        } else {
            "Nothing is noted of this dump yet (that happens at the first run that goes well)."
        }
    );
    let report = if cli.full {
        let progress = std::sync::Arc::new(dumpcheck::Progress::default());
        let sums_path = ctx.paths.data.join(dumpcheck::SUMS_FILE);
        let previous = std::fs::read_to_string(&sums_path).ok();
        let p = progress.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let g = game.clone();
        std::thread::spawn(move || {
            let r = dumpcheck::full(&g, &entries, previous.as_deref(), &p, 4);
            let _ = tx.send(r);
        });
        let (report, sums) = loop {
            if let Ok(r) = rx.recv_timeout(std::time::Duration::from_secs(5)) {
                break r;
            }
            let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
            println!(
                "  {:>5.1}%  {:.1} of {:.1} GB  {}",
                progress.fraction() * 100.0,
                gb(progress.done.load(std::sync::atomic::Ordering::Relaxed)),
                gb(progress.total.load(std::sync::atomic::Ordering::Relaxed)),
                progress.current.lock().unwrap()
            );
        };
        if let Some(sums) = sums {
            std::fs::create_dir_all(&ctx.paths.data)?;
            std::fs::write(&sums_path, sums)?;
            println!("Checksums kept in {}", sums_path.display());
        }
        report
    } else {
        dumpcheck::quick(&game, &entries)
    };
    println!("{}", report.summary());
    for p in &report.problems {
        println!("  - {}", p.line());
    }
    std::process::exit(if report.ok() { 0 } else { 3 });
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

/// `--check-update`, `--update`, `--rollback-update`.
fn update_cli(cli: &Cli) -> Result<()> {
    let data = cli.data_dir.clone().unwrap_or_else(config::data_dir);
    let cfg = config::Config::load(&data);
    let channel = if cli.beta {
        update::Channel::Beta
    } else {
        update::Channel::from_config(cfg.update_channel.as_deref())
    };
    let (exe, kind) = update::install_here();
    if cli.rollback_update {
        let exe = exe.context("the launcher's own path is unknown")?;
        update::rollback(&exe)?;
        println!("Put back the previous launcher at {}", exe.display());
        return Ok(());
    }
    println!("{TITLE} {}", env!("CARGO_PKG_VERSION"));
    let rel = match update::check(channel, None)? {
        update::Found::UpToDate(latest) => {
            println!(
                "Up to date (newest release: {}).",
                latest.as_deref().unwrap_or("none")
            );
            return Ok(());
        }
        update::Found::Newer(r) => r,
    };
    println!("VIctory {} is available: {}\n", rel.tag_name, rel.page());
    println!("{}\n", rel.notes());
    if !cli.update {
        return Ok(());
    }
    let exe = match (exe, kind) {
        (Some(exe), update::Install::Replaceable) => exe,
        (_, update::Install::Manual(why)) => {
            anyhow::bail!(
                "not updating in place: {why}. Download it from {}",
                rel.page()
            )
        }
        (None, _) => anyhow::bail!("the launcher's own path is unknown"),
    };
    let mut shown = 0;
    let dl = update::install(&rel, &exe, |n, total| {
        let pct = total.map_or(0, |t| n * 100 / t.max(1));
        if pct >= shown + 10 || Some(n) == total {
            shown = pct;
            println!("  downloaded {} KiB ({pct}%)", n / 1024);
        }
    })?;
    println!("Verified {} (SHA-256 {}).", dl.name, dl.sha256);
    println!(
        "Installed {} in place of {}; the previous one is {}.",
        rel.tag_name,
        exe.display(),
        update::old_path(&exe).display()
    );
    let mut cfg = cfg;
    cfg.updated_from = Some(env!("CARGO_PKG_VERSION").to_owned());
    let _ = cfg.save(&data);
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
    if let Some(dir) = &cli.make_manifest {
        print!("{}", dumpcheck::make(dir)?);
        return Ok(());
    }
    if cli.check_dump {
        return check_dump(&cli);
    }
    if cli.safety_rules {
        print!("{}", safety::markdown());
        return Ok(());
    }
    if cli.check_update || cli.update || cli.rollback_update {
        return update_cli(&cli);
    }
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
