//! Which writers told us that a title texture changed: counted
//! (`VICTORY_TEXTURE_EVENT_DIRTY=1`), or acted on (`VICTORY_TEXTURE_EVENTS=1`,
//! for textures untiled on the card); both off by default.
//!
//! Title texture memory is written by four kinds of writer
//! (`docs/in-place-plan.md`, section 2), and the runtime sees three:
//!
//! 1. its own streaming writes: DirectStorage into the title's pages and the
//!    kernel's file reads (`crate::watch::writing`, the runtime's
//!    `kernel_will_write`, `title_memory_written`, and the end of a
//!    `crate::watch::kernel_writing`);
//! 2. GPU copies into title memory and shader writes to it, recorded in
//!    lists ([`note_at_submission`]: when the list is submitted, in step
//!    order; `crate::shadow::Shadow::gpu_writes`, buffer copies, texture
//!    read-backs), and what the runtime puts into title memory on the
//!    card's behalf once a list has run ([`after`]: copy-back, read-backs
//!    landed, `crate::texback`);
//! 3. page remaps (`title_memory_remapped`, `title_memory_unmapping`).
//!
//! The fourth, the title's own CPU writes (glyphs, movie planes, CPU
//! decompression), only guards or a hash see.
//!
//! **Counting** (`VICTORY_TEXTURE_EVENT_DIRTY=1`): at every check of a
//! texture, what each source said since the texture's last check against
//! what the current detection (write watch, guards, hash) found. Changes no
//! event announced are the textures that need guards still.
//!
//! **Acting** (`VICTORY_TEXTURE_EVENTS=1`, see `Staging::refresh_by_events`):
//! a texture untiled on the card is first checked as before for a while
//! (learning, [`learn_frames`]): a change found with no event (in that check
//! or the one before, [`checked`]) puts it on the CPU-written list
//! ([`listed`]), and it keeps write watch, guards and hashing for good.
//! Every other texture is from then on marked changed by events alone: no
//! asking, no guard, no read of its bytes. A GPU write's event marks it
//! changed at that check and at the next (the card writes after the
//! submission that announced it). A safety net ([`net_turn`]) hashes a few
//! such textures a frame; a change it finds marks the texture changed, and
//! one no event announced also lists it (logged, the first 16 times).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use crate::host::HostList;

/// `VICTORY_TEXTURE_EVENT_DIRTY=1`: count.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_EVENT_DIRTY").is_some_and(|v| v == "1"))
}

/// `VICTORY_TEXTURE_EVENTS=1`: textures untiled on the card are marked
/// changed by events (off by default).
pub(crate) fn driving() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_TEXTURE_EVENTS").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                learn_frames = learn_frames(),
                net_per_frame = net_per_frame(),
                "textures untiled on the card are marked changed by events; guards and hashing only for those found \
                 written by the CPU (VICTORY_TEXTURE_EVENTS=1)"
            );
        }
        on
    })
}

/// Whether events are kept at all.
fn kept() -> bool {
    cfg!(test) || on() || driving()
}

/// Frames a texture is checked as before, from its first check, before
/// events alone mark it changed (`VICTORY_TEXTURE_EVENTS_LEARN`, 120).
pub(super) fn learn_frames() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| std::env::var("VICTORY_TEXTURE_EVENTS_LEARN").ok().and_then(|v| v.parse().ok()).unwrap_or(120))
}

/// Checks a texture has at least in its learning.
pub(super) const LEARN_CHECKS: u32 = 4;

/// Safety-net hashes a frame at most (`VICTORY_TEXTURE_EVENTS_NET`, 4; 0:
/// none).
fn net_per_frame() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| std::env::var("VICTORY_TEXTURE_EVENTS_NET").ok().and_then(|v| v.parse().ok()).unwrap_or(4))
}

/// Bytes the safety net reads a frame at most (but one texture always).
const NET_BYTES: u64 = 16 << 20;
/// Frames at least between two safety-net hashes of one texture.
const NET_PERIOD: u64 = 30;

/// A writer the runtime sees.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Source {
    Stream = 0,
    Gpu = 1,
    Remap = 2,
}

