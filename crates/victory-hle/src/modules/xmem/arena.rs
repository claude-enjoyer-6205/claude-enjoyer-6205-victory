//! The GPU arena (`VICTORY_GPU_ARENA=1`, stage 2 of `docs/in-place-plan.md`):
//! the title's GPU memory as views of one section, so that the card opens
//! it in a few large pieces (`victory_gpu`'s `inplace/arena.rs`) instead of
//! copying it.
//!
//! - **What goes in.** `XMemVirtualAlloc` with an address of our choosing,
//!   GPU access bits in its protection (`VICTORY_GPU_ARENA_ALL=1`: any), no
//!   32-bit address and no 64 KiB-page placeholder ([`wanted`]). CPU-only
//!   memory stays private and write-watched; renderer port 1's 32-bit heap
//!   keeps its own path.
//! - **The arena.** One `SEC_COMMIT` section (under Wine a sparse memfd,
//!   free until touched) of `VICTORY_GPU_ARENA_GB` (32; halved until the
//!   host gives the room), reserved once as one placeholder between 4 GiB
//!   and 2^40 on 2 MiB. An allocation is a view at the offset that matches
//!   its address (split out of a free placeholder, `MapViewOfFile3` with
//!   `MEM_REPLACE_PLACEHOLDER`), lowest room first ([`Space`]), on 64 KiB
//!   (2 MiB for 2 MiB pages).
//! - **Commit.** The section is committed whole: a reservation's pages are
//!   readable at once (nothing legitimate reads them before committing).
//!   What is committed is kept ([`Ranges`]), and so is what was ever
//!   committed: bytes committed again (room used again after a release,
//!   recommits after a decommit) are zeroed first, as fresh pages are.
//! - **Decommit** cannot give memory back through Win32: the bytes are only
//!   no longer committed, and counted (plan R2).
//! - **Release** of a whole allocation unmaps its view back to a
//!   placeholder, joined with free neighbours where the host lets it.
//! - **Protection.** `VirtualProtect` on a view works in Wine as in
//!   Windows; the card's imports are views of ours, which it does not touch.
//! - **Lost:** write watch (views have none); copies of arena memory that
//!   are still made use the guards, as the page pool's do.
//!
//! Any step that fails leaves that allocation to the private path, said
//! and counted; the title's other calls on arena memory (its `VirtualFree`,
//! `VirtualAlloc` commits, `XMemVirtualQuery`) are answered here.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

use victory_gpu::ArenaCount;
use windows_sys::Win32::Foundation::{ERROR_INVALID_ADDRESS, ERROR_INVALID_PARAMETER, INVALID_HANDLE_VALUE, SetLastError};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MEM_ADDRESS_REQUIREMENTS, MEM_COMMIT, MEM_EXTENDED_PARAMETER, MEM_PRESERVE_PLACEHOLDER,
    MEM_PRIVATE, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER,
    MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile3, MemExtendedParameterAddressRequirements,
    PAGE_NOACCESS, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, SEC_COMMIT, UnmapViewOfFile2, VirtualAlloc2, VirtualFree,
    VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::core::BOOL;

const K4: usize = 4 << 10;
const K64: usize = 64 << 10;
const MIB: usize = 1 << 20;
const GIB: usize = 1 << 30;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_COALESCE_PLACEHOLDERS: u32 = 1;
const MEM_TOP_DOWN: u32 = 0x10_0000;
const MEM_RESET: u32 = 0x8_0000;
const MEM_RESET_UNDO: u32 = 0x100_0000;

/// Why GPU memory was not carved from the arena, or that it is not GPU
/// memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Not {
    /// No GPU access bits: CPU-only memory, private as before.
    CpuOnly,
    /// Kind bits the arena does not take (write watch asked for, ...) or no
    /// bytes.
    Kind,
}

