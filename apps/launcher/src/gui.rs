//! The window: a sidebar of pages (Play, Settings, System, Build, Logs,
//! About), the Play page's hero with its big button, cards for what was
//! detected and why each setting was chosen. Steam Deck mode is the same
//! window, larger, driven by the controller.

use crate::build::{self, BuildEvent, LineKind, Profile};
use crate::config::{self, Config};
use crate::launch::{self, Diag, Mode};
use crate::logs::{self, Filter};
use crate::recommend::{self, Recommendation};
use crate::theme::{self, ACCENT, ACCENT_HOVER, BAD, BORDER, GOOD, MUTED, PANEL_HI, TEXT, WARN};
use crate::update::{self, Found, Install, Tree};
use crate::{Cli, TITLE, dumpcheck, gamepad, recovery, safety, settings_io};
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use victory_settings::{Kind, SETTINGS, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Play,
    Settings,
    System,
    Build,
    Logs,
    About,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::Play,
        Page::Settings,
        Page::System,
        Page::Build,
        Page::Logs,
        Page::About,
    ];
    fn label(self) -> &'static str {
        match self {
            Page::Play => "Play",
            Page::Settings => "Settings",
            Page::System => "System",
            Page::Build => "Build",
            Page::Logs => "Logs",
            Page::About => "About",
        }
    }
    fn from_name(name: &str) -> Option<Page> {
        Page::ALL
            .into_iter()
            .find(|p| p.label().eq_ignore_ascii_case(name))
    }
}

/// A run of the runtime, as its thread reports it.
#[derive(Default)]
struct RunStatus {
    running: bool,
    lines: Vec<String>,
    log: Option<PathBuf>,
    last_code: Option<Option<i32>>,
    warm_ok: bool,
    mode: Option<Mode>,
    exe: Option<PathBuf>,
    /// What the run came to (not for warm runs), for launcher.toml.
    judged: Option<recovery::LastRun>,
}

/// The dump check, as its thread reports it.
#[derive(Default)]
struct DumpStatus {
    report: Option<dumpcheck::Report>,
    /// A full check running.
    progress: Option<Arc<dumpcheck::Progress>>,
}

#[derive(Default)]
struct BuildStatus {
    checking: bool,
    /// The running job is the toolchain installer, not a build.
    installing: bool,
    toolchain: Option<build::Toolchain>,
    running: bool,
    lines: Vec<(String, LineKind)>,
    progress: Option<(u32, u32)>,
    result: Option<(Profile, bool)>,
}

/// The updater, as its threads report it.
#[derive(Default)]
struct UpdateStatus {
    checking: bool,
    /// The last check was the button's (so "up to date" is said).
    manual: bool,
    /// A newer release, until it is installed, put off or skipped.
    found: Option<update::Release>,
    /// Later: hidden until the next start.
    later: bool,
    /// The last check's result in words, and when (Unix seconds).
    result: Option<(String, Color32)>,
    /// A check reached GitHub (so the daily timer restarts).
    reached: Option<u64>,
    installing: bool,
    progress: Option<(u64, Option<u64>)>,
    /// Installed: restart into it.
    installed: Option<String>,
    error: Option<String>,
    /// The source tree's state, for the offer after an update.
    tree: Option<Tree>,
    /// git pull finished (true: build next).
    pulled: Option<bool>,
}