const PAGE: usize = 64 << 10;
/// Pages kept at most; past it the book starts again (and every texture
/// counts as changed by it, [`Since::reset`]).
const PAGES_MOST: usize = 1 << 22;

/// By 64 KiB page, the newest event of each source there; the number the
/// last event got, and the last one forgotten when the book started again.
#[derive(Default)]
struct Book {
    pages: HashMap<usize, [u64; 3]>,
    seq: u64,
    cleared: u64,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);
/// `Book::seq`, written with the book held, after the event's pages.
static SEQ: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// The texture refresh running on this thread detiled (found a change).
    pub(super) static DETILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A writer of `source` wrote (or remapped) title memory `[at, at + len)`.
/// Called once the bytes are there (or, before, and again after).
pub(crate) fn note(source: Source, at: usize, len: usize) {
    if !kept() || len == 0 {
        return;
    }
    let mut book = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    let book = book.get_or_insert_with(Book::default);
    if book.pages.len() > PAGES_MOST {
        book.pages.clear();
        book.cleared = book.seq;
    }
    book.seq += 1;
    let seq = book.seq;
    for page in at / PAGE..=at.saturating_add(len - 1) / PAGE {
        book.pages.entry(page).or_default()[source as usize] = seq;
    }
    SEQ.store(seq, Relaxed);
}

/// [`note`] when `list` is submitted, among its steps.
pub(crate) fn note_at_submission(list: &HostList, source: Source, at: usize, len: usize) {
    if kept() && len != 0 {
        list.defer_host(move || note(source, at, len));
    }
}

/// [`note`] when dropped: for a write that may end at any of several
/// returns.
pub(crate) struct After(Source, usize, usize);

impl Drop for After {
    fn drop(&mut self) {
        note(self.0, self.1, self.2);
    }
}

/// An [`After`] for `[at, at + len)`.
pub(crate) fn after(source: Source, at: usize, len: usize) -> After {
    After(source, at, len)
}

/// What the events said of a range since a check: where they stand now,
/// which sources wrote it since, and whether the book started again since
/// (what it said before is lost: as good as written).
#[derive(Clone, Copy, Default)]
pub(super) struct Since {
    pub(super) now: u64,
    pub(super) newer: [bool; 3],
    pub(super) reset: bool,
}

impl Since {
    pub(super) fn any(&self) -> bool {
        self.reset || self.newer.iter().any(|&n| n)
    }

    pub(super) fn gpu(&self) -> bool {
        self.newer[Source::Gpu as usize]
    }
}

/// The events of `[at, at + len)` after `last` (where they stood at an
/// earlier check).
pub(super) fn since(at: usize, len: usize, last: u64) -> Since {
    // Nothing numbered after `last`: an event under way gets a higher
    // number, and is found by the next check.
    let quick = SEQ.load(Relaxed);
    if quick <= last {
        return Since { now: last, ..Since::default() };
    }
    let book = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(book) = book.as_ref() else {
        return Since { now: last, ..Since::default() };
    };
    let mut newest = [0u64; 3];
    if len != 0 {
        for page in at / PAGE..=at.saturating_add(len - 1) / PAGE {
            if let Some(e) = book.pages.get(&page) {
                for s in 0..3 {
                    newest[s] = newest[s].max(e[s]);
                }
            }
        }
    }
    Since { now: book.seq, newer: newest.map(|n| n > last), reset: last < book.cleared }
}

/// Since the last frame-rate line (counting): checks, first checks, changes
/// found; would-be updates by source, by any; changes with an event,
/// without; events with no change found.
static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

