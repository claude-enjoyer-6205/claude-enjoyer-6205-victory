//! Renderer port #2: the title's writes of descriptor records into its
//! shader-visible heap say which slots they wrote, and the per-frame look at
//! every changed heap page goes (`VICTORY_PORT_DESCRIPTORS=1`, off by
//! default; read in [`on`]).
//!
//! What the title does (its main executable; `victory-loader`'s
//! `descriptor_sites` has the code): its placed shader-visible view heap is
//! the memory of its frame allocator (image +0x4d9f400), which hands out the
//! draws' and dispatches' descriptor tables and much else (constants, list
//! nodes). The tables are filled one 32-byte record at a time by six stores
//! in two functions (+0x4d9efd0, +0x4eec8e0); views made by our calls
//! (`Create*View`, `CopyDescriptors*`) are mirrored where they are made
//! (`descriptor::mirror`). What the layer did before: the write watch's
//! changed 64 KiB pages of the heap, every slot on them read and compared
//! with the one last seen (~290 pages, ~600,000 slots, 15-16 ms a frame of
//! the heap-sync thread, 5-7 of it asking the watch, run port1-3).
//!
//! What is done here: the six stores are patched (`descriptor_sites`) to set
//! a byte per slot and per 128 slots in maps of ours ([`MARKS`]), as is the
//! end of an inline copy of 128 bytes (+0x4d9f272, its view records), and our
//! own mirroring marks too; `descriptor::sync_heaps` takes the marked slots
//! ([`take`]) in place of the changed pages, and compares and makes only
//! those, as before.
//!
//! Correctness first, the fallback: once a frame a few of the pages the
//! write watch says were written ([`check_budget`], every
//! [`check_every`] frames asked) are looked at whole, as before; a slot found
//! with a new view record that no mark told of is made (so it is right from
//! then on) and counted, with the place in the title's code that last
//! faulted on its 64 KiB block when the guards saw one ([`faulted`]): a writer
//! the patches miss shows in the log. Records that are not views (the
//! allocator's other data) are made as before and counted apart.
//!
//! Assumption: a slot whose view record the title overwrote with other data
//! (not a view) and no mark told of keeps showing its old view on the host
//! until the fallback looks at its page; nothing reads such a slot as a
//! descriptor (the title wrote no descriptor there).
//!
//! A written slot is shown before the draws that use it (brief black
//! textures, fix-port2):
//! - view records the fallback finds that no mark told of, of no draw's
//!   table, mean a writer the patches miss: once [`rearm`]'s count of them
//!   (8) came within its window (60 frames), for [`scan_frames`] frames the
//!   parts the write watch says were written are looked at whole
//!   ([`scanning`]; said in the log): those of a page such a record was
//!   found on lately (hot) every round, the others once a frame
//!   (`VICTORY_PORT_DESCRIPTORS_SCAN_ALL=1`: all every round, as first
//!   done). Records of draws' tables do not count: the draws make them, and
//!   the rounds leave them to the draws. In runs base4, base5 and stage1b
//!   one record was enough, 210-250 a frame came, and the scan never ended
//!   (21-26 ms a frame of the heap-sync thread);
//! - the watch's parts of 4 KiB are kept: a block of the title's frame
//!   allocator is filled over many rounds, and each round looked at the
//!   whole 64 KiB page again;
//! - with `VICTORY_PORT_DESCRIPTORS_TRACE=<pages>` the writers of such
//!   records are caught one by one (the trace, below);
//! - the fallback looks at every page the watch said was written before it
//!   asks again (at least [`check_budget`] a frame);
//! - a marked run whose read fails (title memory unmapped for a moment) is
//!   marked again, and a fallback page put back ([`mark_again`],
//!   [`check_again`]);
//! - the title's copies mark each view record they write any byte of, not
//!   only those whose first byte they write;
//! - marks told and not taken for a whole frame line are said
//!   ([`line`]).

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::{AcqRel, Acquire, Relaxed, Release}};

/// Whether renderer port #2 is on.
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // Read once, here: the switch of renderer port #2.
    *ON.get_or_init(|| std::env::var("VICTORY_PORT_DESCRIPTORS").is_ok_and(|v| v.trim() == "1"))
}

/// What the patched stores read (`victory_loader::descriptor_sites`,
/// `MARKS_LEN` bytes): the heap's first byte, its length (0: none), the map
/// of slots, the map of chunks of [`CHUNK`] slots.
#[repr(C)]
pub struct Marks {
    start: AtomicU64,
    len: AtomicU64,
    slots: AtomicPtr<AtomicU8>,
    chunks: AtomicPtr<AtomicU8>,
}

const _: () = assert!(size_of::<Marks>() == 32);

pub static MARKS: Marks = Marks {
    start: AtomicU64::new(0),
    len: AtomicU64::new(0),
    slots: AtomicPtr::new(std::ptr::null_mut()),
    chunks: AtomicPtr::new(std::ptr::null_mut()),
};

/// Slots a byte of the map of chunks stands for (4 KiB of records).
const CHUNK: usize = 128;

/// Where the stores' cells are, for `descriptor_sites::apply`.
pub fn marks_address() -> usize {
    std::ptr::from_ref(&MARKS) as usize
}

/// The title's image (base, size) and how many of its stores were patched.
static IMAGE: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// Told by the launcher: `patched` of the title's record stores in the image
/// at `base` (`size` bytes) mark their slots.
pub fn hooked(base: usize, size: usize, patched: usize) {
    IMAGE[0].store(base, Relaxed);
    IMAGE[1].store(size, Relaxed);
    IMAGE[2].store(patched, Relaxed);
}

/// Whether [`take`] stands for the heap's changed pages: the switch is on and
/// the stores were patched.
fn working() -> bool {
    on() && IMAGE[2].load(Relaxed) > 0
}

/// The heap whose slots are marked: its slots, the places in the title's
/// code that last faulted on each of its 64 KiB blocks, and for each of its
/// 64 KiB pages the frame (+1) a view record no mark told of, of no draw's
/// table, was last found there ([`hot`]).
struct Adopted {
    start: u64,
    count: usize,
    slots: &'static [AtomicU8],
    chunks: &'static [AtomicU8],
    writers: &'static [AtomicUsize],
    hot: &'static [AtomicU64],
}

impl Adopted {
    /// The [`Adopted::hot`] cell of the 64 KiB page `page` (its first byte).
    fn hot_of(&self, page: usize) -> Option<&AtomicU64> {
        let first = self.start as usize & !(crate::watch::PAGE - 1);
        self.hot.get(page.checked_sub(first)? / crate::watch::PAGE)
    }
}

static ADOPTED: std::sync::RwLock<Option<Adopted>> = std::sync::RwLock::new(None);

/// A placed shader-visible view heap of `count` records at `start`: the
/// first such is the one whose slots are marked. Whether it is.
pub(crate) fn adopt(start: u64, count: u32) -> bool {
    working() && adopt_now(start, count)
}