/// Whether an allocation of `size` bytes asked for with `kind` (the console
/// bits taken off) and `protect` (the console's, with its GPU bits) belongs
/// in the arena; `all`: whatever its protection.
pub(super) fn wanted(size: usize, kind: u32, protect: u32, all: bool) -> Result<(), Not> {
    if size == 0 || kind & !(MEM_RESERVE | MEM_COMMIT | MEM_TOP_DOWN) != 0 {
        return Err(Not::Kind);
    }
    // The console's GPU access bits lie above the host's protection, its
    // no-cache and write-combine bits (as the in-place census reads them).
    if !all && protect & !0x7ff == 0 {
        return Err(Not::CpuOnly);
    }
    Ok(())
}

/// Whether `[at, at + len)` lies in `[lowest, highest]`.
fn fits(at: usize, len: usize, lowest: usize, highest: usize) -> bool {
    at >= lowest && len > 0 && at.checked_add(len - 1).is_some_and(|last| last <= highest)
}

/// The arena's free room: stretches by offset, each exactly one host
/// placeholder (offset → bytes).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Space {
    free: BTreeMap<usize, usize>,
}

impl Space {
    fn new(len: usize) -> Space {
        Space { free: BTreeMap::from([(0, len)]) }
    }

    /// The lowest room for `len` bytes on a multiple of `align`: the free
    /// stretch, its bytes, and the offset.
    fn find(&self, len: usize, align: usize) -> Option<(usize, usize, usize)> {
        self.free.iter().find_map(|(&p, &n)| {
            let a = p.checked_next_multiple_of(align)?;
            (a.checked_add(len)? <= p + n).then_some((p, n, a))
        })
    }

    /// `[a, a + len)` is taken out of the free stretch at `p`; what is left
    /// on either side stays free, a stretch each.
    fn take(&mut self, p: usize, a: usize, len: usize) {
        let Some(n) = self.free.remove(&p) else { return };
        if a > p {
            self.free.insert(p, a - p);
        }
        if a + len < p + n {
            self.free.insert(a + len, p + n - a - len);
        }
    }

    /// `[a, a + len)` is free again, a stretch of its own.
    fn give(&mut self, a: usize, len: usize) {
        self.free.insert(a, len);
    }

    /// The free stretches that touch each other around the one at `a`: the
    /// first offset, the bytes, and how many.
    fn span(&self, a: usize) -> Option<(usize, usize, usize)> {
        let &n = self.free.get(&a)?;
        let (mut start, mut end, mut count) = (a, a + n, 1);
        while let Some((&p, &m)) = self.free.range(..start).next_back() {
            if p + m != start {
                break;
            }
            (start, count) = (p, count + 1);
        }
        while let Some(&m) = self.free.get(&end) {
            (end, count) = (end + m, count + 1);
        }
        Some((start, end - start, count))
    }

    /// The stretches in `[start, start + len)` are one now.
    fn join(&mut self, start: usize, len: usize) {
        let inside: Vec<usize> = self.free.range(start..start + len).map(|(&p, _)| p).collect();
        for p in inside {
            self.free.remove(&p);
        }
        self.free.insert(start, len);
    }
}

/// Byte ranges, kept apart and joined where they touch: start → end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Ranges(BTreeMap<usize, usize>);

impl Ranges {
    fn add(&mut self, mut a: usize, mut b: usize) {
        if a >= b {
            return;
        }
        let hit: Vec<(usize, usize)> = self.0.range(..=b).rev().take_while(|(_, e)| **e >= a).map(|(&s, &e)| (s, e)).collect();
        for (s, e) in hit {
            self.0.remove(&s);
            (a, b) = (a.min(s), b.max(e));
        }
        self.0.insert(a, b);
    }

    fn remove(&mut self, a: usize, b: usize) {
        if a >= b {
            return;
        }
        let hit: Vec<(usize, usize)> = self.0.range(..b).rev().take_while(|(_, e)| **e > a).map(|(&s, &e)| (s, e)).collect();
        for (s, e) in hit {
            self.0.remove(&s);
            if s < a {
                self.0.insert(s, a);
            }
            if e > b {
                self.0.insert(b, e);
            }
        }
    }

