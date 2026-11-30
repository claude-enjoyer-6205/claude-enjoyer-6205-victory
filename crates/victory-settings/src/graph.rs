//! The performance overlay over the top left of the frame (`perf_graph`,
//! `VICTORY_PERF_GRAPH`): a dark box with the frame rate in large figures,
//! the frame times, frame generation (off, or the frames a second rendered
//! and shown) and a bar graph of recent frames, then the graphics card,
//! its memory, the processor with a bar for each of its logical cores, and
//! the memory of the run and of the PC.
//!
//! The frame times come from [`record_frame`] (every present). Everything
//! else is a [`Machine`] the renderer measures and hands to [`refresh`] at
//! most four times a second; a figure it could not get is `None` and left
//! out of the box, never shown as a made-up number. [`refresh`] paints the
//! picture once; a frame only copies the latest ([`picture`]).
//!
//! The picture is made of numbers into [`PALETTE`], one a pixel.
//!
//! The layout follows a fork's diagnostics HUD (labels in blue, values in
//! white, the frame rate green, yellow or orange by speed).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::font::{GLYPH, glyph};
use crate::menu::Picture;

/// Frames kept: one bar each, as many as the graph has room for. The frame
/// rate's average, the slowest 1% and the longest frame are over these too.
pub const FRAMES: usize = ((WIDTH - 2 * GRAPH_X) as usize - 4) / BAR as usize;

/// The box in dots (a dot is one pixel, two from 2560 pixels across).
const WIDTH: u32 = 664;
const HEIGHT: u32 = 356;
/// Left margin of the text, and the x where values after a label start.
const LEFT: u32 = 14;
const VALUES: u32 = 104;
/// The graph's left edge and top, its height, and a bar's width (a gap of
/// one dot included).
const GRAPH_X: u32 = 12;
const GRAPH_Y: u32 = 108;
const GRAPH_H: u32 = 76;
const BAR: u32 = 3;
/// The core bars' top and height.
const CORES_Y: u32 = 282;
const CORES_H: u32 = 22;
/// The most core bars drawn.
const MOST_CORES: usize = 64;

/// Colours of the picture, as sRGB red, green, blue.
pub const PALETTE: [[u8; 3]; 16] = [
    [18, 20, 25],    // paper
    [56, 62, 74],    // border
    [11, 13, 17],    // the graph's paper
    [44, 48, 58],    // the graph's lines
    [112, 62, 34],   // a bar's body
    [34, 38, 46],    // an empty core bar
    [88, 212, 232],  // a core's use
    [116, 178, 252], // a core's use, 85% or more
    [108, 178, 252], // label
    [240, 243, 248], // value
    [170, 178, 192], // muted text
    [96, 104, 118],  // separator
    [138, 236, 72],  // green
    [245, 208, 66],  // yellow
    [246, 134, 54],  // orange
    [242, 76, 66],   // red
];
const PAPER: u8 = 0;
const BORDER: u8 = 1;
const GRAPH_PAPER: u8 = 2;
const GRID: u8 = 3;
const BODY: u8 = 4;
const CORE_EMPTY: u8 = 5;
const CORE: u8 = 6;
const CORE_FULL: u8 = 7;
const LABEL: u8 = 8;
const VALUE: u8 = 9;
const MUTED: u8 = 10;
const SEP: u8 = 11;
const GREEN: u8 = 12;
const YELLOW: u8 = 13;
const ORANGE: u8 = 14;
const RED: u8 = 15;