fn adopt_now(start: u64, count: u32) -> bool {
    let mut adopted = ADOPTED.write().unwrap_or_else(|e| e.into_inner());
    if adopted.is_some() {
        tracing::info!(start = format_args!("{start:#x}"), count, "renderer port 2: another placed view heap, looked at by its pages as before");
        return false;
    }
    let count = count as usize;
    let leak = |n: usize| -> &'static [AtomicU8] { Box::leak((0..n).map(|_| AtomicU8::new(0)).collect()) };
    // (Never freed: a store of the title's may be marking while the heap
    // goes; a few MB at most.)
    let slots = leak(count);
    let chunks = leak(count.div_ceil(CHUNK));
    let writers: &'static [AtomicUsize] = Box::leak((0..(count * 32).div_ceil(1 << 16)).map(|_| AtomicUsize::new(0)).collect());
    let pages = (start as usize % crate::watch::PAGE + count * 32).div_ceil(crate::watch::PAGE);
    let hot: &'static [AtomicU64] = Box::leak((0..pages).map(|_| AtomicU64::new(0)).collect());
    MARKS.slots.store(slots.as_ptr().cast_mut(), Release);
    MARKS.chunks.store(chunks.as_ptr().cast_mut(), Release);
    MARKS.start.store(start, Release);
    // Last: a store that sees a length sees the rest.
    MARKS.len.store(count as u64 * 32, Release);
    *adopted = Some(Adopted { start, count, slots, chunks, writers, hot });
    tracing::info!(
        start = format_args!("{start:#x}"),
        count,
        stores = IMAGE[2].load(Relaxed),
        "renderer port 2: the title's view heap's slots are told by its record stores and our calls, not looked for on its pages (VICTORY_PORT_DESCRIPTORS)"
    );
    true
}

/// The heap at `start` goes: nothing more is marked for it.
pub(crate) fn let_go(start: u64) {
    let mut adopted = ADOPTED.write().unwrap_or_else(|e| e.into_inner());
    if adopted.as_ref().is_some_and(|a| a.start == start) {
        MARKS.len.store(0, Release);
        *adopted = None;
        drop(adopted);
        trace_expire(0, true);
        tracing::info!(start = format_args!("{start:#x}"), "renderer port 2: the marked view heap went");
    }
}

/// Whether the heap at `start` is the one whose slots are marked.
pub(crate) fn adopted(start: u64) -> bool {
    ADOPTED.read().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|a| a.start == start)
}

/// Marks the slot at `handle` (a record our own calls wrote), if it is in the
/// marked heap.
#[inline]
pub(crate) fn mark(handle: u64) {
    let len = MARKS.len.load(Acquire);
    if len == 0 {
        return;
    }
    let at = handle.wrapping_sub(MARKS.start.load(Relaxed));
    if at >= len {
        return;
    }
    let slot = (at / 32) as usize;
    // SAFETY: the maps are leaked, as long as the length says.
    unsafe {
        (*MARKS.slots.load(Relaxed).add(slot)).store(1, Release);
        (*MARKS.chunks.load(Relaxed).add(slot / CHUNK)).store(1, Release);
    }
    MARKED_BY_US.fetch_add(1, Relaxed);
}

/// The marked heap's first byte and length in bytes, if one is adopted: for
/// the copy-back's look at what it writes there (`crate::shadow`).
pub(crate) fn heap_span() -> Option<(usize, usize)> {
    let len = MARKS.len.load(Acquire);
    (len != 0).then(|| (MARKS.start.load(Relaxed) as usize, len as usize))
}

/// The slots of `[from, to)` of the marked heap at `start` (a run of marks
/// taken whose records could not be read): marked again, for the next round.
pub(crate) fn mark_again(start: u64, from: usize, to: usize) {
    let adopted = ADOPTED.read().unwrap_or_else(|e| e.into_inner());
    let Some(a) = adopted.as_ref().filter(|a| a.start == start) else { return };
    let (first, last) = (((from as u64).saturating_sub(start) / 32) as usize, ((to as u64).saturating_sub(start).div_ceil(32) as usize).min(a.count));
    for slot in first..last {
        a.slots[slot].store(1, Release);
        a.chunks[slot / CHUNK].store(1, Release);
    }
    AGAIN.fetch_add(1, Relaxed);
}

/// Whether slot `index`'s mark is set (told, not yet taken).
fn marked(a: &Adopted, index: u32) -> bool {
    a.slots.get(index as usize).is_some_and(|s| s.load(Acquire) != 0)
}

/// The marked slots of the heap at `start`, each mark cleared, as runs of
/// slots `(first, count)`; `None` if it is not the marked heap.
pub(crate) fn take(start: u64) -> Option<Vec<(u32, u32)>> {
    let began = std::time::Instant::now();
    let adopted = ADOPTED.read().unwrap_or_else(|e| e.into_inner());
    let a = adopted.as_ref().filter(|a| a.start == start)?;
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut n = 0u64;
    for (c, chunk) in a.chunks.iter().enumerate() {
        if chunk.load(Relaxed) == 0 {
            continue;
        }
        // Cleared before its slots are read: a mark set meanwhile sets it again.
        chunk.swap(0, AcqRel);
        let first = c * CHUNK;
        for (i, slot) in a.slots[first..(first + CHUNK).min(a.count)].iter().enumerate() {
            if slot.load(Relaxed) == 0 || slot.swap(0, AcqRel) == 0 {
                continue;
            }
            let index = (first + i) as u32;
            n += 1;
            match runs.last_mut() {
                Some((at, len)) if *at + *len == index => *len += 1,
                _ => runs.push((index, 1)),
            }
        }
    }
    TAKEN[0].fetch_add(n, Relaxed);
    TAKEN[1].fetch_add(1, Relaxed);
    TAKEN[2].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    Some(runs)
}

/// A write fault of the title's at `at` (from its instruction at `rip`),
/// if in the marked heap: who wrote its block last, for [`missed`].
pub(crate) fn faulted(at: usize, rip: usize) {
    if MARKS.len.load(Relaxed) == 0 {
        return;
    }
    let Ok(adopted) = ADOPTED.try_read() else { return };
    if let Some(a) = adopted.as_ref() {
        let off = (at as u64).wrapping_sub(a.start);
        if let Some(w) = a.writers.get((off >> 16) as usize) {
            w.store(rip, Relaxed);
        }
    }
}

/// Frames between askings of the write watch for the fallback
/// (`VICTORY_PORT_DESCRIPTORS_EVERY=<frames>`, 8 if not given).
fn check_every() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("VICTORY_PORT_DESCRIPTORS_EVERY").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8u64).max(1))
}

/// Pages the fallback looks at a frame (`VICTORY_PORT_DESCRIPTORS_CHECK=<pages>`,
/// 16 if not given; 0: none).
fn check_budget() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("VICTORY_PORT_DESCRIPTORS_CHECK").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(16usize))
}

/// Frames the heap's changed pages are looked at whole again after the
/// fallback found a view record no mark told of
/// (`VICTORY_PORT_DESCRIPTORS_SCAN=<frames>`, 120 if not given; 0: never,
/// the fallback alone, as first done).
fn scan_frames() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("VICTORY_PORT_DESCRIPTORS_SCAN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(120u64))
}

/// How many view records no mark told of, of no draw's table, within how
/// many frames, switch the scan on ([`scan_from`]):
/// `VICTORY_PORT_DESCRIPTORS_REARM=<records>[/<frames>]`, 8 in 60 if not
/// given (`1`: one, as first done).
///
/// Records of a draw's table do not count: a draw makes what it reads of its
/// tables itself, and the heap's rounds leave such records to it
/// (`descriptor::sync_heaps`), so finding them sooner changes nothing.
fn rearm() -> (u64, u64) {
    static N: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        let v = std::env::var("VICTORY_PORT_DESCRIPTORS_REARM").unwrap_or_default();
        let mut it = v.trim().splitn(2, '/');
        let n = it.next().and_then(|n| n.trim().parse().ok()).unwrap_or(8u64).max(1);
        let frames = it.next().and_then(|f| f.trim().parse().ok()).unwrap_or(60u64).max(1);
        (n, frames)
    })
}