    /// What of `[a, b)` the ranges hold, in order.
    fn within(&self, a: usize, b: usize) -> Vec<(usize, usize)> {
        if a >= b {
            return Vec::new();
        }
        let mut out: Vec<(usize, usize)> =
            self.0.range(..b).rev().take_while(|(_, e)| **e > a).map(|(&s, &e)| (s.max(a), e.min(b))).collect();
        out.reverse();
        out
    }

    /// What of `[a, b)` the ranges do not hold, in order.
    fn outside(&self, a: usize, b: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut at = a;
        for (s, e) in self.within(a, b) {
            if s > at {
                out.push((at, s));
            }
            at = e;
        }
        if at < b {
            out.push((at, b));
        }
        out
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.0.iter().map(|(s, e)| e - s).sum()
    }
}

/// An allocation of the title's in the arena.
#[derive(Clone, Copy, Debug)]
struct Held {
    /// Bytes of its view (the size asked for, on 64 KiB).
    len: usize,
}

#[derive(Default)]
struct State {
    space: Space,
    /// By offset.
    held: BTreeMap<usize, Held>,
    /// Offsets committed now.
    committed: Ranges,
    /// Offsets ever committed: they may hold bytes the title wrote.
    dirty: Ranges,
}

impl State {
    /// The allocation holding offset `at`: its offset and itself.
    fn holder(&self, at: usize) -> Option<(usize, Held)> {
        self.held.range(..=at).next_back().filter(|(o, h)| at < *o + h.len).map(|(&o, &h)| (o, h))
    }

    /// Offsets `[a, b)` are committed: the pieces of them to zero first
    /// (written before and not committed now).
    fn commit(&mut self, a: usize, b: usize) -> Vec<(usize, usize)> {
        let zero: Vec<(usize, usize)> =
            self.committed.outside(a, b).into_iter().flat_map(|(s, e)| self.dirty.within(s, e)).collect();
        self.committed.add(a, b);
        self.dirty.add(a, b);
        zero
    }
}

struct Arena {
    base: usize,
    section: usize,
    state: Mutex<State>,
}

/// The arena's bounds, readable without making it or taking its lock.
static BOUNDS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// The arena, made at the first allocation that wants it, if
/// `victory_gpu::arena_wanted` and under Wine.
static ARENA: LazyLock<Option<Arena>> = LazyLock::new(make);

fn make() -> Option<Arena> {
    if !victory_gpu::arena_wanted() {
        return None;
    }
    if !super::on_wine() {
        tracing::warn!("GPU arena (VICTORY_GPU_ARENA=1) stays off: not under Wine");
        return None;
    }
    let gb = std::env::var("VICTORY_GPU_ARENA_GB").ok().and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(32).clamp(1, 512);
    let mut len = gb * GIB;
    while len >= GIB {
        // SAFETY: plain section creation; the handle is kept for the
        // process's life (the card's imports map views of it).
        let section = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE | SEC_COMMIT,
                (len as u64 >> 32) as u32,
                len as u32,
                std::ptr::null(),
            )
        };
        if section.is_null() {
            tracing::warn!(mb = len >> 20, error = %std::io::Error::last_os_error(), "GPU arena: no section of this size");
            len /= 2;
            continue;
        }
        let mut requirements = MEM_ADDRESS_REQUIREMENTS {
            LowestStartingAddress: (1usize << 32) as *mut c_void,
            HighestEndingAddress: ((1usize << 40) - 1) as *mut c_void,
            Alignment: 2 * MIB,
        };
        let mut parameter = MEM_EXTENDED_PARAMETER::default();
        parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
        parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
        // SAFETY: a placeholder of our own; the parameter points at
        // `requirements`, which outlives the call.
        let base = unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                len,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                &mut parameter,
                1,
            )
        } as usize;
        if base == 0 {
            tracing::warn!(mb = len >> 20, error = %std::io::Error::last_os_error(), "GPU arena: no room of this size below 2^40");
            // SAFETY: our own handle, nothing maps it.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(section) };
            len /= 2;
            continue;
        }
        BOUNDS[0].store(base, Ordering::Relaxed);
        BOUNDS[1].store(base + len, Ordering::Release);
        victory_gpu::arena_reserved(base, len, section as usize);
        return Some(Arena {
            base,
            section: section as usize,
            state: Mutex::new(State { space: Space::new(len), ..State::default() }),
        });
    }
    tracing::warn!("GPU arena: no section or room the host would give; GPU memory stays private");
    None
}

