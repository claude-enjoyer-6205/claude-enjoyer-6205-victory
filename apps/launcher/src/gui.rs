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
use crate::{Cli, TITLE, gamepad, settings_io};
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

pub struct App {
    ctx: crate::Context,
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
        Box::new(move |_cc| Ok(Box::new(App::new(ctx, deck, page)))),
    )
    .map_err(|e| anyhow::anyhow!("the window could not open: {e}"))
}

impl App {
    fn new(ctx: crate::Context, deck: bool, page: Page) -> App {
        let rec = recommend::recommend(&ctx.specs);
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
        }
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
        std::thread::spawn(move || {
            let push = |line: String| {
                status.lock().unwrap().lines.push(line);
                egui_ctx.request_repaint();
            };
            let result = launch::run(&plan, &handle, |e| match e {
                launch::Event::Started { pid } => push(format!("Running (pid {pid})")),
                launch::Event::Exited { code, seconds } => push(format!(
                    "Exited after {seconds} s with {}",
                    code.map_or("no code".into(), |c| format!("code {c}"))
                )),
                launch::Event::Restarting { count } => {
                    push(format!("Auto restart {count}: applying changed settings"))
                }
                launch::Event::Failed(m) => push(m),
            });
            let mut s = status.lock().unwrap();
            s.running = false;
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
                    let crash = r.log.as_deref().and_then(crash_line);
                    let (t, c) = match code {
                        _ if crash.is_some() => (format!("Crashed: {} (see Logs)", crash.unwrap_or_default()), WARN),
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
        let lines = self.ctx.specs.lines();
        let (hw, sw): (Vec<_>, Vec<_>) = lines.into_iter().partition(|(k, _)| {
            k.starts_with("CPU") || k.starts_with("Memory") || k.starts_with("GPU")
        });
        Self::kv_card(ui, "Hardware", &hw);
        ui.add_space(8.0);
        Self::kv_card(ui, "System and screen", &sw);
        ui.add_space(12.0);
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
            Self::muted(ui, "Licence: GPL-3.0-or-later. Built with egui/eframe and gilrs.");
            Self::muted(ui, "No game files are included: it runs your own dump.");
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
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.page {
                        Page::Play => self.play_page(ui),
                        Page::Settings => self.settings_page(ui),
                        Page::System => self.system_page(ui),
                        Page::Build => self.build_page(ui),
                        Page::Logs => self.logs_page(ui),
                        Page::About => self.about_page(ui),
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

/// The game's crash line in the tail of its log, if it crashed: a wrapper
/// script may still exit with 0 (an unhandled exception, a lost device, a
/// panic).
fn crash_line(log: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(log).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(256 * 1024))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .rev()
        .find(|l| {
            l.contains("unhandled exception") || l.contains("panicked at") || l.contains("device removed") || l.contains("0x887A0005")
        })
        .map(|l| {
            let l = l.trim();
            let l = l.split("VIctory: ").last().unwrap_or(l);
            l.chars().take(90).collect()
        })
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
