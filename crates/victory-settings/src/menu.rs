//! The in-game menu: which setting is picked, what a key does, and the
//! picture of it. Whoever owns the keys calls [`key`]; whoever presents the
//! title's frames asks [`is_open`] and draws [`picture`] over them.
//!
//! The picture is made of numbers into [`PALETTE`], one a pixel, and is made
//! again only when something it shows has changed ([`revision`]).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::font::{CELL, GLYPH, dot};
use crate::{SETTINGS, Setting};

/// What the keyboard or a controller asks of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Opens the menu, or closes it.
    Toggle,
    Up,
    Down,
    /// One step down.
    Left,
    /// One step up.
    Right,
    /// The next value.
    Accept,
    /// Closes the menu.
    Back,
    /// The picked setting's default.
    Reset,
}

static OPEN: AtomicBool = AtomicBool::new(false);
static PICKED: AtomicUsize = AtomicUsize::new(0);
static REVISION: AtomicU64 = AtomicU64::new(1);

/// Whether the menu is shown, and the title gets no input.
pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

/// Goes up when the picture would differ.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

pub(crate) fn touch() {
    REVISION.fetch_add(1, Ordering::AcqRel);
}

/// A line the menu shows under the settings: what the runtime does now
/// that no setting says by itself (what scales the picture).
static STATUS: Mutex<String> = Mutex::new(String::new());

/// Sets the menu's status line.
pub fn set_status(text: &str) {
    let mut status = STATUS.lock().unwrap_or_else(|e| e.into_inner());
    if *status != text {
        text.clone_into(&mut status);
        drop(status);
        touch();
    }
}

fn status() -> String {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What a key leads to: whether the menu is open after it, the setting
/// picked, and a value to set.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Outcome {
    open: bool,
    picked: usize,
    change: Option<String>,
}

/// `key` with the menu `open` or not, setting `picked` and every setting
/// as `shown` ([`crate::snapshot`]). `None`: the key is not the menu's.
fn act(key: Key, open: bool, picked: usize, shown: &[(String, bool, bool)]) -> Option<Outcome> {
    if shown.is_empty() || (!open && key != Key::Toggle) {
        return None;
    }
    let n = shown.len();
    let picked = picked.min(n - 1);
    let (value, locked, _) = &shown[picked];
    let s = &SETTINGS[picked];
    let stepped = |up: bool| (!locked).then(|| s.step(value, up));
    let mut out = Outcome { open: true, picked, change: None };
    match key {
        Key::Toggle => out.open = !open,
        Key::Back => out.open = false,
        Key::Up => out.picked = (picked + n - 1) % n,
        Key::Down => out.picked = (picked + 1) % n,
        Key::Left => out.change = stepped(false),
        Key::Right | Key::Accept => out.change = stepped(true),
        Key::Reset => out.change = (!locked).then(|| s.default.to_owned()),
    }
    Some(out)
}

/// Takes a key. Whether it was the menu's (the title must not see it).
pub fn key(key: Key) -> bool {
    let picked = PICKED.load(Ordering::Acquire);
    let Some(out) = act(key, is_open(), picked, &crate::snapshot()) else {
        return false;
    };
    PICKED.store(out.picked, Ordering::Release);
    if OPEN.swap(out.open, Ordering::AcqRel) != out.open {
        tracing::info!("settings menu {}", if out.open { "opened" } else { "closed" });
    }
    if let Some(value) = out.change {
        let _ = crate::change(out.picked, &value);
    }
    touch();
    true
}

/// The menu in a few words, for a window's caption (it shows a change at
/// once, where the picture waits for the title's next frame). `None` while
/// the menu is closed.
pub fn caption() -> Option<String> {
    if !is_open() {
        return None;
    }
    let shown = crate::snapshot();
    let picked = PICKED.load(Ordering::Acquire).min(shown.len().checked_sub(1)?);
    let (value, locked, pending) = &shown[picked];
    let note = if *locked {
        " (set in the environment)"
    } else if *pending {
        " (after a restart)"
    } else {
        ""
    };
    Some(format!("SETTINGS > {}: {value}{note}", SETTINGS[picked].label))
}

