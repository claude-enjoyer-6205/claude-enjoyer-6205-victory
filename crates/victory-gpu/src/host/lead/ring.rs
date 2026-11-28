//! `VICTORY_INPLACE_LEAD=ring`: the lead's bound (frame `N - 1` run on the
//! card before the title writes what frame `N + 1` reads), asked for at the
//! title's first write into renderer port 1's heap, not at its present.
//!
//! What the lead pays for: the title's present `N` waits until the card has
//! run frame `N - 1` (16.5 ms a frame with ports 1 and 5 on, of a 48 ms
//! frame). The card is what is waited for, not the title's present, which
//! was only the last moment before the title could write frame `N + 1`'s
//! constants over the ring frame `N - 1` reads (`crate::port`'s 174 MB
//! buffer: bone matrices, the constant buffers of draws). Whatever the title
//! does between its present and its first such write (its next frame's
//! work outside that heap) can run while the card catches up.
//!
//! What is done instead, at the present of frame `N` ([`bound`]):
//!
//! 1. If the card has already run frame `N - 1`, nothing (no guard, no wait).
//! 2. Otherwise the title's pages of every region of port 1 opened through a
//!    view of ours ([`crate::port::regions`]), and the other title views of
//!    the same pages (`crate::inplace::shown_elsewhere`), are made read-only
//!    (a few calls, one per run of one view), and the value of the host's
//!    fence behind frame `N - 1` is noted ([`ARMED`]). The present returns.
//! 3. The first write into them, by any thread, faults (`crate::watch`'s
//!    handler hands it here first, [`on_write`]): the thread waits until the
//!    card reaches that value, then everything is made writable again at
//!    once, and the write goes on. A later present re-arms it.
//!    Every block made read-only is named ([`MINE`], [`TOUCHED`]) before
//!    its protection changes. The handler decides by the block as it is
//!    when it looks, not by the bit alone (the fault may be older than an
//!    opening and a re-arming by other threads), asks once more before the
//!    fault is given up, and makes writable, after the card's wait, a block
//!    of ours read-only with nothing naming it ([`stray`], counted, said
//!    once).
//! 4. A write through the kernel (a file read into that memory, a copy of
//!    ours made by the kernel), which does not fault, does the same first
//!    (`crate::watch::writing`, `kernel_writing`, [`kernel_write`]); while a
//!    kernel write is under way its range is not made read-only.
//!
//! The guarantee, exactly: no write of the CPU into the guarded memory (the
//! pages of port 1's regions opened through our view, and the blocks of
//! constant buffers read in place outside them since the present before
//! last, at every title address that shows them) that comes after present
//! `N` returns takes effect before
//! the host fence has reached the value behind frame `N - 1`, which is when
//! the card has run everything sent up to that present. That is the lead's
//! own bound (lead 1), for those pages, and for every thread of the title's
//! (the lead held back only the presenting thread: another thread of the
//! title could write the ring while it waited). The wait is for work already
//! given to the host: the card finishes it whatever any thread of ours does,
//! so a thread of ours that faults (the line's, a landing's) cannot
//! deadlock, and gives up after 2 s as the lead does.
//!
//! Constant buffers read in place outside port 1's heap (renderer port 5
//! over unified memory: copied at submission without the port, so new with
//! it) are guarded the same way ([`constants_in_place`], [`plan_outside`]):
//! every 64 KiB block such a constant buffer touched since the present
//! [`KEPT`] presents back is listed, the blocks are joined into runs, and
//! at the present the runs (and the other title views of their pages) are
//! made read-only with the heap, named in the same bits, waited for and
//! opened by the same fault. Only blocks of the title's views of sections
//! below 4 GiB whose pages are read-write or read-only, and at most
//! [`OUTSIDE_RUNS`] runs and [`OUTSIDE_BYTES`] bytes, views included.
//! `VICTORY_INPLACE_LEAD_RING_OUTSIDE=0`: any such constant buffer makes the
//! present wait as lead 1 does, as before. Where the blocks lie is said once
//! and every 30 seconds ([`census`]).
//!
//! What is not guarded, and so has the present wait as before
//! (counted on the line as falling back, by reason):
//!
//! - regions on the title's own private pages (`VICTORY_PORT_PRIVATE`, the
//!   default under Wine): the host holds those as user-pointer memory, and a
//!   change of protection under it makes the kernel driver take the pages
//!   again, writable, at the next submission. `VICTORY_PORT_PRIVATE=0` (with
//!   the udmabuf shim) opens the section's pages through a view of ours,
//!   which the title's protections leave alone;
//! - a frame whose constant buffers in place outside the heap lie on private
//!   pages (for the same reason), above 4 GiB, in memory that is not a
//!   title view the runtime knows of, on pages of another protection or
//!   shown in very many views, or are more than the caps;
//! - pages of the guarded memory the title also shows above 4 GiB.
//!
//! What has no bound at all, as without ports 1 and 5 (the launcher turns
//! the lead off then): other title memory in place through unified memory.
//!
//! Protections: only pages that are read-write are made read-only, and only
//! read-only ones made writable again (anything else is the title's own and
//! put back). Blocks `crate::watch` guards for its copies stay read-only
//! when this opens, and a block it opens while this guards it is made
//! read-only again ([`still_guarded`]).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualProtect, VirtualQuery,
};

/// The unit of the bits: the console's page, `crate::watch`'s block.
const BLOCK: usize = crate::watch::PAGE;
/// Port 1's memory lies below this.
const LOW: usize = 1 << 32;
const BLOCKS: usize = LOW / BLOCK;

/// A bit for each block below 4 GiB (8 KiB).
struct Blocks([AtomicU64; BLOCKS / 64]);

impl Blocks {
    const fn new() -> Blocks {
        Blocks([const { AtomicU64::new(0) }; BLOCKS / 64])
    }

    fn get(&self, block: usize) -> bool {
        block < BLOCKS && self.0[block / 64].load(Ordering::SeqCst) >> (block % 64) & 1 != 0
    }

    fn set(&self, first: usize, last: usize, on: bool) {
        for block in first..last.min(BLOCKS) {
            let bit = 1u64 << (block % 64);
            if on {
                self.0[block / 64].fetch_or(bit, Ordering::SeqCst);
            } else {
                self.0[block / 64].fetch_and(!bit, Ordering::SeqCst);
            }
        }
    }

    /// Sets `block`'s bit; whether it was not set before.
    fn mark(&self, block: usize) -> bool {
        if block >= BLOCKS {
            return false;
        }
        let (word, bit) = (&self.0[block / 64], 1u64 << (block % 64));
        word.load(Ordering::Relaxed) & bit == 0 && word.fetch_or(bit, Ordering::SeqCst) & bit == 0
    }

    fn any(&self, first: usize, last: usize) -> bool {
        (first..last.min(BLOCKS)).any(|block| self.get(block))
    }

    fn clear(&self) {
        self.0.iter().for_each(|w| w.store(0, Ordering::SeqCst));
    }
}

/// The blocks of port 1's regions opened through a view of ours: memory
/// this guards (for [`constants_in_place`]).
static HEAP: Blocks = Blocks::new();

