//! Stage 2 of `docs/in-place-plan.md`: the GPU arena (`VICTORY_GPU_ARENA=1`,
//! with `VICTORY_UMA=2` and `tools/uma-shim`).
//!
//! `xmem` carves the title's GPU allocations (`XMemVirtualAlloc` with GPU
//! access bits and an address of the runtime's choosing) out of one large
//! committed section, reserved once as a placeholder range below 2^40: each
//! allocation is a view of the section at the offset that matches its
//! address, so a title address and its section offset differ by a constant
//! ([`arena_reserved`]). This side opens that section on the card in a few
//! large pieces and places title buffers and windows there:
//!
//! - **Windows.** Window `k` covers arena offsets `[k × stride, k × stride +
//!   2 × stride)` (overlapping, as the page pool's windows do), so any range
//!   up to `stride` bytes lies whole in the window that begins at or below
//!   it ([`window_of`]). `stride` is `VICTORY_GPU_ARENA_STRIDE_MB` (1792):
//!   a window stays under 4 GiB.
//! - **Imports.** A window is opened only as far as something asked for:
//!   from the 256 MiB step below the lowest range asked to the step above the
//!   highest ([`grown`]). Every page of an import is pinned (udmabuf; plan
//!   R1), so it grows in those steps, never per allocation. A grown import is
//!   a new heap over a new view of ours; buffers placed in the old one keep
//!   it alive until they go. All imports together stay under
//!   `VICTORY_GPU_ARENA_IMPORT_MB` (8192).
//! - **Placing** ([`place`]): window plus offset. No `VirtualQuery`, no heap
//!   per buffer. The result is a [`Placed`] like the page pool's, so the
//!   buffer or window becomes `Shadow::placed`: no host copy, no write watch,
//!   no refresh, no copy-back, and what shaders write there is declared to
//!   the flights as for any buffer in place (`host.rs`, `take_in_place`).
//!
//! Every import is checked against the shim's counters: unless the shim made
//! it a dma-buf (udmabuf), the heap is dropped and the window opens no more
//! (userptr on file pages is walked at every submission; a refusal is a copy
//! of vkd3d-proton's that nobody sees). Whatever is not placed is copied as
//! before: arena memory is view memory, which the copies' guards take
//! (`crate::watch`), since write watch does not exist for views.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{ID3D12Heap, ID3D12Resource};
use windows_sys::Win32::System::Memory as mem;

use super::{Cover, From, Placed, shim};

const MIB: u64 = 1 << 20;
/// Imports grow by this much at least (plan R1).
pub(crate) const STEP: u64 = 256 * MIB;

/// Whether the arena may be made: `VICTORY_GPU_ARENA=1`, with
/// `VICTORY_UMA=2` and the shim's counters file for the process (said once
/// when asked for but not possible). `xmem` asks before its first GPU
/// allocation and also wants Wine.
pub fn arena_wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if std::env::var("VICTORY_GPU_ARENA").map_or(true, |v| v.trim() != "1") {
            return false;
        }
        let why = if super::uma::level() < 2 {
            Some("VICTORY_UMA=2 is not set")
        } else if shim::counts().is_none() {
            Some("tools/uma-shim is not loaded (no counters file for the process)")
        } else {
            None
        };
        match why {
            Some(why) => {
                tracing::warn!("GPU arena (VICTORY_GPU_ARENA=1) stays off: {why}; GPU memory stays private, write-watched and copied");
                false
            }
            None => {
                tracing::info!(stride_mb = stride() >> 20, import_most_mb = import_most() >> 20, "GPU arena asked for (VICTORY_GPU_ARENA=1)");
                true
            }
        }
    })
}

/// The arena: its first address, its bytes and its section's handle.
struct Reserved {
    base: u64,
    len: u64,
    section: usize,
}

static ARENA: OnceLock<Reserved> = OnceLock::new();

/// `xmem` reserved the arena at `[base, base + len)` as views of `section`
/// (a committed section the runtime keeps for the process's life).
pub fn arena_reserved(base: usize, len: usize, section: usize) {
    let fresh = ARENA.set(Reserved { base: base as u64, len: len as u64, section }).is_ok();
    if fresh {
        tracing::info!(
            base = format_args!("{base:#x}"),
            mb = len >> 20,
            "GPU arena reserved: the title's GPU allocations are views of one section, imported in windows"
        );
    }
}