/// Colours of the picture, as sRGB red, green, blue.
pub const PALETTE: [[u8; 3]; 8] = [
    [14, 18, 26],    // paper
    [38, 58, 92],    // the picked line's paper
    [92, 148, 220],  // frame, headings
    [208, 214, 224], // ink
    [112, 122, 138], // faint ink
    [255, 255, 255], // a value
    [240, 176, 64],  // a warning
    [120, 208, 140], // applies at once
];
const PAPER: u8 = 0;
const PICKED_PAPER: u8 = 1;
const FRAME: u8 = 2;
const INK: u8 = 3;
const FAINT: u8 = 4;
const VALUE: u8 = 5;
const WARN: u8 = 6;
const GOOD: u8 = 7;

/// Letters across, and the margin in dots around them.
pub const COLUMNS: usize = 58;
const MARGIN: usize = 5;
/// Lines of headings and settings shown at a time; a longer list moves
/// with the picked setting, so the menu keeps its size as settings are added.
const LIST_ROWS: usize = 22;
/// Where a line's value and its note start.
const VALUE_AT: usize = 31;
const NOTE_AT: usize = 47;

/// One line of the menu: pieces of text (column, text, colour) on a paper.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    paper: u8,
    pieces: Vec<(usize, String, u8)>,
}

impl Line {
    fn of(column: usize, text: impl Into<String>, ink: u8) -> Line {
        Line { paper: PAPER, pieces: vec![(column, text.into(), ink)] }
    }
}

/// `text` in lines of at most `width` letters, broken at spaces.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let last = lines.last_mut().expect("never empty");
        if !last.is_empty() && last.len() + 1 + word.len() > width {
            lines.push(word.to_owned());
        } else {
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(word);
        }
    }
    lines
}

fn setting_line(s: &Setting, shown: &(String, bool, bool), picked: bool) -> Line {
    let (value, locked, pending) = shown;
    let mut pieces = vec![(3, s.label.to_owned(), if *locked { FAINT } else { INK })];
    if picked {
        pieces.push((1, ">".to_owned(), VALUE));
    }
    let value: String = value.chars().take(NOTE_AT - VALUE_AT - 5).collect();
    let (text, ink) = match (picked, *locked) {
        (_, true) => (format!("  {value}"), FAINT),
        (true, false) => (format!("< {value} >"), VALUE),
        (false, false) => (format!("  {value}"), INK),
    };
    pieces.push((VALUE_AT, text, ink));
    let note = if *locked {
        ("environment", FAINT)
    } else if *pending {
        ("* restart", WARN)
    } else if s.live {
        ("", INK)
    } else {
        ("(restart)", FAINT)
    };
    pieces.push((NOTE_AT, note.0.to_owned(), note.1));
    Line { paper: if picked { PICKED_PAPER } else { PAPER }, pieces }
}

/// Of a list of `len` lines with line `picked_at` picked: the first line
/// shown, and whether the list goes on below the last one shown.
fn window(len: usize, picked_at: usize) -> (usize, bool) {
    let first = picked_at.saturating_sub(LIST_ROWS / 2).min(len.saturating_sub(LIST_ROWS));
    (first, len > first + LIST_ROWS)
}