/// Whether `at` lies in the arena (made or not: nothing is made here).
pub(super) fn holds(at: usize) -> bool {
    let end = BOUNDS[1].load(Ordering::Acquire);
    end != 0 && at >= BOUNDS[0].load(Ordering::Relaxed) && at < end
}

/// Whether `[at, at + len)` touches the arena.
pub(super) fn touches(at: usize, len: usize) -> bool {
    let end = BOUNDS[1].load(Ordering::Acquire);
    end != 0 && overlaps(BOUNDS[0].load(Ordering::Relaxed), end, at, len)
}

/// Whether `[at, at + len)` (a length of 0 is a byte) meets `[base, end)`.
fn overlaps(base: usize, end: usize, at: usize, len: usize) -> bool {
    at < end && at.saturating_add(len.max(1)) > base
}

/// A call that would map physical pages at `[at, at + len)`, which touches
/// the arena ([`touches`]): refused (the arena's views are no placeholders
/// of the title's), counted, and said the first few times.
pub(super) fn refuse_map(call: &str, at: usize, len: usize) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    victory_gpu::arena_count(ArenaCount::Refused, len as u64);
    if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
        tracing::warn!(at = format_args!("{at:#x}"), len, "{call} into the GPU arena refused");
    }
}

/// Says a fallback the first few times, and counts it.
fn fell_back(what: ArenaCount, size: usize, why: &str) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    victory_gpu::arena_count(what, size as u64);
    if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
        tracing::warn!(size, "GPU arena: GPU memory left private ({why})");
    }
}

/// `XMemVirtualAlloc` with no address: from the arena if it belongs there
/// and the arena has room; `None` leaves it to the private path. `kind` has
/// the console bits taken off, `host` is the host's protection, `asked`
/// the console's, `align` 0 or the alignment asked for, `[lowest, highest]`
/// the addresses the flags allow.
pub(super) fn alloc(size: usize, kind: u32, host: u32, asked: u32, align: usize, lowest: usize, highest: usize) -> Option<usize> {
    static ALL: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_GPU_ARENA_ALL").is_some_and(|v| v == "1"));
    let arena = ARENA.as_ref()?;
    match wanted(size, kind, asked, *ALL) {
        Ok(()) => {}
        Err(Not::CpuOnly) => {
            victory_gpu::arena_count(ArenaCount::CpuOnly, size as u64);
            return None;
        }
        Err(Not::Kind) => {
            fell_back(ArenaCount::Kind, size, &format!("kind {kind:#x}"));
            return None;
        }
    }
    let len = size.checked_next_multiple_of(K64)?;
    let align = align.max(K64);
    let commit = kind & MEM_COMMIT != 0;
    let mut s = arena.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((p, n, a)) = s.space.find(len, align) else {
        drop(s);
        fell_back(ArenaCount::Full, size, "the arena is full (VICTORY_GPU_ARENA_GB)");
        return None;
    };
    let at = arena.base + a;
    if !fits(at, len, lowest, highest) {
        drop(s);
        fell_back(ArenaCount::Address, size, "the arena is outside the addresses the flags allow");
        return None;
    }
    // Cut out of the free placeholder (the host refuses to cut a whole
    // one: nothing to cut then).
    if (p, n) != (a, len) {
        // SAFETY: acts only on our own placeholder, exactly inside it.
        let cut = unsafe { VirtualFree(at as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) } != 0;
        if !cut {
            drop(s);
            fell_back(ArenaCount::Map, size, &format!("the placeholder was not cut: {}", std::io::Error::last_os_error()));
            return None;
        }
        s.space.take(p, a, len);
        s.space.give(a, len);
    }
    // SAFETY: maps our section over our own placeholder of exactly `len`.
    let view = unsafe {
        MapViewOfFile3(
            arena.section as _,
            GetCurrentProcess(),
            at as *const c_void,
            a as u64,
            len,
            MEM_REPLACE_PLACEHOLDER,
            PAGE_READWRITE,
            std::ptr::null_mut(),
            0,
        )
    };
    if view.Value as usize != at {
        let error = std::io::Error::last_os_error();
        join_free(arena, &mut s, a);
        drop(s);
        fell_back(ArenaCount::Map, size, &format!("the view was not mapped: {error}"));
        return None;
    }
    s.space.free.remove(&a);
    s.held.insert(a, Held { len });
    let zero = if commit { s.commit(a, a + len) } else { Vec::new() };
    drop(s);
    // New contents at the address: what the GPU side knew of it goes (a
    // released allocation's guards, placements over it).
    victory_gpu::title_memory_remapped(at, len);
    for &(s, e) in &zero {
        zero_bytes(arena.base + s, e - s);
    }
    if commit && host != PAGE_READWRITE {
        protect(at, len, host);
    }
    victory_gpu::arena_count(ArenaCount::Served, len as u64);
    if commit {
        victory_gpu::arena_count(ArenaCount::Committed, len as u64);
    }
    Some(at)
}

