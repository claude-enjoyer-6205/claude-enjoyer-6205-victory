//! Title views kept in our books alone (`VICTORY_SOFT_VIEWS`; off unless
//! asked for), from readmet3xt-lab/foxhound (`fb838e8`, on top of its lazy
//! views `f12996ca`).
//!
//! A view noted here is in [`super::Physical::views`] and told to the GPU
//! side as mapped (`title_memory_remapped`, `title_memory_view`), but the
//! host has a placeholder of its own at its addresses and no view: no
//! `MapViewOfFile3`, and later no `UnmapViewOfFile2`. Under Wine each of
//! those is a wineserver request; a view noted here is one split of a
//! placeholder the first time its addresses are used and no call after.
//!
//! Who needs the bytes at such a view, and how they get them:
//! - DirectStorage writes the pages by number through the section's own
//!   view ([`super::Section::window`]): as before.
//! - The page-mapping copies take what the pool shows from the books
//!   ([`super::Physical::slice_at`]): as before.
//! - The card in place (`VICTORY_UMA`, the page list): its imports are the
//!   sections' pages through views of ours, found from `title_memory_view`;
//!   a soft view is told of the same way, so they read it as before. An
//!   import opened at the title's own addresses (`VICTORY_UMA=2`'s ranges,
//!   renderer port 1) would find a placeholder there: the GPU side turns
//!   such a range down while soft views lie in it (it is copied), and port
//!   1's 32-bit heaps are never soft ([`super::in_low`]).
//! - The GPU side's reads of title memory take a soft view's bytes from its
//!   pages ([`read`]), ask where soft views are ([`runs`]) to take them for
//!   committed and to read a texture there through a copy, and guard them in
//!   their books, with no protection change (`victory_gpu::SoftViews`).
//! - The title's CPU, and whatever of ours touches the memory itself: the
//!   access faults, the GPU side's handler (first in the process) makes the
//!   view real ([`materialize_for`]) and the access is made again. What the
//!   handler does not see asks first: our writes through the kernel, kernel
//!   writes the runtime announces, the title's `XMemVirtualQuery`,
//!   `XMemVirtualAlloc`, `VirtualAlloc`, `VirtualFree`, and with the switch
//!   its `VirtualQuery` and `VirtualProtect`.
//!
//! Never soft: the GPU arena (refused before anything is mapped), renderer
//! port 1's 32-bit heaps (private memory or views opened at their address),
//! and a view whose section has no view of ours (`VICTORY_SECTION_WINDOW=0`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, RwLock};

use windows_sys::Win32::System::Memory::{MEM_RESERVE, MEMORY_BASIC_INFORMATION};

use super::{PAGE, Physical, Slice};

/// The title's own mapping calls (`XMemMapPhysicalPages`) keep their views
/// in the books alone.
const POOL: u8 = 1;
/// The GPU's page-mapping copies (`CopyPageMappingsBatchX`) do.
const COPIES: u8 = 2;

/// Which views are kept in the books alone (`VICTORY_SOFT_VIEWS`): `copies`
/// those of the page-mapping copies (into the title's tiled heap), `pool`
/// those of the title's own mapping calls, `1` both; anything else (`0`):
/// none. Unset: `copies` under Wine, none elsewhere ([`asked_for`]).
///
/// foxhound measured `copies` (cutscene median 66 to 39 ms, page-mapping
/// copies 35 s to 2 s in 140 s) and found `pool` no help (most of its views
/// made real again by the GPU side).
///
/// Under Wine on an APU with unified memory at level 2, `copies` is what
/// ends the stretch of 5 frames a second at the start of the world: 74 to
/// 84 s of it without, 10 to 32 s with (fourteen runs against six), and no
/// 5-second stretch over 100 ms a frame where there were 67 to 78 s of them
/// (`docs/performance.md`, rank 2). The page-mapping
/// copies map views of the title's tiled heap anew all the time while the
/// world streams in, and each time the ranges of such views opened in
/// place (`victory_gpu`'s `uma::range_for`) were let go and opened again:
/// 7,800 openings of 6.8 ms each, 53 s, and with some 245 of them open a
/// submission that does nothing took 1.3 ms to come back from the card (2
/// to 4 ms while streaming) against 0.16 ms without. With the views soft
/// those ranges are copied instead.
fn which() -> u8 {
    static ON: LazyLock<u8> = LazyLock::new(|| {
        let which = match asked_for().as_deref() {
            Some("1") => POOL | COPIES,
            Some("pool") => POOL,
            Some("copies") => COPIES,
            _ => 0,
        };
        if which != 0 {
            hooks();
            let said = std::thread::Builder::new().name("victory-soft-views".into()).spawn(|| {
                let mut before = ([0; FIELDS], [0; 2]);
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(10));
                    if let Some(line) = line(&mut before, 10) {
                        tracing::info!("{line}");
                    }
                }
            });
            tracing::info!(
                pool = which & POOL != 0,
                copies = which & COPIES != 0,
                line = said.is_ok(),
                "title views are kept in the books alone until the title's CPU touches them (VICTORY_SOFT_VIEWS)"
            );
        }
        which
    });
    *ON
}