/// A texture at `[at, at + len)` was checked, the current detection found it
/// `changed`; `seen` is where the events stood at its check before, `graced`
/// whether events announced anything then. Returns whether the change came
/// with no event, now or at the check before (a write announced before its
/// bytes were there, or a card write announced at its submission, is found
/// one check late).
pub(super) fn checked(at: usize, len: usize, seen: &AtomicU64, graced: &std::sync::atomic::AtomicBool, changed: bool) -> bool {
    let last = seen.load(Relaxed);
    let since = since(at, len, last);
    seen.store(since.now, Relaxed);
    let any = since.any();
    let before = graced.swap(any, Relaxed);
    STATS[0].fetch_add(1, Relaxed);
    if last == 0 {
        STATS[1].fetch_add(1, Relaxed);
        return false;
    }
    for (s, &w) in since.newer.iter().enumerate() {
        if w {
            STATS[3 + s].fetch_add(1, Relaxed);
        }
    }
    STATS[2].fetch_add(u64::from(changed), Relaxed);
    STATS[6].fetch_add(u64::from(any), Relaxed);
    STATS[7].fetch_add(u64::from(changed && !any), Relaxed);
    STATS[8].fetch_add(u64::from(any && !changed), Relaxed);
    changed && !any && !before
}

/// Since the last frame-rate line (acting), see [`Driven`].
static DRIVEN: [AtomicU64; Driven::Count as usize] = [const { AtomicU64::new(0) }; Driven::Count as usize];

/// What [`DRIVEN`] counts.
#[derive(Clone, Copy)]
pub(super) enum Driven {
    /// Checks of textures marked changed by events alone, still learning,
    /// on the CPU-written list, and checked as before for another reason
    /// (one upload picked by index, a bake).
    ByEvents,
    Learning,
    Listed,
    Other,
    /// Checks of the first kind with no hash (and their bytes).
    Avoided,
    AvoidedBytes,
    /// Textures marked changed, and by which: streaming, GPU writes,
    /// remaps, a GPU write's second look, the book started again.
    Marked,
    ByStream,
    ByGpu,
    ByRemap,
    ByGpuAgain,
    ByReset,
    /// Textures that ended their learning clean, and listed by it.
    Graduated,
    Learnt,
    /// Safety-net hashes, their bytes, changes they found, and changes no
    /// event announced (listed).
    Net,
    NetBytes,
    NetChanged,
    NetCaught,
    Count,
}

pub(super) fn count(what: Driven, n: u64) {
    DRIVEN[what as usize].fetch_add(n, Relaxed);
}

/// A texture marked changed by events.
pub(super) fn marked(since: &Since, again: bool) {
    count(Driven::Marked, 1);
    for (s, what) in [Driven::ByStream, Driven::ByGpu, Driven::ByRemap].into_iter().enumerate() {
        if since.newer[s] {
            count(what, 1);
        }
    }
    if again {
        count(Driven::ByGpuAgain, 1);
    }
    if since.reset {
        count(Driven::ByReset, 1);
    }
}

/// The CPU-written list: the first addresses of textures a change was
/// found in that no event announced. Kept for the run.
static LISTED: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
static LISTED_ALL: AtomicU64 = AtomicU64::new(0);

/// Whether the texture at `at` is on the CPU-written list.
pub(super) fn cpu_written(at: usize) -> bool {
    LISTED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|set| set.contains(&at))
}

/// Why a texture is put on the CPU-written list.
#[derive(Clone, Copy, Debug)]
pub(super) enum Why {
    /// Its learning found a change no event announced.
    Learnt,
    /// The safety net did.
    Caught,
}

/// Puts the texture at `[at, at + len)` on the CPU-written list.
pub(super) fn listed(at: usize, len: usize, why: Why) {
    let new = LISTED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).insert(at);
    if !new {
        return;
    }
    let n = LISTED_ALL.fetch_add(1, Relaxed) + 1;
    match why {
        Why::Learnt => count(Driven::Learnt, 1),
        Why::Caught => {
            count(Driven::NetCaught, 1);
            static CAUGHT: AtomicU64 = AtomicU64::new(0);
            let caught = CAUGHT.fetch_add(1, Relaxed) + 1;
            if caught <= 16 {
                tracing::warn!(
                    memory = format_args!("{at:#x}"),
                    bytes = len,
                    frame = crate::frame::current(),
                    caught,
                    listed = n,
                    "a texture marked changed by events alone changed with no event (found by the safety net): on the \
                     CPU-written list from now on, guards and hashing (VICTORY_TEXTURE_EVENTS=1)"
                );
            }
        }
    }
}