/// What the renderer measured for the box; `None` (or empty) when it could
/// not tell. Per-frame figures are averages over the frames since the last
/// [`refresh`].
#[derive(Clone, Debug, Default)]
pub struct Machine {
    /// The size of what is shown (the swap chain's), and of the frame the
    /// title rendered when that is known and differs.
    pub output: Option<(u32, u32)>,
    pub render: Option<(u32, u32)>,
    /// Draws a frame, and draws dropped (no host pipeline) a frame.
    pub draws: Option<f64>,
    pub dropped: Option<f64>,
    /// Ms a frame preparing submissions, and waiting for the card to run them.
    pub prepare_ms: Option<f64>,
    pub gpu_ms: Option<f64>,
    /// How busy the card was, in percent.
    pub gpu_busy: Option<f64>,
    /// Of the preparing, ms a frame: title memory copies, textures; and ms
    /// copying back what shaders wrote.
    pub copies_ms: Option<f64>,
    pub textures_ms: Option<f64>,
    pub back_ms: Option<f64>,
    /// The graphics card's name, and its memory in bytes: the card's own in
    /// use, the card's own budget, the PC's memory shared with it in use.
    pub gpu_name: Option<String>,
    pub vram: Option<[u64; 3]>,
    /// The processor's name, its use in percent, and each logical core's.
    pub cpu_name: Option<String>,
    pub cpu_busy: Option<f64>,
    pub cores: Vec<f64>,
    /// The run's memory in bytes: committed privately, and in physical memory.
    pub process: Option<[u64; 2]>,
    /// The PC's memory in bytes: physical in use, physical in all, committed.
    pub ram: Option<[u64; 3]>,
    /// Frame generation, if the renderer can tell.
    pub frame_gen: Option<FrameGen>,
}

/// Frame generation as the renderer has it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameGen {
    /// Frames shown for each rendered one (0: off).
    pub multiplier: u32,
    /// Frames a second shown (rendered and generated) over the same time,
    /// if the presenter of generated frames counted any yet.
    pub shown_fps: Option<f64>,
}

/// Frame times kept, and the frames shown since the last refresh with the
/// ms they took.
struct Times {
    kept: VecDeque<f32>,
    since: (u32, f64),
}

static TIMES: Mutex<Times> = Mutex::new(Times { kept: VecDeque::new(), since: (0, 0.0) });
static PAINTED: Mutex<Option<Arc<Picture>>> = Mutex::new(None);
static REVISION: AtomicU64 = AtomicU64::new(0);

/// Whether the overlay is on (read live): `1` compact, `2` full. Also while
/// a [`notice`] is shown, whatever the setting.
pub fn enabled() -> bool {
    mode() != 0 || noticed().is_some()
}

/// How long a [`notice`] stays on the screen.
const NOTICE_TIME: std::time::Duration = std::time::Duration::from_secs(45);

static NOTICE: Mutex<Option<(std::time::Instant, Vec<String>)>> = Mutex::new(None);

/// Shows `lines` in red under the box (alone if the overlay is off) for
/// [`NOTICE_TIME`]: something wrong the player has to know and the log
/// alone would not tell them, such as game files that cannot be read. The
/// first notice of a run is the one shown; later ones are left to the log.
pub fn notice(lines: &[&str]) {
    let mut held = NOTICE.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        *held = Some((std::time::Instant::now(), lines.iter().map(|l| (*l).to_owned()).collect()));
    }
}

/// The notice's lines while it is to be shown.
fn noticed() -> Option<Vec<String>> {
    let held = NOTICE.lock().unwrap_or_else(|e| e.into_inner());
    held.as_ref().filter(|(since, _)| since.elapsed() < NOTICE_TIME).map(|(_, lines)| lines.clone())
}

/// `canvas` with `lines` in red in a box of their own under it.
fn with_notice(canvas: Option<Canvas>, lines: &[String]) -> Canvas {
    let letters = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as u32;
    let (above_w, above_h) = canvas.as_ref().map_or((0, 0), |c| (c.w, c.h));
    let w = above_w.max(letters * 12 + 16);
    let box_h = lines.len() as u32 * 20 + 10;
    let mut c = Canvas { dots: vec![PAPER; (w * (above_h + box_h)) as usize], w, h: above_h + box_h };
    if let Some(above) = canvas {
        for (y, row) in above.dots.chunks_exact(above.w as usize).enumerate() {
            let at = y * w as usize;
            c.dots[at..at + row.len()].copy_from_slice(row);
        }
    }
    c.border(0, above_h, w, box_h, RED);
    for (i, line) in lines.iter().enumerate() {
        c.text(8, above_h + 6 + i as u32 * 20, 2, RED, line);
    }
    c
}

fn mode() -> u64 {
    static ON: crate::Cached = crate::Cached::new();
    ON.get("VICTORY_PERF_GRAPH", |v| match v {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    })
}