/// The title's own mapping calls keep their views in the books alone.
pub(super) fn pool() -> bool {
    which() & POOL != 0
}

/// The page-mapping copies keep their views in the books alone.
pub(super) fn copies() -> bool {
    which() & COPIES != 0
}

/// Whether the switch asks for anything, from the environment alone (for
/// the module's exports, made before the log is open).
pub(super) fn asked() -> bool {
    asked_for().is_some_and(|v| matches!(v.as_str(), "1" | "pool" | "copies"))
}

/// What `VICTORY_SOFT_VIEWS` says, or unset what stands for it: `copies`
/// under Wine (measured there, see [`which`]), nothing elsewhere.
fn asked_for() -> Option<String> {
    match std::env::var("VICTORY_SOFT_VIEWS") {
        Ok(v) => Some(v.trim().to_owned()),
        Err(_) => super::on_wine().then(|| "copies".to_owned()),
    }
}

/// Tells the GPU side how soft views are read, asked about and made real.
fn hooks() {
    victory_gpu::use_soft_views(victory_gpu::SoftViews {
        materialize: |at, len| materialize_for(at, len, Touch::Asked),
        fault: |at, code| materialize_for(at, 1, Touch::Fault(code)),
        read,
        runs,
    });
}

/// The views in our books that are no host mapping: address, bytes and
/// what they show. Written with [`super::PHYSICAL`] held (after it); read
/// without it, so that the GPU side's many questions and reads cost no wait
/// behind a mapping call.
static LAZY: LazyLock<RwLock<BTreeMap<usize, (usize, Slice)>>> = LazyLock::new(Default::default);

/// How many views [`LAZY`] holds: none, and nothing is asked of it.
static LAZY_N: AtomicUsize = AtomicUsize::new(0);

/// How many views in [`LAZY`] touch each 256 MiB of the first 2^40 bytes:
/// a piece with none (the title's heaps, read far more often) is no
/// question to [`LAZY`].
static LAZY_AT: [AtomicU32; 1 << 12] = [const { AtomicU32::new(0) }; 1 << 12];

/// The pieces of [`LAZY_AT`], as a shift of the address.
const PIECE: u32 = 28;

fn lazy_at(base: usize, len: usize, there: bool) {
    for piece in base >> PIECE..=(base + len.max(1) - 1) >> PIECE {
        match LAZY_AT.get(piece) {
            Some(n) if there => n.fetch_add(1, Ordering::AcqRel),
            Some(n) => n.fetch_sub(1, Ordering::AcqRel),
            None => break,
        };
    }
}

/// Whether a view in [`LAZY`] may overlap `[at, at + len)`.
fn maybe(at: usize, len: usize) -> bool {
    if LAZY_N.load(Ordering::Acquire) == 0 {
        return false;
    }
    let (first, last) = (at >> PIECE, at.saturating_add(len.max(1) - 1) >> PIECE);
    last - first >= 16 || last >= LAZY_AT.len() || LAZY_AT[first..=last].iter().any(|n| n.load(Ordering::Acquire) != 0)
}

/// What is counted, since the start, in the order of the log's line.
#[derive(Clone, Copy)]
pub(super) enum Soft {
    /// Views noted with no view of the host's.
    Noted = 0,
    /// Let go before anything touched them: no map, no unmap.
    Gone = 1,
    /// Made views of the host's.
    Real = 2,
    /// Of the noted: by the title's own mapping calls.
    NotedPool = 3,
    /// By the GPU's page-mapping copies.
    NotedCopies = 4,
    /// Of those made real: by a fault of code in the title's main image.
    FaultTitle = 5,
    /// By a fault of other code (ours, a library's, the system's).
    FaultOther = 6,
    /// Asked for by the GPU side ahead of a touch through the kernel.
    Asked = 7,
    /// By a call of the title's about the memory.
    TitleCall = 8,
    /// Reads of the GPU side served from the pages.
    Reads = 9,
    /// Their bytes.
    ReadBytes = 10,
    /// Noted views that could not be (no section view, no one placeholder):
    /// mapped as before.
    Refused = 11,
}

