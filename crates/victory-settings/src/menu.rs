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
    /// The next value; on the list of sections, opens the picked one.
    Accept,
    /// Back to the list of sections; from that list, closes the menu.
    Back,
    /// The picked setting's default.
    Reset,
}

static OPEN: AtomicBool = AtomicBool::new(false);
static PICKED: AtomicUsize = AtomicUsize::new(0);
/// The section open ([`sections`]); [`NO_SECTION`] on the list of them.
static SECTION: AtomicUsize = AtomicUsize::new(NO_SECTION);
const NO_SECTION: usize = usize::MAX;
/// The section picked on the list of them.
static TOP: AtomicUsize = AtomicUsize::new(0);
/// The folder open on the list of sections (its first section), or
/// [`NO_SECTION`].
static FOLDER: AtomicUsize = AtomicUsize::new(NO_SECTION);

/// The menu's sections, in the order the settings come: each a name and the
/// range of [`SETTINGS`] it holds (the settings of a section stand
/// together). The menu shows these first; one is opened to see its
/// settings.
fn sections() -> Vec<(&'static str, std::ops::Range<usize>)> {
    let mut out: Vec<(&'static str, std::ops::Range<usize>)> = Vec::new();
    for (i, s) in SETTINGS.iter().enumerate() {
        match out.last_mut() {
            Some((name, range)) if *name == s.section => range.end = i + 1,
            _ => out.push((s.section, i..i + 1)),
        }
    }
    out
}

/// The folder a section is kept in on the list of sections (the part of its
/// name before `" > "`), and its name there.
fn folder_of(name: &str) -> (Option<&str>, &str) {
    match name.split_once(" > ") {
        Some((folder, rest)) => (Some(folder), rest),
        None => (None, name),
    }
}

/// The sections a list shows, by number: with no folder open, every section
/// that is in none and the first section of each folder (which stands for
/// the folder); with one open (`folder`: its first section), its sections.
fn rows(sections: &[(&'static str, std::ops::Range<usize>)], folder: Option<usize>) -> Vec<usize> {
    let of = |i: usize| folder_of(sections[i].0).0;
    match folder.filter(|&f| f < sections.len()).and_then(of) {
        Some(open) => (0..sections.len()).filter(|&i| of(i) == Some(open)).collect(),
        None => (0..sections.len()).filter(|&i| of(i).is_none_or(|f| (0..i).all(|k| of(k) != Some(f)))).collect(),
    }
}

/// The section of setting `i`.
#[cfg(test)]
fn section_of(i: usize) -> usize {
    sections().iter().position(|(_, r)| r.contains(&i)).unwrap_or(0)
}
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

/// How long the menu shows that the game restarts before it does.
const RESTART_NOTICE: std::time::Duration = std::time::Duration::from_secs(2);

/// The restart under way (`auto_restart`): the settings it applies. The
/// menu shows only that, and takes no more keys.
static RESTARTING: Mutex<Option<Vec<&'static str>>> = Mutex::new(None);

/// What ends the process to restart it: the runtime's ([`on_restart`]).
static RESTART: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Sets what ends the process when the menu closes with restart settings
/// changed and `auto_restart` on. Without it nothing restarts.
pub fn on_restart(restart: fn()) {
    let _ = RESTART.set(restart);
}

/// Whether the menu is restarting the game.
pub fn restarting() -> bool {
    RESTARTING.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Whether a key that took the menu from `was_open` to `open` restarts the
/// game: it closed it, `auto_restart` is on and settings wait for a restart.
fn restarts(was_open: bool, open: bool, auto: bool, pending: &[&str]) -> bool {
    was_open && !open && auto && !pending.is_empty()
}

/// Closing the menu with restart settings changed and `auto_restart` off:
/// the settings it asks to restart for. The menu shows only the question
/// until it is answered (Enter: restart now; Esc or F9: later).
static ASKING: Mutex<Option<Vec<&'static str>>> = Mutex::new(None);

/// The settings last answered "later" for: not asked again until another
/// one waits too (or one no longer does).
static LATER: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Whether the menu is asking to restart.
pub fn asking() -> bool {
    ASKING.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Whether a key that took the menu from `was_open` to `open` asks to
/// restart instead of closing: `auto_restart` is off, the runtime can
/// restart (`can`), settings wait for a restart and they are not the ones
/// already answered `later` for.
fn asks(was_open: bool, open: bool, auto: bool, can: bool, pending: &[&str], later: &[&str]) -> bool {
    was_open && !open && !auto && can && !pending.is_empty() && pending != later
}

/// The menu asking to restart: what waits, and the keys.
fn ask_lines(names: &[&str]) -> Vec<Line> {
    let mut lines = vec![Line::of(1, "SETTINGS", FRAME), Line::of(1, "", INK), Line::of(1, "These apply the next time the game starts:", WARN)];
    let mut names = wrap(&names.join(", "), COLUMNS - 4);
    if names.len() > 4 {
        names.truncate(4);
        names[3] = format!("{}...", names[3].chars().take(COLUMNS - 8).collect::<String>());
    }
    lines.extend(names.into_iter().map(|text| Line::of(3, text, VALUE)));
    lines.push(Line::of(1, "", INK));
    lines.push(Line::of(1, "Restart now to apply them?", INK));
    lines.push(Line::of(1, "Enter / A: restart now   Esc / F9 / B: later", GOOD));
    lines.push(Line::of(1, "Unsaved progress since the last autosave is lost.", FAINT));
    lines.push(Line::of(1, "(Auto restart, in Start, restarts without asking.)", FAINT));
    lines
}

/// The menu while the game restarts: what it applies and what is lost.
fn restart_lines(names: &[&str]) -> Vec<Line> {
    let mut lines = vec![Line::of(1, "SETTINGS", FRAME), Line::of(1, "", INK), Line::of(1, "Restarting to apply:", WARN)];
    let mut names = wrap(&names.join(", "), COLUMNS - 4);
    if names.len() > 4 {
        names.truncate(4);
        names[3] = format!("{}...", names[3].chars().take(COLUMNS - 8).collect::<String>());
    }
    lines.extend(names.into_iter().map(|text| Line::of(3, text, VALUE)));
    lines.push(Line::of(1, "", INK));
    lines.push(Line::of(1, "Unsaved progress since the last autosave is lost.", FAINT));
    lines
}

/// Where the menu stands: the section open (`None`: the list of
/// sections), the section picked on that list, and the setting picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    /// The folder open (its first section): the list shows its sections.
    folder: Option<usize>,
    section: Option<usize>,
    top: usize,
    picked: usize,
}

/// What a key leads to: whether the menu is open after it, where it stands,
/// and a value to set.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Outcome {
    open: bool,
    at: Place,
    change: Option<String>,
}

/// `key` with the menu `open` or not, standing `at`, and every setting as
/// `shown` ([`crate::snapshot`]). `None`: the key is not the menu's.
///
/// On the list of sections, up and down pick a section, accept or right
/// open it and back closes the menu. In a section, up and down go round its
/// settings, left and right step the picked one, reset gives it its default,
/// and back returns to the list. The toggle opens the menu where it was
/// left, or closes it.
fn act(key: Key, open: bool, at: Place, shown: &[(String, bool, bool)]) -> Option<Outcome> {
    if shown.is_empty() || (!open && key != Key::Toggle) {
        return None;
    }
    let sections = sections();
    let count = sections.len();
    let picked = at.picked.min(shown.len() - 1);
    let mut out = Outcome {
        open: true,
        at: Place { folder: at.folder.filter(|&f| f < count), section: at.section.map(|n| n.min(count - 1)), top: at.top.min(count - 1), picked },
        change: None,
    };
    if key == Key::Toggle {
        out.open = !open;
        return Some(out);
    }
    let Some(section) = out.at.section else {
        // The list: the sections of the open folder, or those in none
        // and the folders.
        let rows = rows(&sections, out.at.folder);
        let (count, at_row) = (rows.len(), rows.iter().position(|&r| r == out.at.top).unwrap_or(0));
        let top = rows[at_row];
        out.at.top = top;
        match key {
            Key::Back => match out.at.folder.take() {
                Some(folder) => out.at.top = folder,
                None => out.open = false,
            },
            Key::Up => out.at.top = rows[(at_row + count - 1) % count],
            Key::Down => out.at.top = rows[(at_row + 1) % count],
            Key::Right | Key::Accept if out.at.folder.is_none() && folder_of(sections[top].0).0.is_some() => {
                out.at.folder = Some(top);
            }
            Key::Right | Key::Accept => {
                out.at.section = Some(top);
                let range = &sections[top].1;
                if !range.contains(&picked) {
                    out.at.picked = range.start;
                }
            }
            _ => {}
        }
        return Some(out);
    };
    let range = sections[section].1.clone();
    let picked = if range.contains(&picked) { picked } else { range.start };
    out.at.picked = picked;
    let (len, from) = (range.len(), picked - range.start);
    let (value, locked, _) = &shown[picked];
    let s = &SETTINGS[picked];
    let stepped = |up: bool| (!locked).then(|| s.step(value, up));
    match key {
        Key::Back => {
            out.at.section = None;
            out.at.top = section;
            // (Back to the list the section is on: its folder's.)
            out.at.folder = folder_of(sections[section].0).0.and_then(|f| (0..count).find(|&i| folder_of(sections[i].0).0 == Some(f)));
        }
        Key::Up => out.at.picked = range.start + (from + len - 1) % len,
        Key::Down => out.at.picked = range.start + (from + 1) % len,
        Key::Left => out.change = stepped(false),
        Key::Right | Key::Accept => out.change = stepped(true),
        Key::Reset => out.change = (!locked).then(|| s.default.to_owned()),
        Key::Toggle => {}
    }
    Some(out)
}

/// Where the menu stands now.
fn place() -> Place {
    let section = SECTION.load(Ordering::Acquire);
    let folder = FOLDER.load(Ordering::Acquire);
    Place {
        folder: (folder != NO_SECTION).then_some(folder),
        section: (section != NO_SECTION).then_some(section),
        top: TOP.load(Ordering::Acquire),
        picked: PICKED.load(Ordering::Acquire),
    }
}

/// Takes a key. Whether it was the menu's (the title must not see it).
pub fn key(key: Key) -> bool {
    if restarting() {
        return true;
    }
    let question = ASKING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(pending) = question {
        match key {
            Key::Accept => {
                *ASKING.lock().unwrap_or_else(|e| e.into_inner()) = None;
                restart(pending);
            }
            Key::Back | Key::Toggle => {
                *ASKING.lock().unwrap_or_else(|e| e.into_inner()) = None;
                tracing::info!(?pending, "settings menu closed: restart later");
                *LATER.lock().unwrap_or_else(|e| e.into_inner()) = pending;
                OPEN.store(false, Ordering::Release);
                tracing::info!("settings menu closed");
            }
            _ => {}
        }
        touch();
        return true;
    }
    let was_open = is_open();
    let Some(out) = act(key, was_open, place(), &crate::snapshot()) else {
        return false;
    };
    PICKED.store(out.at.picked, Ordering::Release);
    SECTION.store(out.at.section.unwrap_or(NO_SECTION), Ordering::Release);
    TOP.store(out.at.top, Ordering::Release);
    FOLDER.store(out.at.folder.unwrap_or(NO_SECTION), Ordering::Release);
    if out.open != was_open {
        let pending = crate::pending_restart();
        let auto = crate::auto_restart();
        if restarts(was_open, out.open, auto, &pending) {
            restart(pending);
            return true;
        }
        let later = LATER.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if asks(was_open, out.open, auto, RESTART.get().is_some(), &pending, &later) {
            tracing::info!(?pending, "settings menu: asks to restart to apply them");
            *ASKING.lock().unwrap_or_else(|e| e.into_inner()) = Some(pending);
            touch();
            return true;
        }
        if was_open && !out.open && !pending.is_empty() {
            tracing::info!(?pending, "settings menu closed: these apply the next time the game starts");
        }
    }
    if OPEN.swap(out.open, Ordering::AcqRel) != out.open {
        tracing::info!("settings menu {}", if out.open { "opened" } else { "closed" });
    }
    if let Some(value) = out.change {
        let _ = crate::change(out.at.picked, &value);
    }
    touch();
    true
}

/// Keeps the menu open showing that the game restarts to apply `pending`,
/// then has the runtime end the process ([`on_restart`]). The settings file
/// already holds every change (each is written as it is made).
fn restart(pending: Vec<&'static str>) {
    let Some(&end) = RESTART.get() else {
        tracing::warn!(?pending, "auto restart: nothing to restart the game with; the menu just closes");
        OPEN.store(false, Ordering::Release);
        touch();
        return;
    };
    tracing::info!(?pending, "settings menu closed: auto restart to apply them");
    *RESTARTING.lock().unwrap_or_else(|e| e.into_inner()) = Some(pending);
    touch();
    let _ = std::thread::Builder::new().name("victory-auto-restart".into()).spawn(move || {
        std::thread::sleep(RESTART_NOTICE);
        end();
    });
}

/// The menu in a few words, for a window's caption (it shows a change at
/// once, where the picture waits for the title's next frame). `None` while
/// the menu is closed.
pub fn caption() -> Option<String> {
    if !is_open() {
        return None;
    }
    if let Some(names) = RESTARTING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return Some(format!("SETTINGS > Restarting to apply: {}", names.join(", ")));
    }
    if let Some(names) = ASKING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return Some(format!("SETTINGS > Restart now to apply {}? Enter: yes, Esc: later", names.join(", ")));
    }
    let shown = crate::snapshot();
    let at = place();
    if at.section.is_none() {
        let sections = sections();
        let (name, _) = sections.get(at.top.min(sections.len().checked_sub(1)?))?;
        let name = match (at.folder, folder_of(name)) {
            (None, (Some(folder), _)) => folder,
            _ => name,
        };
        return Some(format!("SETTINGS > {name} (Enter to open)"));
    }
    let picked = at.picked.min(shown.len().checked_sub(1)?);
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

/// The labels of the settings a preset covers that were changed and wait
/// for a restart, as `shown`.
fn preset_waiting(shown: &[(String, bool, bool)]) -> Vec<&'static str> {
    let covered = |key: &str| crate::PRESETS.iter().any(|(_, values)| values.iter().any(|(k, _)| *k == key));
    SETTINGS
        .iter()
        .zip(shown)
        .filter(|(s, (_, _, pending))| *pending && covered(s.key))
        .map(|(s, _)| s.label)
        .collect()
}

/// Of a list of `len` lines with line `picked_at` picked: the first line
/// shown, and whether the list goes on below the last one shown.
fn window(len: usize, picked_at: usize) -> (usize, bool) {
    let first = picked_at.saturating_sub(LIST_ROWS / 2).min(len.saturating_sub(LIST_ROWS));
    (first, len > first + LIST_ROWS)
}

/// The menu's lines with every setting as `shown`, standing `at`.
fn lines(shown: &[(String, bool, bool)], at: Place) -> Vec<Line> {
    let sections = sections();
    let picked = at.picked.min(shown.len().saturating_sub(1));
    let title = match at.section {
        Some(section) => format!("SETTINGS > {}", folder_of(sections[section].0).1.to_uppercase()),
        None => match at.folder.and_then(|f| sections.get(f)).and_then(|(name, _)| folder_of(name).0) {
            Some(folder) => format!("SETTINGS > {}", folder.to_uppercase()),
            None => "SETTINGS".to_owned(),
        },
    };
    let mut lines = vec![Line { paper: PAPER, pieces: vec![(1, title, FRAME), (COLUMNS - 22, "saved to settings.cfg".to_owned(), FAINT)] }];
    let mut list = Vec::new();
    let picked_at;
    match at.section {
        None => {
            let rows = rows(&sections, at.folder);
            let top = if rows.contains(&at.top) { at.top } else { rows[0] };
            for &i in &rows {
                let (name, range) = &sections[i];
                // A folder's line (with none open) stands for all its sections.
                let (folder, short) = folder_of(name);
                let held: Vec<usize> = match (at.folder, folder) {
                    (None, Some(f)) => (0..sections.len()).filter(|&k| folder_of(sections[k].0).0 == Some(f)).collect(),
                    _ => vec![i],
                };
                let is_folder = at.folder.is_none() && folder.is_some();
                let mut pieces = vec![(3, if is_folder { folder.unwrap_or(name).to_owned() } else { short.to_owned() }, INK)];
                if i == top {
                    pieces.push((1, ">".to_owned(), VALUE));
                }
                let settings = || held.iter().flat_map(|&k| sections[k].1.clone());
                let changed = settings().filter(|&k| shown.get(k).is_some_and(|v| v.2)).count();
                let count = if is_folder {
                    format!("{} groups", held.len())
                } else {
                    format!("{} setting{}", range.len(), if range.len() == 1 { "" } else { "s" })
                };
                pieces.push((VALUE_AT, count, if i == top { VALUE } else { FAINT }));
                if changed > 0 {
                    pieces.push((NOTE_AT, "* restart".to_owned(), WARN));
                }
                list.push(Line { paper: if i == top { PICKED_PAPER } else { PAPER }, pieces });
            }
            picked_at = rows.iter().position(|&r| r == top).unwrap_or(0);
        }
        Some(section) => {
            let range = sections[section].1.clone();
            for i in range.clone() {
                list.push(setting_line(&SETTINGS[i], &shown[i], i == picked));
            }
            picked_at = picked.saturating_sub(range.start);
        }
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
    match at.section {
        None => {
            let (name, range) = &sections[at.top.min(sections.len() - 1)];
            // A folder: its sections' names; a section: its settings'.
            let names: Vec<&str> = match (at.folder, folder_of(name).0) {
                (None, Some(f)) => sections.iter().filter_map(|(n, _)| Some(folder_of(n)).filter(|(of, _)| *of == Some(f)).map(|(_, short)| short)).collect(),
                _ => range.clone().map(|i| SETTINGS[i].label).collect(),
            };
            let mut help = wrap(&names.join(", "), COLUMNS - 2);
            if help.len() > 2 {
                help.truncate(2);
                help[1] = format!("{}...", help[1].chars().take(COLUMNS - 6).collect::<String>());
            }
            help.resize(2, String::new());
            lines.extend(help.into_iter().map(|text| Line::of(1, text, INK)));
            lines.push(Line::of(1, "Enter or Right: open this section.", GOOD));
        }
        Some(_) => {
            if let (Some(s), Some((_, locked, pending))) = (SETTINGS.get(picked), shown.get(picked)) {
                let mut help = wrap(s.help, COLUMNS - 2);
                help.resize(2, String::new());
                lines.extend(help.into_iter().take(2).map(|text| Line::of(1, text, INK)));
                lines.push(if *locked {
                    Line::of(1, format!("Held by {} in the environment.", s.env), FAINT)
                } else if *pending {
                    Line::of(1, "Changed: applies the next time the game starts.", WARN)
                } else if s.key == crate::PRESET {
                    let waiting = preset_waiting(shown);
                    if waiting.is_empty() {
                        Line::of(1, "Sets the settings it covers; each applies as marked.", INK)
                    } else {
                        let mut text = format!("After a restart: {}", waiting.join(", "));
                        if text.len() > COLUMNS - 2 {
                            text = format!("{}...", text.chars().take(COLUMNS - 5).collect::<String>());
                        }
                        Line::of(1, text, WARN)
                    }
                } else if s.live {
                    Line::of(1, "Applies at once.", GOOD)
                } else {
                    Line::of(1, "Applies the next time the game starts.", FAINT)
                });
            }
        }
    }
    let mut now = wrap(&status(), COLUMNS - 2);
    now.resize(2, String::new());
    lines.extend(now.into_iter().take(2).map(|text| Line::of(1, text, GOOD)));
    lines.push(match at.section {
        None => Line::of(1, "Arrows: pick   Enter/Right: open   Esc or F9: close", FAINT),
        Some(_) => Line::of(1, "Arrows: pick, change  Del: default  Esc: back  F9: close", FAINT),
    });
    lines.push(Line::of(1, "Pad: D-pad, A open/next, X default, B back (View+Menu)", FAINT));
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
    let restarting = RESTARTING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let question = ASKING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let lines = match (restarting, question) {
        (Some(names), _) => restart_lines(&names),
        (None, Some(names)) => ask_lines(&names),
        (None, None) => lines(&crate::snapshot(), place()),
    };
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

    /// Standing in the section of setting `picked`, on it.
    fn inside(picked: usize) -> Place {
        Place { folder: None, section: Some(section_of(picked)), top: section_of(picked), picked }
    }

    const TOP: Place = Place { folder: None, section: None, top: 0, picked: 0 };

    #[test]
    fn sections_stand_together_and_cover_every_setting() {
        let sections = sections();
        let mut names: Vec<&str> = sections.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), sections.len(), "a section's settings are not together");
        assert_eq!(sections.iter().map(|(_, r)| r.len()).sum::<usize>(), SETTINGS.len());
        assert!(rows(&sections, None).len() <= LIST_ROWS, "the list of sections fits without scrolling");
        // every section is on one list: the first, or its folder's
        let folder = section_of(at("game_terrain_quality"));
        let inside = rows(&sections, Some(folder));
        assert!(inside.len() > 5 && inside.iter().all(|&i| folder_of(sections[i].0).0 == Some("Game settings (advanced)")));
        let top = rows(&sections, None);
        assert_eq!(top.iter().filter(|&&i| folder_of(sections[i].0).0.is_some()).count(), 1, "one line for the folder");
        assert_eq!(top.len() + inside.len() - 1, sections.len());
    }

    #[test]
    fn only_the_toggle_reaches_a_closed_menu() {
        let shown = shown();
        assert_eq!(act(Key::Down, false, TOP, &shown), None);
        assert_eq!(act(Key::Accept, false, TOP, &shown), None);
        let opened = act(Key::Toggle, false, inside(3), &shown).unwrap();
        assert!(opened.open);
        assert_eq!(opened.at, inside(3), "it opens where it was left");
        assert!(!act(Key::Toggle, true, inside(3), &shown).unwrap().open);
        assert!(!act(Key::Back, true, TOP, &shown).unwrap().open);
        // no settings (not a run): no menu
        assert_eq!(act(Key::Toggle, false, TOP, &[]), None);
    }

    #[test]
    fn the_list_of_sections_opens_one_and_back_returns() {
        let shown = shown();
        let sections = sections();
        let last = *rows(&sections, None).last().unwrap();
        assert_eq!(act(Key::Up, true, TOP, &shown).unwrap().at.top, last);
        assert_eq!(act(Key::Down, true, Place { top: last, ..TOP }, &shown).unwrap().at.top, 0);
        // nothing changes on the list
        for key in [Key::Left, Key::Reset] {
            assert_eq!(act(key, true, TOP, &shown).unwrap().change, None);
        }
        let lighting = section_of(at("ambient_level"));
        let opened = act(Key::Accept, true, Place { top: lighting, ..TOP }, &shown).unwrap();
        assert_eq!(opened.at.section, Some(lighting));
        assert_eq!(opened.at.picked, sections[lighting].1.start, "a setting of that section is picked");
        assert_eq!(opened.change, None, "opening changes nothing");
        let back = act(Key::Back, true, opened.at, &shown).unwrap();
        assert!(back.open);
        assert_eq!((back.at.section, back.at.top), (None, lighting));
        // a folder opens to its sections, a section of it to its settings,
        // and back goes the same way
        let first = rows(&sections, None).into_iter().find(|&i| folder_of(sections[i].0).0.is_some()).unwrap();
        let folder = act(Key::Accept, true, Place { top: first, ..TOP }, &shown).unwrap();
        assert_eq!((folder.at.folder, folder.at.section, folder.at.top), (Some(first), None, first));
        let inside = rows(&sections, Some(first));
        let down = act(Key::Down, true, folder.at, &shown).unwrap();
        assert_eq!(down.at.top, inside[1]);
        assert_eq!(act(Key::Up, true, folder.at, &shown).unwrap().at.top, *inside.last().unwrap());
        let opened = act(Key::Accept, true, down.at, &shown).unwrap();
        assert_eq!((opened.at.folder, opened.at.section), (Some(first), Some(inside[1])));
        assert_eq!(opened.at.picked, sections[inside[1]].1.start);
        let back = act(Key::Back, true, opened.at, &shown).unwrap();
        assert_eq!((back.at.folder, back.at.section, back.at.top), (Some(first), None, inside[1]));
        let out = act(Key::Back, true, back.at, &shown).unwrap();
        assert_eq!((out.open, out.at.folder, out.at.top), (true, None, first));
        // a section of a folder reached another way goes back to its folder's list
        let direct = Place { folder: None, section: Some(inside[2]), top: 0, picked: sections[inside[2]].1.start };
        assert_eq!(act(Key::Back, true, direct, &shown).unwrap().at.folder, Some(first));
    }

    #[test]
    fn up_and_down_go_round_a_section_and_left_and_right_change() {
        let mut shown = shown();
        let sections = sections();
        let (_, range) = &sections[section_of(at("game_texture_lod"))];
        let (first, last) = (range.start, range.end - 1);
        assert_eq!(act(Key::Up, true, inside(first), &shown).unwrap().at.picked, last);
        assert_eq!(act(Key::Down, true, inside(last), &shown).unwrap().at.picked, first);
        assert_eq!(act(Key::Down, true, inside(first), &shown).unwrap().at.picked, first + 1);
        let level = at("ambient_level");
        assert_eq!(act(Key::Right, true, inside(level), &shown).unwrap().change.as_deref(), Some("0.35"));
        assert_eq!(act(Key::Left, true, inside(level), &shown).unwrap().change.as_deref(), Some("0.25"));
        assert_eq!(act(Key::Accept, true, inside(at("hud")), &shown).unwrap().change.as_deref(), Some("off"));
        shown[level].0 = "1.50".to_owned();
        assert_eq!(act(Key::Reset, true, inside(level), &shown).unwrap().change.as_deref(), Some("0.30"));
        // held by the environment: shown, not changed
        shown[level].1 = true;
        for key in [Key::Left, Key::Right, Key::Accept, Key::Reset] {
            assert_eq!(act(key, true, inside(level), &shown), Some(Outcome { open: true, at: inside(level), change: None }));
        }
    }

    #[test]
    fn every_line_fits_and_the_picked_one_is_marked() {
        let mut shown = shown();
        let uma = at("unified_memory");
        shown[uma] = ("off".to_owned(), false, true);
        shown[at("hud")] = ("a value far too long to fit in its column".to_owned(), true, false);
        let fits = |lines: &[Line]| {
            assert_eq!(lines.len(), 1 + LIST_ROWS + 8, "one size wherever it stands");
            for line in lines {
                for (column, text, _) in &line.pieces {
                    assert!(column + text.len() <= COLUMNS, "{text:?} at {column}");
                    assert!(text.is_ascii());
                }
            }
            let marked: Vec<&Line> = lines.iter().filter(|l| l.paper == PICKED_PAPER).collect();
            assert_eq!(marked.len(), 1);
            marked[0].pieces.iter().map(|p| p.1.clone()).collect::<Vec<_>>()
        };
        for picked in 0..shown.len() {
            let marked = fits(&lines(&shown, inside(picked)));
            assert!(marked.iter().any(|text| text == SETTINGS[picked].label));
        }
        let sections = sections();
        for top in rows(&sections, None) {
            let marked = fits(&lines(&shown, Place { top, ..TOP }));
            let (folder, name) = folder_of(sections[top].0);
            assert!(marked.iter().any(|text| text == folder.unwrap_or(name)));
            if folder.is_some() {
                for inside in rows(&sections, Some(top)) {
                    let marked = fits(&lines(&shown, Place { folder: Some(top), top: inside, ..TOP }));
                    assert!(marked.iter().any(|text| text == folder_of(sections[inside].0).1));
                }
            }
        }
        let lines = lines(&shown, inside(uma));
        let texts: Vec<&str> = lines.iter().flat_map(|l| l.pieces.iter().map(|p| p.1.as_str())).collect();
        assert!(texts.contains(&"< off >") && texts.contains(&"* restart"));
        assert!(texts.contains(&"Changed: applies the next time the game starts."));
        let held = super::lines(&shown, inside(at("hud")));
        let texts: Vec<&str> = held.iter().flat_map(|l| l.pieces.iter().map(|p| p.1.as_str())).collect();
        assert!(texts.contains(&"environment"));
        // the list of sections says which hold a change for the next start
        let top = super::lines(&shown, Place { top: section_of(uma), ..TOP });
        assert!(top.iter().any(|l| l.pieces.iter().any(|p| p.1 == "* restart")));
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
    fn the_preset_heads_the_list_of_sections() {
        let top = lines(&shown(), TOP);
        assert!(top[1].pieces.iter().any(|(_, text, _)| text == SETTINGS[0].section));
        assert_eq!(top[1].paper, PICKED_PAPER);
        let inside = lines(&shown(), inside(at(crate::PRESET)));
        assert_eq!(inside[0].pieces[0].1, format!("SETTINGS > {}", SETTINGS[0].section.to_uppercase()));
        assert!(inside[1].pieces.iter().any(|(_, text, _)| text == "Preset"));
        assert_eq!(inside[1].paper, PICKED_PAPER);
    }

    #[test]
    fn closing_with_restart_settings_changed_restarts_only_with_auto_restart() {
        let pending = ["Tree quality"];
        assert!(restarts(true, false, true, &pending));
        assert!(!restarts(true, false, false, &pending), "auto_restart off: as before");
        assert!(!restarts(true, false, true, &[]), "nothing waits for a restart");
        assert!(!restarts(false, true, true, &pending), "opening the menu");
        assert!(!restarts(true, true, true, &pending), "moving in it");
        assert!(asks(true, false, false, true, &pending, &[]), "auto_restart off: asks");
        assert!(!asks(true, false, true, true, &pending, &[]), "auto_restart on restarts instead");
        assert!(!asks(true, false, false, false, &pending, &[]), "nothing to restart with");
        assert!(!asks(true, false, false, true, &[], &[]), "nothing waits");
        assert!(!asks(true, false, false, true, &pending, &pending), "answered later for these");
        assert!(asks(true, false, false, true, &pending, &["Render scale"]), "another one waits now");
        assert!(!asks(false, true, false, true, &pending, &[]), "opening the menu");
        assert!(ask_lines(&["Tree quality"; 40]).len() <= 13);
        let lines = restart_lines(&["Tree quality"; 40]);
        assert!(lines.iter().any(|l| l.pieces.iter().any(|p| p.1 == "Restarting to apply:")));
        assert!(lines.len() <= 9, "the names are cut short");
        for line in &lines {
            for (column, text, _) in &line.pieces {
                assert!(column + text.chars().count() <= COLUMNS, "{text}");
            }
        }
    }

    #[test]
    fn the_menu_is_sized_to_the_frame() {
        let rows = lines(&shown(), TOP).len();
        assert_eq!(scale_for(rows, 3840, 2160), Some(6));
        assert_eq!(scale_for(rows, 1920, 1080), Some(3));
        assert_eq!(scale_for(rows, 1280, 720), Some(2));
        assert_eq!(scale_for(rows, 320, 200), None);
    }
}