/// What `xmem` tells of the arena, counted (calls and bytes) for the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArenaCount {
    /// An allocation carved from the arena.
    Served = 0,
    /// GPU memory left private: the arena had no room.
    Full = 1,
    /// GPU memory left private: the arena lies outside the flags' addresses.
    Address = 2,
    /// GPU memory left private: kind bits or a size the arena does not take.
    Kind = 3,
    /// GPU memory left private: the host refused the split or the view.
    Map = 4,
    /// CPU-only memory, private and write-watched as before (no fallback).
    CpuOnly = 5,
    /// An allocation released whole: its view unmapped, its room free.
    Released = 6,
    /// Decommits, whose bytes keep their memory (plan R2).
    Decommitted = 7,
    /// Bytes committed, at allocation or later.
    Committed = 8,
    /// Bytes no longer committed (decommits and releases).
    Uncommitted = 9,
    /// Bytes zeroed for the title because they had been written before
    /// (room used again, recommits).
    Zeroed = 10,
    /// Free placeholders that would not join after a release.
    Unjoined = 11,
    /// Calls on arena memory refused (a free that is not one of an
    /// allocation, physical pages mapped into it).
    Refused = 12,
}

const COUNTS: usize = 13;
static COUNTED: [[AtomicU64; 2]; COUNTS] = [const { [const { AtomicU64::new(0) }; 2] }; COUNTS];

/// Counts one `what` of `bytes`.
pub fn arena_count(what: ArenaCount, bytes: u64) {
    COUNTED[what as usize][0].fetch_add(1, Ordering::Relaxed);
    COUNTED[what as usize][1].fetch_add(bytes, Ordering::Relaxed);
}

fn counted(what: ArenaCount) -> (u64, u64) {
    (COUNTED[what as usize][0].load(Ordering::Relaxed), COUNTED[what as usize][1].load(Ordering::Relaxed))
}

/// Whether title memory `[start, start + len)` lies whole in the arena.
pub(crate) fn holds(start: u64, len: u64) -> bool {
    ARENA.get().is_some_and(|a| start >= a.base && start.saturating_add(len.max(1)) <= a.base + a.len)
}