const FIELDS: usize = 12;

static N: [AtomicU64; FIELDS] = [const { AtomicU64::new(0) }; FIELDS];

fn count(what: Soft, n: u64) {
    N[what as usize].fetch_add(n, Ordering::Relaxed);
}

fn since(before: &mut [u64; FIELDS]) -> [u64; FIELDS] {
    let now: [u64; FIELDS] = std::array::from_fn(|i| N[i].load(Ordering::Relaxed));
    let since = std::array::from_fn(|i| now[i].wrapping_sub(before[i]));
    *before = now;
    since
}

/// The last access that made a view real by a fault: its address and the
/// code's, for the title's main image and for other code (0: none yet).
static LAST_FAULT: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

/// The log's line over the last `seconds`, or `None` with nothing to say.
fn line(before: &mut ([u64; FIELDS], [u64; 2]), seconds: u64) -> Option<String> {
    let n = since(&mut before.0);
    let guards = victory_gpu::soft_view_guards();
    let guarded = [guards[0].wrapping_sub(before.1[0]), guards[1].wrapping_sub(before.1[1])];
    before.1 = guards;
    let now = LAZY_N.load(Ordering::Relaxed);
    if n.iter().all(|&n| n == 0) && now == 0 {
        return None;
    }
    let of = |what: Soft| n[what as usize];
    let image = crate::runtime::main_image().unwrap_or(0);
    let last = |i: usize| {
        let (at, code) = (LAST_FAULT[i].load(Ordering::Relaxed), LAST_FAULT[i + 1].load(Ordering::Relaxed));
        match (at, i) {
            (0, _) => String::new(),
            (_, 0) => format!(" (the last at {at:#x}, code title+{:#x})", code.wrapping_sub(image)),
            _ => format!(" (the last at {at:#x}, code {code:#x})"),
        }
    };
    Some(format!(
        "title views kept in the books alone (VICTORY_SOFT_VIEWS), last {seconds} s: {} noted with no view of the host's ({} by the title's mapping calls, {} by page-mapping copies; {} could not be, mapped), \
         {} let go untouched (no map, no unmap); {} made views of the host's: {} by a fault of the title's code{}, {} by a fault of other code{}, \
         {} asked for by the GPU side, {} by a call of the title's; {} reads of the GPU side served from the pages ({} MB); \
         guarded in the books: {} blocks, {} more as other views of guarded pages; {now} such views now",
        of(Soft::Noted),
        of(Soft::NotedPool),
        of(Soft::NotedCopies),
        of(Soft::Refused),
        of(Soft::Gone),
        of(Soft::Real),
        of(Soft::FaultTitle),
        last(0),
        of(Soft::FaultOther),
        last(2),
        of(Soft::Asked),
        of(Soft::TitleCall),
        of(Soft::Reads),
        of(Soft::ReadBytes) >> 20,
        guarded[0],
        guarded[1],
    ))
}

/// Takes the view at `at` out of [`LAZY`]; whether it was soft (then its
/// own placeholder is there and no view of the host's). Counted as let go.
pub(super) fn gone(at: usize) -> bool {
    let was = unlazy(at);
    if was {
        count(Soft::Gone, 1);
    }
    was
}

fn unlazy(at: usize) -> bool {
    if LAZY_N.load(Ordering::Acquire) == 0 {
        return false;
    }
    let gone = LAZY.write().unwrap_or_else(|e| e.into_inner()).remove(&at);
    if let Some((size, _)) = &gone {
        lazy_at(at, *size, false);
        LAZY_N.fetch_sub(1, Ordering::AcqRel);
    }
    gone.is_some()
}