/// A frame was shown, `ms` after the one before.
pub fn record_frame(ms: f32) {
    let mut times = TIMES.lock().unwrap_or_else(|e| e.into_inner());
    if times.kept.len() == FRAMES {
        times.kept.pop_front();
    }
    times.kept.push_back(ms);
    times.since.0 += 1;
    times.since.1 += f64::from(ms);
}

/// The latest picture, while the overlay is on and one was painted.
pub fn picture() -> Option<Arc<Picture>> {
    if !enabled() {
        return None;
    }
    PAINTED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Forgets the picture (the overlay was turned off): the next one shown is
/// painted afresh.
pub fn clear() {
    PAINTED.lock().unwrap_or_else(|e| e.into_inner()).take();
    TIMES.lock().unwrap_or_else(|e| e.into_inner()).since = (0, 0.0);
}

/// Paints the picture from the frames shown and `machine`, for a frame
/// `width` pixels across.
pub fn refresh(machine: &Machine, width: usize) {
    let (kept, since) = {
        let mut times = TIMES.lock().unwrap_or_else(|e| e.into_inner());
        let kept: Vec<f32> = times.kept.iter().copied().collect();
        (kept, std::mem::replace(&mut times.since, (0, 0.0)))
    };
    let Some(figures) = Figures::of(&kept, since) else {
        return;
    };
    let canvas = match mode() {
        0 => None,
        2 => Some(paint(&figures, machine, &kept)),
        _ => Some(paint_compact(&figures, machine, &kept)),
    };
    let canvas = match (canvas, noticed()) {
        (canvas, Some(lines)) => with_notice(canvas, &lines),
        (Some(canvas), None) => canvas,
        (None, None) => return,
    };
    let scale = scale(width);
    let (w, h) = (canvas.w as usize, canvas.h as usize);
    let dots = canvas.dots;
    let mut pixels = Vec::with_capacity(w * h * scale * scale);
    for row in dots.chunks_exact(w) {
        let start = pixels.len();
        pixels.extend(row.iter().flat_map(|d| std::iter::repeat_n(*d, scale)));
        for _ in 1..scale {
            pixels.extend_from_within(start..start + w * scale);
        }
    }
    let revision = REVISION.fetch_add(1, Ordering::Relaxed) + 1;
    let picture = Picture { width: w * scale, height: h * scale, pixels, revision };
    *PAINTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(picture));
}

/// Pixels a dot for a frame `width` pixels across.
fn scale(width: usize) -> usize {
    if width >= 2560 { 2 } else { 1 }
}

/// The frame-time figures.
#[derive(Clone, Copy, Debug)]
struct Figures {
    /// Frames a second and ms a frame since the last refresh.
    fps_now: f64,
    frame_ms: f64,
    /// Over the frames kept: frames a second, the frame rate of the slowest
    /// 1%, the longest frame in ms.
    fps_average: f64,
    low_fps: f64,
    max_ms: f64,
}

impl Figures {
    fn of(kept: &[f32], (frames, ms): (u32, f64)) -> Option<Figures> {
        if kept.is_empty() || frames == 0 || ms <= 0.0 {
            return None;
        }
        let mut sorted = kept.to_vec();
        sorted.sort_by(|a, b| b.total_cmp(a));
        let slowest = f64::from(sorted[(sorted.len() / 100).min(sorted.len() - 1)]);
        let total: f64 = kept.iter().map(|t| f64::from(*t)).sum();
        let frame_ms = ms / f64::from(frames);
        Some(Figures {
            fps_now: fps(frame_ms),
            frame_ms,
            fps_average: fps(total / kept.len() as f64),
            low_fps: fps(slowest),
            max_ms: f64::from(sorted[0]),
        })
    }
}

fn fps(ms: f64) -> f64 {
    1000.0 / ms.max(0.001)
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1u32 << 30)
}

/// The box's texts; `None` for a line with nothing known.
#[derive(Debug, Default, PartialEq)]
struct Texts {
    fps: String,
    average: String,
    sizes: String,
    times: String,
    frame_gen: Option<String>,
    gpu: Option<String>,
    vram: Option<String>,
    parts: Option<String>,
    cpu: Option<String>,
    run: Option<String>,
    ram: Option<String>,
}

/// Letters of a line at the left margin, and of one after a label.
const LINE: usize = ((WIDTH - 2 * LEFT) / 12) as usize;
const VALUE_LINE: usize = ((WIDTH - VALUES - LEFT) / 12) as usize;