static NET_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
static NET_USED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether a texture of `size` bytes, whose last safety-net hash was in
/// frame `last`, is hashed by the net now (then `last` is now).
pub(super) fn net_turn(last: &mut u64, size: usize) -> bool {
    let most = net_per_frame();
    let frame = crate::frame::current();
    if most == 0 || frame < last.saturating_add(NET_PERIOD) {
        return false;
    }
    let was = NET_FRAME.load(Relaxed);
    if was != frame && NET_FRAME.compare_exchange(was, frame, Relaxed, Relaxed).is_ok() {
        NET_USED[0].store(0, Relaxed);
        NET_USED[1].store(0, Relaxed);
    }
    let n = NET_USED[0].fetch_add(1, Relaxed);
    if n >= most {
        return false;
    }
    let bytes = NET_USED[1].fetch_add(size as u64, Relaxed);
    if n != 0 && bytes + size as u64 > NET_BYTES {
        return false;
    }
    *last = frame;
    true
}

/// The frame-rate line's.
pub(crate) fn line(frames: f64) {
    if on() {
        let [checks, first, changed, stream, gpu, remap, any, blind, extra] = std::array::from_fn(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
        tracing::info!(
            "texture change sources per frame (VICTORY_TEXTURE_EVENT_DIRTY=1): {checks:.0} checks ({first:.0} first ones, not counted \
             below); the current detection found {changed:.1} changed; events since a texture's last check would update {any:.1}: \
             streaming {stream:.1}, GPU copies and shader writes {gpu:.1}, remaps {remap:.1}; changes found with no event (CPU writers, \
             which keep guards) {blind:.1}; updates events ask for that the detection found unchanged {extra:.1}"
        );
    }
    if driving() {
        let d: [f64; Driven::Count as usize] = std::array::from_fn(|i| DRIVEN[i].swap(0, Relaxed) as f64);
        let f = |w: Driven| d[w as usize] / frames;
        let mb = |w: Driven| d[w as usize] / frames / f64::from(1u32 << 20);
        tracing::info!(
            "textures marked changed by events per frame (VICTORY_TEXTURE_EVENTS=1): checks {:.0} by events alone, {:.0} learning, \
             {:.0} CPU-written (listed), {:.0} as before for another reason; hashes avoided {:.0} ({:.1} MB not read); marked \
             changed {:.1}: streaming {:.1}, GPU writes {:.1}, remaps {:.1}, a GPU write's second look {:.1}, events forgotten \
             {:.1}; ended learning clean {:.1}, listed by learning {:.2}; safety net {:.1} hashes ({:.1} MB), {:.2} changes found, \
             {:.2} with no event (caught, listed); {} textures on the CPU-written list",
            f(Driven::ByEvents),
            f(Driven::Learning),
            f(Driven::Listed),
            f(Driven::Other),
            f(Driven::Avoided),
            mb(Driven::AvoidedBytes),
            f(Driven::Marked),
            f(Driven::ByStream),
            f(Driven::ByGpu),
            f(Driven::ByRemap),
            f(Driven::ByGpuAgain),
            f(Driven::ByReset),
            f(Driven::Graduated),
            f(Driven::Learnt),
            f(Driven::Net),
            mb(Driven::NetBytes),
            f(Driven::NetChanged),
            f(Driven::NetCaught),
            LISTED_ALL.load(Relaxed),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test touches the book: it is global.
    #[test]
    fn events_are_found_after_the_check_that_saw_them_not_before() {
        let at = 0x7f00_0000_0000usize;
        let start = since(at, PAGE, 0).now;
        note(Source::Stream, at + 100, 10);
        let s = since(at, PAGE, start);
        assert!(s.newer[0] && !s.gpu());
        assert!(!since(at, PAGE, s.now).any());
        assert!(!since(at + PAGE, PAGE, start).newer[0]);
        note(Source::Gpu, at + PAGE - 1, 2);
        let g = since(at + PAGE, PAGE, s.now);
        assert!(g.gpu());
    }
}