/// Notes `slice` and the slices after it at `[base, base + len)`, where
/// nothing is mapped, in the books alone: the addresses become one
/// placeholder of their own (as the view would leave them), the view is
/// noted and told of as [`super::map`] does, and the host maps nothing.
/// False where that cannot be (the section has no view of ours, or the
/// addresses are not one placeholder after a split): nothing is noted, and
/// the caller maps as before. `who`: whose view, for the counts (`None`:
/// what stays of a soft view that was cut).
pub(super) fn note(physical: &mut Physical, base: usize, len: usize, slice: &Slice, who: Option<Soft>) -> bool {
    // Driver memory (`victory_gpu::um`) must be shown where the title
    // sees it for the card to read it there: mapped, not kept in the books.
    if slice.section.um.is_some() {
        return false;
    }
    // The pages are committed now, as mapping a view commits them: the GPU
    // side reads them through our view of the section ([`read`]), and a
    // page nothing wrote yet must read as zeros there, not fault.
    if slice.section.window(slice.index, len / PAGE).is_none() {
        count(Soft::Refused, 1);
        return false;
    }
    let own = physical.holes.get(&base) == Some(&len);
    if !own {
        super::split(base, len);
        if !one_placeholder_there(base, len) {
            count(Soft::Refused, 1);
            return false;
        }
    }
    physical.holes.remove(&base);
    // Known as soft before the GPU side is told of the view: a refresh that
    // guards it in between would find a placeholder, take the block for not
    // there, and leave it out of its copies until the next mapping there.
    lazy_at(base, len, true);
    match LAZY.write().unwrap_or_else(|e| e.into_inner()).insert(base, (len, slice.clone())) {
        Some((before, _)) => lazy_at(base, before, false),
        None => {
            LAZY_N.fetch_add(1, Ordering::AcqRel);
        }
    }
    super::shown_mut().note(base, len, slice);
    victory_gpu::title_memory_remapped(base, len);
    victory_gpu::title_memory_view(base, len, slice.section.handle as usize, (slice.index * PAGE) as u64);
    physical.views.insert(base, (len, slice.clone()));
    if let Some(who) = who {
        count(Soft::Noted, 1);
        count(who, 1);
    }
    true
}

/// For the GPU side (`victory_gpu::SoftViews::read`): if a soft view holds
/// `at`, its bytes from there on, to its end or `len` at most, are copied
/// from the pages to `to`: `(true, bytes copied)`. Else `(false, n)`: the
/// next `n` bytes, `len` at most, are in no soft view.
fn read(at: usize, to: *mut u8, len: usize) -> (bool, usize) {
    if len == 0 || !maybe(at, len) {
        return (false, len);
    }
    let found = {
        let lazy = LAZY.read().unwrap_or_else(|e| e.into_inner());
        match lazy.range(..=at).next_back().filter(|(base, view)| at < **base + view.0) {
            Some((&base, (size, slice))) => Ok((base, *size, slice.clone())),
            None => Err(lazy.range(at..).next().map_or(len, |(&next, _)| (next - at).min(len))),
        }
    };
    let (base, size, slice) = match found {
        Ok(view) => view,
        Err(n) => return (false, n),
    };
    let n = (base + size - at).min(len);
    let (first, within) = ((at - base) / PAGE, (at - base) % PAGE);
    // (The section is held: its view stands while the bytes are copied,
    // whatever the title unmaps meanwhile.)
    let Some(window) = slice.section.window(slice.index + first, (within + n).div_ceil(PAGE)) else {
        materialize_for(at, n, Touch::Asked);
        return (false, n);
    };
    // SAFETY: `n` committed bytes of the section's view; the caller's `to`
    // holds as many. The title's writes to the pages race as on the console.
    unsafe { std::ptr::copy_nonoverlapping((window + within) as *const u8, to, n) };
    count(Soft::Reads, 1);
    count(Soft::ReadBytes, n as u64);
    (true, n)
}

/// For the GPU side (`victory_gpu::SoftViews::runs`): the parts of
/// `[at, at + len)` that soft views show, in order, those that touch as one.
fn runs(at: usize, len: usize) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    if len == 0 || !maybe(at, len) {
        return runs;
    }
    let end = at.saturating_add(len);
    let lazy = LAZY.read().unwrap_or_else(|e| e.into_inner());
    let first = lazy.range(..=at).next_back().filter(|(base, view)| **base + view.0 > at).map(|(&base, view)| (base, view.0));
    let rest = lazy.range(at.saturating_add(1)..end.max(at.saturating_add(1))).map(|(&base, view)| (base, view.0));
    for (base, size) in first.into_iter().chain(rest) {
        let (from, to) = (base.max(at), (base + size).min(end));
        match runs.last_mut() {
            Some((start, bytes)) if *start + *bytes == from => *bytes += to - from,
            _ => runs.push((from, to - from)),
        }
    }
    runs
}

/// What made a soft view a view of the host's.
#[derive(Clone, Copy)]
pub(super) enum Touch {
    /// An access that faulted, of the code at this address.
    Fault(usize),
    /// The GPU side, ahead of a touch through the kernel.
    Asked,
    /// A call of the title's about the memory.
    TitleCall,
}