/// Whether the scan looks at every changed page every round, as first done
/// (`VICTORY_PORT_DESCRIPTORS_SCAN_ALL=1`), rather than the hot pages every
/// round and the others once a frame ([`to_check`]).
fn scan_all() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_PORT_DESCRIPTORS_SCAN_ALL").is_ok_and(|v| v.trim() == "1"))
}

/// Whether the 64 KiB page whose cell is `hot` is hot at `frame`: a view
/// record no mark told of, of no draw's table, was found on it within the
/// last [`scan_frames`] frames.
fn is_hot(hot: &AtomicU64, frame: u64) -> bool {
    let stamp = hot.load(Relaxed);
    stamp != 0 && frame < stamp - 1 + scan_frames().max(1)
}

/// The window of [`rearm`]: its first frame and the records counted in it.
static REARM: std::sync::Mutex<(u64, u64)> = std::sync::Mutex::new((0, 0));

/// A view record no mark told of, of no draw's table, found at `frame`:
/// counted in the window, the scan switched on when the window has
/// [`rearm`]'s count.
fn count_toward_scan(frame: u64) {
    let (n, frames) = rearm();
    let due = {
        let mut w = REARM.lock().unwrap_or_else(|e| e.into_inner());
        if w.1 == 0 || frame >= w.0 + frames {
            *w = (frame, 0);
        }
        w.1 += 1;
        w.1 >= n
    };
    if due {
        scan_from(frame);
    } else {
        UNDER_REARM.fetch_add(1, Relaxed);
    }
}

/// Since the last line: view records no mark told of that did not (yet)
/// switch the scan on ([`rearm`]).
static UNDER_REARM: AtomicU64 = AtomicU64::new(0);

/// The frame until which every changed page is looked at whole ([`scanning`]).
static SCAN_UNTIL: AtomicU64 = AtomicU64::new(0);
/// Since the start: times the changed pages went back to being looked at whole.
static SCANS: AtomicU64 = AtomicU64::new(0);
/// Since the last line: rounds that looked at every changed page.
static SCAN_ROUNDS: AtomicU64 = AtomicU64::new(0);

/// Whether this frame's rounds look at the pages the write watch says were
/// written (a writer the patches miss was seen lately): those of hot pages
/// every round, the others once a frame ([`to_check`]).
pub(crate) fn scanning(frame: u64) -> bool {
    let on = frame < SCAN_UNTIL.load(Relaxed);
    if on {
        SCAN_ROUNDS.fetch_add(1, Relaxed);
    }
    on
}

/// A view record no mark told of was found at `frame`: the changed pages are
/// looked at whole for a while.
fn scan_from(frame: u64) {
    let frames = scan_frames();
    if frames == 0 {
        return;
    }
    let before = SCAN_UNTIL.fetch_max(frame + frames, Relaxed);
    if before <= frame {
        let n = SCANS.fetch_add(1, Relaxed);
        if n < 20 || n.is_power_of_two() {
            tracing::warn!(
                frame,
                frames,
                since_start = n + 1,
                "renderer port 2: a view record no store told of: the heap's changed pages are looked at whole again for a while, as without the port (VICTORY_PORT_DESCRIPTORS_SCAN=<frames>)"
            );
        }
    }
}

/// Bytes of the parts of a page the write watch tells of apart.
const PART: usize = 4096;

/// The parts of a 64 KiB page in `[lo, hi)` (offsets in the page, `lo < hi`),
/// a bit each.
fn parts_of(lo: usize, hi: usize) -> u16 {
    let (first, past) = (lo / PART, hi.div_ceil(PART).min(crate::watch::PAGE / PART));
    (((1u32 << past) - 1) & !((1u32 << first) - 1)) as u16
}

/// `[from, to)` added to `pages` (64 KiB page, its parts).
fn add_parts(pages: &mut std::collections::BTreeMap<usize, u16>, from: usize, to: usize) {
    let mut page = from & !(crate::watch::PAGE - 1);
    while page < to {
        let (lo, hi) = (from.max(page) - page, to.min(page + crate::watch::PAGE) - page);
        if lo < hi {
            *pages.entry(page).or_default() |= parts_of(lo, hi);
        }
        page += crate::watch::PAGE;
    }
}

/// The fallback's pages: those the watch said were written, not looked at
/// yet, with the parts of each it said were (4 KiB each: a page the title's
/// frame allocator hands out is filled over many rounds, and was looked at
/// whole at each); the frame it last asked in, and the frame it last looked
/// in.
struct Fallback {
    pages: std::collections::BTreeMap<usize, u16>,
    asked: u64,
    looked: u64,
    /// The page it goes on from (round the heap).
    next: usize,
    /// Pages a frame that look at all of `pages` before the next asking.
    per_frame: usize,
}

static FALLBACK: std::sync::Mutex<Fallback> =
    std::sync::Mutex::new(Fallback { pages: std::collections::BTreeMap::new(), asked: 0, looked: 0, next: 0, per_frame: 0 });

/// Whether to ask the write watch of the marked heap this frame.
pub(crate) fn ask_due(frame: u64) -> bool {
    let mut f = FALLBACK.lock().unwrap_or_else(|e| e.into_inner());
    if check_budget() == 0 || f.asked != 0 && frame < f.asked + check_every() {
        return false;
    }
    f.asked = frame.max(1);
    true
}

/// What the watch said was written (byte ranges), for later.
pub(crate) fn asked(ranges: &[(usize, usize)]) {
    let mut f = FALLBACK.lock().unwrap_or_else(|e| e.into_inner());
    for &(from, to) in ranges {
        add_parts(&mut f.pages, from, to);
    }
    // Every page told of is looked at before the watch is asked again: a
    // record no mark told of waits some frames at most, not until a budget
    // of 16 pages a frame got round the heap (~600 pages, a second or more).
    f.per_frame = f.pages.len().div_ceil(check_every() as usize);
}

/// A range given by [`to_check`] that could not be read: looked at again.
pub(crate) fn check_again(from: usize, to: usize) {
    add_parts(&mut FALLBACK.lock().unwrap_or_else(|e| e.into_inner()).pages, from, to);
    AGAIN.fetch_add(1, Relaxed);
}