/// Joins the free stretch at offset `a` with its free neighbours, on the
/// host and here, where the host lets it.
fn join_free(arena: &Arena, s: &mut State, a: usize) {
    let Some((start, len, count)) = s.space.span(a) else { return };
    if count < 2 {
        return;
    }
    // SAFETY: exactly our own placeholders, side by side.
    let joined = unsafe { VirtualFree((arena.base + start) as *mut c_void, len, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS) } != 0;
    if joined {
        s.space.join(start, len);
    } else {
        victory_gpu::arena_count(ArenaCount::Unjoined, len as u64);
    }
}

/// Zeroes `[at, at + len)` of a view, writable or not.
fn zero_bytes(at: usize, len: usize) {
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: committed bytes of one of our views (the title's allocation,
    // which it is handed only after this, or commits and waits for).
    unsafe {
        VirtualProtect(at as *const c_void, len, PAGE_READWRITE, &mut old);
        std::ptr::write_bytes(at as *mut u8, 0, len);
    }
    victory_gpu::arena_count(ArenaCount::Zeroed, len as u64);
}

fn protect(at: usize, len: usize, host: u32) {
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: bytes of one of our views.
    if unsafe { VirtualProtect(at as *const c_void, len, host, &mut old) } == 0 {
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                len,
                protect = format_args!("{host:#x}"),
                error = %std::io::Error::last_os_error(),
                "GPU arena: the protection asked for was not set"
            );
        }
    }
}

/// A commit (`XMemVirtualAlloc` or the title's `VirtualAlloc` at an
/// address, `MEM_COMMIT`) of `[at, at + size)`, which lies in the arena:
/// the pages' first address, or null (with the host's error) if they are
/// not one allocation's. `MEM_RESET` changes nothing.
pub(super) fn commit(at: usize, size: usize, kind: u32, host: u32) -> *mut c_void {
    let fail = |error| {
        victory_gpu::arena_count(ArenaCount::Refused, size as u64);
        // SAFETY: plain call.
        unsafe { SetLastError(error) };
        std::ptr::null_mut()
    };
    let Some(arena) = ARENA.as_ref() else { return fail(ERROR_INVALID_ADDRESS) };
    let (a, b) = (at / K4 * K4 - arena.base, (at + size.max(1)).next_multiple_of(K4) - arena.base);
    let mut s = arena.state.lock().unwrap_or_else(|e| e.into_inner());
    if s.holder(a).is_none_or(|(o, h)| b > o + h.len) {
        return fail(ERROR_INVALID_ADDRESS);
    }
    if kind & (MEM_RESET | MEM_RESET_UNDO) != 0 && kind & MEM_COMMIT == 0 {
        return (arena.base + a) as *mut c_void;
    }
    if kind & MEM_COMMIT == 0 {
        return fail(ERROR_INVALID_ADDRESS);
    }
    let (fresh, old) = (s.committed.outside(a, b), s.committed.within(a, b));
    let zero = s.commit(a, b);
    drop(s);
    // Pages committed anew: what the GPU side knew of them goes (their
    // protection changes under its guards), written-before bytes are
    // zeroed, and they get the protection asked for.
    for &(x, y) in &fresh {
        victory_gpu::title_memory_remapped(arena.base + x, y - x);
    }
    for &(x, y) in &zero {
        zero_bytes(arena.base + x, y - x);
    }
    for &(x, y) in &fresh {
        protect(arena.base + x, y - x, host);
    }
    // Pages committed already keep their bytes; a protection other than
    // read-write is set on them too (the guards let go of them first), and
    // read-write is left alone: committing again is no change then, and
    // the copies and placements over them stay.
    if host != PAGE_READWRITE {
        for &(x, y) in &old {
            victory_gpu::title_memory_remapped(arena.base + x, y - x);
            protect(arena.base + x, y - x, host);
        }
    }
    let fresh = fresh.iter().map(|(x, y)| y - x).sum::<usize>();
    if fresh > 0 {
        victory_gpu::arena_count(ArenaCount::Committed, fresh as u64);
    }
    (arena.base + a) as *mut c_void
}