pub struct App {
    ctx: crate::Context,
    update: Arc<Mutex<UpdateStatus>>,
    /// This launcher's path and whether it may replace itself.
    install: (Option<PathBuf>, Install),
    /// The automatic check was started (first frame).
    update_started: bool,
    /// Just updated from this version: offer to update the runtime.
    runtime_offer: Option<String>,
    deck: bool,
    scale_applied: Option<bool>,
    page: Page,
    rec: Recommendation,
    /// The settings as edited; `saved` is the file's text.
    state: State,
    saved: String,
    section: &'static str,
    mode: Mode,
    run: Arc<Mutex<RunStatus>>,
    handle: launch::Handle,
    build: Arc<Mutex<BuildStatus>>,
    log_file: usize,
    filter: Filter,
    log_text: String,
    log_loaded: Option<PathBuf>,
    edit: [String; 6],
    /// launch_command, settings_file, launch_log.
    launch_edit: [String; 3],
    /// Accept Microsoft's licence for the SDK files cargo-xwin downloads.
    xwin_licence: bool,
    toast: Option<(String, Color32, f64)>,
    pad: gamepad::Pad,
    /// The safety rules' result for this machine.
    safety: safety::Safety,
    /// Why the machine is below the minimum (empty: it is not).
    below: Vec<(&'static str, String)>,
    /// Play was pressed with something to ask first: the run to start on
    /// "Start anyway".
    confirm: Option<Mode>,
    /// "Start anyway" was chosen: not asked again until the launcher closes.
    confirmed: bool,
    dump: Arc<Mutex<DumpStatus>>,
    /// `--screenshot`: where the PNG goes, and frames drawn so far.
    screenshot: Option<PathBuf>,
    shot_frames: u32,
    shot_scroll: Option<f32>,
}

pub fn run(cli: Cli) -> anyhow::Result<()> {
    let ctx = crate::Context::load(&cli);
    let deck = cli.deck || (!cli.no_deck && ctx.cfg.deck_mode.unwrap_or(ctx.specs.deck.is_some()));
    let fullscreen = cli.fullscreen || (deck && ctx.specs.deck.is_some());
    let page = cli
        .page
        .as_deref()
        .and_then(Page::from_name)
        .unwrap_or(Page::Play);
    let size = if deck {
        [1280.0, 800.0]
    } else if cli.screenshot.is_some() {
        // Tall enough for a whole page in one picture.
        [1180.0, 1500.0]
    } else {
        [1180.0, 780.0]
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_app_id("victory-launcher")
            .with_inner_size(size)
            .with_min_inner_size([900.0, 600.0])
            .with_fullscreen(fullscreen),
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |_cc| {
            let mut app = App::new(ctx, deck, page);
            app.screenshot = cli.screenshot.clone();
            app.shot_scroll = cli.screenshot_scroll;
            if cli.preview_confirm && app.needs_asking() {
                app.confirm = Some(Mode::Play);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("the window could not open: {e}"))
}

impl App {
    fn new(mut ctx: crate::Context, deck: bool, page: Page) -> App {
        let install = update::install_here();
        let runtime_offer = ctx.cfg.updated_from.take();
        if runtime_offer.is_some() {
            let _ = ctx.cfg.save(&ctx.paths.data);
        }
        let status: Arc<Mutex<UpdateStatus>> = Default::default();
        {
            // Off the start-up path: leftovers of an update, and the source
            // tree's state for the offer after one.
            let (exe, tree, st) = (install.0.clone(), ctx.paths.source.clone(), status.clone());
            let offer = runtime_offer.is_some();
            std::thread::spawn(move || {
                if let Some(exe) = exe {
                    update::cleanup(&exe);
                }
                if offer && let Some(t) = tree {
                    st.lock().unwrap().tree = Some(update::tree_state(&t));
                }
            });
        }
        let mut rec = recommend::recommend(&ctx.specs);
        let safety = safety::apply(&mut rec, &ctx.specs, &ctx.cfg.safety_off);
        let below = safety::below_minimum(&ctx.specs);
        let dump = Arc::new(Mutex::new(DumpStatus {
            report: ctx.dump_check(),
            progress: None,
        }));
        let saved = settings_io::read(&ctx.settings_path());
        let state = settings_io::state(&saved);
        let p = &ctx.paths;
        let s = |o: &Option<PathBuf>| {
            o.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        let edit = [
            s(&p.game),
            s(&p.exe),
            s(&p.diag_exe),
            s(&p.source),
            s(&p.cache),
            s(&ctx.cfg.radv_icd),
        ];
        let launch_edit = [
            ctx.cfg.launch_command.clone().unwrap_or_default(),
            s(&ctx.cfg.settings_file),
            s(&ctx.cfg.launch_log),
        ];
        App {
            update: status,
            install,
            update_started: false,
            runtime_offer,
            launch_edit,
            xwin_licence: false,
            ctx,
            deck,
            scale_applied: None,
            page,
            rec,
            state,
            saved,
            section: SETTINGS.first().map_or("Preset", |s| s.section),
            mode: Mode::Play,
            run: Default::default(),
            handle: Default::default(),
            build: Default::default(),
            log_file: 0,
            filter: Filter::All,
            log_text: String::new(),
            log_loaded: None,
            edit,
            toast: None,
            pad: gamepad::Pad::new(),
            safety,
            below,
            confirm: None,
            confirmed: false,
            dump,
            screenshot: None,
            shot_frames: 0,
            shot_scroll: None,
        }
    }

    /// The recommendation and the safety rules again (a rule turned on or off).
    fn recompute(&mut self) {
        let mut rec = recommend::recommend(&self.ctx.specs);
        self.safety = safety::apply(&mut rec, &self.ctx.specs, &self.ctx.cfg.safety_off);
        self.rec = rec;
    }

    /// Below the minimum, or a dump check that failed: Play asks first.
    fn needs_asking(&self) -> bool {
        !self.below.is_empty()
            || self
                .dump
                .lock()
                .unwrap()
                .report
                .as_ref()
                .is_some_and(|r| !r.ok())
    }

    /// Safe mode's settings written (the old file kept), then Play.
    fn start_safe_mode(&mut self, ui: &egui::Ui) {
        match self.ctx.write_safe_mode() {
            Ok(text) => {
                self.state = settings_io::state(&text);
                self.saved = text;
                self.ctx.safe_mode = true;
                self.start(ui, Mode::Play);
            }
            Err(e) => self.say(ui, format!("Safe mode settings not written: {e}"), BAD),
        }
    }

    fn dismiss_last_run(&mut self) {
        if let Some(l) = &mut self.ctx.cfg.last_run {
            l.dismissed = true;
            let _ = self.ctx.cfg.save(&self.ctx.paths.data);
        }
    }

    /// The dump's quick check again (unless a full one is running).
    fn quick_dump_check(&mut self) {
        let mut d = self.dump.lock().unwrap();
        if d.progress.is_none() {
            d.report = self.ctx.dump_check();
        }
    }

    fn start_full_dump_check(&mut self, ui: &egui::Ui) {
        let Some(game) = self.ctx.paths.game.clone() else {
            self.say(ui, "Set the dump folder first.", WARN);
            return;
        };
        let progress = Arc::new(dumpcheck::Progress::default());
        self.dump.lock().unwrap().progress = Some(progress.clone());
        let (status, egui_ctx) = (self.dump.clone(), ui.ctx().clone());
        let sums_path = self.ctx.paths.data.join(dumpcheck::SUMS_FILE);
        let data = self.ctx.paths.data.clone();
        std::thread::spawn(move || {
            let entries = dumpcheck::for_full(&data, &game);
            let previous = std::fs::read_to_string(&sums_path).ok();
            let (report, sums) =
                dumpcheck::full(&game, &entries, previous.as_deref(), &progress, 4);
            if let Some(sums) = sums {
                if let Some(dir) = sums_path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&sums_path, sums);
            }
            let mut s = status.lock().unwrap();
            s.progress = None;
            if !progress.stop.load(std::sync::atomic::Ordering::Relaxed) {
                s.report = Some(report);
            }
            egui_ctx.request_repaint();
        });
    }

    fn say(&mut self, ui: &egui::Ui, text: impl Into<String>, color: Color32) {
        self.toast = Some((text.into(), color, ui.input(|i| i.time) + 6.0));
    }

    fn dirty(&self) -> bool {
        self.state.text() != self.saved
    }

    fn save_settings(&mut self) -> anyhow::Result<()> {
        let text = self.state.text();
        settings_io::write(&self.ctx.settings_path(), &text)?;
        self.saved = text;
        Ok(())
    }

    fn apply_recommendation(&mut self) -> Vec<String> {
        if self.rec.profile.is_some() {
            settings_io::apply_exact(&mut self.state, &self.rec.pairs())
        } else {
            settings_io::apply(&mut self.state, &self.rec.pairs())
        }
    }

    fn warm_needed(&self) -> bool {
        let Some(exe) = &self.ctx.paths.exe else {
            return false;
        };
        let tree = self
            .ctx
            .paths
            .source
            .as_deref()
            .and_then(config::translator_version);
        match (tree, self.ctx.cfg.warmed_translator) {
            (Some(v), Some(w)) => v != w,
            _ => self.ctx.cfg.warmed_exe != config::exe_stamp(exe),
        }
    }

    fn start(&mut self, ui: &egui::Ui, mode: Mode) {
        if self.handle.running() || self.run.lock().unwrap().running {
            self.say(ui, "Already running.", WARN);
            return;
        }
        if mode != Mode::Warm && !self.confirmed {
            self.quick_dump_check();
            if self.needs_asking() {
                self.confirm = Some(mode);
                self.page = Page::Play;
                return;
            }
        }
        self.confirm = None;
        if mode != Mode::Warm
            && self.dirty()
            && let Err(e) = self.save_settings()
        {
            self.say(ui, format!("settings.cfg not written: {e}"), BAD);
            return;
        }
        let plan = match self.ctx.plan(&self.state.text(), mode) {
            Ok(p) => p,
            Err(e) => {
                self.say(ui, e.to_string(), BAD);
                return;
            }
        };
        {
            let mut r = self.run.lock().unwrap();
            *r = RunStatus {
                running: true,
                log: Some(plan.log.clone()),
                mode: Some(mode),
                exe: Some(plan.exe.clone()),
                ..Default::default()
            };
            r.lines.push(format!("Starting: {}", plan.command_line()));
        }
        let (status, handle, egui_ctx) = (self.run.clone(), self.handle.clone(), ui.ctx().clone());
        let safe_mode = std::mem::take(&mut self.ctx.safe_mode);
        handle.clear_stopped();
        std::thread::spawn(move || {
            let push = |line: String| {
                status.lock().unwrap().lines.push(line);
                egui_ctx.request_repaint();
            };
            let mut secs = 0;
            let result = launch::run(&plan, &handle, |e| match e {
                launch::Event::Started { pid } => push(format!("Running (pid {pid})")),
                launch::Event::Exited { code, seconds } => {
                    secs = seconds;
                    push(format!(
                        "Exited after {seconds} s with {}",
                        code.map_or("no code".into(), |c| format!("code {c}"))
                    ))
                }
                launch::Event::Restarting { count } => {
                    push(format!("Auto restart {count}: applying changed settings"))
                }
                launch::Event::Failed(m) => push(m),
            });
            let judged = match (&result, mode) {
                (Ok(code), Mode::Play | Mode::Diag(_)) => {
                    let log = logs::tail(&plan.log, 4 << 20).unwrap_or_default();
                    Some(recovery::judge(&log, *code, secs, handle.stopped(), safe_mode))
                }
                _ => None,
            };
            let mut s = status.lock().unwrap();
            s.running = false;
            s.judged = judged;
            match result {
                Ok(code) => {
                    s.last_code = Some(code);
                    s.warm_ok = mode == Mode::Warm && code == Some(0);
                }
                Err(e) => s.lines.push(format!("Failed: {e}")),
            }
            egui_ctx.request_repaint();
        });
    }

    /// After a warm run: remember the build it was for.
    fn settle_runs(&mut self) {
        let mut r = self.run.lock().unwrap();
        if let Some(j) = r.judged.take() {
            // Shown on the Status card until the next run.
            r.lines.push(j.headline());
            if j.outcome == crate::recovery::Outcome::Ok
                && j.reached_world
                && let Some(game) = &self.ctx.paths.game
                && dumpcheck::learn(&self.ctx.paths.data, game).unwrap_or(false)
            {
                r.lines.push("The dump's files were noted for later checks.".to_owned());
            }
            self.ctx.cfg.last_run = Some(j);
            let _ = self.ctx.cfg.save(&self.ctx.paths.data);
        }
        if r.warm_ok {
            r.warm_ok = false;
            let exe = r.exe.clone();
            drop(r);
            self.ctx.cfg.warmed_exe = exe.as_deref().and_then(config::exe_stamp);
            self.ctx.cfg.warmed_translator = self
                .ctx
                .paths
                .source
                .as_deref()
                .and_then(config::translator_version);
            let _ = self.ctx.cfg.save(&self.ctx.paths.data);
        }
    }

    fn start_build(&mut self, ui: &egui::Ui, profile: Profile) {
        let Some(tree) = self.ctx.paths.source.clone() else {
            self.say(ui, "No source tree: set it on this page first.", BAD);
            return;
        };
        let runner = {
            let b = self.build.lock().unwrap();
            if b.running {
                return;
            }
            b.toolchain.as_ref().and_then(|t| t.runner.clone())
        };
        let Some(runner) = runner else {
            self.say(ui, "Check the toolchain first.", WARN);
            return;
        };
        {
            let mut b = self.build.lock().unwrap();
            b.running = true;
            b.lines.clear();
            b.progress = None;
            b.result = None;
            b.lines.push((
                format!("{} in {}", profile.label(), tree.display()),
                LineKind::Normal,
            ));
        }
        let licence = self.xwin_licence;
        let (status, egui_ctx) = (self.build.clone(), ui.ctx().clone());
        std::thread::spawn(move || {
            let cmd = build::command(&tree, profile, &runner, licence);
            let st = status.clone();
            let ctx2 = egui_ctx.clone();
            let ok = build::run(cmd, move |e| {
                let mut b = st.lock().unwrap();
                match e {
                    BuildEvent::Line(l, k) => b.lines.push((l, k)),
                    BuildEvent::Progress(n, m) => b.progress = Some((n, m)),
                    BuildEvent::Done { .. } => {}
                }
                ctx2.request_repaint();
            });
            let mut b = status.lock().unwrap();
            b.running = false;
            b.result = Some((profile, ok));
            egui_ctx.request_repaint();
        });
    }

    /// After a build: the new exe is the one to run.
    fn settle_build(&mut self) {
        let done = self.build.lock().unwrap().result;
        if let Some((profile, true)) = done
            && let Some(tree) = &self.ctx.paths.source
        {
            let exe = config::built_exe(tree, profile.dir());
            if exe.is_file() {
                match profile {
                    Profile::Diag => {
                        if self.ctx.paths.diag_exe.as_ref() != Some(&exe) {
                            self.ctx.paths.diag_exe = Some(exe.clone());
                            self.edit[2] = exe.display().to_string();
                        }
                    }
                    _ => {
                        if self.ctx.paths.exe.as_ref() != Some(&exe) {
                            self.ctx.paths.exe = Some(exe.clone());
                            self.edit[1] = exe.display().to_string();
                            self.ctx.specs.fsr_libs = launch::fsr_libs(Some(&exe));
                        }
                    }
                }
            }
        }
    }

    /// Runs the installer's steps one after another in a thread, into the
    /// build log, then checks the toolchain again.
    fn start_install(&mut self, ui: &egui::Ui) {
        let (Some(tree), Some(tc)) = (
            self.ctx.paths.source.clone(),
            self.build.lock().unwrap().toolchain.clone(),
        ) else {
            return;
        };
        {
            let mut b = self.build.lock().unwrap();
            if b.running {
                return;
            }
            b.running = true;
            b.installing = true;
            b.lines.clear();
            b.progress = None;
            b.result = None;
        }
        let preferred = self.ctx.cfg.build_box.clone();
        let (status, egui_ctx) = (self.build.clone(), ui.ctx().clone());
        std::thread::spawn(move || {
            let steps = build::install_steps(&tree, &tc);
            let total = steps.len() as u32;
            let mut ok = true;
            for (n, (label, cmd)) in steps.into_iter().enumerate() {
                {
                    let mut b = status.lock().unwrap();
                    b.lines.push((
                        format!("==> step {} of {total}: {label}", n + 1),
                        LineKind::Normal,
                    ));
                    b.progress = Some((n as u32, total));
                }
                egui_ctx.request_repaint();
                let st = status.clone();
                let ctx2 = egui_ctx.clone();
                ok = build::run(cmd, move |e| {
                    if let BuildEvent::Line(l, k) = e {
                        st.lock().unwrap().lines.push((l, k));
                        ctx2.request_repaint();
                    }
                });
                if !ok {
                    status
                        .lock()
                        .unwrap()
                        .lines
                        .push((format!("error: step failed: {label}"), LineKind::Error));
                    break;
                }
            }
            let t = build::check(preferred.as_deref());
            let mut b = status.lock().unwrap();
            b.progress = ok.then_some((total, total));
            b.lines.push((
                if t.ready() {
                    "Toolchain ready: the build buttons are on.".into()
                } else {
                    "error: still missing after the install (see above)".into()
                },
                if t.ready() {
                    LineKind::Normal
                } else {
                    LineKind::Error
                },
            ));
            b.toolchain = Some(t);
            b.running = false;
            b.installing = false;
            egui_ctx.request_repaint();
        });
    }

    fn check_toolchain(&mut self, ui: &egui::Ui) {
        let (status, egui_ctx) = (self.build.clone(), ui.ctx().clone());
        let preferred = self.ctx.cfg.build_box.clone();
        status.lock().unwrap().checking = true;
        std::thread::spawn(move || {
            let t = build::check(preferred.as_deref());
            let mut s = status.lock().unwrap();
            s.toolchain = Some(t);
            s.checking = false;
            egui_ctx.request_repaint();
        });
    }

    // ---- updates ---------------------------------------------------------

    /// Asks GitHub for a newer launcher in a thread. `manual`: the button
    /// (ignores the skipped version and says when it is up to date).
    fn check_update(&mut self, egui_ctx: &egui::Context, manual: bool) {
        let channel = update::Channel::from_config(self.ctx.cfg.update_channel.as_deref());
        let skip = if manual {
            None
        } else {
            self.ctx.cfg.update_skip.clone()
        };
        {
            let mut u = self.update.lock().unwrap();
            if u.checking || u.installing {
                return;
            }
            u.checking = true;
            u.manual = manual;
            if manual {
                u.later = false;
            }
        }
        let (st, egui_ctx) = (self.update.clone(), egui_ctx.clone());
        std::thread::spawn(move || {
            let res = update::check(channel, skip.as_deref());
            let mut u = st.lock().unwrap();
            u.checking = false;
            match res {
                Ok(Found::Newer(r)) => {
                    u.result = Some((format!("{} is available.", r.tag_name), ACCENT));
                    u.found = Some(r);
                    u.reached = Some(update::now_secs());
                }
                Ok(Found::UpToDate(latest)) => {
                    u.found = None;
                    let latest = latest
                        .map(|t| format!(" (newest release: {t})"))
                        .unwrap_or_default();
                    u.result = Some((format!("Up to date{latest}."), GOOD));
                    u.reached = Some(update::now_secs());
                }
                Err(e) => {
                    let text = format!("Could not check for updates: {e:#}");
                    // A refusal (rate limit, an error page) still counts as a
                    // check; being offline does not.
                    if text.contains("GitHub answered") || text.contains("limit") {
                        u.reached = Some(update::now_secs());
                    }
                    u.result = Some((text, if u.manual { WARN } else { MUTED }));
                }
            }
            egui_ctx.request_repaint();
        });
    }

    /// Downloads, verifies and installs the release in a thread.
    fn start_update(&mut self, egui_ctx: &egui::Context) {
        let (Some(exe), Install::Replaceable) = self.install.clone() else {
            return;
        };
        let rel = {
            let mut u = self.update.lock().unwrap();
            let Some(rel) = u.found.clone() else { return };
            if u.installing {
                return;
            }
            u.installing = true;
            u.error = None;
            u.progress = Some((0, None));
            rel
        };
        let (st, egui_ctx) = (self.update.clone(), egui_ctx.clone());
        std::thread::spawn(move || {
            let st2 = st.clone();
            let ctx2 = egui_ctx.clone();
            let res = update::install(&rel, &exe, move |n, total| {
                st2.lock().unwrap().progress = Some((n, total));
                ctx2.request_repaint();
            });
            let mut u = st.lock().unwrap();
            u.installing = false;
            match res {
                Ok(_) => u.installed = Some(rel.tag_name.clone()),
                Err(e) => u.error = Some(format!("{e:#}")),
            }
            egui_ctx.request_repaint();
        });
    }

    /// Into the new launcher: remembered where it came from, so it offers
    /// to update the runtime.
    fn restart_into_update(&mut self, ui: &egui::Ui) {
        let Some(exe) = self.install.0.clone() else {
            return;
        };
        self.ctx.cfg.updated_from = Some(env!("CARGO_PKG_VERSION").to_owned());
        let _ = self.ctx.cfg.save(&self.ctx.paths.data);
        if let Err(e) = update::restart(&exe) {
            self.ctx.cfg.updated_from = None;
            let _ = self.ctx.cfg.save(&self.ctx.paths.data);
            self.say(
                ui,
                format!("{e:#}: start the launcher again yourself."),
                BAD,
            );
        }
    }

    /// git pull --ff-only in the public checkout, into the build log, then
    /// the toolchain check; the build follows in `settle_update`.
    fn start_pull(&mut self, ui: &egui::Ui) {
        let Some(tree) = self.ctx.paths.source.clone() else {
            return;
        };
        {
            let mut b = self.build.lock().unwrap();
            if b.running {
                return;
            }
            b.running = true;
            b.lines.clear();
            b.progress = None;
            b.result = None;
            b.lines.push((
                format!("git pull --ff-only in {}", tree.display()),
                LineKind::Normal,
            ));
        }
        self.runtime_offer = None;
        self.page = Page::Build;
        let preferred = self.ctx.cfg.build_box.clone();
        let (build_st, upd, egui_ctx) = (self.build.clone(), self.update.clone(), ui.ctx().clone());
        std::thread::spawn(move || {
            let st = build_st.clone();
            let ctx2 = egui_ctx.clone();
            let ok = build::run(update::pull_command(&tree), move |e| {
                if let BuildEvent::Line(l, k) = e {
                    st.lock().unwrap().lines.push((l, k));
                    ctx2.request_repaint();
                }
            });
            let t = ok.then(|| build::check(preferred.as_deref()));
            {
                let mut b = build_st.lock().unwrap();
                b.running = false;
                if let Some(t) = t {
                    b.toolchain = Some(t);
                } else {
                    b.lines.push((
                        "git pull failed: nothing was built.".into(),
                        LineKind::Error,
                    ));
                }
            }
            upd.lock().unwrap().pulled = Some(ok);
            egui_ctx.request_repaint();
        });
    }

    fn settle_update(&mut self, ui: &egui::Ui) {
        if !self.update_started {
            self.update_started = true;
            let cfg = &self.ctx.cfg;
            let due = cfg
                .update_last_check
                .is_none_or(|t| update::now_secs().saturating_sub(t) >= update::CHECK_EVERY_SECS);
            if cfg.update_check != Some(false) && due {
                self.check_update(ui.ctx(), false);
            }
        }
        let (reached, pulled) = {
            let mut u = self.update.lock().unwrap();
            (u.reached.take(), u.pulled.take())
        };
        if let Some(t) = reached {
            self.ctx.cfg.update_last_check = Some(t);
            let _ = self.ctx.cfg.save(&self.ctx.paths.data);
        }
        if pulled == Some(true) {
            self.start_build(ui, Profile::Release);
        }
    }

    /// "VIctory vX.Y is available": on top of every page.
    fn update_banner(&mut self, ui: &mut egui::Ui) {
        let (found, installing, progress, installed, error) = {
            let u = self.update.lock().unwrap();
            if u.later && u.installed.is_none() {
                return;
            }
            (
                u.found.clone(),
                u.installing,
                u.progress,
                u.installed.clone(),
                u.error.clone(),
            )
        };
        let Some(rel) = found else { return };
        let scale = theme::Scale::new(self.deck);
        let egui_ctx = ui.ctx().clone();
        theme::card()
            .stroke(Stroke::new(1.0, ACCENT))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("VIctory {} is available", rel.tag_name))
                        .size(scale.heading)
                        .strong()
                        .color(Color32::WHITE),
                );
                Self::muted(
                    ui,
                    &format!("You have launcher {}.", env!("CARGO_PKG_VERSION")),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt("release-notes")
                    .max_height(if self.deck { 150.0 } else { 190.0 })
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(rel.notes()).color(TEXT)).wrap());
                    });
                ui.add_space(8.0);
                if let Some(tag) = &installed {
                    ui.label(
                        RichText::new(format!(
                            "Installed {tag} (verified). The previous launcher is kept as .old."
                        ))
                        .color(GOOD),
                    );
                    ui.horizontal(|ui| {
                        let running = self.run.lock().unwrap().running;
                        if running {
                            Self::muted(ui, "Restart the launcher once the game is closed.");
                        }
                        if self.button(ui, "Restart now").clicked() {
                            self.restart_into_update(ui);
                        }
                    });
                    return;
                }
                if installing {
                    let (n, total) = progress.unwrap_or((0, None));
                    let mb = |b: u64| b as f32 / 1_048_576.0;
                    let text = match total {
                        Some(t) => format!("Downloading {:.1} of {:.1} MB", mb(n), mb(t)),
                        None => format!("Downloading {:.1} MB", mb(n)),
                    };
                    let frac = total.map_or(0.0, |t| n as f32 / t.max(1) as f32);
                    ui.add(egui::ProgressBar::new(frac).text(text));
                    return;
                }
                if let Some(e) = &error {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("The update failed: {e}")).color(BAD),
                        )
                        .wrap(),
                    );
                }
                let manual = match &self.install.1 {
                    Install::Replaceable => None,
                    Install::Manual(why) => Some(why.clone()),
                };
                if let Some(why) = &manual {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Not updating in place: {why}.")).color(WARN),
                        )
                        .wrap(),
                    );
                }
                ui.horizontal(|ui| {
                    match &manual {
                        None => {
                            if self.button(ui, "Update now").clicked() {
                                self.start_update(&egui_ctx);
                            }
                        }
                        Some(_) => {
                            if self.button(ui, "Download").clicked() {
                                open_url(&rel.page());
                            }
                        }
                    }
                    if self.button(ui, "Later").clicked() {
                        self.update.lock().unwrap().later = true;
                    }
                    if self.button(ui, "Skip this version").clicked() {
                        self.ctx.cfg.update_skip = Some(rel.tag_name.clone());
                        let _ = self.ctx.cfg.save(&self.ctx.paths.data);
                        let mut u = self.update.lock().unwrap();
                        u.found = None;
                        u.result = Some((format!("Skipping {}.", rel.tag_name), MUTED));
                    }
                    if manual.is_none() && self.button(ui, "Release page").clicked() {
                        open_url(&rel.page());
                    }
                });
            });
        ui.add_space(10.0);
    }

    /// After an update: the game runtime is built from source, so offer to
    /// update the tree (only a clean public checkout) or say to rebuild.
    fn runtime_card(&mut self, ui: &mut egui::Ui) {
        let Some(from) = self.runtime_offer.clone() else {
            return;
        };
        let tree_state = self.update.lock().unwrap().tree.clone();
        theme::card().stroke(Stroke::new(1.0, GOOD)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("Launcher updated: {from} to {}", env!("CARGO_PKG_VERSION")))
                    .strong()
                    .color(Color32::WHITE),
            );
            let source = self.ctx.paths.source.clone();
            let mut pull = false;
            match (&source, &tree_state) {
                (None, _) => {
                    ui.add(egui::Label::new(format!(
                        "Update the game runtime too: build victory.exe from the matching source ({RELEASES_URL}), see docs/building.md.",
                        RELEASES_URL = update::RELEASES_URL
                    )).wrap());
                }
                (Some(_), None) => Self::muted(ui, "Looking at the source tree..."),
                (Some(t), Some(Tree::PublicMain)) => {
                    ui.add(egui::Label::new(format!(
                        "Update the game runtime too? {} is a clean checkout of the public repository's main: the launcher can pull the new source and rebuild victory.exe.",
                        t.display()
                    )).wrap());
                    pull = true;
                }
                (Some(t), Some(Tree::Other(why))) => {
                    ui.add(egui::Label::new(format!(
                        "Rebuild victory.exe for the new version yourself: the launcher leaves {} alone because {why}. Update it, then use the Build page.",
                        t.display()
                    )).wrap());
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if pull && self.button(ui, "Pull and rebuild").clicked() {
                    self.start_pull(ui);
                }
                if source.is_some() && !pull && self.button(ui, "Build page").clicked() {
                    self.page = Page::Build;
                }
                if self.button(ui, if pull { "Not now" } else { "Dismiss" }).clicked() {
                    self.runtime_offer = None;
                }
            });
        });
        ui.add_space(10.0);
    }

    // ---- pieces ----------------------------------------------------------

    fn heading(&self, ui: &mut egui::Ui, text: &str) {
        ui.add_space(4.0);
        ui.label(RichText::new(text).heading().strong().color(TEXT));
        ui.add_space(4.0);
    }

    fn button(&self, ui: &mut egui::Ui, text: &str) -> egui::Response {
        let r = ui.add(egui::Button::new(text).corner_radius(CornerRadius::same(6)));
        theme::focus_ring(ui, &r);
        r
    }

    fn muted(ui: &mut egui::Ui, text: &str) {
        ui.label(RichText::new(text).color(MUTED));
    }

    /// A card of `label: value` lines.
    fn kv_card(ui: &mut egui::Ui, title: &str, rows: &[(String, String)]) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().color(TEXT));
            ui.add_space(4.0);
            egui::Grid::new(title)
                .num_columns(2)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    for (k, v) in rows {
                        ui.label(RichText::new(k).color(MUTED));
                        ui.add(egui::Label::new(RichText::new(v).color(TEXT)).wrap());
                        ui.end_row();
                    }
                });
        });
    }

    // ---- sidebar ---------------------------------------------------------

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let scale = theme::Scale::new(self.deck);
        ui.add_space(8.0);
        ui.label(
            RichText::new("Victory")
                .size(scale.heading * 1.35)
                .strong()
                .color(TEXT),
        );
        ui.label(
            RichText::new("Launcher by Claude Enjoyer")
                .size(scale.body * 0.85)
                .color(MUTED),
        );
        ui.add_space(22.0);
        for p in Page::ALL {
            let selected = self.page == p;
            let text = RichText::new(p.label())
                .size(scale.body * 1.05)
                .color(if selected { Color32::WHITE } else { MUTED });
            let button = egui::Button::new(text)
                .fill(if selected {
                    theme::ACCENT_DIM
                } else {
                    Color32::TRANSPARENT
                })
                .stroke(if selected {
                    Stroke::new(1.0, ACCENT)
                } else {
                    Stroke::NONE
                })
                .corner_radius(CornerRadius::same(6))
                .min_size(Vec2::new(ui.available_width(), scale.body * 2.3));
            let r = ui.add(button);
            theme::focus_ring(ui, &r);
            if r.clicked() {
                self.page = p;
            }
            ui.add_space(2.0);
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.add_space(6.0);
            if self.deck {
                Self::muted(ui, "Start: play");
                Self::muted(ui, "LB / RB: page");
                Self::muted(ui, "A: select   B: back");
                if self.pad.connected {
                    ui.label(RichText::new("Controller connected").color(GOOD));
                }
            }
            let preset = settings_io::preset_name(&self.state);
            Self::muted(ui, &format!("Preset: {preset}"));
            if self.run.lock().unwrap().running {
                ui.label(RichText::new("Running").color(GOOD));
            }
        });
    }

    // ---- Play ------------------------------------------------------------

    fn play_page(&mut self, ui: &mut egui::Ui) {
        let scale = theme::Scale::new(self.deck);
        // The hero.
        let hero = egui::Frame::new()
            .fill(Color32::from_rgb(0x1c, 0x17, 0x2b))
            .stroke(Stroke::new(1.0, Color32::from_rgb(0x34, 0x2a, 0x52)))
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .inner_margin(Margin::symmetric(26, 22));
        hero.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Victory")
                            .size(scale.hero)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.label(RichText::new("The Xbox Series dump, on this machine").color(MUTED));
                    ui.add_space(6.0);
                    let tier = self.rec.tier.name();
                    ui.label(
                        RichText::new(format!(
                            "{} tier · ~{:.0} fps expected · preset {}",
                            tier,
                            1000.0 / self.rec.expected_ms,
                            settings_io::preset_name(&self.state)
                        ))
                        .color(ACCENT_HOVER),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let running = self.run.lock().unwrap().running;
                    if running {
                        let r = theme::accent_button(ui, "STOP", scale.play_button, scale.heading);
                        if r.clicked() {
                            self.handle.stop();
                        }
                    } else {
                        let label = match self.mode {
                            Mode::Play => "PLAY",
                            _ => "RUN DIAG",
                        };
                        let r = theme::accent_button(ui, label, scale.play_button, scale.heading);
                        if r.clicked() {
                            let mode = self.mode;
                            self.start(ui, mode);
                        }
                    }
                });
            });
        });
        ui.add_space(12.0);

        // What the machine cannot do, a damaged dump, the last crash:
        // before anything is started.
        self.safety_cards(ui);

        // Run mode, warming, status.
        ui.columns(2, |cols| {
            theme::card().show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Run").strong());
                let label = match self.mode {
                    Mode::Diag(d) => d.label(),
                    _ => "Play",
                };
                let r = egui::ComboBox::from_id_salt("mode")
                    .selected_text(label)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.mode, Mode::Play, "Play");
                        for d in Diag::ALL {
                            ui.selectable_value(
                                &mut self.mode,
                                Mode::Diag(d),
                                format!("Diagnostics: {}", d.label()),
                            );
                        }
                    });
                theme::focus_ring(ui, &r.response);
                if let Mode::Diag(d) = self.mode {
                    Self::muted(ui, d.description());
                    if d.needs_diag_build() && self.ctx.paths.diag_exe.is_none() {
                        ui.label(
                            RichText::new("Needs the diagnostics build (Build page).").color(WARN),
                        );
                    }
                } else {
                    Self::muted(ui, "The game with the settings below.");
                }
                ui.add_space(6.0);
                let warm = self.warm_needed();
                let text = if warm {
                    "Warm shaders (new build: recommended)"
                } else {
                    "Warm shaders"
                };
                if self.button(ui, text).clicked() {
                    self.start(ui, Mode::Warm);
                }
                Self::muted(
                    ui,
                    "Translates every shader ahead, once per build: no stutter on first sight.",
                );
            });
            theme::card().show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Status").strong());
                let r = self.run.lock().unwrap();
                if r.lines.is_empty() {
                    Self::muted(ui, "Not started yet.");
                }
                for l in r.lines.iter().rev().take(5).rev() {
                    ui.label(RichText::new(l).color(TEXT).small());
                }
                if let Some(log) = &r.log {
                    ui.label(
                        RichText::new(format!("Log: {}", log.display()))
                            .color(MUTED)
                            .small(),
                    );
                }
                if let Some(code) = r.last_code {
                    let last = self.ctx.cfg.last_run.as_ref().filter(|l| l.outcome.failed());
                    let (t, c) = match code {
                        _ if last.is_some() => {
                            let l = last.unwrap();
                            let what = if l.outcome == recovery::Outcome::Crashed {
                                "Crashed"
                            } else {
                                "Did not reach the world"
                            };
                            (
                                format!("{what}: {}", l.key_line.as_deref().unwrap_or("see Logs")),
                                BAD,
                            )
                        }
                        Some(0) => ("Exited normally".to_owned(), GOOD),
                        Some(c) => (format!("Exited with code {c} (see Logs)"), WARN),
                        None => ("Ended without an exit code".to_owned(), WARN),
                    };
                    ui.label(RichText::new(t).color(c));
                }
            });
        });
        ui.add_space(12.0);

        // Missing paths.
        let mut missing = Vec::new();
        let own = self.ctx.cfg.command().is_some();
        if !own && self.ctx.paths.game.is_none() {
            missing.push("the dump folder (with game_scarlett_master.exe)");
        }
        if !own && self.ctx.paths.exe.is_none() {
            missing.push("victory.exe (build it on the Build page, or pick it)");
        }
        if !missing.is_empty() {
            theme::card().stroke(Stroke::new(1.0, WARN)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Before playing").strong().color(WARN));
                for m in &missing {
                    ui.label(format!("• Set {m}"));
                }
                if self.button(ui, "Open System page").clicked() {
                    self.page = Page::System;
                }
            });
            ui.add_space(12.0);
        }

        // The recommendation, line by line.
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Recommended for this machine")
                        .strong()
                        .color(TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.button(ui, "Apply recommendation").clicked() {
                        let skipped = self.apply_recommendation();
                        let msg = if skipped.is_empty() {
                            "Applied: review on Settings; saved when you press Play.".to_owned()
                        } else {
                            format!("Applied, skipped: {}", skipped.join(", "))
                        };
                        self.say(ui, msg, GOOD);
                    }
                });
            });
            ui.add_space(4.0);
            for (what, why) in self.rec.why_lines() {
                let now = what.split_once(" = ").and_then(|(k, v)| {
                    settings_io::value(&self.state, k).map(|cur| {
                        cur == v
                            || victory_settings::find(k)
                                .and_then(|(_, s)| s.normalise(v))
                                .as_deref()
                                == Some(&cur)
                    })
                });
                egui::Frame::new()
                    .fill(PANEL_HI)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            // Green: already so; violet: Apply changes it.
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                            let color = if now == Some(true) {
                                GOOD
                            } else {
                                ACCENT_HOVER
                            };
                            ui.painter().circle_filled(rect.center(), 4.5, color);
                            ui.label(RichText::new(&what).strong().color(TEXT).monospace());
                            ui.label(RichText::new(&why).color(MUTED));
                        });
                    });
                ui.add_space(2.0);
            }
        });
        ui.add_space(12.0);
        self.safety_rules_card(ui);
    }

    fn safety_cards(&mut self, ui: &mut egui::Ui) {
        let support = crate::support::support(&self.ctx.specs);
        if !self.below.is_empty() {
            theme::card().stroke(Stroke::new(1.5, BAD)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("Below the minimum for this game")
                        .strong()
                        .color(BAD),
                );
                for (_, why) in &self.below {
                    ui.label(RichText::new(format!("• {why}")).color(TEXT));
                }
                Self::muted(
                    ui,
                    &format!(
                        "The minimum: {}. Started anyway it would most likely crash at its start or show a broken world: Play asks first.",
                        safety::minimum_line()
                    ),
                );
            });
            ui.add_space(8.0);
        } else if let crate::support::Verdict::Untested(why) = &support.verdict {
            ui.label(RichText::new(format!("Untested here: {why}")).color(WARN));
            ui.add_space(6.0);
        }

        // The dump.
        let report = self.dump.lock().unwrap().report.clone();
        if let Some(r) = report.filter(|r| !r.problems.is_empty()) {
            let serious = !r.ok();
            let color = if serious { BAD } else { WARN };
            theme::card().stroke(Stroke::new(1.5, color)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let title = if serious {
                    "Game files damaged or incomplete"
                } else {
                    "Game files differ from when the game last ran well"
                };
                ui.label(RichText::new(title).strong().color(color));
                Self::muted(ui, &r.summary());
                for p in r.problems.iter().take(6) {
                    ui.label(RichText::new(format!("• {}", p.line())).color(TEXT));
                }
                if r.problems.len() > 6 {
                    Self::muted(ui, &format!("and {} more (System page)", r.problems.len() - 6));
                }
                if serious {
                    Self::muted(
                        ui,
                        "The title crashes within a second on a damaged file, before its own notice can be seen: copy those files again.",
                    );
                }
                if self.button(ui, "Open System page").clicked() {
                    self.page = Page::System;
                }
            });
            ui.add_space(8.0);
        }

        // Play was pressed with the above: ask.
        if let Some(mode) = self.confirm {
            let mut go = false;
            theme::card().stroke(Stroke::new(1.5, ACCENT)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Start anyway?").strong().color(TEXT));
                Self::muted(
                    ui,
                    "The launcher found the problems above. The game will most likely crash; logs and a crash report are kept either way.",
                );
                ui.horizontal(|ui| {
                    if self.button(ui, "Start anyway").clicked() {
                        go = true;
                    }
                    if self.button(ui, "Cancel").clicked() {
                        self.confirm = None;
                    }
                });
            });
            ui.add_space(8.0);
            if go {
                self.confirmed = true;
                self.confirm = None;
                self.start(ui, mode);
            }
        }

        // The last run crashed: Safe mode.
        let running = self.run.lock().unwrap().running;
        if let Some(last) = self
            .ctx
            .cfg
            .last_run
            .clone()
            .filter(|l| l.offer_safe_mode() && !running)
        {
            let (mut safe, mut as_set, mut dismiss, mut files) = (false, false, false, false);
            theme::card().stroke(Stroke::new(1.5, WARN)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(last.headline()).strong().color(WARN));
                if let Some(line) = &last.key_line {
                    let color = if last.damaged_file.is_some() { BAD } else { TEXT };
                    ui.label(RichText::new(line).monospace().color(color));
                }
                if last.damaged_file.is_some() {
                    ui.label(
                        RichText::new(
                            "The game files look damaged: check them (System page) before changing settings.",
                        )
                        .color(BAD),
                    );
                }
                Self::muted(
                    ui,
                    &format!(
                        "Safe mode: preset {}, no frame generation, no unified memory, every other setting at its default, no windows in mapped card memory. Your settings.cfg is kept beside it ({}).",
                        recovery::SAFE_PRESET,
                        recovery::BACKUP_SUFFIX
                    ),
                );
                ui.horizontal_wrapped(|ui| {
                    safe = self.button(ui, "Play in Safe mode").clicked();
                    as_set = self.button(ui, "Play as set").clicked();
                    if last.damaged_file.is_some() {
                        files = self.button(ui, "Check game files").clicked();
                    }
                    dismiss = self.button(ui, "Dismiss").clicked();
                });
            });
            ui.add_space(8.0);
            if safe {
                self.dismiss_last_run();
                self.start_safe_mode(ui);
            } else if as_set {
                self.dismiss_last_run();
                self.start(ui, Mode::Play);
            } else if files {
                self.page = Page::System;
            } else if dismiss {
                self.dismiss_last_run();
            }
        }

        // Warnings: the rules' and the settings'.
        let mut warned = false;
        for h in self.safety.warnings() {
            ui.label(RichText::new(format!("! {}", h.reason)).color(WARN));
            warned = true;
        }
        for n in safety::check_settings(&self.state, &self.ctx.specs) {
            ui.label(RichText::new(format!("! Your settings: {n}")).color(WARN));
            warned = true;
        }
        if warned {
            ui.add_space(8.0);
        }
    }

    fn safety_rules_card(&mut self, ui: &mut egui::Ui) {
        if self.safety.hits.is_empty() {
            return;
        }
        let hits = self.safety.hits.clone();
        let mut toggled: Option<(&'static str, bool)> = None;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Safety rules for this machine").strong().color(TEXT));
            Self::muted(
                ui,
                "Part of the recommendation above; switches go into the game's environment at each start. Untick one to leave it out.",
            );
            ui.add_space(4.0);
            for h in &hits {
                egui::Frame::new()
                    .fill(PANEL_HI)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            let mut on = !h.off;
                            let r = ui.checkbox(&mut on, RichText::new(h.id).strong().monospace());
                            theme::focus_ring(ui, &r);
                            if r.changed() {
                                toggled = Some((h.id, on));
                            }
                            let what = if h.changes.is_empty() {
                                "warning".to_owned()
                            } else {
                                h.changes.join("; ")
                            };
                            let color = if h.off { MUTED } else { ACCENT_HOVER };
                            ui.label(RichText::new(what).color(color).monospace());
                        });
                        ui.label(RichText::new(h.reason).color(MUTED));
                    });
                ui.add_space(2.0);
            }
        });
        if let Some((id, on)) = toggled {
            let off = &mut self.ctx.cfg.safety_off;
            off.retain(|o| o != id);
            if !on {
                off.push(id.to_owned());
            }
            let _ = self.ctx.cfg.save(&self.ctx.paths.data);
            self.recompute();
        }
    }

    fn dump_card(&mut self, ui: &mut egui::Ui) {
        self.heading(ui, "Game files");
        let (report, progress) = {
            let d = self.dump.lock().unwrap();
            (d.report.clone(), d.progress.clone())
        };
        let mut quick = false;
        let mut full = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.ctx.paths.game.is_none() {
                Self::muted(ui, "Set the dump folder below to check it.");
                return;
            }
            match &report {
                Some(r) => {
                    let color = if r.problems.is_empty() {
                        GOOD
                    } else if r.ok() {
                        WARN
                    } else {
                        BAD
                    };
                    ui.label(RichText::new(r.summary()).color(color));
                    for p in &r.problems {
                        ui.label(RichText::new(format!("• {}", p.line())).color(TEXT));
                    }
                }
                None => Self::muted(ui, "Not checked yet."),
            }
            if let Some(p) = &progress {
                let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
                let done = p.done.load(std::sync::atomic::Ordering::Relaxed);
                let total = p.total.load(std::sync::atomic::Ordering::Relaxed);
                ui.add(egui::ProgressBar::new(p.fraction()).text(format!(
                    "{:.1} of {:.1} GB · {}",
                    gb(done),
                    gb(total),
                    p.current.lock().unwrap()
                )));
                if self.button(ui, "Stop the full check").clicked() {
                    p.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            } else {
                ui.horizontal_wrapped(|ui| {
                    quick = self.button(ui, "Check sizes").clicked();
                    full = self
                        .button(ui, "Full check (reads the whole dump)")
                        .clicked();
                });
            }
            Self::muted(
                ui,
                "Nothing about the game's files comes with the launcher. Until the game has run well here once, only the entry files are looked at; that run notes the names and sizes of your dump's files in your data folder, and later checks go by that. The full check reads every byte (a disk error shows) and keeps SHA-256 sums in the data folder; the next one names files that changed.",
            );
        });
        if quick {
            self.quick_dump_check();
        }
        if full {
            self.start_full_dump_check(ui);
        }
        ui.add_space(12.0);
    }

    // ---- Settings --------------------------------------------------------

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            self.heading(ui, "Settings");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.button(ui, "Save").clicked() {
                    match self.save_settings() {
                        Ok(()) => self.say(ui, "settings.cfg saved.", GOOD),
                        Err(e) => self.say(ui, format!("Not saved: {e}"), BAD),
                    }
                }
                if self.button(ui, "Revert").clicked() {
                    self.state = settings_io::state(&self.saved);
                }
                if self.button(ui, "Apply recommendation").clicked() {
                    self.apply_recommendation();
                }
            });
        });
        Self::muted(
            ui,
            &format!(
                "{}{}",
                self.ctx.settings_path().display(),
                if self.dirty() {
                    "  (unsaved changes)"
                } else {
                    ""
                }
            ),
        );
        ui.horizontal_wrapped(|ui| {
            Self::muted(ui, "Profiles:");
            for p in crate::profiles::PROFILES {
                let r = self
                    .button(ui, &format!("Apply {} profile", p.name))
                    .on_hover_text(p.about);
                if r.clicked() {
                    let skipped = settings_io::apply_exact(&mut self.state, &p.pairs());
                    let msg = if skipped.is_empty() {
                        format!("{} profile applied: Save (or Play) writes it.", p.name)
                    } else {
                        format!(
                            "{} profile applied; not taken: {}",
                            p.name,
                            skipped.join(", ")
                        )
                    };
                    self.say(ui, msg, GOOD);
                }
            }
        });
        ui.add_space(8.0);
        self.launch_override_card(ui);
        ui.add_space(8.0);
        let mut sections: Vec<&'static str> = Vec::new();
        for s in SETTINGS {
            if !sections.contains(&s.section) {
                sections.push(s.section);
            }
        }
        ui.horizontal_wrapped(|ui| {
            for sec in &sections {
                let sel = *sec == self.section;
                let b = egui::Button::new(RichText::new(*sec).color(if sel {
                    Color32::WHITE
                } else {
                    MUTED
                }))
                .fill(if sel { theme::ACCENT_DIM } else { PANEL_HI })
                .stroke(Stroke::new(1.0, if sel { ACCENT } else { BORDER }))
                .corner_radius(CornerRadius::same(14));
                let r = ui.add(b);
                theme::focus_ring(ui, &r);
                if r.clicked() {
                    self.section = sec;
                }
            }
        });
        ui.add_space(8.0);
        let recommended: Vec<(&str, String)> = self.rec.pairs();
        let section = self.section;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (i, s) in SETTINGS
                .iter()
                .enumerate()
                .filter(|(_, s)| s.section == section)
            {
                let value = self.state.value(i);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 260.0).max(200.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(s.label).strong().color(TEXT));
                            let tag = if s.live { "live" } else { "restart" };
                            ui.label(RichText::new(tag).small().color(if s.live {
                                GOOD
                            } else {
                                MUTED
                            }));
                            if let Some((_, v)) = recommended.iter().find(|(k, _)| *k == s.key) {
                                ui.label(
                                    RichText::new(format!("recommended: {v}"))
                                        .small()
                                        .color(ACCENT_HOVER),
                                );
                            }
                        });
                        ui.label(RichText::new(s.help).small().color(MUTED));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let next = arrow_button(ui, false);
                        let shown = match s.kind {
                            Kind::Number { .. } => value.clone(),
                            _ => value.clone(),
                        };
                        ui.add_sized(
                            [130.0, 28.0],
                            egui::Label::new(RichText::new(shown).strong().color(Color32::WHITE)),
                        );
                        let prev = arrow_button(ui, true);
                        let step = if next.clicked() {
                            Some(true)
                        } else if prev.clicked() {
                            Some(false)
                        } else {
                            None
                        };
                        if let Some(up) = step {
                            let v = s.step(&value, up);
                            let _ = self.state.change(i, &v);
                        }
                    });
                });
                ui.separator();
            }
        });
    }

    /// launcher.toml's launch command, settings file and log.
    fn launch_override_card(&mut self, ui: &mut egui::Ui) {
        let labels = [
            (
                "Launch command",
                "Run this instead of play.sh / victory.exe (empty: the built-in way). Warm adds --warm.",
            ),
            (
                "Settings file",
                "The settings.cfg to write (empty: the data folder's)",
            ),
            (
                "Its log",
                "The log that command's runtime writes (empty: its output, kept in logs/command.log)",
            ),
        ];
        egui::CollapsingHeader::new(RichText::new("Launch override").strong().color(TEXT))
            .default_open(self.ctx.cfg.command().is_some())
            .show(ui, |ui| {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::Grid::new("launch-override")
                        .num_columns(2)
                        .spacing([14.0, 8.0])
                        .show(ui, |ui| {
                            for (i, (label, help)) in labels.iter().enumerate() {
                                ui.label(RichText::new(*label).color(TEXT))
                                    .on_hover_text(*help);
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut self.launch_edit[i])
                                        .desired_width(ui.available_width().min(640.0))
                                        .hint_text(*help),
                                );
                                theme::focus_ring(ui, &r);
                                ui.end_row();
                            }
                        });
                    if self.button(ui, "Save launch override").clicked() {
                        let text = |s: &String| (!s.trim().is_empty()).then(|| s.trim().to_owned());
                        self.ctx.cfg.launch_command = text(&self.launch_edit[0]);
                        self.ctx.cfg.settings_file = text(&self.launch_edit[1]).map(PathBuf::from);
                        self.ctx.cfg.launch_log = text(&self.launch_edit[2]).map(PathBuf::from);
                        match self.ctx.cfg.save(&self.ctx.paths.data) {
                            Ok(()) => {
                                // The settings now come from (and go to) that file.
                                self.saved = settings_io::read(&self.ctx.settings_path());
                                self.state = settings_io::state(&self.saved);
                                self.log_loaded = None;
                                self.say(ui, "Launch override saved to launcher.toml.", GOOD);
                            }
                            Err(e) => self.say(ui, format!("Not saved: {e}"), BAD),
                        }
                    }
                });
            });
    }

    // ---- System ----------------------------------------------------------

    fn system_page(&mut self, ui: &mut egui::Ui) {
        self.heading(ui, "This machine");
        let mut lines = self.ctx.specs.lines();
        // Which way title memory will go, from the setting as it is now.
        let um_setting =
            settings_io::value(&self.state, "unified_memory").unwrap_or_else(|| "auto".into());
        let (um_way, um_why) = crate::support::unified(&self.ctx.specs, &um_setting);
        lines.push((
            "Unified memory".into(),
            format!("{}: {um_why}", um_way.name()),
        ));
        let (hw, sw): (Vec<_>, Vec<_>) = lines.into_iter().partition(|(k, _)| {
            k.starts_with("CPU") || k.starts_with("Memory") || k.starts_with("GPU")
        });
        Self::kv_card(ui, "Hardware", &hw);
        ui.add_space(8.0);
        Self::kv_card(ui, "System and screen", &sw);
        ui.add_space(12.0);
        self.dump_card(ui);
        self.heading(ui, "Paths");
        let labels = [
            ("Dump folder", "The folder holding game_scarlett_master.exe"),
            ("victory.exe", "The runtime (release build)"),
            (
                "Diagnostics exe",
                "The diag build's victory.exe (for crash reports and profiles)",
            ),
            ("Source tree", "The repository, for the Build page"),
            (
                "Shader cache",
                "Windows: where the runtime keeps its caches (empty: its default)",
            ),
            (
                "Patched RADV",
                "Linux: the patched RADV's prefix or ICD .json, if not where play.sh looks",
            ),
        ];
        let shown = if cfg!(windows) { 5 } else { 6 };
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("paths")
                .num_columns(2)
                .spacing([14.0, 8.0])
                .show(ui, |ui| {
                    for (i, (label, help)) in labels.iter().enumerate().take(shown) {
                        ui.label(RichText::new(*label).color(TEXT))
                            .on_hover_text(*help);
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut self.edit[i])
                                .desired_width(ui.available_width().min(640.0))
                                .hint_text(*help),
                        );
                        theme::focus_ring(ui, &r);
                        ui.end_row();
                    }
                });
            ui.label(
                RichText::new(format!(
                    "Data folder (settings.cfg, launcher.toml): {}",
                    self.ctx.paths.data.display()
                ))
                .small()
                .color(MUTED),
            );
            ui.horizontal(|ui| {
                if self.button(ui, "Save paths").clicked() {
                    let p = |s: &String| (!s.trim().is_empty()).then(|| PathBuf::from(s.trim()));
                    self.ctx.cfg.game_dir = p(&self.edit[0]);
                    self.ctx.cfg.exe = p(&self.edit[1]);
                    self.ctx.cfg.diag_exe = p(&self.edit[2]);
                    self.ctx.cfg.source_dir = p(&self.edit[3]);
                    self.ctx.cfg.cache_dir = p(&self.edit[4]);
                    self.ctx.cfg.radv_icd = p(&self.edit[5]);
                    let res = self.ctx.cfg.save(&self.ctx.paths.data);
                    self.ctx.paths = config::Paths::resolve(&self.ctx.paths.data, &self.ctx.cfg);
                    let mut specs = crate::detect::detect(self.ctx.cfg.radv_icd.as_deref());
                    specs.fsr_libs = launch::fsr_libs(self.ctx.paths.exe.as_deref());
                    self.ctx.specs = specs;
                    self.rec = recommend::recommend(&self.ctx.specs);
                    match res {
                        Ok(()) if self.ctx.paths.game.is_none() => self.say(
                            ui,
                            "Saved, but that folder has no game_scarlett_master.exe.",
                            WARN,
                        ),
                        Ok(()) => self.say(ui, "Paths saved to launcher.toml.", GOOD),
                        Err(e) => self.say(ui, format!("Not saved: {e}"), BAD),
                    }
                }
                if self.button(ui, "Detect again").clicked() {
                    self.ctx.cfg = Config::load(&self.ctx.paths.data);
                    self.ctx.paths = config::Paths::resolve(&self.ctx.paths.data, &self.ctx.cfg);
                    let mut specs = crate::detect::detect(self.ctx.cfg.radv_icd.as_deref());
                    specs.fsr_libs = launch::fsr_libs(self.ctx.paths.exe.as_deref());
                    self.ctx.specs = specs;
                    self.rec = recommend::recommend(&self.ctx.specs);
                }
            });
        });
        ui.add_space(12.0);
        self.heading(ui, "Steam Deck mode");
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let choice = self.ctx.cfg.deck_mode;
                for (label, v) in [("Auto", None), ("On", Some(true)), ("Off", Some(false))] {
                    let sel = choice == v;
                    let b = egui::Button::new(RichText::new(label).color(if sel { Color32::WHITE } else { MUTED }))
                        .fill(if sel { theme::ACCENT_DIM } else { PANEL_HI })
                        .stroke(Stroke::new(1.0, if sel { ACCENT } else { BORDER }));
                    let r = ui.add(b);
                    theme::focus_ring(ui, &r);
                    if r.clicked() {
                        self.ctx.cfg.deck_mode = v;
                        let _ = self.ctx.cfg.save(&self.ctx.paths.data);
                        self.deck = v.unwrap_or(self.ctx.specs.deck.is_some());
                    }
                }
            });
            Self::muted(ui, "Big text, controller navigation, 1280x800. Auto: on when a Steam Deck is detected.");
            #[cfg(not(windows))]
            {
                ui.add_space(6.0);
                if self.button(ui, "Install desktop entry (for Steam: Add a Non-Steam Game)").clicked() {
                    match install_desktop_entry() {
                        Ok(p) => self.say(ui, format!("Written: {}", p.display()), GOOD),
                        Err(e) => self.say(ui, format!("Not written: {e}"), BAD),
                    }
                }
            }
        });
    }

    // ---- Build -----------------------------------------------------------

    fn build_page(&mut self, ui: &mut egui::Ui) {
        self.heading(ui, "Build from source");
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            match &self.ctx.paths.source {
                Some(t) => {
                    ui.label(format!("Source tree: {}", t.display()));
                    if let Some(v) = config::translator_version(t) {
                        Self::muted(ui, &format!("Translator version {v}"));
                    }
                }
                None => {
                    ui.label(
                        RichText::new("No source tree found. Set it on the System page.")
                            .color(WARN),
                    );
                }
            }
            ui.add_space(4.0);
            let (checking, tc) = {
                let b = self.build.lock().unwrap();
                (b.checking, b.toolchain.clone())
            };
            ui.horizontal(|ui| {
                if self
                    .button(
                        ui,
                        if checking {
                            "Checking..."
                        } else {
                            "Check toolchain"
                        },
                    )
                    .clicked()
                    && !checking
                {
                    self.check_toolchain(ui);
                }
                Self::muted(
                    ui,
                    if cfg!(windows) {
                        "cargo and the MSVC build tools"
                    } else {
                        "cargo-xwin, here or in a distrobox/toolbox"
                    },
                );
            });
            if let Some(tc) = &tc {
                let ok = |o: &Option<String>| {
                    o.clone().map_or(RichText::new("missing").color(BAD), |v| {
                        RichText::new(v).color(GOOD)
                    })
                };
                egui::Grid::new("tc")
                    .num_columns(2)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        ui.label("cargo");
                        ui.label(ok(&tc.cargo));
                        ui.end_row();
                        ui.label(if cfg!(windows) { "MSVC" } else { "cargo-xwin" });
                        ui.label(ok(&tc.cross));
                        ui.end_row();
                        if !tc.boxes.is_empty() {
                            ui.label("containers");
                            ui.label(tc.boxes.join(", "));
                            ui.end_row();
                        }
                    });
                for (what, fix) in &tc.missing {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("Missing {what}:")).color(WARN));
                        ui.label(RichText::new(fix).monospace().color(TEXT));
                        if ui.small_button("Copy").clicked() {
                            copy_out(ui.ctx(), fix.clone());
                        }
                    });
                }
            }
            if let Some(tc) = tc.as_ref().filter(|t| t.installable()) {
                ui.add_space(6.0);
                egui::Frame::new().fill(PANEL_HI).corner_radius(CornerRadius::same(6)).inner_margin(Margin::same(10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("Install toolchain").strong().color(TEXT));
                    if let Some(tree) = &self.ctx.paths.source {
                        for (n, (label, _)) in build::install_steps(tree, tc).iter().enumerate() {
                            ui.label(RichText::new(format!("{}. {label}", n + 1)).color(MUTED));
                        }
                    }
                    Self::muted(ui, "Downloads from rustup.rs, crates.io and your package manager (a few GB, many minutes). Nothing is installed until you press the button.");
                    let busy = self.build.lock().unwrap().running;
                    let r = ui.add_enabled(!busy && self.ctx.paths.source.is_some(), egui::Button::new(RichText::new("Download and install").strong().color(Color32::WHITE)).fill(ACCENT));
                    theme::focus_ring(ui, &r);
                    if r.clicked() {
                        self.start_install(ui);
                    }
                });
            }
            if !cfg!(windows) {
                let r = ui.checkbox(&mut self.xwin_licence, "I accept Microsoft's licence for the Windows SDK files cargo-xwin downloads (XWIN_ACCEPT_LICENSE=1)");
                theme::focus_ring(ui, &r);
            }
        });
        ui.add_space(10.0);
        let (running, ready, progress, result, errors) = {
            let b = self.build.lock().unwrap();
            (
                b.running,
                b.toolchain.as_ref().is_some_and(|t| t.ready()) && self.ctx.paths.source.is_some(),
                b.progress,
                b.result,
                b.lines
                    .iter()
                    .filter(|(l, k)| *k == LineKind::Error && l.starts_with("error"))
                    .count(),
            )
        };
        ui.columns(3, |cols| {
            for (col, profile) in cols.iter_mut().zip(Profile::ALL) {
                theme::card().show(col, |ui| {
                    ui.set_width(ui.available_width());
                    let r = ui.add_enabled(
                        !running && ready,
                        egui::Button::new(RichText::new(profile.label()).strong())
                            .min_size(Vec2::new(ui.available_width(), 34.0)),
                    );
                    theme::focus_ring(ui, &r);
                    if r.clicked() {
                        self.start_build(ui, profile);
                    }
                    ui.label(RichText::new(profile.description()).small().color(MUTED));
                });
            }
        });
        if !ready && !running {
            Self::muted(
                ui,
                "Check the toolchain first; the buttons wake up when nothing is missing.",
            );
        }
        ui.add_space(8.0);
        let unit = if self.build.lock().unwrap().installing {
            "step"
        } else {
            "crate"
        };
        if let Some((n, m)) = progress {
            let frac = if m > 0 { n as f32 / m as f32 } else { 0.0 };
            ui.add(
                egui::ProgressBar::new(frac)
                    .text(format!("{unit} {n} of {m}"))
                    .fill(ACCENT),
            );
        } else if running {
            ui.add(
                egui::ProgressBar::new(0.0)
                    .text("starting...")
                    .animate(true)
                    .fill(ACCENT),
            );
        }
        if let Some((profile, ok)) = result {
            if ok {
                ui.label(RichText::new(format!("{} finished.", profile.label())).color(GOOD));
                if self.warm_needed()
                    && profile != Profile::Diag
                    && self
                        .button(ui, "Warm shaders now (translator changed)")
                        .clicked()
                {
                    self.start(ui, Mode::Warm);
                }
            } else {
                ui.label(
                    RichText::new(format!(
                        "{} failed: {errors} error(s), shown in red below.",
                        profile.label()
                    ))
                    .color(BAD),
                );
            }
        }
        let b = self.build.lock().unwrap();
        if !b.lines.is_empty() {
            egui::Frame::new()
                .fill(Color32::from_rgb(0x0f, 0x0f, 0x13))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .stick_to_bottom(true)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (l, k) in b.lines.iter() {
                                let c = match k {
                                    LineKind::Error => BAD,
                                    LineKind::Warning => WARN,
                                    LineKind::Normal => MUTED,
                                };
                                ui.label(RichText::new(l).monospace().color(c));
                            }
                        });
                });
        }
    }

    // ---- Logs ------------------------------------------------------------

    fn log_files(&self) -> Vec<(&'static str, PathBuf)> {
        let dir = config::logs_dir();
        let mut v = vec![
            ("victory.log", dir.join("victory.log")),
            ("warm.log", dir.join("warm.log")),
        ];
        if !cfg!(windows) {
            v.push(("proton.log", dir.join("proton.log")));
        }
        if self.ctx.cfg.command().is_some() {
            let log = self
                .ctx
                .cfg
                .launch_log
                .clone()
                .unwrap_or_else(|| dir.join("command.log"));
            v.insert(0, ("launch command's log", log));
        }
        v
    }

    fn logs_page(&mut self, ui: &mut egui::Ui) {
        self.heading(ui, "Logs");
        let files = self.log_files();
        let (name, path) = files[self.log_file.min(files.len() - 1)].clone();
        if self.log_loaded.as_ref() != Some(&path) {
            self.log_text = logs::tail(&path, 4 << 20).unwrap_or_default();
            self.log_loaded = Some(path.clone());
        }
        ui.horizontal_wrapped(|ui| {
            for (i, (n, _)) in files.iter().enumerate() {
                let sel = i == self.log_file;
                let b = egui::Button::new(RichText::new(*n).color(if sel {
                    Color32::WHITE
                } else {
                    MUTED
                }))
                .fill(if sel { theme::ACCENT_DIM } else { PANEL_HI })
                .stroke(Stroke::new(1.0, if sel { ACCENT } else { BORDER }));
                let r = ui.add(b);
                theme::focus_ring(ui, &r);
                if r.clicked() {
                    self.log_file = i;
                    self.log_loaded = None;
                }
            }
            ui.separator();
            for f in Filter::ALL {
                let sel = f == self.filter;
                let b = egui::Button::new(RichText::new(f.label()).color(if sel {
                    Color32::WHITE
                } else {
                    MUTED
                }))
                .fill(if sel { theme::ACCENT_DIM } else { PANEL_HI })
                .stroke(Stroke::new(1.0, if sel { ACCENT } else { BORDER }));
                let r = ui.add(b);
                theme::focus_ring(ui, &r);
                if r.clicked() {
                    self.filter = f;
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if theme::accent_button(ui, "Copy for sharing", Vec2::new(170.0, 34.0), 15.0).clicked()
            {
                let report = self.report(name);
                copy_out(ui.ctx(), report);
                self.say(
                    ui,
                    "Report copied (home folder and user name taken out).",
                    GOOD,
                );
            }
            if self.button(ui, "Save report to file").clicked() {
                let report = self.report(name);
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let out = config::logs_dir().join(format!("victory-report-{secs}.md"));
                match std::fs::create_dir_all(config::logs_dir())
                    .and_then(|_| std::fs::write(&out, report))
                {
                    Ok(()) => self.say(ui, format!("Saved: {}", out.display()), GOOD),
                    Err(e) => self.say(ui, format!("Not saved: {e}"), BAD),
                }
            }
            if self.button(ui, "Open log folder").clicked() {
                open_folder(&config::logs_dir());
            }
            if self.button(ui, "Reload").clicked() {
                self.log_loaded = None;
            }
        });
        Self::muted(ui, &path.display().to_string());
        ui.add_space(6.0);
        let lines = logs::filter(&self.log_text, self.filter);
        egui::Frame::new()
            .fill(Color32::from_rgb(0x0f, 0x0f, 0x13))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if lines.is_empty() {
                    Self::muted(
                        ui,
                        match (self.log_text.is_empty(), self.filter) {
                            (true, _) => "No log yet: it appears after the first run.",
                            (_, Filter::Crash) => "No crash in this log.",
                            _ => "Nothing to show.",
                        },
                    );
                }
                let row = ui.text_style_height(&egui::TextStyle::Monospace);
                egui::ScrollArea::vertical()
                    .max_height(ui.available_height().max(360.0))
                    .stick_to_bottom(true)
                    .auto_shrink([false, true])
                    .show_rows(ui, row, lines.len(), |ui, range| {
                        for l in &lines[range] {
                            let c = if logs::is_error(l) || logs::is_crash(l) {
                                BAD
                            } else if logs::is_warning(l) {
                                WARN
                            } else {
                                MUTED
                            };
                            ui.label(RichText::new(*l).monospace().color(c));
                        }
                    });
            });
    }

    fn report(&self, log_name: &str) -> String {
        let changed = settings_io::changed(&self.state);
        let profile = match self.run.lock().unwrap().mode {
            Some(Mode::Diag(d)) if d.needs_diag_build() => format!("diag build ({})", d.label()),
            Some(Mode::Diag(d)) => format!("release build ({})", d.label()),
            _ => self
                .ctx
                .paths
                .exe
                .as_ref()
                .map(|e| {
                    e.parent()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "release".into())
                })
                .unwrap_or_else(|| "unknown".into()),
        };
        logs::report(
            &logs::ReportInput {
                hardware: &self.ctx.specs.lines(),
                changed: &changed,
                profile: &profile,
                log_name,
                log: &self.log_text,
            },
            &logs::Personal::here(),
        )
    }

    // ---- About -----------------------------------------------------------

    fn about_page(&mut self, ui: &mut egui::Ui) {
        self.heading(ui, "About");
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(TITLE).size(theme::Scale::new(self.deck).heading).strong().color(Color32::WHITE));
            Self::muted(ui, &format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.add_space(8.0);
            ui.label("Finds this machine's best settings, builds the runtime from source, and starts it: natively on Windows, through Proton on Linux and SteamOS.");
            ui.label("Settings are read and written with the runtime's own settings code: every setting and preset it knows appears here.");
            ui.add_space(8.0);
            Self::muted(ui, "Licence: GPL-3.0-or-later. Built with egui/eframe, gilrs, ureq/rustls and others (CREDITS.md).");
            Self::muted(ui, "No game files are included: it runs your own dump.");
        });
        ui.add_space(10.0);
        self.updates_card(ui);
    }

    fn updates_card(&mut self, ui: &mut egui::Ui) {
        let (checking, result) = {
            let u = self.update.lock().unwrap();
            (u.checking, u.result.clone())
        };
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Updates").strong().color(TEXT));
            ui.add_space(4.0);
            Self::muted(ui, &format!("From the public releases: {}", update::RELEASES_URL));
            match &self.install.1 {
                Install::Replaceable => Self::muted(ui, "Updates replace this launcher in place (the previous one is kept as .old); settings and saves are not touched."),
                Install::Manual(why) => {
                    ui.add(egui::Label::new(RichText::new(format!("Updates are shown with a download link, not installed: {why}.")).color(WARN)).wrap());
                }
            }
            ui.add_space(4.0);
            let mut auto = self.ctx.cfg.update_check != Some(false);
            let mut changed = false;
            if ui.checkbox(&mut auto, "Check for updates automatically (at most once a day)").changed() {
                self.ctx.cfg.update_check = Some(auto);
                changed = true;
            }
            let mut beta = update::Channel::from_config(self.ctx.cfg.update_channel.as_deref()) == update::Channel::Beta;
            if ui.checkbox(&mut beta, "Beta channel: include prereleases").changed() {
                self.ctx.cfg.update_channel = beta.then(|| "beta".to_owned());
                changed = true;
            }
            if changed {
                let _ = self.ctx.cfg.save(&self.ctx.paths.data);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = if checking { "Checking..." } else { "Check for updates" };
                if self.button(ui, label).clicked() && !checking {
                    let c = ui.ctx().clone();
                    self.check_update(&c, true);
                }
                if let Some(skip) = self.ctx.cfg.update_skip.clone()
                    && self.button(ui, &format!("Stop skipping {skip}")).clicked()
                {
                    self.ctx.cfg.update_skip = None;
                    let _ = self.ctx.cfg.save(&self.ctx.paths.data);
                }
            });
            if let Some((text, color)) = result {
                ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
            }
            if let Some(t) = self.ctx.cfg.update_last_check {
                let ago = update::now_secs().saturating_sub(t);
                let ago = if ago < 3600 {
                    format!("{} min ago", ago / 60)
                } else if ago < 172_800 {
                    format!("{} h ago", ago / 3600)
                } else {
                    format!("{} days ago", ago / 86_400)
                };
                Self::muted(ui, &format!("Last automatic check: {ago}."));
            }
        });
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for action in self.pad.poll(ctx, raw) {
            let i = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
            match action {
                gamepad::Action::PrevPage => {
                    self.page = Page::ALL[(i + Page::ALL.len() - 1) % Page::ALL.len()]
                }
                gamepad::Action::NextPage => self.page = Page::ALL[(i + 1) % Page::ALL.len()],
                gamepad::Action::Back => self.page = Page::Play,
                gamepad::Action::Play => {
                    self.page = Page::Play;
                    self.mode = Mode::Play;
                    // Pressed through the hero's button, so it goes the same way.
                    raw.events.push(egui::Event::Key {
                        key: egui::Key::F5,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.scale_applied != Some(self.deck) {
            theme::apply(&ctx, theme::Scale::new(self.deck));
            self.scale_applied = Some(self.deck);
        }
        self.settle_runs();
        self.settle_build();
        self.settle_update(ui);
        if let Some(path) = self.screenshot.clone() {
            self.shot_frames += 1;
            ctx.request_repaint();
            if self.shot_frames == 30 {
                let c = ctx.clone();
                ctx.request_screenshot(move |image| {
                    if let Err(e) = write_png(&path, &image) {
                        eprintln!("screenshot not written: {e}");
                    }
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                    c.request_repaint();
                });
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) && !self.run.lock().unwrap().running {
            self.start(ui, Mode::Play);
        }
        // Controllers are polled while the window is drawn.
        if self.deck || self.pad.connected {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
        let scale = theme::Scale::new(self.deck);
        egui::Panel::left("nav")
            .exact_size(scale.sidebar)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::SIDEBAR)
                    .inner_margin(Margin::symmetric(14, 16))
                    .stroke(Stroke::new(1.0, BORDER)),
            )
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(26, 20)),
            )
            .show(ui, |ui| {
                let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                if let Some(y) = self.shot_scroll.filter(|_| self.shot_frames > 5) {
                    area = area.vertical_scroll_offset(y);
                }
                area.show(ui, |ui| {
                        self.update_banner(ui);
                        self.runtime_card(ui);
                        match self.page {
                            Page::Play => self.play_page(ui),
                            Page::Settings => self.settings_page(ui),
                            Page::System => self.system_page(ui),
                            Page::Build => self.build_page(ui),
                            Page::Logs => self.logs_page(ui),
                            Page::About => self.about_page(ui),
                        }
                    });
            });
        // The toast.
        let now = ctx.input(|i| i.time);
        if let Some((text, color, until)) = self.toast.clone() {
            if now > until {
                self.toast = None;
            } else {
                egui::Area::new(egui::Id::unique("victory-launcher-toast"))
                    .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -24.0])
                    .show(&ctx, |ui| {
                        theme::card()
                            .stroke(Stroke::new(1.0, color))
                            .show(ui, |ui| {
                                ui.label(RichText::new(text).color(color));
                            });
                    });
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }
}

/// A button with a painted triangle (the default fonts have no arrows).
fn arrow_button(ui: &mut egui::Ui, left: bool) -> egui::Response {
    let h = ui.spacing().interact_size.y;
    let r = ui.add(
        egui::Button::new("")
            .min_size(Vec2::new(h * 1.3, h))
            .corner_radius(CornerRadius::same(6)),
    );
    let c = r.rect.center();
    let d = h * 0.2;
    let points = if left {
        vec![
            egui::pos2(c.x - d, c.y),
            egui::pos2(c.x + d * 0.7, c.y - d),
            egui::pos2(c.x + d * 0.7, c.y + d),
        ]
    } else {
        vec![
            egui::pos2(c.x + d, c.y),
            egui::pos2(c.x - d * 0.7, c.y - d),
            egui::pos2(c.x - d * 0.7, c.y + d),
        ]
    };
    let color = if r.hovered() || r.has_focus() {
        Color32::WHITE
    } else {
        TEXT
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
    theme::focus_ring(ui, &r);
    r
}

/// The release page in the browser (only ever the public repository's).
fn open_url(url: &str) {
    if !url.starts_with(update::REPO_URL) {
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

/// ~/.local/share/applications/victory-launcher.desktop, pointing at this
/// launcher: Steam's "Add a Non-Steam Game" lists it.
#[cfg(not(windows))]
fn install_desktop_entry() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = crate::detect::linux::data_home().join("applications");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("victory-launcher.desktop");
    let text = include_str!("../dist/victory-launcher.desktop").replace(
        "Exec=victory-launcher",
        &format!("Exec=\"{}\"", exe.display()),
    );
    std::fs::write(&path, text)?;
    Ok(path)
}

/// A PNG of a screenshot (`--screenshot`): RGBA, no filter, zlib.
fn write_png(path: &std::path::Path, image: &egui::ColorImage) -> std::io::Result<()> {
    use std::io::Write;
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let [w, h] = image.size;
    let rgba = image.as_raw();
    let mut raw = Vec::with_capacity((w * 4 + 1) * h);
    for row in rgba.chunks(w * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&raw)?;
    let idat = z.finish()?;
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend((w as u32).to_be_bytes());
    ihdr.extend((h as u32).to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}

/// Puts text on the clipboard: egui's own, and on Linux also `wl-copy` /
/// `xclip` where they are there (some desktops keep the window's offer only
/// while it has the keyboard; those tools keep the text after it goes).
fn copy_out(ctx: &egui::Context, text: String) {
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let tools: &[(&str, &[&str])] = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            &[("wl-copy", &[]), ("xclip", &["-selection", "clipboard"])]
        } else {
            &[("xclip", &["-selection", "clipboard"]), ("xsel", &["--clipboard", "--input"])]
        };
        for (tool, args) in tools {
            if let Ok(mut child) = Command::new(tool).args(*args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                if let Some(mut input) = child.stdin.take() {
                    let _ = input.write_all(text.as_bytes());
                }
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                break;
            }
        }
    }
    ctx.copy_text(text);
}