/// The ranges to look at whole this round, sorted and apart (4 KiB parts of
/// the pages told of): without the scan, a budget of pages once a frame;
/// with it (`scan`), every hot page's every round and every other page's
/// once a frame (`VICTORY_PORT_DESCRIPTORS_SCAN_ALL=1`: every page's every
/// round).
pub(crate) fn to_check(frame: u64, scan: bool) -> Vec<(usize, usize)> {
    let mut f = FALLBACK.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<(usize, u16)> = Vec::new();
    if scan && scan_all() {
        f.looked = frame;
        out.extend(std::mem::take(&mut f.pages));
    } else {
        if scan {
            // The hot pages, every round.
            let adopted = ADOPTED.read().unwrap_or_else(|e| e.into_inner());
            if let Some(a) = adopted.as_ref() {
                let hot: Vec<usize> = f.pages.keys().copied().filter(|&page| a.hot_of(page).is_some_and(|h| is_hot(h, frame))).collect();
                for page in hot {
                    if let Some(parts) = f.pages.remove(&page) {
                        out.push((page, parts));
                        HOT_LOOKS.fetch_add(1, Relaxed);
                    }
                }
            }
        }
        if f.looked != frame && (scan || check_budget() != 0) {
            f.looked = frame;
            if scan {
                // The others, once a frame.
                out.extend(std::mem::take(&mut f.pages));
            } else {
                let budget = check_budget().max(f.per_frame);
                let mut taken = 0;
                while taken < budget {
                    let from = f.next;
                    let Some((&page, &parts)) = f.pages.range(from..).next().or_else(|| f.pages.iter().next()) else {
                        break;
                    };
                    f.pages.remove(&page);
                    f.next = page + crate::watch::PAGE;
                    out.push((page, parts));
                    taken += 1;
                }
            }
        }
    }
    drop(f);
    out.sort_unstable();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut parts_n = 0;
    for (page, parts) in out {
        parts_n += u64::from(parts.count_ones());
        let mut left = parts;
        while left != 0 {
            let first = left.trailing_zeros() as usize;
            let past = first + (!(left >> first)).trailing_zeros() as usize;
            left &= if past >= 16 { 0 } else { u16::MAX << past };
            let (from, to) = (page + first * PART, page + past.min(16) * PART);
            match ranges.last_mut() {
                Some((_, end)) if *end == from => *end = to,
                _ => ranges.push((from, to)),
            }
        }
    }
    CHECKED[0].fetch_add(parts_n, Relaxed);
    ranges
}

/// Since the last line: hot pages looked at by a round of the scan.
static HOT_LOOKS: AtomicU64 = AtomicU64::new(0);

/// Whether the fallback's warning for the `n`-th (from 0) view record no
/// mark told of since the start is said.
#[inline]
fn should_warn_missed(n: u64) -> bool {
    n < 20 || n.is_power_of_two()
}

/// The fallback found slot `index` (at `handle`) with a new record at
/// `frame`: a view record that no mark told of is counted and said; one of
/// no draw's table makes its page hot and counts toward the scan
/// ([`rearm`], [`scanning`]). `told`: a mark of it was taken this round.
pub(crate) fn missed(index: u32, handle: u64, view: bool, tabled: bool, told: bool, frame: u64) {
    if !view {
        CHECKED[2].fetch_add(1, Relaxed);
        return;
    }
    if told {
        // Its mark was taken this round (and the record made with the page).
        CHECKED[3].fetch_add(1, Relaxed);
        return;
    }
    let adopted = ADOPTED.read().unwrap_or_else(|e| e.into_inner());
    let Some(a) = adopted.as_ref() else { return };
    if marked(a, index) {
        // Told, not taken yet.
        CHECKED[3].fetch_add(1, Relaxed);
        return;
    }
    if tabled {
        // A draw read it through a table lately: the draw makes it anyway.
        CHECKED[5].fetch_add(1, Relaxed);
    } else {
        // Its page is hot from now on, looked at every round of the scan.
        if let Some(hot) = a.hot_of(handle as usize & !(crate::watch::PAGE - 1)) {
            if !is_hot(hot, frame) {
                // Found on a page that was not hot: with the scan on, its
                // page waited for the once-a-frame look.
                CHECKED[6].fetch_add(1, Relaxed);
            }
            hot.store(frame + 1, Relaxed);
        }
        count_toward_scan(frame);
    }
    CHECKED[1].fetch_add(1, Relaxed);
    // The warning's count is the one since the start: `line` resets
    // `CHECKED[1]` at each frame line, which let 20 warnings through a line.
    let n = MISSED_ALL.fetch_add(1, Relaxed);
    let rip = a.writers.get(((handle - a.start) >> 16) as usize).map_or(0, |w| w.load(Relaxed));
    drop(adopted);
    {
        let mut by = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
        *by.entry(rip).or_default() += 1;
    }
    // The trace: who wrote this very record, if its page is traced; and its
    // page traced from now on, if there is room.
    trace_missed(handle, frame);
    if should_warn_missed(n) {
        tracing::warn!(
            slot = index,
            handle = format_args!("{handle:#x}"),
            tabled,
            block_writer = %describe(rip),
            "renderer port 2: a view record in the title's heap that no store told of (found by the fallback; made now; \
             the block writer is the first write the guards saw on its 64 KiB block, not necessarily this record's)"
        );
    }
}

/// Where the code at `rip` is, for the log: `title+<offset>`, `<image>+<offset>`,
/// or the address (code in no image, such as the patched stores' own).
fn describe(rip: usize) -> String {
    if rip == 0 {
        return "not known".into();
    }
    let (base, size) = (IMAGE[0].load(Relaxed), IMAGE[1].load(Relaxed));
    if rip >= base && rip < base + size {
        return format!("title+{:#x}", rip - base);
    }
    match crate::titlewrite::place(rip) {
        Some((image, offset)) => format!("{image}+{offset:#x}"),
        None => format!("{rip:#x} (in no image)"),
    }
}

/// The runtime's own `memcpy` and `memmove` ([`import`]).
static REAL: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// Since the last line: the title's copies into the marked heap, records they marked.
static COPIES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// What the title's import of `name` (bound to `address`) is bound to: with
/// the switch, its `memcpy` and `memmove` mark the view records they copy
/// into the heap (the fallback of run port2-2 found ~250 view records a
/// frame on 16 pages that the six stores had not told of, the last writers
/// of their blocks the runtime's `memcpy` among them).
pub fn import(name: &str, address: usize) -> usize {
    let (which, ours) = match name {
        "memcpy" => (0, copy as *const () as usize),
        "memmove" => (1, shift as *const () as usize),
        _ => return address,
    };
    if !on() {
        return address;
    }
    REAL[which].store(address, Relaxed);
    ours
}

type Copy = unsafe extern "system-unwind" fn(*mut u8, *const u8, usize) -> *mut u8;

unsafe extern "system-unwind" fn copy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: the title's copy, by the function it asked for.
    unsafe { copied(to, from, n, REAL[0].load(Relaxed)) }
}

unsafe extern "system-unwind" fn shift(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: as above.
    unsafe { copied(to, from, n, REAL[1].load(Relaxed)) }
}

/// # Safety
/// `real` copies as `memcpy` does; the rest are the title's.
#[inline]
unsafe fn copied(to: *mut u8, from: *const u8, n: usize, real: usize) -> *mut u8 {
    // SAFETY: the host's function, noted by `import` before the title ran.
    let real: Copy = unsafe { std::mem::transmute(real) };
    // SAFETY: by the caller.
    let out = unsafe { real(to, from, n) };
    let len = MARKS.len.load(Acquire);
    if len != 0 && n != 0 {
        let start = MARKS.start.load(Relaxed);
        let (lo, hi) = ((to as u64).max(start), (to as u64 + n as u64).min(start + len));
        if lo < hi {
            COPIES[0].fetch_add(1, Relaxed);
            // Each slot the copy wrote any byte of whose record is now a
            // view's: a copy of a record's later words alone (its address,
            // its format) changes what the slot shows as much as a whole one.
            let mut slot = (lo - start) / 32;
            let mut marked = 0;
            while start + slot * 32 < hi {
                let at = start + slot * 32;
                // SAFETY: inside the heap; with the heap begun on 32 bytes
                // the record's 32 bytes lie in one page, a byte of which the
                // copy just wrote (mapped).
                if start % 32 == 0 && unsafe { (at as *const u32).read_unaligned() } == crate::descriptor::VIEW_TAG {
                    mark_slot(slot as usize);
                    marked += 1;
                }
                slot += 1;
            }
            COPIES[1].fetch_add(marked, Relaxed);
        }
    }
    out
}