/// The blocks this has made read-only, or holds read-only (`crate::watch`'s
/// guards over them); set before the protection, cleared after it is gone.
static MINE: Blocks = Blocks::new();

/// The blocks this has ever made read-only (set with [`MINE`], before the
/// protection; cleared only by [`forget`], when the title shows something
/// else there or protects it itself). A write fault on one that [`MINE`]
/// does not name (any more, or not yet as the handler looked) is still
/// looked at here ([`on_write`]): opened since, armed again since, or read-
/// only by our hand with nothing to say so ([`stray`]).
static TOUCHED: Blocks = Blocks::new();

thread_local! {
    /// This thread holds [`GUARD`]: a fault of its own under it cannot wait
    /// for the lock ([`on_write`]).
    static HOLDING: Cell<bool> = const { Cell::new(false) };
}

/// The host fence's value the card must reach before the guarded memory may
/// be written; 0: nothing guarded. Set before the protection, cleared after
/// it is gone, both under [`GUARD`].
static ARMED: AtomicU64 = AtomicU64::new(0);

struct Guard {
    /// Runs made read-only (address, end): one view's each.
    runs: Vec<(usize, usize)>,
    /// Blocks read-only by `crate::watch`'s hand, held so for this too.
    held: Vec<usize>,
    /// When it was armed.
    armed_at: Option<Instant>,
}

static GUARD: Mutex<Guard> = Mutex::new(Guard { runs: Vec::new(), held: Vec::new(), armed_at: None });

/// [`GUARD`] held, with [`HOLDING`] set for the thread while it is.
struct Held(std::sync::MutexGuard<'static, Guard>);

impl std::ops::Deref for Held {
    type Target = Guard;
    fn deref(&self) -> &Guard {
        &self.0
    }
}

impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Guard {
        &mut self.0
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        HOLDING.set(false);
    }
}

fn guard() -> Held {
    let g = GUARD.lock().unwrap_or_else(|e| e.into_inner());
    HOLDING.set(true);
    Held(g)
}