/// `parts` joined with separators, or `None` if there are none.
fn joined(parts: &[Option<String>]) -> Option<String> {
    let parts: Vec<&str> = parts.iter().flatten().map(String::as_str).collect();
    (!parts.is_empty()).then(|| parts.join(" | "))
}

/// A name and a percentage after it, the name cut to leave the percentage room.
fn named(name: Option<&str>, busy: Option<f64>) -> Option<String> {
    let busy = busy.map(|b| format!(" {b:.0}%"));
    let room = VALUE_LINE - busy.as_ref().map_or(0, String::len);
    let name = name.map(|n| n.chars().take(room).collect::<String>().trim_end().to_owned());
    match (name, busy) {
        (None, None) => None,
        (name, busy) => Some(format!("{}{}", name.unwrap_or_default(), busy.unwrap_or_default()).trim().to_owned()),
    }
}

fn texts(f: &Figures, m: &Machine) -> Texts {
    let size = |(w, h): (u32, u32)| format!("{w}X{h}");
    let sizes = m.output.map(|output| match m.render.filter(|r| *r != output) {
        Some(render) => format!("{}>{}", size(render), size(output)),
        None => size(output),
    });
    Texts {
        fps: format!("{:.0} FPS", f.fps_now.round()),
        average: format!("AVG {:.1}", f.fps_average),
        sizes: joined(&[sizes, m.draws.map(|d| format!("{d:.0} DRAWS")), m.gpu_ms.map(|g| format!("GPU {g:.1}MS"))])
            .unwrap_or_default(),
        times: joined(&[
            Some(format!("FRAME {:.1}", f.frame_ms)),
            m.prepare_ms.map(|s| format!("SUB {s:.1}")),
            Some(format!("1% {:.0}", f.low_fps)),
            Some(format!("MAX {:.0}", f.max_ms)),
        ])
        .unwrap_or_default(),
        // The rendered rate is that of our presents (the large figure); the
        // shown one is counted by the presenter of generated frames, or,
        // before it counted any, an estimate marked with `~`.
        frame_gen: m.frame_gen.map(|g| match g.multiplier {
            0 => "FRAME GEN OFF".to_owned(),
            x => format!(
                "FRAME GEN {x}X | RENDERED {:.1} FPS | SHOWN {}",
                f.fps_now,
                match g.shown_fps {
                    Some(shown) => format!("{shown:.1} FPS"),
                    None => format!("~{:.1} FPS", f.fps_now * f64::from(x)),
                }
            ),
        }),
        gpu: named(m.gpu_name.as_deref(), m.gpu_busy),
        vram: m.vram.map(|[used, budget, shared]| format!("{:.1}/{:.1} GB | SHR {:.1} GB", gb(used), gb(budget), gb(shared))),
        parts: joined(&[
            m.copies_ms.map(|v| format!("CP {v:.1}")),
            m.textures_ms.map(|v| format!("TX {v:.1}")),
            m.back_ms.map(|v| format!("BK {v:.1}")),
        ])
        .map(|line| format!("{line} MS")),
        cpu: named(m.cpu_name.as_deref(), m.cpu_busy),
        run: joined(&[
            m.process.map(|[private, working]| format!("PRIV {:.1} | WS {:.1} GB", gb(private), gb(working))),
            m.dropped.map(|d| format!("DROP {d:.0}")),
        ]),
        ram: m.ram.map(|[used, total, commit]| format!("{:.1}/{:.1} GB | CMT {:.1}", gb(used), gb(total), gb(commit))),
    }
}

fn fps_colour(fps: f64) -> u8 {
    if fps >= 25.0 {
        GREEN
    } else if fps >= 14.0 {
        YELLOW
    } else {
        ORANGE
    }
}

fn frame_colour(ms: f32) -> u8 {
    if ms <= 38.0 {
        GREEN
    } else if ms <= 72.0 {
        YELLOW
    } else if ms <= 115.0 {
        ORANGE
    } else {
        RED
    }
}