/// Marks slot `slot` of the marked heap (in it: checked by the caller).
#[inline]
fn mark_slot(slot: usize) {
    // SAFETY: the maps are leaked, as long as the length says.
    unsafe {
        (*MARKS.slots.load(Relaxed).add(slot)).store(1, Release);
        (*MARKS.chunks.load(Relaxed).add(slot / CHUNK)).store(1, Release);
    }
}

/// Our own calls' marks since the last line.
static MARKED_BY_US: AtomicU64 = AtomicU64::new(0);
/// Since the last line: runs marked again and fallback pages put back, their
/// records not read.
static AGAIN: AtomicU64 = AtomicU64::new(0);
/// Since the last line: slots taken, takings, nanoseconds taking.
static TAKEN: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Since the last line, of the fallback: parts of 4 KiB looked at whole, view
/// records no mark told of, other records changed (not views), view records
/// told and not taken yet; nanoseconds; of the view records no mark told of,
/// those of draws' tables, and those of no draw's table found on a page that
/// was not hot.
pub(crate) static CHECKED: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
/// Since the start: view records the fallback found that no mark told of.
static MISSED_ALL: AtomicU64 = AtomicU64::new(0);
/// Since the start: the missed records by the place that last faulted on
/// their block (0: none known).
static WRITERS: std::sync::Mutex<std::collections::BTreeMap<usize, u64>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
/// Since the start: slots taken, of them marked by our calls; pages checked.
static ALL: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

// The trace of the heap's writers (`VICTORY_PORT_DESCRIPTORS_TRACE=<pages>`).
//
// The guards (`crate::watch`) see a 64 KiB block's first write after it is
// guarded; on the frame allocator's blocks that is its own list node, not the
// writer of the records the fallback finds. The trace sees every write: a
// 4 KiB page of the heap on which such a record was found is made read-only
// (if the guards have not taken its block), each write to it faults, the
// instruction (and, for one outside the title, the first return address into
// the title on the stack) is kept for the slot it wrote, and the write is let
// through by one step of the thread with the page writable, made read-only
// again behind it. When the fallback then finds a record no mark told of on
// a traced page, its slot names the instruction that last wrote it. Writes
// through another mapping of the same memory, by the kernel or by the card
// are not seen (said as "no write caught"). A traced page is let go after
// `TRACE_FAULTS` writes or `TRACE_FRAMES` frames. Diagnostics: each write is
// a fault and two protection changes (tens of µs).

/// Pages of 4 KiB traced at a time (`VICTORY_PORT_DESCRIPTORS_TRACE=<pages>`,
/// at most 16; 0 or not given: no trace).
fn trace_pages() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("VICTORY_PORT_DESCRIPTORS_TRACE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0usize).min(TRACE_MAX))
}

const TRACE_MAX: usize = 16;
/// Slots of a traced page.
const TRACE_SLOTS: usize = PART / 32;
/// Frames a page stays traced.
const TRACE_FRAMES: u64 = 240;
/// Writes a traced page takes before it is left writable.
const TRACE_FAULTS: u64 = 1024;
/// Seconds between the trace's lines.
const TRACE_LINE_SECONDS: u64 = 10;

/// A trace's states: free; traced (read-only); left writable (enough writes,
/// or the guards took its block); being set up or let go.
const FREE: u8 = 0;
const TRACING_PAGE: u8 = 1;
const SPENT: u8 = 2;
const BUSY: u8 = 3;

/// A traced page.
struct Traced {
    state: AtomicU8,
    /// Its first byte (0: none).
    page: AtomicUsize,
    /// The frame it was traced from.
    since: AtomicU64,
    faults: AtomicU64,
    /// Threads between a fault on it and the step behind it.
    pending: AtomicU32,
    /// For each slot: the instruction that last wrote it, and the return
    /// address into the title for one outside the title (0: none).
    rip: [AtomicUsize; TRACE_SLOTS],
    caller: [AtomicUsize; TRACE_SLOTS],
}

impl Traced {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(FREE),
            page: AtomicUsize::new(0),
            since: AtomicU64::new(0),
            faults: AtomicU64::new(0),
            pending: AtomicU32::new(0),
            rip: [const { AtomicUsize::new(0) }; TRACE_SLOTS],
            caller: [const { AtomicUsize::new(0) }; TRACE_SLOTS],
        }
    }
}

static TRACED: [Traced; TRACE_MAX] = [const { Traced::new() }; TRACE_MAX];
/// Whether a page was ever traced (the fault handler's first look).
static TRACING: AtomicBool = AtomicBool::new(false);

/// Writes caught on traced pages by instruction: the instruction, a return
/// address into the title seen with it, how many (filled in the fault
/// handler: no lock, no allocation).
static CAUGHT: [(AtomicUsize, AtomicUsize, AtomicU64); 512] = [const { (AtomicUsize::new(0), AtomicUsize::new(0), AtomicU64::new(0)) }; 512];

/// Since the start: of the view records no mark told of found on a traced
/// page, by the instruction (and return address into the title) that last
/// wrote their slot; and those whose slot had no write caught.
static EXACT: std::sync::Mutex<std::collections::BTreeMap<(usize, usize), u64>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
static NOT_CAUGHT: AtomicU64 = AtomicU64::new(0);
/// Since the start: pages traced, writes caught.
static TRACE_COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