/// The menu's lines with every setting as `shown` and setting `picked`.
fn lines(shown: &[(String, bool, bool)], picked: usize) -> Vec<Line> {
    let mut lines = vec![Line {
        paper: PAPER,
        pieces: vec![(1, "SETTINGS".to_owned(), FRAME), (COLUMNS - 22, "saved to settings.cfg".to_owned(), FAINT)],
    }];
    let mut section = "";
    let mut list = Vec::new();
    let mut picked_at = 0;
    for (i, (s, value)) in SETTINGS.iter().zip(shown).enumerate() {
        if s.section != section {
            section = s.section;
            list.push(Line::of(1, section.to_uppercase(), FRAME));
        }
        if i == picked {
            picked_at = list.len();
        }
        list.push(setting_line(s, value, i == picked));
    }
    // The part of the list around the picked line, its ends saying so
    // where the list goes on.
    let (first, more) = window(list.len(), picked_at);
    let mut list: Vec<Line> = list.into_iter().skip(first).take(LIST_ROWS).collect();
    if first > 0 {
        list[0] = Line::of(3, "... more above", FAINT);
    }
    if more {
        list[LIST_ROWS - 1] = Line::of(3, "... more below", FAINT);
    }
    list.resize(LIST_ROWS, Line::of(1, "", INK));
    lines.extend(list);
    lines.push(Line::of(1, "", INK));
    if let (Some(s), Some((_, locked, pending))) = (SETTINGS.get(picked), shown.get(picked)) {
        let mut help = wrap(s.help, COLUMNS - 2);
        help.resize(2, String::new());
        lines.extend(help.into_iter().take(2).map(|text| Line::of(1, text, INK)));
        lines.push(if *locked {
            Line::of(1, format!("Held by {} in the environment.", s.env), FAINT)
        } else if *pending {
            Line::of(1, "Changed: applies the next time the game starts.", WARN)
        } else if s.key == crate::PRESET {
            Line::of(1, "Sets the settings it covers; each applies as marked.", INK)
        } else if s.live {
            Line::of(1, "Applies at once.", GOOD)
        } else {
            Line::of(1, "Applies the next time the game starts.", FAINT)
        });
    }
    let mut now = wrap(&status(), COLUMNS - 2);
    now.resize(2, String::new());
    lines.extend(now.into_iter().take(2).map(|text| Line::of(1, text, GOOD)));
    lines.push(Line::of(1, "Arrows: pick, change   Del: default   Esc or F9: close", FAINT));
    lines.push(Line::of(1, "Pad: D-pad, A next, X default, B close (hold View+Menu)", FAINT));
    lines
}

/// The menu's picture: `width` by `height` numbers into [`PALETTE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    /// The [`revision`] it shows.
    pub revision: u64,
}

/// The picture's size in dots for `rows` lines.
fn size(rows: usize) -> (usize, usize) {
    (COLUMNS * CELL.0 + 2 * MARGIN, rows * CELL.1 + 2 * MARGIN)
}

/// `lines` drawn with `scale` pixels a dot.
fn draw(lines: &[Line], scale: usize, revision: u64) -> Picture {
    let (w, h) = size(lines.len());
    let mut dots = vec![PAPER; w * h];
    for (row, line) in lines.iter().enumerate() {
        let top = MARGIN + row * CELL.1;
        if line.paper != PAPER {
            for y in top..top + CELL.1 {
                dots[y * w + 2..y * w + w - 2].fill(line.paper);
            }
        }
        for (column, text, ink) in &line.pieces {
            for (i, c) in text.chars().enumerate().take(COLUMNS.saturating_sub(*column)) {
                let left = MARGIN + (column + i) * CELL.0;
                for y in 0..GLYPH.1 {
                    for x in (0..GLYPH.0).filter(|x| dot(c, *x, y)) {
                        dots[(top + 1 + y) * w + left + x] = *ink;
                    }
                }
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                dots[y * w + x] = FRAME;
            }
        }
    }
    let mut pixels = Vec::with_capacity(w * scale * h * scale);
    for row in dots.chunks_exact(w) {
        let wide: Vec<u8> = row.iter().flat_map(|d| std::iter::repeat_n(*d, scale)).collect();
        for _ in 0..scale {
            pixels.extend_from_slice(&wide);
        }
    }
    Picture { width: w * scale, height: h * scale, pixels, revision }
}

/// The largest whole number of pixels a dot at which `rows` lines take at
/// most nine tenths of `width` by `height`; `None` if not even one does.
fn scale_for(rows: usize, width: usize, height: usize) -> Option<usize> {
    let (w, h) = size(rows);
    let scale = (width * 9 / 10 / w).min(height * 9 / 10 / h);
    (scale > 0).then_some(scale)
}