/// The windows' stride (`VICTORY_GPU_ARENA_STRIDE_MB`, 1792; 256 to 1792 in
/// steps of 256): a window is two strides, under 4 GiB.
fn stride() -> u64 {
    static STRIDE: OnceLock<u64> = OnceLock::new();
    *STRIDE.get_or_init(|| {
        let mb = std::env::var("VICTORY_GPU_ARENA_STRIDE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(1792);
        stride_of(mb)
    })
}

/// The stride in bytes for a setting in MiB.
fn stride_of(mb: u64) -> u64 {
    (mb.clamp(256, 1792) / 256 * 256) * MIB
}

/// The most bytes all imports may cover together (`VICTORY_GPU_ARENA_IMPORT_MB`,
/// 8192): each is pinned whole.
fn import_most() -> u64 {
    static MOST: OnceLock<u64> = OnceLock::new();
    *MOST.get_or_init(|| std::env::var("VICTORY_GPU_ARENA_IMPORT_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(8192) * MIB)
}

/// The window that holds arena offsets `[off, off + len)`, and the offset
/// of `off` in it; `None` if no window holds it all (longer than a stride,
/// or past the arena's end). Window `k` begins at `k × stride` and is two
/// strides long, cut at the arena's end (`arena` bytes).
pub(crate) fn window_of(off: u64, len: u64, stride: u64, arena: u64) -> Option<(u64, u64)> {
    let k = off / stride;
    let from = k * stride;
    let end = off.checked_add(len.max(1))?;
    (end <= from + window_len(k, stride, arena)).then_some((k, off - from))
}

/// The bytes of window `k`.
fn window_len(k: u64, stride: u64, arena: u64) -> u64 {
    (2 * stride).min(arena.saturating_sub(k * stride))
}

/// The part of a window to import so that `[a, b)` (offsets in the window)
/// is in it: what is imported now (`now`, if anything), widened to the
/// `step` below `a` and the `step` above `b`, cut at the window's `len`.
pub(crate) fn grown(now: Option<(u64, u64)>, a: u64, b: u64, step: u64, len: u64) -> (u64, u64) {
    let lo = a / step * step;
    let hi = b.next_multiple_of(step).min(len);
    match now {
        Some((l, h)) => (l.min(lo), h.max(hi)),
        None => (lo, hi),
    }
}

/// Where arena offsets `[off, off + len)` are in place now: the window that
/// holds them ([`window_of`]) and the bytes from its import's first byte to
/// `off`, if `now(k)` (window `k`'s import, `[lo, hi)` in it) covers them
/// whole. Nothing is imported here; [`place`] and [`lookup`] both answer by it.
pub(crate) fn found(off: u64, len: u64, stride: u64, arena: u64, now: impl FnOnce(u64) -> Option<(u64, u64)>) -> Option<(u64, u64)> {
    let (k, rel) = window_of(off, len, stride, arena)?;
    let (lo, hi) = now(k)?;
    let end = rel + len.max(1);
    (lo <= rel && end <= hi).then_some((k, rel - lo))
}

/// An import: a part `[lo, hi)` of a window (offsets in it), a view of
/// ours, the heap opened on it and one buffer over all of it.
struct Import {
    lo: u64,
    hi: u64,
    heap: ID3D12Heap,
    buffer: ID3D12Resource,
    gpu: u64,
}

#[derive(Default)]
struct Window {
    now: Option<Import>,
    /// An import of it was refused: it does not grow any more.
    stuck: bool,
}

// D3D12 objects are free-threaded; the views are ours alone.
unsafe impl Send for Window {}

static WINDOWS: Mutex<BTreeMap<u64, Window>> = Mutex::new(BTreeMap::new());

/// Imports made, their bytes, refused, and the milliseconds making took.
static IMPORTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// What the card side turned down since the start (asks, bytes): longer
/// than a window, a window that does not grow any more, over the most
/// imported, the card does not see a view of ours. And placed: title
/// buffers and windows (asks, bytes).
static TURNED: [[AtomicU64; 2]; 6] = [const { [const { AtomicU64::new(0) }; 2] }; 6];

fn turned(i: usize, len: u64) {
    TURNED[i][0].fetch_add(1, Ordering::Relaxed);
    TURNED[i][1].fetch_add(len, Ordering::Relaxed);
}

/// Title memory `[start, start + len)`, which lies in the arena ([`holds`]),
/// placed in the window that holds it, imported (or grown) first if need be.
/// `None`: the caller makes a copy, as before.
pub(crate) fn place(start: u64, len: u64, window: bool) -> Option<Placed> {
    let a = ARENA.get()?;
    if !super::uma::coherent() {
        turned(3, len);
        return None;
    }
    let stride = stride();
    let off = start - a.base;
    let Some((k, rel)) = window_of(off, len, stride, a.len) else {
        turned(0, len);
        return None;
    };
    let end = rel + len.max(1);
    let mut g = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(placed) = placed_in(&g, off, len, stride, a.len) {
        turned(if window { 5 } else { 4 }, len);
        return Some(placed);
    }
    if g.get(&k).is_some_and(|w| w.stuck) {
        turned(1, len);
        return None;
    }
    let now = g.get(&k).and_then(|w| w.now.as_ref()).map(|i| (i.lo, i.hi));
    let (lo, hi) = grown(now, rel, end, STEP, window_len(k, stride, a.len));
    let mut spans: Vec<(u64, u64)> = g
        .iter()
        .filter(|(n, _)| **n != k)
        .filter_map(|(n, w)| w.now.as_ref().map(|i| (n * stride + i.lo, i.hi - i.lo)))
        .collect();
    spans.push((k * stride + lo, hi - lo));
    if super::union_bytes(spans) > import_most() {
        turned(2, len);
        return None;
    }
    match import(a, k * stride + lo, hi - lo) {
        Ok((heap, buffer, gpu)) => {
            g.entry(k).or_default().now = Some(Import { lo, hi, heap, buffer, gpu });
        }
        Err(why) => {
            IMPORTS[2].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                window = k,
                from_mb = (k * stride + lo) >> 20,
                mb = (hi - lo) >> 20,
                "GPU arena: an import was refused ({why}); the window grows no more and what it does not hold is copied"
            );
            // The import it had (if any) stays, but did not hold this range.
            g.entry(k).or_default().stuck = true;
            turned(1, len);
            return None;
        }
    }
    let placed = placed_in(&g, off, len, stride, a.len)?;
    turned(if window { 5 } else { 4 }, len);
    Some(placed)
}

/// Arena offsets `[off, off + len)` in an import of `windows` ([`found`]).
fn placed_in(windows: &BTreeMap<u64, Window>, off: u64, len: u64, stride: u64, arena: u64) -> Option<Placed> {
    let mut import = None;
    let (_, bias) = found(off, len, stride, arena, |k| {
        import = windows.get(&k)?.now.as_ref();
        import.map(|i| (i.lo, i.hi))
    })?;
    let i = import?;
    Some(Placed { buffer: i.buffer.clone(), heap: i.heap.clone(), gpu: i.gpu + bias, bias })
}

/// Title memory `[start, start + len)` in place now, if it lies whole in
/// the arena and in what a window has imported already: nothing is imported
/// or counted (for readers that ask per use: `super::reach::card_range`,
/// `crate::host::diet::in_place_at`). An import is kept only when the shim
/// made it a clean dma-buf ([`import`]), so whatever this finds is one.
/// While [`place`] makes an import (milliseconds) the answer is `None`
/// rather than a wait: the reader goes the old way that once.
pub(crate) fn lookup(start: u64, len: u64) -> Option<Placed> {
    let a = ARENA.get()?;
    if !holds(start, len) {
        return None;
    }
    let g = match WINDOWS.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    if g.is_empty() {
        return None;
    }
    placed_in(&g, start - a.base, len, stride(), a.len)
}

/// Opens arena offsets `[from, from + len)` on the card through a view of
/// ours, and checks with the shim that it became a dma-buf.
fn import(a: &Reserved, from: u64, len: u64) -> Result<(ID3D12Heap, ID3D12Resource, u64), String> {
    let host = crate::host::host().ok_or("no device yet")?;
    let started = std::time::Instant::now();
    let before = shim::counts();
    // SAFETY: the runtime's own section (`xmem` keeps its handle for the
    // process's life); the view stays mapped for as long as the process,
    // since heaps opened on it may live in lists and slots.
    let view = unsafe { mem::MapViewOfFile(a.section as _, mem::FILE_MAP_WRITE, (from >> 32) as u32, from as u32, len as usize) };
    if view.Value.is_null() {
        return Err(format!("no view of the section: {}", std::io::Error::last_os_error()));
    }
    let made = super::open(&host.device, From::Region(view.Value as usize)).and_then(|heap| {
        let buffer = super::place(&host.device, &heap, 0, len)?;
        Ok((heap, buffer))
    });
    let after = shim::counts();
    IMPORTS[3].fetch_add(started.elapsed().as_millis() as u64, Ordering::Relaxed);
    let refuse = |why: String| {
        // SAFETY: our own view; what was placed in it is dropped already.
        unsafe { mem::UnmapViewOfFile(view) };
        Err(why)
    };
    let (heap, buffer) = match made {
        Ok(made) => made,
        Err(e) => return refuse(format!("the host refused: {e}")),
    };
    // Others may open heaps meanwhile: only a clean answer is taken (a
    // dma-buf made, and no refusal nor userptr fallback among them).
    match (before, after) {
        (Some(b), Some(n)) => {
            let d = b.since(&n);
            if d.udmabuf[0] == 0 || d.refused > 0 || d.userptr[0] > 0 {
                drop((heap, buffer));
                return refuse(format!(
                    "the shim did not make it a dma-buf: {} (udmabuf's size_limit_mb under {} MB? a smaller VICTORY_GPU_ARENA_STRIDE_MB?)",
                    shim::way(&d),
                    len >> 20
                ));
            }
        }
        _ => {
            drop((heap, buffer));
            return refuse("the shim's counters are gone".to_owned());
        }
    }
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    crate::host::name(&buffer, || format!("GPU arena +{from:#x}+{len:#x} in place"));
    let n = IMPORTS[0].fetch_add(1, Ordering::Relaxed) + 1;
    IMPORTS[1].fetch_add(len, Ordering::Relaxed);
    tracing::info!(
        import = n,
        from_mb = from >> 20,
        mb = len >> 20,
        ms = started.elapsed().as_millis() as u64,
        "GPU arena: a window opened on the card (udmabuf)"
    );
    Ok((heap, buffer, gpu))
}

/// The arena's line, every 30 seconds once the arena is reserved (from
/// [`super::tick`]).
pub(crate) fn tick() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    static STARTED: OnceLock<u64> = OnceLock::new();
    let Some(a) = ARENA.get() else { return };
    let now = crate::host::now_ms();
    let started = *STARTED.get_or_init(|| now);
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 30_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    // Off the frame's thread: the copies' tables are walked.
    let seconds = (now - started) / 1000;
    let len = a.len;
    std::thread::Builder::new().name("GPU arena line".into()).spawn(move || say(seconds, len)).ok();
}

/// The line itself ([`tick`]): at `seconds`, of an arena of `len` bytes.
fn say(seconds: u64, arena: u64) {
    let (imported, windows) = {
        let stride = stride();
        let g = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
        let spans: Vec<(u64, u64)> = g.iter().filter_map(|(n, w)| w.now.as_ref().map(|i| (n * stride + i.lo, i.hi - i.lo))).collect();
        (super::union_bytes(spans.clone()), spans.len())
    };
    // Host copies by what their memory is: the arena (not placed), the page
    // pool's views, private memory (the copies this stage is to end).
    let mut by: [Vec<(u64, u64)>; 3] = Default::default();
    for (start, len) in crate::shadow::copies() {
        let class = if holds(start, len) {
            0
        } else if super::cover(start as usize, len as usize) != Cover::None {
            1
        } else {
            2
        };
        by[class].push((start, len));
    }
    let counts = [by[0].len(), by[1].len(), by[2].len()];
    let [arena_copies, pool_copies, private_copies] = by.map(super::union_bytes);
    let c = |w: ArenaCount| counted(w);
    let mb = |b: u64| b >> 20;
    let served = c(ArenaCount::Served);
    let released = c(ArenaCount::Released);
    let committed = c(ArenaCount::Committed).1.saturating_sub(c(ArenaCount::Uncommitted).1);
    let t = |i: usize| (TURNED[i][0].load(Ordering::Relaxed), mb(TURNED[i][1].load(Ordering::Relaxed)));
    let f = |w: ArenaCount| (c(w).0, mb(c(w).1));
    tracing::info!(
        "GPU arena at {} s: reserved {} MB, {} allocations live ({} MB), committed {} MB; imported {} MB in {} windows ({} imports made, {} refused, {} ms); \
         served {} allocations ({} MB) since the start, released {}; left private (allocations, MB): full {:?}, address {:?}, kind {:?}, host refused {:?}; \
         CPU-only kept private {:?}; decommits that kept their memory {:?} (R2), zeroed again {} MB, placeholders that would not join {}, calls refused {}; \
         placed buffers {:?}, windows {:?}; not placed (asks, MB): too long {:?}, window full {:?}, over the import most {:?}, card blind {:?}; \
         host copies of arena memory {} ({} MB), of the page pool {} ({} MB), copied private bytes {} copies ({} MB, should be near 0)",
        seconds,
        mb(arena),
        served.0.saturating_sub(released.0),
        mb(served.1.saturating_sub(released.1)),
        mb(committed),
        mb(imported),
        windows,
        IMPORTS[0].load(Ordering::Relaxed),
        IMPORTS[2].load(Ordering::Relaxed),
        IMPORTS[3].load(Ordering::Relaxed),
        served.0,
        mb(served.1),
        released.0,
        f(ArenaCount::Full),
        f(ArenaCount::Address),
        f(ArenaCount::Kind),
        f(ArenaCount::Map),
        f(ArenaCount::CpuOnly),
        f(ArenaCount::Decommitted),
        mb(c(ArenaCount::Zeroed).1),
        c(ArenaCount::Unjoined).0,
        c(ArenaCount::Refused).0,
        t(4),
        t(5),
        t(0),
        t(1),
        t(2),
        t(3),
        counts[0],
        mb(arena_copies),
        counts[1],
        mb(pool_copies),
        counts[2],
        mb(private_copies),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn stride_is_cut_on_steps_and_keeps_a_window_under_4_gib() {
        assert_eq!(stride_of(1792), 1792 * MIB);
        assert_eq!(stride_of(2048), 1792 * MIB);
        assert_eq!(stride_of(1000), 768 * MIB);
        assert_eq!(stride_of(0), 256 * MIB);
        assert!(2 * stride_of(u64::MAX) < 4 * GIB);
    }

    /// Any range up to a stride lies whole in the window that begins at or
    /// below it; longer ones only if they end in it.
    #[test]
    fn a_range_up_to_a_stride_fits_the_window_below_it() {
        let s = GIB;
        let arena = 8 * GIB;
        assert_eq!(window_of(0, 1, s, arena), Some((0, 0)));
        assert_eq!(window_of(s - 1, s, s, arena), Some((0, s - 1)));
        assert_eq!(window_of(s, s, s, arena), Some((1, 0)));
        assert_eq!(window_of(3 * s + 5, 100, s, arena), Some((3, 5)));
        // Up to two strides from the window's start.
        assert_eq!(window_of(s / 2, s + s / 2, s, arena), Some((0, s / 2)));
        assert_eq!(window_of(s / 2, s + s / 2 + 1, s, arena), None);
        // A length of 0 is a byte.
        assert_eq!(window_of(5, 0, s, arena), Some((0, 5)));
        // The last window is cut at the arena's end.
        assert_eq!(window_len(7, s, arena), s);
        assert_eq!(window_of(7 * s, s, s, arena), Some((7, 0)));
        assert_eq!(window_of(7 * s + 1, s, s, arena), None);
        assert_eq!(window_of(u64::MAX - 1, 4, s, arena), None);
    }

    /// A range is in place only inside its own window's import.
    #[test]
    fn a_range_is_found_only_inside_its_window_import() {
        let s = GIB;
        let arena = 8 * GIB;
        let none = |_| None;
        assert_eq!(found(5, 10, s, arena, none), None);
        // Window 2 imported at [STEP, 3 × STEP) of it.
        let two = |k| (k == 2).then_some((STEP, 3 * STEP));
        assert_eq!(found(2 * s + STEP, 100, s, arena, two), Some((2, 0)));
        assert_eq!(found(2 * s + STEP + 4096, 4096, s, arena, two), Some((2, 4096)));
        // Up to the import's last byte, not past it.
        assert_eq!(found(2 * s + 3 * STEP - 10, 10, s, arena, two), Some((2, 2 * STEP - 10)));
        assert_eq!(found(2 * s + 3 * STEP - 10, 11, s, arena, two), None);
        // Below the import.
        assert_eq!(found(2 * s + STEP - 1, 2, s, arena, two), None);
        // Other windows are not imported.
        assert_eq!(found(3 * s + STEP, 100, s, arena, two), None);
        // A length of 0 is a byte.
        assert_eq!(found(2 * s + STEP, 0, s, arena, two), Some((2, 0)));
        // No window holds it at all.
        assert_eq!(found(2 * s + STEP, 3 * s, s, arena, |_| Some((0, 2 * s))), None);
    }

    /// Imports grow in steps around what is asked, and never shrink.
    #[test]
    fn imports_grow_in_steps_around_the_asks() {
        let w = 2 * 1792 * MIB;
        assert_eq!(grown(None, 0, 1, STEP, w), (0, STEP));
        assert_eq!(grown(None, STEP + 5, STEP + 6, STEP, w), (STEP, 2 * STEP));
        assert_eq!(grown(None, STEP - 1, STEP + 1, STEP, w), (0, 2 * STEP));
        assert_eq!(grown(Some((STEP, 2 * STEP)), 3 * STEP, 3 * STEP + 1, STEP, w), (STEP, 4 * STEP));
        assert_eq!(grown(Some((STEP, 2 * STEP)), 0, 10, STEP, w), (0, 2 * STEP));
        // Never past the window.
        assert_eq!(grown(None, w - 10, w, STEP, w), (w - STEP, w));
        assert_eq!(grown(None, 0, 100, STEP, 64 * MIB), (0, 64 * MIB));
    }
}