/// The time a full bar stands for: the first of these steps that holds
/// every frame kept but the few slowest, so that the bars fill the graph
/// at any frame rate.
fn full_ms(kept: &[f32]) -> f32 {
    let mut sorted = kept.to_vec();
    sorted.sort_by(|a, b| b.total_cmp(a));
    let near_top = sorted.get((sorted.len() / 50).min(sorted.len().saturating_sub(1))).copied().unwrap_or(0.0);
    [20.0, 40.0, 70.0, 100.0, 150.0, 200.0, 300.0, 500.0, 1000.0, 2000.0, 5000.0]
        .into_iter()
        .find(|step| near_top * 1.15 <= *step)
        .unwrap_or(10000.0)
}

/// Dots of the box, `WIDTH` by `HEIGHT`, as palette numbers.
struct Canvas {
    dots: Vec<u8>,
    /// Its size in dots.
    w: u32,
    h: u32,
}

impl Canvas {
    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, ink: u8) {
        let x1 = (x + w).min(self.w) as usize;
        let y1 = (y + h).min(self.h) as usize;
        let x0 = (x as usize).min(x1);
        for row in (y as usize).min(y1)..y1 {
            let at = row * self.w as usize;
            self.dots[at + x0..at + x1].fill(ink);
        }
    }

    fn border(&mut self, x: u32, y: u32, w: u32, h: u32, ink: u8) {
        self.rect(x, y, w, 1, ink);
        self.rect(x, y + h - 1, w, 1, ink);
        self.rect(x, y, 1, h, ink);
        self.rect(x + w - 1, y, 1, h, ink);
    }

    /// `text` in capitals with its top left at (`x`, `y`), `px` dots a dot
    /// of a letter; the x after it.
    fn text(&mut self, mut x: u32, y: u32, px: u32, ink: u8, text: &str) -> u32 {
        for c in text.chars() {
            for (row, bits) in glyph(c.to_ascii_uppercase()).iter().enumerate() {
                for col in 0..GLYPH.0 as u32 {
                    if bits & (0x10 >> col) != 0 {
                        self.rect(x + col * px, y + row as u32 * px, px, px, ink);
                    }
                }
            }
            x += (GLYPH.0 as u32 + 1) * px;
        }
        x
    }

    /// `text` at twice the size, at most `letters` of it, with each `|` in
    /// the separators' colour.
    fn line(&mut self, mut x: u32, y: u32, ink: u8, text: &str, letters: usize) {
        let text: String = text.chars().take(letters).collect();
        for (i, part) in text.split('|').enumerate() {
            if i > 0 {
                x = self.text(x, y, 2, SEP, "|");
            }
            x = self.text(x, y, 2, ink, part);
        }
    }

    /// A label and the value after it.
    fn labelled(&mut self, y: u32, label: &str, value: &str, ink: u8) {
        self.text(LEFT, y, 2, LABEL, label);
        self.line(VALUES, y, ink, value, VALUE_LINE);
    }
}

/// The text under the bars, saying what they are.
fn legend(full: f32) -> String {
    format!("ONE BAR PER FRAME, NEWEST AT RIGHT, TALLER = SLOWER; TOP = {full:.0} MS")
}

/// The compact overlay (`perf_graph = on`): one line of the frame rate,
/// frame time, the card's time and the slowest 1%, a line of frame
/// generation while it runs, and a strip of the last frames' times; about a
/// sixth of the full one's area.
const COMPACT_W: u32 = 420;
const COMPACT_STRIP: u32 = 26;