/// The title's `VirtualFree` of arena memory: a release of a whole
/// allocation unmaps its view; a decommit is only noted (the memory stays).
/// Anything else is refused as the host would refuse it.
pub(super) fn free(at: usize, size: usize, kind: u32) -> BOOL {
    let refuse = || {
        victory_gpu::arena_count(ArenaCount::Refused, size as u64);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(at = format_args!("{at:#x}"), size, kind = format_args!("{kind:#x}"), "GPU arena: a VirtualFree that is no allocation's refused");
        }
        // SAFETY: plain call.
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        0
    };
    let Some(arena) = ARENA.as_ref() else { return refuse() };
    let off = at - arena.base;
    let mut s = arena.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((o, h)) = s.holder(off) else {
        drop(s);
        return refuse();
    };
    if kind == MEM_RELEASE {
        if o != off || (size != 0 && size.next_multiple_of(K64) != h.len) {
            drop(s);
            return refuse();
        }
        // No read of title memory in place meets the unmapping (as for the
        // page pool's views); what the GPU side noted of it goes before the
        // address is free.
        let _changing = victory_gpu::title_memory_remapping();
        victory_gpu::title_memory_freed(at, h.len);
        victory_gpu::title_memory_unmapping(at, h.len);
        // SAFETY: our own view of exactly the allocation; a placeholder again.
        let gone = unsafe {
            UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: at as *mut c_void }, MEM_PRESERVE_PLACEHOLDER)
        } != 0;
        if !gone {
            tracing::warn!(at = format_args!("{at:#x}"), len = h.len, error = %std::io::Error::last_os_error(), "GPU arena: a view was not unmapped; its room stays taken");
            return 0;
        }
        let was = s.committed.within(o, o + h.len).iter().map(|(x, y)| y - x).sum::<usize>();
        s.held.remove(&o);
        s.committed.remove(o, o + h.len);
        s.space.give(o, h.len);
        join_free(arena, &mut s, o);
        drop(s);
        victory_gpu::arena_count(ArenaCount::Released, h.len as u64);
        victory_gpu::arena_count(ArenaCount::Uncommitted, was as u64);
        return 1;
    }
    if kind == MEM_DECOMMIT {
        let a = off / K4 * K4;
        let b = if size == 0 { o + h.len } else { (off + size).next_multiple_of(K4) };
        if b > o + h.len || (size == 0 && off != o) {
            drop(s);
            return refuse();
        }
        let was = s.committed.within(a, b).iter().map(|(x, y)| y - x).sum::<usize>();
        s.committed.remove(a, b);
        drop(s);
        victory_gpu::title_memory_freed(arena.base + a, b - a);
        victory_gpu::arena_count(ArenaCount::Decommitted, (b - a) as u64);
        victory_gpu::arena_count(ArenaCount::Uncommitted, was as u64);
        return 1;
    }
    drop(s);
    refuse()
}