/// Whether `code` lies in the title's main image.
fn title_code(code: usize) -> bool {
    static SIZE: AtomicUsize = AtomicUsize::new(0);
    let Some(base) = crate::runtime::main_image() else {
        return false;
    };
    let mut size = SIZE.load(Ordering::Relaxed);
    if size == 0 {
        // SAFETY: a mapped image: its headers are there (the DOS header's
        // offset of the PE header, and that header's size of the image).
        size = unsafe {
            let pe = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
            ((pe + 0x50) as *const u32).read_unaligned() as usize
        };
        SIZE.store(size, Ordering::Relaxed);
    }
    (base..base + size).contains(&code)
}

/// Whether `[base, base + len)` is one placeholder, exactly (Windows asked).
fn one_placeholder_there(base: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::VirtualQuery;
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(base as *const std::ffi::c_void, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == MEM_RESERVE
        && info.AllocationBase as usize == base
        && info.BaseAddress as usize == base
        && info.RegionSize == len
}

/// Makes the soft views that overlap `[at, at + len)` views of the host's;
/// whether there were any and all could be made (then an access that
/// faulted there is made again). Not on a thread that holds the views (one
/// of our mapping calls touching title memory): then nothing is done.
pub(super) fn materialize_for(at: usize, len: usize, touch: Touch) -> bool {
    if !maybe(at, len.max(1)) {
        return false;
    }
    let end = at.saturating_add(len.max(1));
    let overlapping = |lazy: &BTreeMap<usize, (usize, Slice)>| -> Vec<usize> {
        lazy.range(..end).rev().take_while(|&(&base, view)| base + view.0 > at).map(|(&base, _)| base).collect()
    };
    if overlapping(&LAZY.read().unwrap_or_else(|e| e.into_inner())).is_empty() {
        return false;
    }
    if super::HOLDING.get() {
        return false;
    }
    let physical = super::physical();
    let bases = overlapping(&LAZY.read().unwrap_or_else(|e| e.into_inner()));
    let mut all = !bases.is_empty();
    for base in bases {
        let Some((size, slice)) = physical.views.get(&base).cloned() else {
            unlazy(base);
            all = false;
            continue;
        };
        // Its own placeholder is there ([`note`]).
        let made = super::show(base, size, &slice, true);
        unlazy(base);
        if !made {
            all = false;
            continue;
        }
        // Read-write, and there: the title writes through it from now on
        // with no fault. What the GPU side guarded of it in its books, and
        // the other views of its pages with it, counts as written.
        victory_gpu::title_memory_made_real(base, size);
        count(Soft::Real, 1);
        match touch {
            Touch::Fault(code) => {
                let title = title_code(code);
                count(if title { Soft::FaultTitle } else { Soft::FaultOther }, 1);
                let last = if title { 0 } else { 2 };
                LAST_FAULT[last].store(at, Ordering::Relaxed);
                LAST_FAULT[last + 1].store(code, Ordering::Relaxed);
            }
            Touch::Asked => count(Soft::Asked, 1),
            Touch::TitleCall => count(Soft::TitleCall, 1),
        }
    }
    drop(physical);
    all
}

/// The title's own `VirtualQuery`, with the switch: a soft view at the
/// address is a view to the title, not the placeholder the host has.
pub(super) extern "system" fn title_virtual_query(
    address: *const std::ffi::c_void,
    out: *mut MEMORY_BASIC_INFORMATION,
    size: usize,
) -> usize {
    use windows_sys::Win32::System::Memory::VirtualQuery;
    materialize_for(address as usize, 1, Touch::TitleCall);
    // SAFETY: the title's own arguments.
    unsafe { VirtualQuery(address, out, size) }
}

/// The title's own `VirtualProtect`, as [`title_virtual_query`].
pub(super) extern "system" fn title_virtual_protect(
    address: *const std::ffi::c_void,
    size: usize,
    protect: u32,
    old: *mut u32,
) -> windows_sys::core::BOOL {
    use windows_sys::Win32::System::Memory::VirtualProtect;
    materialize_for(address as usize, size, Touch::TitleCall);
    // SAFETY: the title's own arguments.
    unsafe { VirtualProtect(address, size, protect, old) }
}

/// For tests: the hooks, whatever the switch says, and whether `at` is soft.
#[cfg(test)]
pub(super) fn for_tests() {
    hooks();
}

#[cfg(test)]
pub(super) fn is_soft(at: usize) -> bool {
    LAZY.read().unwrap().contains_key(&at)
}

#[cfg(test)]
pub(super) fn test_read(at: usize, to: *mut u8, len: usize) -> (bool, usize) {
    read(at, to, len)
}

#[cfg(test)]
pub(super) fn test_runs(at: usize, len: usize) -> Vec<(usize, usize)> {
    runs(at, len)
}