fn paint_compact(f: &Figures, m: &Machine, kept: &[f32]) -> Canvas {
    let shows_fg = m.frame_gen.is_some_and(|g| g.multiplier > 0);
    let strip_y = if shows_fg { 46 } else { 26 };
    let h = strip_y + COMPACT_STRIP + 6;
    let mut c = Canvas { dots: vec![PAPER; (COMPACT_W * h) as usize], w: COMPACT_W, h };
    c.border(0, 0, COMPACT_W, h, BORDER);
    let letters = ((COMPACT_W - 16) / 12) as usize;
    let x = c.text(8, 6, 2, fps_colour(f.fps_now), &format!("{:.0} FPS", f.fps_now.round()));
    let rest = joined(&[
        Some(format!(" {:.1}MS", f.frame_ms)),
        m.gpu_ms.map(|g| format!("GPU {g:.1}")),
        Some(format!("1% {:.0}", f.low_fps)),
    ])
    .unwrap_or_default();
    c.line(x, 6, VALUE, &rest, letters.saturating_sub(((x - 8) / 12) as usize));
    if let Some(g) = m.frame_gen.filter(|g| g.multiplier > 0) {
        let shown = g.shown_fps.map_or_else(|| format!("~{:.0}", f.fps_now * f64::from(g.multiplier)), |s| format!("{s:.0}"));
        c.line(8, 26, MUTED, &format!("FG {}X | SHOWN {shown} FPS", g.multiplier), letters);
    }
    let (gx, gy, gw, gh) = (6, strip_y, COMPACT_W - 12, COMPACT_STRIP);
    c.rect(gx, gy, gw, gh, GRAPH_PAPER);
    let full = full_ms(kept);
    let high = |ms: f32| ((ms / full).clamp(0.0, 1.0) * (gh - 2) as f32) as u32;
    let slots = ((gw - 2) / 2) as usize;
    let shown = &kept[kept.len().saturating_sub(slots)..];
    let first = gx + gw - 1 - shown.len() as u32 * 2;
    for (i, &ms) in shown.iter().enumerate() {
        let bar = high(ms).max(1);
        c.rect(first + i as u32 * 2, gy + gh - 1 - bar, 1, bar, frame_colour(ms));
    }
    c
}