/// `XMemVirtualQuery` of arena memory: the host sees a mapped view,
/// committed whole; the title asked for private memory, reserved or
/// committed in parts.
pub(super) fn query(info: &mut MEMORY_BASIC_INFORMATION) {
    let at = info.BaseAddress as usize;
    if !holds(at) {
        return;
    }
    let Some(arena) = ARENA.as_ref() else { return };
    let off = at - arena.base;
    let s = arena.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((o, h)) = s.holder(off) else { return };
    let end = (off + info.RegionSize).min(o + h.len);
    info.Type = MEM_PRIVATE;
    info.AllocationBase = (arena.base + o) as *mut c_void;
    let committed = s.committed.within(off, end);
    match committed.first() {
        Some(&(x, y)) if x == off => info.RegionSize = y - off,
        first => {
            info.State = MEM_RESERVE;
            info.Protect = 0;
            info.RegionSize = first.map_or(end, |&(x, _)| x) - off;
        }
    }
}

/// For the tests: offsets the arena holds committed and ever committed.
#[cfg(test)]
fn bytes_of(s: &State) -> (usize, usize) {
    (s.committed.bytes(), s.dirty.bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_memory_with_plain_kinds_is_wanted() {
        const GPU_READ_WRITE: u32 = 0x2000;
        assert_eq!(wanted(4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE | GPU_READ_WRITE, false), Ok(()));
        assert_eq!(wanted(4096, MEM_RESERVE, PAGE_NOACCESS | 0x800, false), Ok(()));
        assert_eq!(wanted(4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE, false), Err(Not::CpuOnly));
        // Write-combined or uncached alone is not GPU access.
        assert_eq!(wanted(4096, MEM_COMMIT, PAGE_READWRITE | 0x400 | 0x200, false), Err(Not::CpuOnly));
        assert_eq!(wanted(4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE, true), Ok(()));
        // Write watch asked for by the title, or nothing at all.
        assert_eq!(wanted(4096, MEM_RESERVE | 0x20_0000, 0x2004, false), Err(Not::Kind));
        assert_eq!(wanted(0, MEM_RESERVE, 0x2004, false), Err(Not::Kind));
    }

    #[test]
    fn ranges_of_addresses_fit_or_not() {
        assert!(fits(1 << 32, 4096, 1 << 32, (1 << 40) - 1));
        assert!(fits((1 << 40) - 4096, 4096, 1 << 32, (1 << 40) - 1));
        assert!(!fits((1 << 40) - 4096, 4097, 1 << 32, (1 << 40) - 1));
        assert!(!fits((1 << 32) - 1, 2, 1 << 32, (1 << 40) - 1));
        assert!(!fits(usize::MAX, 2, 0, usize::MAX));
        assert!(!fits(1 << 32, 0, 0, usize::MAX));
    }

    /// The lowest room first, on the alignment asked for; the rest of a
    /// stretch stays free on either side.
    #[test]
    fn room_is_taken_lowest_first_and_aligned() {
        let mut space = Space::new(64 * MIB);
        assert_eq!(space.find(K64, K64), Some((0, 64 * MIB, 0)));
        space.take(0, 0, K64);
        assert_eq!(space.find(2 * MIB, 2 * MIB), Some((K64, 64 * MIB - K64, 2 * MIB)));
        space.take(K64, 2 * MIB, 2 * MIB);
        assert_eq!(space.free, BTreeMap::from([(K64, 2 * MIB - K64), (4 * MIB, 60 * MIB)]));
        // A small one goes in the gap below.
        assert_eq!(space.find(K64, K64), Some((K64, 2 * MIB - K64, K64)));
        // Too big for anything.
        assert_eq!(space.find(61 * MIB, K64), None);
        assert_eq!(space.find(60 * MIB, K64), Some((4 * MIB, 60 * MIB, 4 * MIB)));
        assert_eq!(space.find(usize::MAX, K64), None);
    }

    /// A released stretch joins its free neighbours (and only those).
    #[test]
    fn free_stretches_join_their_neighbours() {
        let mut space = Space::new(10 * K64);
        space.take(0, 0, K64);
        space.take(K64, K64, K64);
        space.take(2 * K64, 2 * K64, K64);
        assert_eq!(space.free, BTreeMap::from([(3 * K64, 7 * K64)]));
        space.give(K64, K64);
        assert_eq!(space.span(K64), Some((K64, K64, 1)));
        space.give(2 * K64, K64);
        assert_eq!(space.span(K64), Some((K64, 9 * K64, 3)));
        assert_eq!(space.span(2 * K64), Some((K64, 9 * K64, 3)));
        assert_eq!(space.span(0), None);
        space.join(K64, 9 * K64);
        assert_eq!(space.free, BTreeMap::from([(K64, 9 * K64)]));
        space.give(0, K64);
        assert_eq!(space.span(K64), Some((0, 10 * K64, 2)));
    }

    #[test]
    fn ranges_join_split_and_answer() {
        let mut r = Ranges::default();
        r.add(10, 20);
        r.add(30, 40);
        r.add(20, 25);
        assert_eq!(r.0, BTreeMap::from([(10, 25), (30, 40)]));
        r.add(5, 35);
        assert_eq!(r.0, BTreeMap::from([(5, 40)]));
        r.remove(10, 20);
        assert_eq!(r.0, BTreeMap::from([(5, 10), (20, 40)]));
        assert_eq!(r.within(0, 100), [(5, 10), (20, 40)]);
        assert_eq!(r.within(7, 25), [(7, 10), (20, 25)]);
        assert_eq!(r.within(10, 20), []);
        assert_eq!(r.outside(0, 50), [(0, 5), (10, 20), (40, 50)]);
        assert_eq!(r.outside(20, 40), []);
        assert_eq!(r.bytes(), 25);
        r.remove(0, 100);
        assert_eq!(r.bytes(), 0);
        r.add(3, 3);
        assert!(r.0.is_empty());
    }

    /// Committed bytes are zeroed only where they were written before and
    /// are not committed now: room used again, recommits after a decommit.
    #[test]
    fn bytes_are_zeroed_only_when_committed_again() {
        let mut s = State { space: Space::new(16 * K64), ..State::default() };
        // Fresh memory: nothing to zero.
        assert_eq!(s.commit(0, 4 * K64), []);
        // Already committed: left as it is.
        assert_eq!(s.commit(K64, 2 * K64), []);
        // Decommitted, then committed again: zeroed.
        s.committed.remove(K64, 2 * K64);
        assert_eq!(s.commit(0, 3 * K64), [(K64, 2 * K64)]);
        // Released (committed no more), the room given out again larger.
        s.committed.remove(0, 4 * K64);
        assert_eq!(s.commit(2 * K64, 6 * K64), [(2 * K64, 4 * K64)]);
        assert_eq!(bytes_of(&s), (4 * K64, 6 * K64));
    }

    /// What `refuse_map` is asked for: any range that meets the arena,
    /// at its edges too, and none that only borders it.
    #[test]
    fn ranges_that_meet_the_arena_are_found() {
        let (base, end) = (16 * K64, 32 * K64);
        assert!(overlaps(base, end, base, K64));
        assert!(overlaps(base, end, end - 1, 1));
        assert!(overlaps(base, end, base - K64, K64 + 1));
        assert!(overlaps(base, end, 0, usize::MAX));
        assert!(overlaps(base, end, base + K64, 0));
        assert!(!overlaps(base, end, base - K64, K64));
        assert!(!overlaps(base, end, end, K64));
        assert!(!overlaps(base, end, usize::MAX - 1, 4));
    }

    #[test]
    fn the_holder_of_an_offset_is_found() {
        let mut s = State::default();
        s.held.insert(K64, Held { len: 2 * K64 });
        s.held.insert(4 * K64, Held { len: K64 });
        assert_eq!(s.holder(0).map(|h| h.0), None);
        assert_eq!(s.holder(K64).map(|h| h.0), Some(K64));
        assert_eq!(s.holder(3 * K64 - 1).map(|h| h.0), Some(K64));
        assert_eq!(s.holder(3 * K64).map(|h| h.0), None);
        assert_eq!(s.holder(5 * K64 - 1).map(|h| h.0), Some(4 * K64));
    }
}