thread_local! {
    /// The traces this thread steps behind a write of (a bit each).
    static STEPPING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Sets the protection of the 4 KiB page `page`; whether it was set.
fn protect(page: usize, protection: u32) -> bool {
    use windows_sys::Win32::System::Memory::VirtualProtect;
    let mut old = 0;
    // SAFETY: a page of the title's heap; a protection change of it alone.
    unsafe { VirtualProtect(page as *const _, PART, protection, &mut old) != 0 }
}

/// Whether the guards (`crate::watch`) or the ring lead
/// (`crate::host::lead::ring`) hold the block of the 4 KiB page `page`
/// read-only: its protection is theirs.
fn others_guard(page: usize) -> bool {
    crate::watch::guards_any(page, PART) || crate::host::lead::ring::holds(page)
}

/// Whether `at` is committed read-write memory now.
fn writable(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    n != 0 && info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE
}

/// The trace's part of a view record no mark told of at `handle`: who last
/// wrote it if its page is traced, else its page traced if there is room.
fn trace_missed(handle: u64, frame: u64) {
    let n = trace_pages();
    if n == 0 {
        return;
    }
    let page = handle as usize & !(PART - 1);
    let slot = (handle as usize - page) / 32;
    if let Some(t) = TRACED.iter().find(|t| t.page.load(Acquire) == page && matches!(t.state.load(Acquire), TRACING_PAGE | SPENT)) {
        let (rip, caller) = (t.rip[slot].load(Relaxed), t.caller[slot].load(Relaxed));
        if rip == 0 {
            NOT_CAUGHT.fetch_add(1, Relaxed);
        } else {
            *EXACT.lock().unwrap_or_else(|e| e.into_inner()).entry((rip, caller)).or_default() += 1;
        }
        return;
    }
    if TRACED.iter().any(|t| t.page.load(Acquire) == page) || others_guard(page) || !writable(page) {
        return;
    }
    for (i, t) in TRACED[..n].iter().enumerate() {
        if t.state.compare_exchange(FREE, BUSY, AcqRel, Relaxed).is_err() {
            continue;
        }
        for k in 0..TRACE_SLOTS {
            t.rip[k].store(0, Relaxed);
            t.caller[k].store(0, Relaxed);
        }
        t.faults.store(0, Relaxed);
        t.since.store(frame, Relaxed);
        t.page.store(page, Release);
        crate::watch::install();
        TRACING.store(true, Release);
        t.state.store(TRACING_PAGE, Release);
        if !protect(page, windows_sys::Win32::System::Memory::PAGE_READONLY) {
            t.state.store(BUSY, Release);
            t.page.store(0, Release);
            t.state.store(FREE, Release);
            return;
        }
        TRACE_COUNTS[0].fetch_add(1, Relaxed);
        if TRACE_COUNTS[0].load(Relaxed) <= 4 {
            tracing::info!(page = format_args!("{page:#x}"), trace = i, "renderer port 2: a page of the heap traced, every write to it caught (VICTORY_PORT_DESCRIPTORS_TRACE)");
        }
        return;
    }
}

/// Lets go of the traced pages traced for [`TRACE_FRAMES`] frames by `frame`
/// (`all`: every one): writable again unless the guards took their block.
fn trace_expire(frame: u64, all: bool) {
    if !TRACING.load(Acquire) {
        return;
    }
    for t in &TRACED {
        let state = t.state.load(Acquire);
        if !matches!(state, TRACING_PAGE | SPENT) || (!all && frame < t.since.load(Relaxed) + TRACE_FRAMES) {
            continue;
        }
        if t.state.compare_exchange(state, BUSY, AcqRel, Relaxed).is_err() {
            continue;
        }
        // The threads stepping behind a write of it are done first: one
        // would make it read-only again.
        let began = std::time::Instant::now();
        while t.pending.load(Acquire) != 0 && began.elapsed() < std::time::Duration::from_millis(50) {
            std::thread::yield_now();
        }
        let page = t.page.load(Acquire);
        if !others_guard(page) {
            protect(page, windows_sys::Win32::System::Memory::PAGE_READWRITE);
        }
        t.page.store(0, Release);
        t.state.store(FREE, Release);
    }
}

/// Counts a write caught at `rip` (with `caller`).
fn caught(rip: usize, caller: usize) {
    let mut i = (rip ^ rip >> 7).wrapping_mul(0x9e37_79b9) % CAUGHT.len();
    for _ in 0..32 {
        let (at, by, n) = &CAUGHT[i];
        let there = match at.compare_exchange(0, rip, AcqRel, Acquire) {
            Ok(_) => rip,
            Err(other) => other,
        };
        if there == rip {
            n.fetch_add(1, Relaxed);
            if caller != 0 {
                by.store(caller, Relaxed);
            }
            return;
        }
        i = (i + 1) % CAUGHT.len();
    }
}

/// The trace's look at an exception, first in the guards' handler
/// (`crate::watch::install`): a write to a traced page, or the step behind
/// one. What the handler returns, if it was the trace's.
///
/// # Safety
/// `info` is the exception being dispatched, as the system passes it.
pub(crate) unsafe fn trace_exception(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> Option<i32> {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_EXECUTION;
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE};
    const SINGLE_STEP: NTSTATUS = 0x8000_0004_u32 as NTSTATUS;
    // (What a host may report a trap step as.)
    const BREAKPOINT: NTSTATUS = 0x8000_0003_u32 as NTSTATUS;
    const TRAP: u32 = 0x100;
    if !TRACING.load(Acquire) {
        return None;
    }
    // SAFETY: by the caller.
    let (r, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    if r.ExceptionCode == SINGLE_STEP || r.ExceptionCode == BREAKPOINT {
        let mine = STEPPING.with(|s| s.replace(0));
        if mine == 0 {
            return None;
        }
        for (i, t) in TRACED.iter().enumerate() {
            if mine & 1 << i == 0 {
                continue;
            }
            let page = t.page.load(Acquire);
            if t.state.load(Acquire) == TRACING_PAGE {
                if t.faults.load(Relaxed) < TRACE_FAULTS && !others_guard(page) {
                    protect(page, PAGE_READONLY);
                } else {
                    let _ = t.state.compare_exchange(TRACING_PAGE, SPENT, AcqRel, Relaxed);
                }
            }
            let _ = t.pending.fetch_update(AcqRel, Acquire, |p| p.checked_sub(1));
        }
        context.EFlags &= !TRAP;
        return Some(EXCEPTION_CONTINUE_EXECUTION);
    }
    if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION || r.NumberParameters < 2 || r.ExceptionInformation[0] != 1 {
        return None;
    }
    let at = r.ExceptionInformation[1];
    let page = at & !(PART - 1);
    let (i, t) = TRACED.iter().enumerate().find(|(_, t)| t.page.load(Acquire) == page && t.state.load(Acquire) != FREE)?;
    let bit = 1u32 << i;
    if STEPPING.with(|s| s.get()) & bit == 0 {
        t.pending.fetch_add(1, AcqRel);
        STEPPING.with(|s| s.set(s.get() | bit));
    }
    let release = || {
        STEPPING.with(|s| s.set(s.get() & !bit));
        let _ = t.pending.fetch_update(AcqRel, Acquire, |p| p.checked_sub(1));
    };
    let guarded = others_guard(page);
    let state = t.state.load(Acquire);
    if state == TRACING_PAGE {
        let rip = r.ExceptionAddress as usize;
        let (base, size) = (IMAGE[0].load(Relaxed), IMAGE[1].load(Relaxed));
        let in_title = |a: usize| a >= base && a < base + size;
        // Outside the title (a copy routine of the host's, or ours): the
        // first return address into the title among the stack's first words.
        let caller = if in_title(rip) {
            0
        } else {
            (0..8)
                // SAFETY: the faulting thread's stack, mapped above its pointer.
                .map(|k| unsafe { ((context.Rsp as usize + 8 * k) as *const usize).read_volatile() })
                .find(|&a| in_title(a))
                .unwrap_or(0)
        };
        let slot = (at - page) / 32;
        t.rip[slot].store(rip, Relaxed);
        t.caller[slot].store(caller, Relaxed);
        caught(rip, caller);
        TRACE_COUNTS[1].fetch_add(1, Relaxed);
        if guarded {
            // The guards took the block since: theirs to open.
            let _ = t.state.compare_exchange(TRACING_PAGE, SPENT, AcqRel, Relaxed);
            release();
            return None;
        }
        t.faults.fetch_add(1, Relaxed);
        protect(page, PAGE_READWRITE);
        context.EFlags |= TRAP;
        return Some(EXCEPTION_CONTINUE_EXECUTION);
    }
    // Left writable or being let go: writable for good, unless the guards
    // have its block.
    release();
    if guarded {
        return None;
    }
    protect(page, PAGE_READWRITE);
    Some(EXCEPTION_CONTINUE_EXECUTION)
}

/// The trace's line, every [`TRACE_LINE_SECONDS`]; traced pages let go when
/// due.
fn trace_line(frame: u64) {
    if trace_pages() == 0 {
        return;
    }
    trace_expire(frame, false);
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|l| l.elapsed() < std::time::Duration::from_secs(TRACE_LINE_SECONDS)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let name = |(rip, caller): (usize, usize)| {
        if caller == 0 { describe(rip) } else { format!("{} from {}", describe(rip), describe(caller)) }
    };
    let exact = {
        let by = EXACT.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<((usize, usize), u64)> = by.iter().map(|(&k, &n)| (k, n)).collect();
        drop(by);
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.iter().take(8).map(|&(k, n)| format!("{} {n}", name(k))).collect::<Vec<_>>().join(", ")
    };
    let mut all: Vec<(usize, usize, u64)> = CAUGHT.iter().map(|(a, b, n)| (a.load(Relaxed), b.load(Relaxed), n.load(Relaxed))).filter(|c| c.0 != 0).collect();
    all.sort_by(|a, b| b.2.cmp(&a.2));
    let all = all.iter().take(8).map(|&(a, b, n)| format!("{} {n}", name((a, b)))).collect::<Vec<_>>().join(", ");
    let now = TRACED.iter().filter(|t| t.state.load(Relaxed) == TRACING_PAGE).count();
    tracing::info!(
        "renderer port 2 trace (VICTORY_PORT_DESCRIPTORS_TRACE): {now} pages of 4 KiB traced now, {} since the start, {} writes caught; \
         view records no store told of found on a traced page, by the instruction that last wrote their slot: {}; {} with no write caught there \
         (written before the page was traced, through another mapping, by the kernel or the card); all writes caught, by instruction: {}",
        TRACE_COUNTS[0].load(Relaxed),
        TRACE_COUNTS[1].load(Relaxed),
        if exact.is_empty() { "none yet".into() } else { exact },
        NOT_CAUGHT.load(Relaxed),
        if all.is_empty() { "none yet".into() } else { all }
    );
}

/// With the frame line: what port #2 did per frame over `frames`.
pub(crate) fn line(frames: f64, synced: bool) {
    if !on() {
        return;
    }
    let [taken, takings, ns] = [0, 1, 2].map(|i| TAKEN[i].swap(0, Relaxed));
    let again = AGAIN.swap(0, Relaxed);
    let scan_rounds = SCAN_ROUNDS.swap(0, Relaxed);
    let ours = MARKED_BY_US.swap(0, Relaxed);
    let [parts, missed, other, pending, check_ns, tabled, cold] = [0, 1, 2, 3, 4, 5, 6].map(|i| CHECKED[i].swap(0, Relaxed));
    let copies = [0, 1].map(|i| COPIES[i].swap(0, Relaxed));
    let (under, hot_looks) = (UNDER_REARM.swap(0, Relaxed), HOT_LOOKS.swap(0, Relaxed));
    ALL[0].fetch_add(taken, Relaxed);
    ALL[1].fetch_add(ours, Relaxed);
    ALL[2].fetch_add(parts, Relaxed);
    if !working() {
        tracing::info!("renderer port 2 (VICTORY_PORT_DESCRIPTORS=1): not working, no store of the title's was patched");
        return;
    }
    let frame = crate::frame::current();
    let hot_now = ADOPTED.read().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |a| a.hot.iter().filter(|h| is_hot(h, frame)).count());
    let writers = {
        let by = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<(usize, u64)> = by.iter().map(|(&w, &n)| (w, n)).collect();
        drop(by);
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.iter().take(6).map(|(w, n)| format!("{} {n}", describe(*w))).collect::<Vec<_>>().join(", ")
    };
    tracing::info!(
        "renderer port 2 (VICTORY_PORT_DESCRIPTORS=1) per frame: {:.0} slots told (of them {:.0} marked by our calls, the rest by the title's {} patched sites) in {:.1} takings, {:.3} ms taking; \
         of the title's memcpy/memmove calls into the heap {:.0}, {:.0} records they marked; fallback: {:.1} parts of 4 KiB looked at whole ({:.1} pages' worth), {:.2} view records no store told of ({:.2} of them of draws' tables, \
         {:.2} of no table on a page that was not hot, {:.2} not enough to switch the scan on), {:.0} other records changed, {:.1} told by a mark (taken this round or not yet), {:.2} ms; {} hot pages; \
         since the start: {} slots told ({} by our calls), {} parts looked at, {} view records missed; the last writer the guards saw on their blocks (a block's first write, not each record's): {}",
        taken as f64 / frames,
        ours as f64 / frames,
        IMAGE[2].load(Relaxed),
        takings as f64 / frames,
        ns as f64 / 1e6 / frames,
        copies[0] as f64 / frames,
        copies[1] as f64 / frames,
        parts as f64 / frames,
        parts as f64 / 16.0 / frames,
        missed as f64 / frames,
        tabled as f64 / frames,
        cold as f64 / frames,
        under as f64 / frames,
        other as f64 / frames,
        pending as f64 / frames,
        check_ns as f64 / 1e6 / frames,
        hot_now,
        ALL[0].load(Relaxed),
        ALL[1].load(Relaxed),
        ALL[2].load(Relaxed),
        MISSED_ALL.load(Relaxed),
        if writers.is_empty() { "none".into() } else { writers }
    );
    if scan_rounds > 0 || again > 0 {
        tracing::info!(
            "renderer port 2: per frame {:.1} rounds of the scan (a writer the patches miss; {:.1} hot pages looked at; VICTORY_PORT_DESCRIPTORS_SCAN, _SCAN_ALL, _REARM), {:.2} runs marked again or ranges put back (their records could not be read); {} times since the start",
            scan_rounds as f64 / frames,
            hot_looks as f64 / frames,
            again as f64 / frames,
            SCANS.load(Relaxed)
        );
    }
    trace_line(frame);
    // Marks told and none taken: no round of the heaps' records reached the
    // marked heap, and what the title wrote there is not shown.
    if takings == 0 {
        let untaken = ADOPTED.read().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|a| a.chunks.iter().any(|c| c.load(Relaxed) != 0));
        if untaken || ours > 0 {
            tracing::warn!(
                synced,
                marked_by_our_calls = ours,
                "renderer port 2: slots of the title's view heap were told and none taken since the last line: no round of the heaps' records reached it (VICTORY_HEAP_SYNC=0, no draw used the heap yet, or the rounds stalled)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests that adopt a heap share the one adopted heap and counters.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn marks_layout_is_what_the_stores_read() {
        assert_eq!(size_of::<Marks>(), victory_loader_marks_len());
        assert_eq!(std::mem::offset_of!(Marks, start), 0);
        assert_eq!(std::mem::offset_of!(Marks, len), 8);
        assert_eq!(std::mem::offset_of!(Marks, slots), 16);
        assert_eq!(std::mem::offset_of!(Marks, chunks), 24);
    }

    /// `victory_loader::descriptor_sites::MARKS_LEN` (no dependency on the loader).
    fn victory_loader_marks_len() -> usize {
        32
    }

    /// Slots marked as the stores mark them, and by our calls, come out once
    /// each, as runs; outside the heap nothing is marked.
    #[test]
    fn marked_slots_are_taken_once_as_runs() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let start = 0x1000_0000u64;
        assert!(adopt_now(start, 1000));
        assert!(adopted(start) && !adopted(start + 32));
        let store = |slot: usize| {
            let a = ADOPTED.read().unwrap();
            let a = a.as_ref().unwrap();
            a.slots[slot].store(1, Release);
            a.chunks[slot / CHUNK].store(1, Release);
        };
        store(5);
        mark(start + 6 * 32 + 7);
        mark(start + 300 * 32);
        store(999);
        mark(start - 32);
        mark(start + 1000 * 32);
        assert_eq!(take(start).unwrap(), [(5, 2), (300, 1), (999, 1)]);
        assert_eq!(take(start).unwrap(), []);
        assert!(take(start + 32).is_none());
        // A run whose records could not be read: marked again, slots 10 and 11.
        mark_again(start, (start + 10 * 32) as usize, (start + 12 * 32) as usize);
        assert_eq!(take(start).unwrap(), [(10, 2)]);
        let_go(start);
        mark(start + 5 * 32);
        assert!(take(start).is_none());
        assert_eq!(MARKS.len.load(Relaxed), 0);
    }

    /// Of the fallback's finds, a slot told (taken this round, or marked and
    /// not taken yet) is no miss and no draw's-table miss; an untold one is
    /// both; the warnings' count goes on across frame lines.
    #[test]
    fn missed_counts_tabled_after_told_and_keeps_the_warnings_count() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let start = 0x3000_0000u64;
        assert!(adopt_now(start, 256));
        for c in &CHECKED {
            c.store(0, Relaxed);
        }
        MISSED_ALL.store(0, Relaxed);
        WRITERS.lock().unwrap_or_else(|e| e.into_inner()).clear();

        // Marked, not taken: told (CHECKED[3]), not missed, not tabled.
        mark(start + 5 * 32);
        missed(5, start + 5 * 32, true, true, false, 0);
        // Taken this round: told too.
        missed(4, start + 4 * 32, true, true, true, 0);
        assert_eq!(CHECKED[3].load(Relaxed), 2);
        assert_eq!(CHECKED[1].load(Relaxed), 0);
        assert_eq!(CHECKED[5].load(Relaxed), 0);
        assert_eq!(MISSED_ALL.load(Relaxed), 0);

        // Untold, of a draw's table: missed and tabled.
        missed(6, start + 6 * 32, true, true, false, 0);
        assert_eq!(CHECKED[1].load(Relaxed), 1);
        assert_eq!(CHECKED[5].load(Relaxed), 1);
        assert_eq!(MISSED_ALL.load(Relaxed), 1);

        // A frame line resets CHECKED[1]; the warnings' count does not.
        for i in 7..28 {
            missed(i, start + u64::from(i) * 32, true, false, false, 0);
        }
        CHECKED[1].store(0, Relaxed);
        let before = MISSED_ALL.load(Relaxed);
        assert_eq!(before, 22);
        assert!(!should_warn_missed(before));
        missed(28, start + 28 * 32, true, false, false, 0);
        assert_eq!(CHECKED[1].load(Relaxed), 1);
        assert_eq!(MISSED_ALL.load(Relaxed), 23);
        assert!(should_warn_missed(32) && !should_warn_missed(33));

        let_go(start);
        WRITERS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    #[test]
    fn parts_are_the_4_kib_pieces_a_range_touches() {
        assert_eq!(parts_of(0, 4096), 1);
        assert_eq!(parts_of(4095, 4097), 0b11);
        assert_eq!(parts_of(0, crate::watch::PAGE), u16::MAX);
        assert_eq!(parts_of(60000, crate::watch::PAGE), 0xc000);
        let mut pages = std::collections::BTreeMap::new();
        let page = crate::watch::PAGE;
        add_parts(&mut pages, 10 * page + 0x1800, 11 * page + 0x10);
        add_parts(&mut pages, 10 * page, 10 * page + 1);
        assert_eq!(pages.into_iter().collect::<Vec<_>>(), [(10 * page, 0xfffe | 1), (11 * page, 1)]);
    }

    /// Clears the fallback's and the scan's state, for a test.
    fn fresh_fallback() {
        let mut f = FALLBACK.lock().unwrap_or_else(|e| e.into_inner());
        f.pages.clear();
        (f.asked, f.looked, f.next, f.per_frame) = (0, 0, 0, 0);
        drop(f);
        *REARM.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
        SCAN_UNTIL.store(0, Relaxed);
    }

    /// While the scan is on, the parts told of on a hot page are taken every
    /// round, those of other pages once a frame; without it, a budget once a
    /// frame; parts that could not be read come back.
    #[test]
    fn the_scan_takes_hot_pages_every_round_and_the_others_once_a_frame() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let page = crate::watch::PAGE;
        let start = 0x4000_0000usize;
        assert!(adopt_now(start as u64, 0x10000));
        fresh_fallback();
        let told = [(start + 0x1000, start + 0x3000), (start + 2 * page, start + 3 * page)];
        {
            let adopted = ADOPTED.read().unwrap();
            adopted.as_ref().unwrap().hot_of(start + 2 * page).unwrap().store(100 + 1, Relaxed);
        }
        asked(&told);
        assert_eq!(to_check(100, true), told, "the hot page, then the others (the frame's first round)");
        asked(&told);
        assert_eq!(to_check(100, true), [told[1]], "the hot page alone, the frame's next round");
        assert_eq!(to_check(101, true), [told[0]], "the others, once in the next frame");
        assert_eq!(to_check(101, true), [], "nothing new");
        // Without the scan: once a frame, a budget (here all).
        asked(&told);
        assert_eq!(to_check(102, false), told);
        assert_eq!(to_check(102, false), []);
        // A range not read: back, as told.
        check_again(start + 0x1000, start + 0x2000);
        assert_eq!(to_check(103, false), [(start + 0x1000, start + 0x2000)]);
        // Hot no longer after the scan's frames.
        let later = 101 + scan_frames().max(1);
        asked(&told);
        assert_eq!(to_check(later, true), told, "both in the frame's first round");
        asked(&told);
        assert_eq!(to_check(later, true), [], "neither is hot");
        let_go(start as u64);
        fresh_fallback();
    }

    /// Records of draws' tables never switch the scan on; others do once
    /// enough come within the window, not when they come apart.
    #[test]
    fn the_scan_needs_enough_records_of_no_table_within_a_window() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let start = 0x5000_0000u64;
        assert!(adopt_now(start, 4096));
        fresh_fallback();
        let (n, frames) = rearm();
        let slot = |i: u32| start + u64::from(i) * 32;
        for i in 0..(n as u32 + 5) {
            missed(i, slot(i), true, true, false, 1000);
        }
        assert!(!scanning(1000), "draws' tables alone");
        for i in 0..(n as u32 - 1) {
            missed(100 + i, slot(100 + i), true, false, false, 1000);
        }
        assert!(!scanning(1000), "one short of the count");
        missed(200, slot(200), true, false, false, 1000);
        assert!(scanning(1000) && scanning(1000 + scan_frames() - 1));
        // Apart: never as many within the window.
        fresh_fallback();
        let apart = frames / (n - 1).max(1) + 1;
        for k in 0..(4 * n) {
            let i = 300 + k as u32;
            missed(i, slot(i), true, false, false, 5000 + k * apart);
        }
        assert!(!scanning(5000 + 4 * n * apart), "{n} in {frames} frames: never");
        let_go(start);
        fresh_fallback();
        WRITERS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}