fn paint(f: &Figures, m: &Machine, kept: &[f32]) -> Canvas {
    let mut c = Canvas { dots: vec![PAPER; (WIDTH * HEIGHT) as usize], w: WIDTH, h: HEIGHT };
    c.border(0, 0, WIDTH, HEIGHT, BORDER);
    let t = texts(f, m);

    // The frame rate now, large, and the average at the right.
    c.text(LEFT, 10, 4, fps_colour(f.fps_now), &t.fps);
    c.text(WIDTH - LEFT - t.average.len() as u32 * 12, 22, 2, MUTED, &t.average);
    c.line(LEFT, 46, VALUE, &t.sizes, LINE);
    c.line(LEFT, 66, MUTED, &t.times, LINE);
    if let Some(frame_gen) = &t.frame_gen {
        c.line(LEFT, 86, VALUE, frame_gen, LINE);
    }

    // The bars, newest at the right, over lines at 60, 30 and 15 fps.
    let (gx, gy, gw, gh) = (GRAPH_X, GRAPH_Y, WIDTH - 2 * GRAPH_X, GRAPH_H);
    c.rect(gx, gy, gw, gh, GRAPH_PAPER);
    c.border(gx, gy, gw, gh, BORDER);
    let full = full_ms(kept);
    let high = |ms: f32| ((ms / full).clamp(0.0, 1.0) * (gh - 4) as f32) as u32;
    for (ms, label) in [(1000.0 / 60.0, "60 FPS"), (1000.0 / 30.0, "30 FPS"), (1000.0 / 15.0, "15 FPS")] {
        if ms < full * 0.9 && high(ms) >= 9 {
            let y = gy + gh - 2 - high(ms);
            c.rect(gx + 1, y, gw - 2, 1, GRID);
            c.text(gx + 4, y - 8, 1, MUTED, label);
        }
    }
    let slots = ((gw - 4) / BAR) as usize;
    let shown = &kept[kept.len().saturating_sub(slots)..];
    let first = gx + gw - 2 - shown.len() as u32 * BAR;
    for (i, &ms) in shown.iter().enumerate() {
        let h = high(ms).max(2);
        let (x, y) = (first + i as u32 * BAR, gy + gh - 2 - h);
        // A body and a coloured cap; a slow frame coloured whole.
        let cap = if ms > 72.0 { h } else { h.min(5) };
        c.rect(x, y + cap, BAR - 1, h - cap, BODY);
        c.rect(x, y, BAR - 1, cap, frame_colour(ms));
    }
    c.text(LEFT, gy + gh + 4, 1, MUTED, &legend(full));

    if let Some(gpu) = &t.gpu {
        c.labelled(202, "GPU", gpu, VALUE);
    }
    if let Some(vram) = &t.vram {
        let nearly_full = m.vram.is_some_and(|[used, budget, _]| budget > 0 && used as f64 >= budget as f64 * 0.92);
        c.labelled(222, "VRAM", vram, if nearly_full { ORANGE } else { VALUE });
    }
    if let Some(parts) = &t.parts {
        c.line(LEFT, 242, MUTED, parts, LINE);
    }
    if let Some(cpu) = &t.cpu {
        c.labelled(262, "CPU", cpu, VALUE);
    }
    let cores = &m.cores[..m.cores.len().min(MOST_CORES)];
    if !cores.is_empty() {
        let (area, gap) = (WIDTH - VALUES - LEFT, 2);
        let w = ((area + gap) / cores.len() as u32).saturating_sub(gap).max(2);
        for (i, &busy) in cores.iter().enumerate() {
            let x = VALUES + i as u32 * (w + gap);
            c.rect(x, CORES_Y, w, CORES_H, CORE_EMPTY);
            let h = ((busy / 100.0).clamp(0.0, 1.0) * f64::from(CORES_H)).round() as u32;
            c.rect(x, CORES_Y + CORES_H - h, w, h, if busy >= 85.0 { CORE_FULL } else { CORE });
        }
    }
    if let Some(run) = &t.run {
        c.labelled(312, "VICTORY", run, VALUE);
    }
    if let Some(ram) = &t.ram {
        c.labelled(332, "RAM", ram, VALUE);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_machine() -> Machine {
        Machine {
            output: Some((2560, 1440)),
            render: Some((1280, 720)),
            draws: Some(8104.0),
            dropped: Some(114.0),
            prepare_ms: Some(35.6),
            gpu_ms: Some(38.4),
            gpu_busy: Some(72.0),
            copies_ms: Some(2.5),
            textures_ms: Some(4.9),
            back_ms: Some(0.7),
            gpu_name: Some("SOME GRAPHICS CARD WITH A VERY LONG NAME INDEED".into()),
            vram: Some([10 << 30, 12 << 30, 9 << 30]),
            cpu_name: Some("SOME PROCESSOR".into()),
            cpu_busy: Some(78.0),
            cores: vec![60.0, 40.0, 90.0, 20.0],
            process: Some([28 << 30, 20 << 30]),
            ram: Some([40 << 30, 61 << 30, 59 << 30]),
            frame_gen: Some(FrameGen { multiplier: 2, shown_fps: Some(38.6) }),
        }
    }

    #[test]
    fn the_box_is_drawn_from_the_frames_shown_and_fits() {
        for ms in [100.0, 200.0, 150.0, 20.0] {
            record_frame(ms);
        }
        // Off unless the setting says so: drawn here as if full.
        // SAFETY: the test's own process; nothing else reads it meanwhile.
        unsafe { std::env::set_var("VICTORY_PERF_GRAPH", "2") };
        refresh(&full_machine(), 1280);
        let small = picture().expect("on");
        assert_eq!(small.pixels.len(), small.width * small.height);
        // It fits at (8, 8) of 1280x720, and twice the size of 2560x1440.
        assert!(small.width + 8 <= 1280 && small.height + 8 <= 720, "{}x{}", small.width, small.height);
        for ink in [PAPER, BORDER, LABEL, VALUE, MUTED, SEP, CORE, CORE_FULL, GRAPH_PAPER] {
            assert!(small.pixels.contains(&ink), "{ink}");
        }
        record_frame(30.0);
        refresh(&full_machine(), 2560);
        let large = picture().expect("on");
        assert!(large.revision > small.revision);
        assert_eq!((large.width, large.height), (small.width * 2, small.height * 2));
        assert!(large.width + 8 <= 2560 && large.height + 8 <= 1440);
        assert!(usize::from(*large.pixels.iter().max().unwrap()) < PALETTE.len());
    }

    #[test]
    fn the_figures_are_over_the_frames_kept_and_since_the_last_look() {
        let f = Figures::of(&[20.0, 40.0, 100.0, 40.0], (2, 50.0)).unwrap();
        assert_eq!(f.frame_ms, 25.0);
        assert_eq!(f.fps_now, 40.0);
        assert_eq!(f.fps_average, 20.0);
        assert_eq!(f.max_ms, 100.0);
        assert_eq!(f.low_fps, 10.0);
        assert!(Figures::of(&[20.0], (0, 0.0)).is_none());
    }

    #[test]
    fn every_figure_is_named_and_fits_its_line() {
        let f = Figures { fps_now: 19.4, frame_ms: 53.0, fps_average: 18.9, low_fps: 7.2, max_ms: 88.4 };
        let t = texts(&f, &full_machine());
        assert_eq!(t.fps, "19 FPS");
        assert_eq!(t.average, "AVG 18.9");
        assert_eq!(t.sizes, "1280X720>2560X1440 | 8104 DRAWS | GPU 38.4MS");
        assert_eq!(t.times, "FRAME 53.0 | SUB 35.6 | 1% 7 | MAX 88");
        assert_eq!(t.frame_gen.as_deref(), Some("FRAME GEN 2X | RENDERED 19.4 FPS | SHOWN 38.6 FPS"));
        assert_eq!(t.vram.as_deref(), Some("10.0/12.0 GB | SHR 9.0 GB"));
        assert_eq!(t.parts.as_deref(), Some("CP 2.5 | TX 4.9 | BK 0.7 MS"));
        assert_eq!(t.cpu.as_deref(), Some("SOME PROCESSOR 78%"));
        assert_eq!(t.run.as_deref(), Some("PRIV 28.0 | WS 20.0 GB | DROP 114"));
        assert_eq!(t.ram.as_deref(), Some("40.0/61.0 GB | CMT 59.0"));
        // A long name is cut, the percentage kept.
        let gpu = t.gpu.unwrap();
        assert!(gpu.ends_with(" 72%") && gpu.len() <= VALUE_LINE, "{gpu}");
        assert!(t.sizes.len() <= LINE && t.times.len() <= LINE);
        // The longest frame generation line, with an estimate.
        let fast = Figures { fps_now: 999.9, ..f };
        let estimate = Machine { frame_gen: Some(FrameGen { multiplier: 4, shown_fps: None }), ..Machine::default() };
        let line = texts(&fast, &estimate).frame_gen.unwrap();
        assert_eq!(line, "FRAME GEN 4X | RENDERED 999.9 FPS | SHOWN ~3999.6 FPS");
        assert!(line.len() <= LINE, "{line}");
        let off = Machine { frame_gen: Some(FrameGen::default()), ..Machine::default() };
        assert_eq!(texts(&f, &off).frame_gen.as_deref(), Some("FRAME GEN OFF"));
        for v in [t.vram, t.run, t.ram].into_iter().flatten() {
            assert!(v.len() <= VALUE_LINE, "{v}");
        }
        assert!(legend(10000.0).len() * 6 <= (WIDTH - 2 * LEFT) as usize);
    }

    #[test]
    fn what_is_not_known_is_left_out() {
        let f = Figures { fps_now: 30.0, frame_ms: 33.3, fps_average: 30.0, low_fps: 28.0, max_ms: 40.0 };
        let t = texts(&f, &Machine::default());
        assert_eq!(t.sizes, "");
        assert_eq!(t.times, "FRAME 33.3 | 1% 28 | MAX 40");
        assert_eq!((t.gpu, t.vram, t.parts, t.cpu, t.run, t.ram), (None, None, None, None, None, None));
        assert_eq!(t.frame_gen, None);
        let only_busy = Machine { gpu_busy: Some(50.0), output: Some((1280, 720)), render: Some((1280, 720)), ..Machine::default() };
        let t = texts(&f, &only_busy);
        assert_eq!(t.gpu.as_deref(), Some("50%"));
        assert_eq!(t.sizes, "1280X720");
        // Painted all the same.
        assert_eq!(paint(&f, &Machine::default(), &[33.0; 10]).dots.len(), (WIDTH * HEIGHT) as usize);
        let small = paint_compact(&f, &Machine::default(), &[33.0; 10]);
        assert_eq!(small.dots.len(), (small.w * small.h) as usize);
        assert!(small.w * small.h * 5 < WIDTH * HEIGHT, "the compact box is not a fifth of the full one");
    }

    #[test]
    fn the_bars_fill_the_graph_at_any_frame_rate() {
        assert_eq!(full_ms(&[16.0; 100]), 20.0);
        assert_eq!(full_ms(&[33.0; 100]), 40.0);
        assert_eq!(full_ms(&[90.0; 100]), 150.0);
        assert_eq!(full_ms(&[]), 20.0);
    }
}