/// The menu's picture for a frame of `width` by `height` pixels: the one
/// made last if it still holds. `None` when the menu is closed, or the
/// frame too small for it.
pub fn picture(width: usize, height: usize) -> Option<Arc<Picture>> {
    static LAST: Mutex<Option<(usize, Arc<Picture>)>> = Mutex::new(None);
    if !is_open() {
        return None;
    }
    let revision = revision();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let shown = crate::snapshot();
    let lines = lines(&shown, PICKED.load(Ordering::Acquire));
    let scale = scale_for(lines.len(), width, height)?;
    if let Some((s, picture)) = last.as_ref()
        && *s == scale
        && picture.revision == revision
    {
        return Some(picture.clone());
    }
    let picture = Arc::new(draw(&lines, scale, revision));
    *last = Some((scale, picture.clone()));
    Some(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown() -> Vec<(String, bool, bool)> {
        SETTINGS.iter().map(|s| (s.default.to_owned(), false, false)).collect()
    }

    fn at(key: &str) -> usize {
        crate::find(key).unwrap().0
    }

    #[test]
    fn only_the_toggle_reaches_a_closed_menu() {
        let shown = shown();
        assert_eq!(act(Key::Down, false, 0, &shown), None);
        assert_eq!(act(Key::Accept, false, 0, &shown), None);
        assert_eq!(act(Key::Toggle, false, 3, &shown), Some(Outcome { open: true, picked: 3, change: None }));
        assert!(!act(Key::Toggle, true, 3, &shown).unwrap().open);
        assert!(!act(Key::Back, true, 3, &shown).unwrap().open);
        // no settings (not a run): no menu
        assert_eq!(act(Key::Toggle, false, 0, &[]), None);
    }

    #[test]
    fn up_and_down_go_round_and_left_and_right_change() {
        let mut shown = shown();
        let last = shown.len() - 1;
        assert_eq!(act(Key::Up, true, 0, &shown).unwrap().picked, last);
        assert_eq!(act(Key::Down, true, last, &shown).unwrap().picked, 0);
        assert_eq!(act(Key::Down, true, 0, &shown).unwrap().picked, 1);
        let level = at("ambient_level");
        assert_eq!(act(Key::Right, true, level, &shown).unwrap().change.as_deref(), Some("0.65"));
        assert_eq!(act(Key::Left, true, level, &shown).unwrap().change.as_deref(), Some("0.55"));
        assert_eq!(act(Key::Accept, true, at("hud"), &shown).unwrap().change.as_deref(), Some("off"));
        shown[level].0 = "1.50".to_owned();
        assert_eq!(act(Key::Reset, true, level, &shown).unwrap().change.as_deref(), Some("0.60"));
        // held by the environment: shown, not changed
        shown[level].1 = true;
        for key in [Key::Left, Key::Right, Key::Accept, Key::Reset] {
            assert_eq!(act(key, true, level, &shown), Some(Outcome { open: true, picked: level, change: None }));
        }
    }

    #[test]
    fn every_line_fits_and_the_picked_one_is_marked() {
        let mut shown = shown();
        let uma = at("unified_memory");
        shown[uma] = ("off".to_owned(), false, true);
        shown[at("hud")] = ("a value far too long to fit in its column".to_owned(), true, false);
        for picked in 0..shown.len() {
            let lines = lines(&shown, picked);
            assert_eq!(lines.len(), 1 + LIST_ROWS + 8, "one size whatever is picked");
            for line in &lines {
                for (column, text, _) in &line.pieces {
                    assert!(column + text.len() <= COLUMNS, "{text:?} at {column}");
                    assert!(text.is_ascii());
                }
            }
            let marked: Vec<&Line> = lines.iter().filter(|l| l.paper == PICKED_PAPER).collect();
            assert_eq!(marked.len(), 1);
            assert!(marked[0].pieces.iter().any(|(_, text, _)| text == SETTINGS[picked].label));
        }
        let lines = lines(&shown, uma);
        let texts: Vec<&str> = lines.iter().flat_map(|l| l.pieces.iter().map(|p| p.1.as_str())).collect();
        assert!(texts.contains(&"< off >") && texts.contains(&"* restart"));
        assert!(texts.contains(&"Changed: applies the next time the game starts."));
        // (With the list longer than its rows, a setting held by the
        // environment is looked at where it is in view: picked.)
        let held = super::lines(&shown, at("hud"));
        let texts: Vec<&str> = held.iter().flat_map(|l| l.pieces.iter().map(|p| p.1.as_str())).collect();
        assert!(texts.contains(&"environment"));
    }

    #[test]
    fn a_long_list_moves_with_the_picked_line() {
        assert_eq!(window(LIST_ROWS, 0), (0, false));
        assert_eq!(window(LIST_ROWS, LIST_ROWS - 1), (0, false));
        assert_eq!(window(40, 0), (0, true));
        assert_eq!(window(40, 11), (0, true));
        assert_eq!(window(40, 20), (9, true));
        assert_eq!(window(40, 39), (18, false));
        // the picked line is never one of the two that say "more"
        for picked in 0..40 {
            let (first, more) = window(40, picked);
            assert!(picked >= first + usize::from(first > 0));
            assert!(picked < first + LIST_ROWS - usize::from(more));
        }
    }

    #[test]
    fn pieces_of_a_line_do_not_run_into_each_other() {
        for s in SETTINGS {
            assert!(3 + s.label.len() < VALUE_AT, "{}", s.label);
            let longest = match s.kind {
                crate::Kind::Choice(names) => names.iter().map(|n| n.0.len()).max().unwrap(),
                _ => s.default.len().max(5),
            };
            assert!(VALUE_AT + longest + 4 < NOTE_AT, "{}", s.key);
            assert!(wrap(s.help, COLUMNS - 2).len() <= 2, "{}", s.key);
        }
    }

    #[test]
    fn the_picture_is_framed_scaled_and_shows_its_letters() {
        let line = Line { paper: PICKED_PAPER, pieces: vec![(0, "L".to_owned(), VALUE)] };
        let one = draw(std::slice::from_ref(&line), 1, 7);
        assert_eq!((one.width, one.height, one.revision), (COLUMNS * 6 + 10, 20, 7));
        let px = |p: &Picture, x: usize, y: usize| p.pixels[y * p.width + x];
        assert_eq!(px(&one, 0, 0), FRAME);
        assert_eq!(px(&one, one.width - 1, one.height - 1), FRAME);
        assert_eq!(px(&one, 1, 1), PAPER);
        // the L: its stem from the top of the letter, its foot along the bottom
        assert_eq!(px(&one, MARGIN, MARGIN + 1), VALUE);
        assert_eq!(px(&one, MARGIN + 4, MARGIN + 7), VALUE);
        assert_eq!(px(&one, MARGIN + 4, MARGIN + 1), PICKED_PAPER);
        let three = draw(&[line], 3, 7);
        assert_eq!((three.width, three.height), (one.width * 3, one.height * 3));
        for (x, y) in [(0, 0), (MARGIN, MARGIN + 1), (MARGIN + 4, MARGIN + 7), (30, 9)] {
            for (dx, dy) in [(0, 0), (2, 2), (1, 2)] {
                assert_eq!(px(&three, x * 3 + dx, y * 3 + dy), px(&one, x, y));
            }
        }
    }

    #[test]
    fn the_preset_heads_the_first_section() {
        let lines = lines(&shown(), at(crate::PRESET));
        assert_eq!(lines[1].pieces[0].1, SETTINGS[0].section.to_uppercase());
        assert!(lines[2].pieces.iter().any(|(_, text, _)| text == "Preset"));
        assert_eq!(lines[2].paper, PICKED_PAPER);
    }

    #[test]
    fn the_menu_is_sized_to_the_frame() {
        let rows = lines(&shown(), 0).len();
        assert_eq!(scale_for(rows, 3840, 2160), Some(6));
        assert_eq!(scale_for(rows, 1920, 1080), Some(3));
        assert_eq!(scale_for(rows, 1280, 720), Some(2));
        assert_eq!(scale_for(rows, 320, 200), None);
    }
}