/// Kernel writes under way ([`kernel_write`]): ranges not to be made
/// read-only.
static KERNEL: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Constant buffers of draws' tables read in place outside [`HEAP`] since
/// the last present.
static OUTSIDE: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_INPLACE_LEAD_RING_OUTSIDE` (on unless `0`): constant buffers read
/// in place outside [`HEAP`] are guarded too ([`plan_outside`]); `0`: a
/// present after any waits as lead 1 does, as before.
fn outside_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_INPLACE_LEAD_RING_OUTSIDE").map_or(true, |v| v.trim() != "0"))
}

/// At most this many runs outside [`HEAP`] (the other views' included) are
/// made read-only at a present, ...
const OUTSIDE_RUNS: usize = 256;
/// ... and at most this many bytes; past either the present waits as lead 1.
const OUTSIDE_BYTES: usize = 64 << 20;
/// The blocks listed between this many presents are guarded together: the
/// constant buffers of the frame before (prepared between the present before
/// last and this one) whatever present they were looked at after.
const KEPT: usize = 2;

/// Blocks below 4 GiB outside [`HEAP`] that constant buffers in place
/// touched since the last present: a bit each (listed once) and the list.
static SEEN: Blocks = Blocks::new();
static SEEN_LIST: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Such blocks at or above 4 GiB: block + 1 (0: empty), a few probes from
/// the block's slot; those that found no slot are counted.
const HIGH_SLOTS: usize = 64;
static HIGH: [AtomicU64; HIGH_SLOTS] = [const { AtomicU64::new(0) }; HIGH_SLOTS];
static HIGH_LOST: AtomicU64 = AtomicU64::new(0);

/// What constant buffers in place outside [`HEAP`] touched between two
/// presents.
#[derive(Default, Clone)]
struct Seen {
    /// Blocks below 4 GiB, sorted.
    low: Vec<usize>,
    /// Blocks at or above 4 GiB, sorted.
    high: Vec<usize>,
    /// More blocks above 4 GiB than [`HIGH`] holds.
    lost: bool,
}

impl Seen {
    fn is_empty(&self) -> bool {
        self.low.is_empty() && self.high.is_empty() && !self.lost
    }
}

/// The [`Seen`] of the presents before the last one ([`KEPT`] - 1 of them).
static BEFORE: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

/// Since the last frame-rate line, by place.
static STATS: [AtomicU64; 27] = [const { AtomicU64::new(0) }; 27];
/// Presents with a frame before to bound.
const PRESENTS: usize = 0;
/// ... at which the card had run it already: no guard, no wait.
const AHEAD: usize = 1;
/// ... that guarded the memory.
const ARMS: usize = 2;
/// ... the bytes they made read-only.
const BYTES: usize = 3;
/// Nanoseconds in changes of protection (making read-only and writable).
const PROTECT_NS: usize = 4;
/// First writes that found the card there: a wait avoided.
const WRITE_FREE: usize = 5;
/// First writes that waited, and their microseconds.
const WRITE_WAITS: usize = 6;
const WRITE_WAIT_US: usize = 7;
/// Microseconds from the present that guarded to the first write, summed.
const GAP_US: usize = 8;
/// Of the first writes, those through the kernel (no fault).
const KERNEL_WRITES: usize = 9;
/// Presents that came while the memory was still guarded (no write since
/// the present before): the value raised, nothing changed.
const STILL: usize = 10;
/// Presents that waited as the lead does, and their microseconds.
const FALLBACKS: usize = 11;
const FALLBACK_US: usize = 12;
/// Of those: because of constant buffers in place outside with
/// `VICTORY_INPLACE_LEAD_RING_OUTSIDE=0`; because of private regions;
/// because nothing could be made read-only or aliases lie above 4 GiB.
const FALL_CONSTANTS: usize = 13;
const FALL_PRIVATE: usize = 14;
const FALL_NOTHING: usize = 15;
/// Faults on guarded blocks (every thread, the first write's included).
const FAULTS: usize = 16;
/// Write faults on blocks this made read-only before that were read-only
/// with nothing of ours naming them ([`stray`]): made writable after the
/// card's wait. Should stay 0.
const STRAYS: usize = 17;
/// Constant buffers read in place outside [`HEAP`] (summed per present).
const OUT_CBVS: usize = 18;
/// Presents whose guard took runs outside [`HEAP`]; the runs (other views
/// included); the bytes they newly made read-only; nanoseconds looking at
/// them and changing their protection.
const OUT_ARMS: usize = 19;
const OUT_RUNS: usize = 20;
const OUT_BYTES: usize = 21;
const OUT_NS: usize = 22;
/// Presents that waited as the lead does because constant buffers in place
/// outside [`HEAP`] lay on private pages; above 4 GiB; in memory not known as
/// a title view (or of another protection, or shown in very many views);
/// past [`OUTSIDE_RUNS`] or [`OUTSIDE_BYTES`].
const FALL_OUT_PRIVATE: usize = 23;
const FALL_OUT_HIGH: usize = 24;
const FALL_OUT_UNKNOWN: usize = 25;
const FALL_OUT_CAP: usize = 26;

fn add(what: usize, n: u64) {
    STATS[what].fetch_add(n, Ordering::Relaxed);
}

/// Port 1's regions opened through a view of ours are now `regions` (start,
/// end): what [`constants_in_place`] counts as guarded.
pub(crate) fn heap_is(regions: &[(u64, u64)]) {
    HEAP.clear();
    for &(start, end) in regions {
        let (start, end) = (start as usize, (end as usize).min(LOW));
        if start < end {
            HEAP.set(start / BLOCK, end.div_ceil(BLOCK), true);
        }
    }
}

/// A draw's table reads a constant buffer of `size` bytes at title address
/// `address` in place (renderer port 5): outside [`HEAP`], its blocks are
/// listed for the next present ([`bound`]).
#[inline]
pub(crate) fn constants_in_place(address: u64, size: u64) {
    if super::mode() != super::Mode::Ring {
        return;
    }
    // A constant buffer is 64 KiB at most: two blocks.
    let end = address.saturating_add(size.clamp(1, 1 << 16));
    let (first, last) = (address / BLOCK as u64, (end - 1) / BLOCK as u64 + 1);
    if last <= BLOCKS as u64 && (first..last).all(|b| HEAP.get(b as usize)) {
        return;
    }
    OUTSIDE.fetch_add(1, Ordering::Relaxed);
    for block in first..last {
        if block >= BLOCKS as u64 {
            seen_high(block);
        } else if !HEAP.get(block as usize) && SEEN.mark(block as usize) {
            SEEN_LIST.lock().unwrap_or_else(|e| e.into_inner()).push(block as usize);
        }
    }
}

/// A block at or above 4 GiB touched by a constant buffer in place.
fn seen_high(block: u64) {
    let key = block + 1;
    let start = (block % HIGH_SLOTS as u64) as usize;
    for i in 0..8 {
        let slot = &HIGH[(start + i) % HIGH_SLOTS];
        let now = slot.load(Ordering::Relaxed);
        if now == key {
            return;
        }
        if now == 0 {
            match slot.compare_exchange(0, key, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return,
                Err(other) if other == key => return,
                Err(_) => {}
            }
        }
    }
    HIGH_LOST.fetch_add(1, Ordering::Relaxed);
}

/// What constant buffers in place outside [`HEAP`] touched since the last
/// present; the lists start again.
///
/// The bits are cleared under the list's lock: a block listed while this
/// takes the list is listed again for the next present, and one whose bit
/// was still set at its look is in the list taken here (so in [`KEPT`]'s
/// union at the next present).
fn take_seen() -> Seen {
    let mut list = SEEN_LIST.lock().unwrap_or_else(|e| e.into_inner());
    let mut low = std::mem::take(&mut *list);
    for &block in &low {
        SEEN.set(block, block + 1, false);
    }
    drop(list);
    low.sort_unstable();
    low.dedup();
    let mut high: Vec<usize> =
        HIGH.iter().map(|slot| slot.swap(0, Ordering::Relaxed)).filter(|&key| key != 0).map(|key| (key - 1) as usize).collect();
    high.sort_unstable();
    high.dedup();
    Seen { low, high, lost: HIGH_LOST.swap(0, Ordering::Relaxed) != 0 }
}

/// `now` with the [`Seen`] of the [`KEPT`] - 1 presents before it, which
/// `now` joins.
fn kept(now: Seen) -> Seen {
    let mut before = BEFORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = now.clone();
    for seen in before.iter() {
        all.low.extend_from_slice(&seen.low);
        all.high.extend_from_slice(&seen.high);
        all.lost |= seen.lost;
    }
    all.low.sort_unstable();
    all.low.dedup();
    all.high.sort_unstable();
    all.high.dedup();
    before.push(now);
    while before.len() >= KEPT {
        before.remove(0);
    }
    all
}

/// `blocks` (sorted) as runs of address `(start, end)`.
fn runs_of(blocks: &[usize]) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &block in blocks {
        let (from, to) = (block * BLOCK, (block + 1) * BLOCK);
        match runs.last_mut() {
            Some(last) if last.1 >= from => last.1 = last.1.max(to),
            _ => runs.push((from, to)),
        }
    }
    runs
}

/// Why blocks outside [`HEAP`] cannot be guarded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Skip {
    /// The title's private pages (user-pointer memory to the host).
    Private,
    /// At or above 4 GiB.
    High,
    /// Not a title view the runtime knows of (not committed, an image, a
    /// mapping of something else), or of another protection than read-write
    /// or read-only.
    Unknown,
    /// Shown in more than `crate::watch::MANY_VIEWS` views (not all of them
    /// are known here).
    Many,
}

impl Skip {
    fn name(self) -> &'static str {
        match self {
            Skip::Private => "private pages",
            Skip::High => "above 4 GiB",
            Skip::Unknown => "not a known title view",
            Skip::Many => "shown in very many views",
        }
    }

    fn stat(self) -> usize {
        match self {
            Skip::Private => FALL_OUT_PRIVATE,
            Skip::High => FALL_OUT_HIGH,
            Skip::Unknown | Skip::Many => FALL_OUT_UNKNOWN,
        }
    }
}

/// Whether `[start, end)` (whole blocks) can be guarded: committed views of
/// the title's sections the runtime knows of, below 4 GiB, read-write or
/// read-only, none shown in very many views.
fn classify(start: usize, end: usize) -> Result<(), Skip> {
    if end > LOW {
        return Err(Skip::High);
    }
    let mut at = start;
    while at < end {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        if unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) } == 0 {
            return Err(Skip::Unknown);
        }
        let to = (info.BaseAddress as usize).saturating_add(info.RegionSize).min(end);
        if to <= at || info.State != MEM_COMMIT {
            return Err(Skip::Unknown);
        }
        match info.Type {
            MEM_MAPPED => {}
            MEM_PRIVATE => return Err(Skip::Private),
            _ => return Err(Skip::Unknown),
        }
        if info.Protect != PAGE_READWRITE && info.Protect != PAGE_READONLY {
            return Err(Skip::Unknown);
        }
        at = to;
    }
    match crate::inplace::cover(start, end - start) {
        crate::inplace::Cover::Run(..) | crate::inplace::Cover::Scattered => {}
        crate::inplace::Cover::None | crate::inplace::Cover::Holes(_) => return Err(Skip::Unknown),
    }
    if crate::inplace::shown_in_many_views(start, end) {
        return Err(Skip::Many);
    }
    Ok(())
}

/// Why the blocks outside [`HEAP`] are not guarded at this present.
struct OutFall {
    /// `None`: past the caps.
    why: Option<Skip>,
    /// The first range that was (start, end).
    at: (usize, usize),
}

/// The runs outside [`HEAP`] to make read-only with it (`heap`: its regions)
/// for the blocks of `seen`, with the other title views of their pages.
fn plan_outside(seen: &Seen, heap: &[(usize, usize)]) -> Result<Vec<(usize, usize)>, OutFall> {
    if let Some(&block) = seen.high.first() {
        return Err(OutFall { why: Some(Skip::High), at: (block * BLOCK, (block + 1) * BLOCK) });
    }
    if seen.lost {
        return Err(OutFall { why: Some(Skip::High), at: (LOW, LOW) });
    }
    let mut runs = runs_of(&seen.low);
    let cap = |runs: &[(usize, usize)]| {
        runs.len() > OUTSIDE_RUNS || runs.iter().map(|r| r.1 - r.0).sum::<usize>() > OUTSIDE_BYTES
    };
    if cap(&runs) {
        return Err(OutFall { why: None, at: (runs[0].0, runs[runs.len() - 1].1) });
    }
    for &(start, end) in &runs {
        classify(start, end).map_err(|why| OutFall { why: Some(why), at: (start, end) })?;
    }
    // The other title views of the same pages: a write there is a write here.
    let inside = |list: &[(usize, usize)], at: usize| list.iter().any(|r| r.0 <= at && at < r.1);
    let mut aliases: Vec<usize> = Vec::new();
    for &(start, end) in &runs {
        for (_, others) in crate::inplace::shown_elsewhere(start, end) {
            aliases.extend(others.into_iter().filter(|&at| !inside(&runs, at) && !inside(heap, at)).map(|at| at / BLOCK));
        }
    }
    if let Some(&block) = aliases.iter().find(|&&block| block >= BLOCKS) {
        return Err(OutFall { why: Some(Skip::High), at: (block * BLOCK, (block + 1) * BLOCK) });
    }
    if !aliases.is_empty() {
        aliases.sort_unstable();
        aliases.dedup();
        runs.extend(runs_of(&aliases));
        runs.sort_unstable();
        if cap(&runs) {
            return Err(OutFall { why: None, at: (runs[0].0, runs[runs.len() - 1].1) });
        }
    }
    Ok(runs)
}

/// Where constant buffers in place outside [`HEAP`] lie, since the census
/// was last told: blocks and the presents that touched each.
struct Census {
    blocks: BTreeMap<usize, u32>,
    presents: u32,
    cbvs: u64,
    since: Option<Instant>,
    told_first: bool,
}

static CENSUS: Mutex<Census> =
    Mutex::new(Census { blocks: BTreeMap::new(), presents: 0, cbvs: 0, since: None, told_first: false });

/// Blocks the census holds at most (new ones past it are not counted).
const CENSUS_BLOCKS: usize = 1 << 16;
/// How often the census is told.
const CENSUS_EVERY: Duration = Duration::from_secs(30);

/// A present's [`Seen`] (its own, before [`kept`]) and its count of constant
/// buffers in place outside [`HEAP`] go into the census; told the first
/// time any is seen and then every [`CENSUS_EVERY`].
fn census(seen: &Seen, cbvs: u64) {
    let mut c = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    c.presents += 1;
    c.cbvs += cbvs;
    for &block in seen.low.iter().chain(&seen.high) {
        if c.blocks.len() >= CENSUS_BLOCKS && !c.blocks.contains_key(&block) {
            continue;
        }
        *c.blocks.entry(block).or_insert(0) += 1;
    }
    let first = !c.told_first && !(seen.low.is_empty() && seen.high.is_empty());
    let since = *c.since.get_or_insert_with(Instant::now);
    let due = since.elapsed() >= CENSUS_EVERY;
    if first {
        c.told_first = true;
        let blocks: Vec<(usize, u32)> = seen.low.iter().chain(&seen.high).map(|&b| (b, 1)).collect();
        drop(c);
        tell("first present after any", &blocks, 1, cbvs);
        return;
    }
    if due {
        let blocks: Vec<(usize, u32)> = std::mem::take(&mut c.blocks).into_iter().collect();
        let (presents, cbvs) = (c.presents, c.cbvs);
        c.presents = 0;
        c.cbvs = 0;
        c.since = Some(Instant::now());
        drop(c);
        if !blocks.is_empty() {
            tell("the last 30 s", &blocks, presents, cbvs);
        }
    }
}

/// Says where `blocks` (sorted, each with the presents that touched it) lie:
/// their runs, bytes, what they are and how many of `presents` touched them.
fn tell(what: &str, blocks: &[(usize, u32)], presents: u32, cbvs: u64) {
    use std::fmt::Write;
    // (start block, end block, presents most, presents least)
    let mut runs: Vec<(usize, usize, u32, u32)> = Vec::new();
    for &(block, n) in blocks {
        match runs.last_mut() {
            Some(last) if last.1 == block => {
                last.1 = block + 1;
                last.2 = last.2.max(n);
                last.3 = last.3.min(n);
            }
            _ => runs.push((block, block + 1, n, n)),
        }
    }
    let mut bytes = [0usize; 5];
    let mut text = String::new();
    for (i, &(first, last, most, least)) in runs.iter().enumerate() {
        let (start, end) = (first * BLOCK, last * BLOCK);
        let kind = match classify(start, end) {
            Ok(()) => 0,
            Err(Skip::Private) => 1,
            Err(Skip::High) => 2,
            Err(Skip::Unknown) => 3,
            Err(Skip::Many) => 4,
        };
        bytes[kind] += end - start;
        if i < 32 {
            let label = if kind == 0 { "guardable view" } else { [Skip::Private, Skip::High, Skip::Unknown, Skip::Many][kind - 1].name() };
            let _ = write!(
                text,
                "; {start:#x}..{end:#x} ({} KiB, {label}, in {}{} of {presents} presents)",
                (end - start) >> 10,
                if least == most { String::new() } else { format!("{least}-") },
                most
            );
        } else if i == 32 {
            let _ = write!(text, "; and {} more runs", runs.len() - 32);
        }
    }
    let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
    tracing::info!(
        "VICTORY_INPLACE_LEAD=ring: constant buffers in place outside renderer port 1's heap, {what}: {:.1} a present, {} runs, {:.2} MB          ({:.2} MB guardable views, {:.2} MB private pages, {:.2} MB above 4 GiB, {:.2} MB not known views, {:.2} MB in very many views){text}",
        cbvs as f64 / f64::from(presents.max(1)),
        runs.len(),
        mb(bytes.iter().sum()),
        mb(bytes[0]),
        mb(bytes[1]),
        mb(bytes[2]),
        mb(bytes[3]),
        mb(bytes[4]),
    );
}

/// The title's present of frame `frame` returns ([`super::bound`] in this
/// mode).
pub(super) fn bound(frame: u64) {
    let outside = OUTSIDE.swap(0, Ordering::Relaxed);
    let seen = take_seen();
    let regions = crate::port::regions();
    let private = regions.iter().any(|r| r.2);
    let guarded: Vec<(usize, usize)> =
        regions.iter().filter(|r| !r.2).map(|r| (r.0 as usize, (r.1 as usize).min(LOW))).filter(|r| r.0 < r.1).collect();
    if guarded.is_empty() && !private {
        // Nothing of port 1 in place: no bound, as without the ports.
        if crate::title_memory::backend().any_in_place() {
            said_nothing();
        }
        return;
    }
    said();
    census(&seen, outside);
    let seen = kept(seen);
    let Some(want) = frame.checked_sub(1).filter(|&f| f > 0) else {
        return;
    };
    let Some(value) = super::sent_value(want) else { return };
    add(PRESENTS, 1);
    add(OUT_CBVS, outside);
    if super::completed() >= value {
        add(AHEAD, 1);
        return;
    }
    let fall = if private {
        Some(FALL_PRIVATE)
    } else if !outside_on() {
        if outside > 0 {
            Some(FALL_CONSTANTS)
        } else if !arm(value, &guarded, &[]) {
            Some(FALL_NOTHING)
        } else {
            None
        }
    } else {
        let began = Instant::now();
        let plan = if seen.is_empty() { Ok(Vec::new()) } else { plan_outside(&seen, &guarded) };
        add(OUT_NS, began.elapsed().as_nanos() as u64);
        match plan {
            Err(fall) => {
                said_outside_fall(&fall);
                Some(fall.why.map_or(FALL_OUT_CAP, Skip::stat))
            }
            Ok(runs) => {
                if !arm(value, &guarded, &runs) {
                    Some(FALL_NOTHING)
                } else {
                    if !runs.is_empty() {
                        add(OUT_ARMS, 1);
                        add(OUT_RUNS, runs.len() as u64);
                    }
                    None
                }
            }
        }
    };
    if let Some(why) = fall {
        if why == FALL_PRIVATE {
            said_private();
        }
        add(why, 1);
        let began = Instant::now();
        match super::wait_card(value, "a present waits for the card (title memory in place, ring lead falls back)") {
            Ok(_) => {
                add(FALLBACKS, 1);
                add(FALLBACK_US, began.elapsed().as_micros() as u64);
            }
            Err(why) => super::given_up(want, why),
        }
    }
}

/// Makes the guarded memory read-only until the card reaches `value`:
/// port 1's `regions` and their other views, and the runs `outside` them
/// ([`plan_outside`], other views included). Whether anything is guarded.
fn arm(value: u64, regions: &[(usize, usize)], outside: &[(usize, usize)]) -> bool {
    // Its handler takes the faults (it hands them here first).
    crate::watch::install();
    // The other title views of the same pages (outside the regions' lock
    // and before ours: the views' map is taken where memory changes).
    let mut aliases: Vec<usize> = Vec::new();
    for &(start, end) in regions {
        for (_, others) in crate::inplace::shown_elsewhere(start, end) {
            aliases.extend(others.into_iter().filter(|&at| !regions.iter().any(|r| r.0 <= at && at < r.1)));
        }
    }
    if aliases.iter().any(|&at| at.saturating_add(BLOCK) > LOW) {
        said_high_alias();
        return false;
    }
    aliases.sort_unstable();
    aliases.dedup();
    let kernel = KERNEL.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut g = guard();
    let was = ARMED.load(Ordering::SeqCst);
    if was != 0 {
        // Not written since the present before: still read-only; what may be
        // written now waits for this frame too, and so do the runs outside
        // the heap touched since (those already read-only are left so).
        ARMED.store(was.max(value), Ordering::SeqCst);
        add(STILL, 1);
        protect_outside(&mut g, outside, &kernel);
        return true;
    }
    // Ahead of the protection: a write that faults at once waits for it.
    ARMED.store(value, Ordering::SeqCst);
    let began = Instant::now();
    let mut bytes = 0;
    for &(start, end) in regions {
        bytes += protect(&mut g, start, end, &kernel);
    }
    for &at in &aliases {
        bytes += protect(&mut g, at, at + BLOCK, &kernel);
    }
    add(PROTECT_NS, began.elapsed().as_nanos() as u64);
    bytes += protect_outside(&mut g, outside, &kernel);
    if g.runs.is_empty() && g.held.is_empty() {
        ARMED.store(0, Ordering::SeqCst);
        return false;
    }
    add(ARMS, 1);
    add(BYTES, bytes as u64);
    g.armed_at = Some(Instant::now());
    #[cfg(debug_assertions)]
    for &(from, to) in &g.runs {
        debug_assert!(
            (from / BLOCK..to.div_ceil(BLOCK)).all(|b| MINE.get(b) && TOUCHED.get(b)),
            "ring lead: a run made read-only that the fault handler does not know ({from:#x}..{to:#x})"
        );
    }
    true
}

/// Makes the runs `outside` port 1's heap read-only as [`protect`] does,
/// counted apart too ([`OUT_BYTES`], [`OUT_NS`]). The bytes made read-only.
fn protect_outside(g: &mut Guard, outside: &[(usize, usize)], kernel: &[(usize, usize)]) -> usize {
    if outside.is_empty() {
        return 0;
    }
    let began = Instant::now();
    let mut bytes = 0;
    for &(start, end) in outside {
        bytes += protect(g, start, end, kernel);
    }
    let ns = began.elapsed().as_nanos() as u64;
    add(PROTECT_NS, ns);
    add(OUT_NS, ns);
    add(OUT_BYTES, bytes as u64);
    bytes
}

/// Makes the read-write runs of `[start, end)` read-only, but for kernel
/// writes under way; holds blocks `crate::watch` keeps read-only. The bytes
/// made read-only.
fn protect(g: &mut Guard, start: usize, end: usize, kernel: &[(usize, usize)]) -> usize {
    let mut bytes = 0;
    let mut at = start;
    while at < end {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        if unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) } == 0 {
            break;
        }
        // One view's pages of one protection.
        let to = (info.BaseAddress as usize).saturating_add(info.RegionSize).min(end);
        if to <= at {
            break;
        }
        if info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE {
            for (from, until) in without(at, to, kernel) {
                bytes += protect_run(g, from, until);
            }
        } else if info.State == MEM_COMMIT && info.Protect == PAGE_READONLY {
            for block in at / BLOCK..to.div_ceil(BLOCK) {
                if crate::watch::guards_any(block * BLOCK, BLOCK) && !MINE.get(block) {
                    MINE.set(block, block + 1, true);
                    g.held.push(block);
                }
            }
        }
        at = to;
    }
    bytes
}

/// `[from, to)` without the ranges of `kernel` (widened to blocks).
fn without(from: usize, to: usize, kernel: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = vec![(from, to)];
    for &(k0, k1) in kernel {
        let (k0, k1) = (k0 / BLOCK * BLOCK, k1.div_ceil(BLOCK) * BLOCK);
        out = out
            .into_iter()
            .flat_map(|(a, b)| {
                if k1 <= a || k0 >= b {
                    vec![(a, b)]
                } else {
                    [(a, k0.max(a)), (k1.min(b), b)].into_iter().filter(|(x, y)| x < y).collect()
                }
            })
            .collect();
    }
    out
}

/// Makes `[from, to)`, read-write pages of one view, read-only. Its bytes,
/// or 0 if left as it was.
fn protect_run(g: &mut Guard, from: usize, to: usize) -> usize {
    let (first, last) = (from / BLOCK, to.div_ceil(BLOCK));
    // Before the protection: a write that faults finds the bits.
    let fresh: Vec<usize> = (first..last).filter(|&b| !MINE.get(b)).collect();
    TOUCHED.set(first, last, true);
    MINE.set(first, last, true);
    let mut old = 0;
    // SAFETY: title view memory; only its protection changes.
    let done = unsafe { VirtualProtect(from as *const _, to - from, PAGE_READONLY, &mut old) } != 0;
    if done && old == PAGE_READWRITE {
        g.runs.push((from, to));
        return to - from;
    }
    if done {
        // Not what the query said: as it was.
        // SAFETY: as above.
        unsafe { VirtualProtect(from as *const _, to - from, old, &mut old) };
    }
    for b in fresh {
        MINE.set(b, b + 1, false);
    }
    0
}

/// Makes everything guarded writable again (but for `crate::watch`'s
/// guards), with [`GUARD`] held.
fn open_all(g: &mut Guard) {
    let began = Instant::now();
    for (from, to) in std::mem::take(&mut g.runs) {
        open_run(from, to);
        // After the protection: a write that faults until then finds them.
        MINE.set(from / BLOCK, to.div_ceil(BLOCK), false);
    }
    for block in std::mem::take(&mut g.held) {
        MINE.set(block, block + 1, false);
    }
    g.armed_at = None;
    add(PROTECT_NS, began.elapsed().as_nanos() as u64);
}

/// Makes `[from, to)`, read-only by our hand, writable; blocks
/// `crate::watch` guards stay read-only.
fn open_run(from: usize, to: usize) {
    let writable = |a: usize, b: usize| {
        let mut old = 0;
        // SAFETY: memory we made read-only; only its protection changes.
        unsafe {
            if VirtualProtect(a as *const _, b - a, PAGE_READWRITE, &mut old) != 0 && old != PAGE_READONLY && old != PAGE_READWRITE {
                // Not ours any more (the title protects it itself): as it was.
                VirtualProtect(a as *const _, b - a, old, &mut old);
            }
        }
    };
    if !crate::watch::guards_any(from, to - from) {
        writable(from, to);
    } else {
        for block in from / BLOCK..to.div_ceil(BLOCK) {
            let (a, b) = ((block * BLOCK).max(from), ((block + 1) * BLOCK).min(to));
            if !crate::watch::guards_any(a, b - a) {
                writable(a, b);
            }
        }
    }
    // A block `crate::watch` guarded meanwhile (its bit is set before its
    // protection) is read-only again.
    if crate::watch::guards_any(from, to - from) {
        for block in from / BLOCK..to.div_ceil(BLOCK) {
            let (a, b) = ((block * BLOCK).max(from), ((block + 1) * BLOCK).min(to));
            if crate::watch::guards_any(a, b - a) {
                let mut old = 0;
                // SAFETY: as above.
                unsafe { VirtualProtect(a as *const _, b - a, PAGE_READONLY, &mut old) };
            }
        }
    }
}

/// Why the guarded memory is about to be written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    Fault,
    Kernel,
}

/// Waits until the card has reached what the guard was armed with, then
/// opens it all. Returns at once if nothing is guarded.
fn wait_and_open(why: Why) {
    let began = Instant::now();
    let mut waited = false;
    let mut gave_up = false;
    loop {
        let target = ARMED.load(Ordering::SeqCst);
        if target == 0 {
            // Opened by another thread (or being opened: until it is).
            drop(guard());
            return;
        }
        match super::wait_card(target, "a write waits for the card (title memory in place, ring lead)") {
            Ok(w) => waited |= w,
            Err(e) => {
                if !gave_up {
                    super::given_up(0, e);
                }
                gave_up = true;
            }
        }
        let mut g = guard();
        let now = ARMED.load(Ordering::SeqCst);
        if now == 0 {
            return;
        }
        if now > target && !gave_up {
            // A present raised it meanwhile: that frame too.
            continue;
        }
        if let Some(at) = g.armed_at {
            add(GAP_US, at.elapsed().saturating_sub(began.elapsed()).as_micros() as u64);
        }
        open_all(&mut g);
        ARMED.store(0, Ordering::SeqCst);
        drop(g);
        if waited {
            add(WRITE_WAITS, 1);
            add(WRITE_WAIT_US, began.elapsed().as_micros() as u64);
        } else {
            add(WRITE_FREE, 1);
        }
        if why == Why::Kernel {
            add(KERNEL_WRITES, 1);
        }
        return;
    }
}

/// A write fault at `at` (`crate::watch`'s handler, before anything else,
/// and again before it gives the fault up): whether it is taken here, the
/// write to go on (it faults again if the block is still read-only, for
/// whoever holds it so then).
///
/// [`MINE`] alone is not enough to decide: it is looked at some time after
/// the fault, and in between another thread may have opened everything (the
/// bit cleared) and the next present armed again (the block read-only, the
/// bit set again only after this thread looked). Given up then, the write
/// was an access violation nobody took. So a block this has ever made
/// read-only ([`TOUCHED`]) is looked at as it is now: writable (opened since:
/// the write goes on), [`MINE`] again (waited for as any), `crate::watch`'s
/// (its handler's), or read-only with nothing of ours naming it ([`stray`]).
pub(crate) fn on_write(at: usize) -> bool {
    if at >= LOW {
        return false;
    }
    let block = at / BLOCK;
    if !MINE.get(block) && !TOUCHED.get(block) {
        return false;
    }
    if HOLDING.get() {
        // A fault of this thread's own under the lock: it cannot wait.
        return reentered(at);
    }
    if MINE.get(block) {
        add(FAULTS, 1);
        wait_and_open(Why::Fault);
    }
    // Opened (by this thread or another), armed again, `crate::watch`'s, or
    // read-only with nothing to say so.
    match protection(block * BLOCK) {
        Some(PAGE_READWRITE) => return true,
        Some(PAGE_READONLY) => {}
        _ => return false,
    }
    if !MINE.get(block) && crate::watch::guards_any(block * BLOCK, BLOCK) {
        // `crate::watch`'s guard (a quick look, without the lock).
        return false;
    }
    let g = guard();
    if MINE.get(block) && ARMED.load(Ordering::SeqCst) != 0 {
        // Armed again since: the write faults again and waits as any.
        return true;
    }
    if crate::watch::guards_any(block * BLOCK, BLOCK) {
        // Its guard, for its handler (which goes on from here).
        return false;
    }
    stray(at, g)
}

/// A write fault on block `at / BLOCK`, which this made read-only before and
/// is read-only now with nothing of ours naming it, under [`GUARD`]
/// (`g`): counted and said, the card waited for as at a present (whatever is
/// armed now: the lead's bound kept), then the block is made writable.
fn stray(at: usize, mut g: Held) -> bool {
    let block = at / BLOCK;
    add(STRAYS, 1);
    said_stray(at);
    if ARMED.load(Ordering::SeqCst) != 0 {
        drop(g);
        wait_and_open(Why::Fault);
        g = guard();
        if MINE.get(block) && ARMED.load(Ordering::SeqCst) != 0 {
            return true;
        }
        if crate::watch::guards_any(block * BLOCK, BLOCK) {
            return false;
        }
    }
    let opened = writable_again(block);
    // Nothing armed names it now: a stale bit (it is no run's) goes.
    if ARMED.load(Ordering::SeqCst) == 0 {
        MINE.set(block, block + 1, false);
    }
    drop(g);
    opened
}

/// A write fault under [`GUARD`] by the thread that holds it (none of ours
/// writes title memory there; should it): it cannot wait for the card or
/// the lock, so the block is made writable at once, counted as [`stray`].
fn reentered(at: usize) -> bool {
    let block = at / BLOCK;
    if crate::watch::guards_any(block * BLOCK, BLOCK) {
        return false;
    }
    add(STRAYS, 1);
    said_stray(at);
    writable_again(block)
}

/// Makes `block`, read-only, writable. Whether it is writable now.
fn writable_again(block: usize) -> bool {
    match protection(block * BLOCK) {
        Some(PAGE_READWRITE) => true,
        Some(PAGE_READONLY) => {
            let mut old = 0;
            // SAFETY: a block of title memory this made read-only before;
            // only its protection changes.
            unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) != 0 }
        }
        _ => false,
    }
}

/// The protection of the committed page at `at`; `None` if it is not
/// committed.
fn protection(at: usize) -> Option<u32> {
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    (n != 0 && info.State == MEM_COMMIT).then_some(info.Protect)
}

/// Whether `at` lies in a block this holds read-only (renderer port 2's
/// trace leaves such a page's protection alone).
pub(crate) fn holds(at: usize) -> bool {
    at < LOW && MINE.get(at / BLOCK)
}

/// The kernel (or a copy of ours through it) is about to write title memory
/// `[at, at + len)`: what of it is guarded is opened first, after the wait.
pub(crate) fn kernel_write(at: usize, len: usize) {
    if len == 0 || at >= LOW || ARMED.load(Ordering::SeqCst) == 0 {
        return;
    }
    let end = at.saturating_add(len).min(LOW);
    if MINE.any(at / BLOCK, end.div_ceil(BLOCK)) {
        wait_and_open(Why::Kernel);
    }
}

/// A kernel write of `[at, at + len)` begins (`crate::watch::kernel_writing`):
/// opened as by [`kernel_write`], and not made read-only until it ends
/// ([`kernel_write_done`]).
pub(crate) fn kernel_write_begins(at: usize, len: usize) {
    if super::mode() != super::Mode::Ring || len == 0 {
        return;
    }
    KERNEL.lock().unwrap_or_else(|e| e.into_inner()).push((at, at.saturating_add(len)));
    kernel_write(at, len);
}

/// The kernel write of `[at, at + len)` that [`kernel_write_begins`] told of
/// has ended.
pub(crate) fn kernel_write_done(at: usize, len: usize) {
    if super::mode() != super::Mode::Ring || len == 0 {
        return;
    }
    let mut kernel = KERNEL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = kernel.iter().position(|&r| r == (at, at.saturating_add(len))) {
        kernel.swap_remove(i);
    }
}

/// `crate::watch` has just made `block` writable (its guard opened): if this
/// guards it, it is read-only again. Under [`GUARD`], so that it does not
/// cross [`open_all`].
pub(crate) fn still_guarded(block: usize) {
    if !MINE.get(block) {
        return;
    }
    let _g = guard();
    if MINE.get(block) {
        let mut old = 0;
        // SAFETY: a block of title memory this guards; only its protection
        // changes.
        unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READONLY, &mut old) };
    }
}

/// The title is about to show something else at `[at, at + len)` (or give it
/// up): what this made read-only there is given back and forgotten.
pub(crate) fn forget(at: usize, len: usize) {
    if at >= LOW || len == 0 {
        return;
    }
    let end = at.saturating_add(len).min(LOW);
    // Not ours any more, whatever the title does with it next.
    TOUCHED.set(at / BLOCK, end.div_ceil(BLOCK), false);
    if !MINE.any(at / BLOCK, end.div_ceil(BLOCK)) {
        return;
    }
    let mut g = guard();
    let runs = std::mem::take(&mut g.runs);
    for (from, to) in runs {
        if to <= at || from >= end {
            g.runs.push((from, to));
            continue;
        }
        let (a, b) = (from.max(at), to.min(end));
        open_run(a, b);
        MINE.set(a / BLOCK, b.div_ceil(BLOCK), false);
        if from < a {
            g.runs.push((from, a));
        }
        if b < to {
            g.runs.push((b, to));
        }
    }
    g.held.retain(|&block| {
        let inside = block * BLOCK < end && (block + 1) * BLOCK > at;
        if inside {
            MINE.set(block, block + 1, false);
        }
        !inside
    });
    if g.runs.is_empty() && g.held.is_empty() {
        ARMED.store(0, Ordering::SeqCst);
        g.armed_at = None;
    }
}

/// Said once, when the ring lead first bounds a present.
fn said() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::info!(
            "VICTORY_INPLACE_LEAD=ring: a present returns at once; the title's first write into renderer port 1's heap after it waits, \
             if the card has not yet run the frame before (its pages read-only until then); so does one into the blocks of constant \
             buffers read in place outside the heap (VICTORY_INPLACE_LEAD_RING_OUTSIDE={})",
            if outside_on() { "1" } else { "0: such a present waits as lead 1" }
        );
    });
}

fn said_nothing() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::info!(
            "VICTORY_INPLACE_LEAD=ring: nothing of renderer port 1 in place, no bound (title memory in place through unified memory has none, \
             as with the lead off)"
        );
    });
}

fn said_private() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            "VICTORY_INPLACE_LEAD=ring: renderer port 1's heap is on the title's private pages (VICTORY_PORT_PRIVATE), whose protection must not \
             change under the host: presents wait as with lead 1. VICTORY_PORT_PRIVATE=0 (with the udmabuf shim) lets the ring lead guard it"
        );
    });
}

fn said_stray(at: usize) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            "VICTORY_INPLACE_LEAD=ring: a write fault on a page the ring lead made read-only before, read-only with nothing of ours naming it: \
             made writable after the card's wait (counted on the line as strays; should stay 0)"
        );
    });
}

fn said_high_alias() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            "VICTORY_INPLACE_LEAD=ring: the title shows pages of renderer port 1's heap above 4 GiB too, which the ring lead does not guard: \
             presents wait as with lead 1"
        );
    });
}

/// Said once for each reason the blocks outside port 1's heap were not
/// guarded, with the first range that was.
fn said_outside_fall(fall: &OutFall) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    let bit = 1u32 << fall.why.map_or(0, |why| why as u32 + 1);
    if SAID.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
        return;
    }
    let why = fall.why.map_or("more than the caps", Skip::name);
    tracing::warn!(
        start = format_args!("{:#x}", fall.at.0),
        end = format_args!("{:#x}", fall.at.1),
        runs = OUTSIDE_RUNS,
        mb = OUTSIDE_BYTES >> 20,
        "VICTORY_INPLACE_LEAD=ring: constant buffers in place outside renderer port 1's heap that the ring lead cannot guard ({why}): \
         such presents wait as with lead 1 (counted on the line by reason)"
    );
}

/// For the frame-rate line.
pub(super) fn line(frames: f64) {
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64).collect();
    let lead_gave_up = super::STATS[2].swap(0, Ordering::Relaxed) as f64;
    if s[PRESENTS] == 0.0 && s[FAULTS] == 0.0 && s[KERNEL_WRITES] == 0.0 && s[STRAYS] == 0.0 {
        return;
    }
    let per = |x: f64| x / frames.max(1e-9);
    let firsts = s[WRITE_FREE] + s[WRITE_WAITS];
    tracing::info!(
        "title memory in place, ring lead (VICTORY_INPLACE_LEAD=ring), per frame: {:.2} presents, {:.2} found the frame before run (no guard); \
         {:.2} guarded port 1's heap ({:.1} MB read-only, {:.3} ms changing protections), {:.2} found it still guarded; outside the heap: \
         {:.1} constant buffers in place, {:.2} guards took them ({:.1} runs, {:.2} MB newly read-only, {:.3} ms looking and changing \
         protections); first writes after: \
         {:.2} found the card there (wait avoided), {:.2} waited ({:.1} ms a frame), {:.1} ms after the present on average, {:.2} through the \
         kernel; {:.2} faults ({} strays); presents that waited as lead 1 does: {:.2} ({:.1} ms a frame; {:.2} constant buffers in place outside, {:.2} \
         private pages, {:.2} nothing guarded; outside the heap: {:.2} private pages, {:.2} above 4 GiB, {:.2} not known views, {:.2} over the \
         caps); {:.2} gave up",
        per(s[PRESENTS]),
        per(s[AHEAD]),
        per(s[ARMS]),
        per(s[BYTES]) / (1024.0 * 1024.0),
        per(s[PROTECT_NS]) / 1e6,
        per(s[STILL]),
        per(s[OUT_CBVS]),
        per(s[OUT_ARMS]),
        if s[OUT_ARMS] > 0.0 { s[OUT_RUNS] / s[OUT_ARMS] } else { 0.0 },
        per(s[OUT_BYTES]) / (1024.0 * 1024.0),
        per(s[OUT_NS]) / 1e6,
        per(s[WRITE_FREE]),
        per(s[WRITE_WAITS]),
        per(s[WRITE_WAIT_US]) / 1000.0,
        if firsts > 0.0 { s[GAP_US] / firsts / 1000.0 } else { 0.0 },
        per(s[KERNEL_WRITES]),
        per(s[FAULTS]),
        s[STRAYS],
        per(s[FALLBACKS]),
        per(s[FALLBACK_US]) / 1000.0,
        per(s[FALL_CONSTANTS]),
        per(s[FALL_PRIVATE]),
        per(s[FALL_NOTHING]),
        per(s[FALL_OUT_PRIVATE]),
        per(s[FALL_OUT_HIGH]),
        per(s[FALL_OUT_UNKNOWN]),
        per(s[FALL_OUT_CAP]),
        per(lead_gave_up),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_writes_are_cut_out_of_a_run_by_blocks() {
        let b = BLOCK;
        assert_eq!(without(0, 8 * b, &[]), vec![(0, 8 * b)]);
        assert_eq!(without(0, 8 * b, &[(2 * b + 5, 3 * b)]), vec![(0, 2 * b), (3 * b, 8 * b)]);
        assert_eq!(without(0, 8 * b, &[(0, 1)]), vec![(b, 8 * b)]);
        assert_eq!(without(0, 8 * b, &[(7 * b + 1, 9 * b)]), vec![(0, 7 * b)]);
        assert_eq!(without(0, 8 * b, &[(b, 2 * b), (4 * b, 5 * b)]), vec![(0, b), (2 * b, 4 * b), (5 * b, 8 * b)]);
        assert!(without(b, 2 * b, &[(0, 4 * b)]).is_empty());
    }

    /// A block of fresh read-write memory below 4 GiB (none: the test has
    /// nothing to look at).
    fn low_block() -> Option<usize> {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, VirtualAlloc};
        (0x2000_0000usize..0xf000_0000).step_by(0x100_0000).find_map(|at| {
            // SAFETY: asks for fresh memory of our own at a free address.
            let p = unsafe { VirtualAlloc(at as *const _, BLOCK, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
            (!p.is_null() && (p as usize) < LOW).then_some(p as usize)
        })
    }

    fn read_only(at: usize) {
        let mut old = 0;
        // SAFETY: our own test memory.
        assert_ne!(unsafe { VirtualProtect(at as *const _, BLOCK, PAGE_READONLY, &mut old) }, 0);
    }

    #[test]
    fn a_block_read_only_by_our_hand_with_no_bit_is_opened() {
        let Some(at) = low_block() else { return };
        let block = at / BLOCK;
        // Never ours: left to whoever made it so.
        read_only(at);
        assert!(!on_write(at + 8));
        assert_eq!(protection(at), Some(PAGE_READONLY));
        // Made read-only by this once, its bit gone since (the race of an
        // opening and a re-arming, or a guard of `crate::watch` let go
        // under an opening): taken, and writable.
        TOUCHED.set(block, block + 1, true);
        assert!(on_write(at + 8));
        assert_eq!(protection(at), Some(PAGE_READWRITE));
        // Still named, nothing armed (a stale bit): the same, and the bit goes.
        read_only(at);
        MINE.set(block, block + 1, true);
        assert!(on_write(at + 16));
        assert_eq!(protection(at), Some(PAGE_READWRITE));
        assert!(!MINE.get(block));
        // Writable already (opened since the fault): the write goes on.
        assert!(on_write(at + 24));
        // The title shows something else there: no longer looked at.
        forget(at, BLOCK);
        read_only(at);
        assert!(!on_write(at + 8));
    }

    #[test]
    fn blocks_are_joined_into_runs() {
        let b = BLOCK;
        assert!(runs_of(&[]).is_empty());
        assert_eq!(runs_of(&[3]), vec![(3 * b, 4 * b)]);
        assert_eq!(runs_of(&[3, 4, 5, 9, 10, 20]), vec![(3 * b, 6 * b), (9 * b, 11 * b), (20 * b, 21 * b)]);
    }

    #[test]
    fn a_block_is_marked_once() {
        static BITS: Blocks = Blocks::new();
        assert!(BITS.mark(7));
        assert!(!BITS.mark(7));
        assert!(!BITS.mark(BLOCKS));
        BITS.set(7, 8, false);
        assert!(BITS.mark(7));
    }

    #[test]
    fn bits_cover_the_low_four_gib() {
        static BITS: Blocks = Blocks::new();
        BITS.set(3, 70, true);
        assert!(BITS.get(3) && BITS.get(69) && !BITS.get(70) && !BITS.get(2));
        assert!(BITS.any(60, 64) && !BITS.any(70, 200));
        BITS.set(10, 20, false);
        assert!(!BITS.any(10, 20) && BITS.get(20));
        assert!(!BITS.get(BLOCKS) && !BITS.any(BLOCKS, BLOCKS + 5));
        BITS.clear();
        assert!(!BITS.any(0, BLOCKS));
    }
}
