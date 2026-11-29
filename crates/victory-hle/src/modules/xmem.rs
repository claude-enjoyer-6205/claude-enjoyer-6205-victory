//! `xmem.dll`: console memory, served from host memory. The GPU side works
//! from CPU addresses (unified memory), so memory types and bandwidth
//! classes change nothing here; what constrains addresses (alignment,
//! 2 MiB pages, address-bit limits) is honoured.
#![allow(non_snake_case)]
// Title code calls these through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::alloc::{Layout, alloc, dealloc};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_COMMITMENT_LIMIT, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MEM_ADDRESS_REQUIREMENTS, MEM_COMMIT, MEM_EXTENDED_PARAMETER,
    MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE,
    MEM_RESERVE_PLACEHOLDER, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile3,
    MemExtendedParameterAddressRequirements, PAGE_NOACCESS, PAGE_READWRITE, ResetWriteWatch, SEC_COMMIT,
    SEC_RESERVE, UnmapViewOfFile2, VirtualAlloc, VirtualAlloc2, VirtualFree, VirtualProtect, VirtualQueryEx,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetPerformanceInfo, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
    PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::core::BOOL;

use crate::{HleModule, hle_export};

mod arena;
mod soft;

const MIB: usize = 1 << 20;

/// Whether we run under Wine (its ntdll exports `wine_get_version`).
pub(crate) fn on_wine() -> bool {
    static WINE: LazyLock<bool> = LazyLock::new(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: plain lookups in ntdll, always loaded.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
        }
    });
    *WINE
}

/// Standard memory the title has handed to the system.
static TRANSFERRED: AtomicUsize = AtomicUsize::new(0);

// Console additions to the host's flags.
/// 2 MiB pages; the host reads this bit as large pages, which need a
/// privilege.
const PAGES_2M: u32 = 0x2000_0000;
/// With `PAGES_2M`: 64 KiB pages; the host reads it as AWE memory.
const PAGES_64K_BIT: u32 = 0x40_0000;
const PAGES_64K: u32 = PAGES_2M | PAGES_64K_BIT;
/// The host's protection constants and `PAGE_GUARD`. Above them the console
/// adds GPU access bits (0x800-0x40000). Write-combining and uncached are
/// dropped too: our GPU side reads this memory through the CPU.
const HOST_PROTECTION: u32 = 0x1ff;
/// XMem flags of memory both processors reach: all of ours.
const GRAPHICS: u64 = 3;
/// XMem flag bit of 32-bit graphics memory.
const ADDRESS_32BIT: u64 = 4;
/// The host's write watching (not in windows-sys' memory module).
const MEM_WRITE_WATCH: u32 = 0x20_0000;

/// The addresses XMem `flags` allow, first and last: the low 4 GiB for
/// 32-bit memory; else from 4 GiB (kept for 32-bit requests, which the
/// title's big pools would otherwise crowd out) up to 46 down to 40 bits
/// from the field at bit 12, or 40 bits without one: the console keeps
/// title memory there, and its ray-tracing structures must be (
/// the title's BVH builder refuses one above; the title asks for its GPU heap
/// with no field). Decision 0001.
///
/// With driver-mapped unified memory (`VICTORY_UNIFIED=1`,
/// `victory_gpu::um`) inside the space the driver takes
/// (`victory_gpu::um::SPACE`), as in VIctory-xmem.
fn address_range(flags: u64) -> (usize, usize) {
    let space = unified().then_some(victory_gpu::um::SPACE);
    let bits = match (flags & ADDRESS_32BIT, flags >> 12 & 7) {
        (0, 0) => 40,
        (0, field) => 47 - field,
        _ => return (space.map_or(0, |s| s.0), u32::MAX as usize),
    };
    (1 << 32, ((1 << bits) - 1).min(space.map_or(usize::MAX, |s| s.1 - 1)))
}

pub extern "system" fn XMemVirtualAlloc(
    base: *mut c_void,
    size: usize,
    kind: u32,
    flags: u64,
    protect: u32,
) -> *mut c_void {
    // Asked of addresses a view kept in the books alone shows: as if the
    // view were mapped.
    if !base.is_null() {
        soft::materialize_for(base as usize, size, soft::Touch::TitleCall);
    }
    let (lowest, highest) = address_range(flags);
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: lowest as *mut c_void,
        HighestEndingAddress: highest as *mut c_void,
        Alignment: if kind & (PAGES_2M | PAGES_64K_BIT) == PAGES_2M {
            2 * MIB
        } else {
            0
        },
    };
    let asked = protect;
    let mut protect = match protect & HOST_PROTECTION {
        0 => PAGE_NOACCESS,
        p => p,
    };
    // A reservation of 64 KiB pages takes physical pages later
    // (`XMemMapPhysicalPages`); on the host only a placeholder can.
    // shortcut: committing part of such a reservation later would fail
    // (the title's 23 calls never do); replace that part of the
    // placeholder then.
    let placeholder = kind & PAGES_64K == PAGES_64K && kind & MEM_COMMIT == 0;
    if placeholder {
        if kind & MEM_REPLACE_PLACEHOLDER != 0 {
            // Part of a placeholder the title split: it stays one.
            return base;
        }
        protect = PAGE_NOACCESS;
    }
    let mut kind = kind & !(PAGES_2M | PAGES_64K_BIT);
    // The GPU arena (`VICTORY_GPU_ARENA=1`, `arena`): a commit at an address
    // in it is answered there; GPU memory at an address of our choosing is
    // carved from it, or left to the private path below.
    if !base.is_null() && arena::holds(base as usize) {
        return arena::commit(base as usize, size, kind, protect);
    }
    // Driver-mapped unified memory (`VICTORY_UNIFIED=1`, from VIctory-xmem
    // `xmem.rs`): a commit at an address of our choosing is backed by the
    // driver's memory ([`back`]); it and a placeholder reservation are
    // stretches of whole cells the driver takes (`victory_gpu::um::span`).
    let backed = unified()
        && !placeholder
        && base.is_null()
        && kind & MEM_COMMIT != 0
        && kind & MEM_RESERVE_PLACEHOLDER == 0
        && protect == PAGE_READWRITE
        && size >= PAGE
        && size.is_multiple_of(4096);
    let reserved = unified() && placeholder;
    let spanned = base.is_null() && (backed || reserved);
    let asked_size = size;
    let size = if spanned { size.next_multiple_of(victory_gpu::um::CELL) } else { size };
    if spanned {
        requirements.Alignment = victory_gpu::um::CELL;
    }
    let carved = if base.is_null() && !placeholder && !spanned && flags & ADDRESS_32BIT == 0 {
        arena::alloc(size, kind, protect, asked, requirements.Alignment, lowest, highest)
    } else {
        None
    };
    if placeholder {
        kind |= MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
    }
    let mut parameter = MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // Address requirements apply to reservations at an address of our choice.
    let constrained = base.is_null();
    if constrained {
        kind |= MEM_RESERVE;
        // The GPU side copies only the pages the title wrote since its last
        // copy (`victory_gpu`, decision 0007); placeholders cannot be
        // watched (their physical-page views are copied whole), nor can the
        // arena's views.
        if kind & MEM_RESERVE_PLACEHOLDER == 0 && carved.is_none() {
            kind |= MEM_WRITE_WATCH;
        }
    }
    let at = if let Some(at) = carved {
        at as *mut c_void
    } else {
        // SAFETY: the title's own arguments, cleaned of console bits; the
        // parameter points at `requirements`, which outlives the call.
        let at = unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                base,
                size,
                kind,
                protect,
                if constrained {
                    &mut parameter
                } else {
                    std::ptr::null_mut()
                },
                constrained.into(),
            )
        };
        if at.is_null() {
            let error = std::io::Error::last_os_error();
            if kind & MEM_COMMIT != 0 {
                commit_refused(size, "virtual memory", error);
            } else {
                tracing::warn!(
                    size,
                    kind = format_args!("{kind:#x}"),
                    flags = format_args!("{flags:#x}"),
                    %error,
                    "XMemVirtualAlloc refused"
                );
            }
        }
        at
    };
    if base.is_null() {
        tracing::debug!(
            size,
            kind = format_args!("{kind:#x}"),
            flags = format_args!("{flags:#x}"),
            at = format_args!("{at:p}"),
            "XMemVirtualAlloc"
        );
    }
    if !at.is_null() && !placeholder {
        victory_gpu::title_memory_allocated(at as usize, size);
    }
    if !at.is_null() && spanned {
        victory_gpu::um::span(at as usize, size);
    }
    if !at.is_null() && backed {
        back(at as usize, asked_size.next_multiple_of(4096), asked & 0x400 != 0);
    }
    let size = asked_size;
    // Write-combined (the console's 0x400): memory the title's CPU writes
    // and does not read (`VICTORY_WC_NO_BACK`, victory-gpu `wc`).
    if !at.is_null() && asked & 0x400 != 0 {
        victory_gpu::title_memory_write_combined(at as usize, size);
    }
    // (The title asks for its 32-bit heap with kind 0x42000,
    // without the 64 KiB page bits: not `placeholder` above, though the host
    // makes a placeholder of it all the same.)
    if !at.is_null() && constrained && kind & MEM_COMMIT == 0 && flags & ADDRESS_32BIT != 0 {
        LOW_RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner()).push((at as usize, size));
        // Driver-mapped unified memory: that reservation is a stretch of
        // title addresses too (`VICTORY_UNIFIED_LOW_HEAP`, [`low_heap`]).
        // Only a placeholder: nothing but views is shown in one, and each
        // view is the driver's (`show_unified`) or told as `um::foreign`.
        if unified() && low_heap() && kind & MEM_RESERVE_PLACEHOLDER != 0 && (at as usize).is_multiple_of(PAGE) && size >= PAGE {
            let bytes = size / PAGE * PAGE;
            victory_gpu::um::span(at as usize, bytes);
            tracing::info!(
                at = format_args!("{at:p}"),
                mb = bytes >> 20,
                "unified memory: the title's 32-bit graphics heap is a stretch of the driver's (VICTORY_UNIFIED_LOW_HEAP=1)"
            );
        }
    }
    note_protection(asked, kind, flags, at as usize, size);
    if !at.is_null() && census::on() {
        census::allocated(at as usize, size, asked, kind, flags);
    }
    at
}

/// Committed memory [`back`]ed by the driver: base, bytes and pool.
static BACKED: Mutex<BTreeMap<usize, (usize, u32)>> = Mutex::new(BTreeMap::new());

/// Backs committed memory `[at, at + size)` with a pool of the driver's
/// (`victory_gpu::um`); where the driver gives none, unified memory stops
/// taking more (`refuse`) and the memory stays the host's, copied as before.
fn back(at: usize, size: usize, combined: bool) {
    let Some((id, _)) = victory_gpu::um::pool(size as u64, combined) else {
        tracing::warn!(at = format_args!("{at:#x}"), size, "unified memory: no pool for committed graphics memory; copies there as before");
        victory_gpu::um::refuse();
        return;
    };
    if !victory_gpu::um::alias(id, 0, size, at) {
        tracing::warn!(at = format_args!("{at:#x}"), size, "unified memory: committed graphics memory not shown by the driver; copies there as before");
        victory_gpu::um::pool_gone(id);
        victory_gpu::um::refuse();
        return;
    }
    // The driver mapped its pages over the range: the host's write watch is
    // started again on them.
    // SAFETY: the range just allocated.
    unsafe { ResetWriteWatch(at as *const c_void, size) };
    BACKED.lock().unwrap_or_else(|e| e.into_inner()).insert(at, (size, id));
}

/// What [`back`] did at `at` goes (the memory is being released).
fn unback(at: usize) {
    let Some((size, id)) = BACKED.lock().unwrap_or_else(|e| e.into_inner()).remove(&at) else {
        return;
    };
    victory_gpu::um::unalias(at, size);
    victory_gpu::um::pool_gone(id);
}

/// The in-place census of the title's memory calls (`VICTORY_INPLACE_PROBE`,
/// `docs/in-place-plan.md` stage 0): every 30 seconds a line of remaps per
/// second, decommits and releases (of GPU memory or not), physical pages
/// allocated and freed, and the allocation families by bytes. Nothing is
/// counted while the switch is off.
mod census {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{LazyLock, Mutex};

    pub(super) fn on() -> bool {
        static ON: LazyLock<bool> = LazyLock::new(|| {
            let on = victory_gpu::inplace_probe_on();
            if on {
                std::thread::Builder::new().name("in-place census".into()).spawn(say).ok();
            }
            on
        });
        *ON
    }

    /// What is counted, by index in [`N`].
    #[derive(Clone, Copy)]
    pub(super) enum What {
        /// `XMemMapPhysicalPages` calls that map, and their pages.
        Maps = 0,
        MapPages = 1,
        /// Calls that only unmap, and their pages.
        Unmaps = 2,
        UnmapPages = 3,
        /// The GPU's page-mapping copies (`map_alias`), and their pages.
        Aliases = 4,
        AliasPages = 5,
        /// `XMemMapPhysicalPagesScatter` done in one go, and its pages.
        Scatters = 6,
        ScatterPages = 7,
        /// Physical pages allocated and freed (calls, pages).
        Allocs = 8,
        AllocPages = 9,
        Frees = 10,
        FreePages = 11,
    }

    static N: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];

    pub(super) fn add(what: What, n: u64) {
        N[what as usize].fetch_add(n, Ordering::Relaxed);
    }

    type Family = (u32, u32, u64);

    #[derive(Default)]
    struct Book {
        /// By allocation base: bytes and family.
        live: BTreeMap<usize, (usize, Family)>,
        /// By family: allocations, bytes asked, bytes live; decommits and
        /// their bytes; releases and their bytes.
        families: HashMap<Family, [u64; 7]>,
        /// Decommits and releases of memory no allocation of the title's
        /// holds (its own `VirtualAlloc`s): calls, bytes each.
        other: [u64; 4],
    }

    static BOOK: Mutex<Option<Book>> = Mutex::new(None);

    pub(super) fn allocated(at: usize, size: usize, protect: u32, kind: u32, flags: u64) {
        let family = (protect, kind, flags);
        let mut g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
        let book = g.get_or_insert_with(Book::default);
        book.live.insert(at, (size, family));
        let f = book.families.entry(family).or_default();
        f[0] += 1;
        f[1] += size as u64;
        f[2] += size as u64;
        drop(g);
        victory_gpu::title_memory_family(at, size, protect, kind, flags);
    }

    /// The title's own `VirtualFree` of `[at, at + size)` with `kind`
    /// (`MEM_DECOMMIT` 0x4000 or `MEM_RELEASE` 0x8000).
    pub(super) fn freed(at: usize, size: usize, kind: u32) {
        const MEM_DECOMMIT: u32 = 0x4000;
        const MEM_RELEASE: u32 = 0x8000;
        let mut g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
        let book = g.get_or_insert_with(Book::default);
        let holder = book.live.range(..=at).next_back().filter(|(base, a)| *base + a.0 > at).map(|(&base, &a)| (base, a));
        let release = kind & MEM_RELEASE != 0;
        if kind & (MEM_DECOMMIT | MEM_RELEASE) == 0 {
            return;
        }
        match holder {
            Some((base, (bytes, family))) => {
                let n = if release && size == 0 { bytes } else { size };
                let f = book.families.entry(family).or_default();
                let i = if release { 5 } else { 3 };
                f[i] += 1;
                f[i + 1] += n as u64;
                if release && base == at {
                    f[2] = f[2].saturating_sub(bytes as u64);
                    book.live.remove(&base);
                    drop(g);
                    victory_gpu::title_memory_family_gone(base);
                }
            }
            None => {
                let i = if release { 2 } else { 0 };
                book.other[i] += 1;
                book.other[i + 1] += size as u64;
            }
        }
    }

    fn say() {
        let started = std::time::Instant::now();
        let mut last = [0u64; 12];
        let mut last_at = std::time::Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            let now: [u64; 12] = std::array::from_fn(|i| N[i].load(Ordering::Relaxed));
            let s = last_at.elapsed().as_secs_f64().max(1.0);
            let rates: [f64; 12] = std::array::from_fn(|i| (now[i] - last[i]) as f64 / s);
            let rate = |i: usize| rates[i];
            last = now;
            last_at = std::time::Instant::now();
            let at = started.elapsed().as_secs();
            let g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
            let Some(book) = g.as_ref() else { continue };
            let gpu = |f: &Family| f.0 & !0x7ff != 0;
            let (mut dec, mut rel) = ([0u64; 2], [0u64; 2]);
            let (mut gdec, mut grel) = ([0u64; 2], [0u64; 2]);
            for (f, v) in &book.families {
                dec = [dec[0] + v[3], dec[1] + v[4]];
                rel = [rel[0] + v[5], rel[1] + v[6]];
                if gpu(f) {
                    gdec = [gdec[0] + v[3], gdec[1] + v[4]];
                    grel = [grel[0] + v[5], grel[1] + v[6]];
                }
            }
            tracing::info!(
                "in-place probe: title memory at {at} s: remaps {:.1} calls/s ({:.0} pages/s), unmaps {:.1}/s ({:.0} pages/s), scatters {:.1}/s ({:.0} pages/s),                  the GPU's page-mapping copies {:.1}/s ({:.0} pages/s); since the start: decommits {} ({} MB), releases {} ({} MB), of GPU memory                  (protection with GPU access bits) decommits {} ({} MB), releases {} ({} MB); outside the title's XMemVirtualAlloc memory decommits {} ({} MB),                  releases {}; physical pages allocated {} calls ({} MB), freed {} calls ({} MB)",
                rate(0), rate(1), rate(2), rate(3), rate(6), rate(7), rate(4), rate(5),
                dec[0], dec[1] >> 20, rel[0], rel[1] >> 20, gdec[0], gdec[1] >> 20, grel[0], grel[1] >> 20,
                book.other[0], book.other[1] >> 20, book.other[2],
                now[8], (now[9] << 16) >> 20, now[10], (now[11] << 16) >> 20
            );
            let mut families: Vec<_> = book.families.iter().collect();
            families.sort_by(|a, b| b.1[1].cmp(&a.1[1]));
            let named: Vec<String> = families
                .iter()
                .take(10)
                .map(|((p, k, fl), v)| {
                    format!(
                        "protect {p:#x} kind {k:#x} flags {fl:#x}{}: {} allocations, {} MB asked, {} MB live, {} decommits ({} MB), {} releases",
                        if gpu(&(*p, *k, *fl)) { " (GPU)" } else { "" },
                        v[0], v[1] >> 20, v[2] >> 20, v[3], v[4] >> 20, v[5]
                    )
                })
                .collect();
            tracing::info!("in-place probe: allocation families at {at} s, by bytes asked: {}", named.join("; "));
        }
    }
}

/// What the title asks its memory to be (the console's protection, with the
/// bits that say how each processor reaches it: 0x200 uncached, 0x400
/// write-combined, 0x800 and on the GPU's): said for the 1st, 2nd, 4th.. time of
/// each, with how much so far. (For placing it: memory the CPU reaches
/// uncached or write-combined is memory it does not read.)
fn note_protection(protect: u32, kind: u32, flags: u64, at: usize, size: usize) {
    type Seen = std::collections::HashMap<(u32, u32, u64), (u64, usize)>;
    static SEEN: std::sync::Mutex<Option<Seen>> = std::sync::Mutex::new(None);
    let (n, bytes) = {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let e = seen.get_or_insert_with(Default::default).entry((protect, kind, flags)).or_default();
        *e = (e.0 + 1, e.1 + size);
        *e
    };
    if n.is_power_of_two() {
        tracing::info!(
            "title memory asked for as protection {protect:#x}, kind {kind:#x}, flags {flags:#x}: {n} times, {} MB, last {at:#x}+{size:#x}",
            bytes >> 20
        );
    }
}

/// `MEMORY_BASIC_INFORMATION` (the console's first 0x30 bytes are the
/// same), then the XMem flags and tag.
#[repr(C)]
pub struct BasicInformation {
    host: MEMORY_BASIC_INFORMATION,
    flags: u64,
    tag_code: u32,
    tag: [u8; 4],
}

// shortcut: every committed page reports graphics memory and no tag, since
// all of it is GPU-reachable here (the title's BVH builder, the
// only caller, wants graphics memory); remember the flags of
// `XMemVirtualAlloc` regions if a title tells CPU-only memory apart.
pub extern "system" fn XMemVirtualQuery(
    process: HANDLE,
    address: *const c_void,
    out: *mut BasicInformation,
) -> BOOL {
    let size = size_of::<MEMORY_BASIC_INFORMATION>();
    // A view kept in the books alone is committed memory to the title.
    soft::materialize_for(address as usize, 1, soft::Touch::TitleCall);
    // SAFETY: the title passes room for the whole structure; the host
    // fails on a null one.
    unsafe {
        if VirtualQueryEx(process, address, out.cast(), size) == 0 {
            return 0;
        }
        let info = &mut *out;
        // The arena's views, as the title asked for them (`arena`).
        arena::query(&mut info.host);
        info.flags = if info.host.State == MEM_COMMIT {
            GRAPHICS
        } else {
            0
        };
        info.tag_code = 0;
        info.tag = [0; 4];
    }
    1
}

// `XMemAlloc` attributes: alignment as log2 (5 bits at 24, 4 bytes and up
// from 2), then the memory type, then bit 33: a 32-bit address.
const ALIGNMENT_SHIFT: u64 = 24;
const ALLOC_32BIT: u64 = 1 << 33;
/// Our block header: the block's size and alignment, just below the
/// pointer handed out.
const HEADER: usize = 2 * size_of::<usize>();

/// The allocator id (bits 16-23) of graphics memory: what committed
/// resources ask for (`victory_gpu::resource`).
const D3D_ALLOCATOR: u64 = 128;
/// Graphics blocks from this size up get a write-watched reservation of
/// their own ([`graphics_block`]): a page of the GPU side's write tracking.
const WATCHED_FROM: usize = 64 << 10;
/// The blocks [`graphics_block`] reserved, for [`XMemFreeDefault`].
static WATCHED: Mutex<std::collections::BTreeSet<usize>> = Mutex::new(std::collections::BTreeSet::new());

/// Graphics memory of a page or more (committed resources): a reservation of
/// its own from [`XMemVirtualAlloc`], write-watched as the runtime's memory
/// is, so that the GPU side copies only the pages the title wrote since its
/// last copy (decision 0007). From the host heap it was memory the GPU side
/// cannot watch, copied whole at every submission that used it. `None` for
/// other blocks, an alignment past what a reservation gives, or a refusal:
/// they come from the host heap.
///
/// `VICTORY_GRAPHICS_WATCHED=1` (off by default: from the host heap, as
/// before). Measured at the fixed scene: no change (37.8 and 38.2 ms a frame
/// against 37.6, the copies 25 to 29 MB a frame either way).
fn graphics_block(size: usize, attributes: u64) -> Option<*mut c_void> {
    if !graphics_watched() {
        return None;
    }
    let align = 1usize << (attributes >> ALIGNMENT_SHIFT & 0x1f).max(4);
    if attributes >> 16 & 0xff != D3D_ALLOCATOR || size < WATCHED_FROM || align > WATCHED_FROM {
        return None;
    }
    let at = XMemVirtualAlloc(std::ptr::null_mut(), size, MEM_RESERVE | MEM_COMMIT, GRAPHICS, PAGE_READWRITE);
    if at.is_null() {
        return None;
    }
    WATCHED.lock().unwrap_or_else(|e| e.into_inner()).insert(at as usize);
    Some(at)
}

/// [`graphics_block`]'s switch.
fn graphics_watched() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GRAPHICS_WATCHED").is_some_and(|v| v == "1"))
}

fn layout(size: usize, attributes: u64) -> Option<Layout> {
    // An alignment of at least 16 leaves room for the header.
    let align = 1usize << (attributes >> ALIGNMENT_SHIFT & 0x1f).max(4);
    Layout::from_size_align(size.checked_add(align)?, align).ok()
}

type AllocRoutine = extern "system" fn(usize, u64) -> *mut c_void;
type FreeRoutine = extern "system" fn(*mut c_void, u64);

/// The allocation and free routines the title's exe exports as
/// `__XMemAllocationHooks__` (the title does): `XMemAlloc` and
/// `XMemFree` call them, for the title's own calls and its middleware's;
/// the `…Default` exports do not.
fn hooks() -> [usize; 2] {
    static AT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let at = match AT.get() {
        Some(&at) => at,
        // Looked up once the title is mapped, which is before it runs.
        None => match crate::runtime::main_image() {
            Some(base) => *AT.get_or_init(|| {
                use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
                // SAFETY: a mapped image and a NUL-terminated name.
                let at = unsafe {
                    GetProcAddress(base as _, c"__XMemAllocationHooks__".as_ptr().cast())
                }
                .map_or(0, |f| f as usize);
                tracing::info!(found = at != 0, "xmem allocation hooks");
                at
            }),
            None => 0,
        },
    };
    if at == 0 {
        return [0; 2];
    }
    // SAFETY: the export is two routine pointers.
    unsafe { (at as *const [usize; 2]).read() }
}

/// The title's general allocator, for middleware too: its hook if it has
/// one, else [`XMemAllocDefault`].
pub extern "system" fn XMemAlloc(size: usize, attributes: u64) -> *mut c_void {
    match hooks()[0] {
        0 => XMemAllocDefault(size, attributes),
        hook => {
            // SAFETY: the title's own routine of this type.
            let alloc: AllocRoutine = unsafe { std::mem::transmute(hook) };
            alloc(size, attributes)
        }
    }
}

/// See [`XMemAlloc`].
pub extern "system" fn XMemFree(address: *mut c_void, attributes: u64) {
    match hooks()[1] {
        0 => XMemFreeDefault(address, attributes),
        hook => {
            // SAFETY: the title's own routine of this type.
            let free: FreeRoutine = unsafe { std::mem::transmute(hook) };
            free(address, attributes)
        }
    }
}

/// The system allocator behind [`XMemAlloc`].
pub extern "system" fn XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void {
    // Driver-mapped unified memory (`VICTORY_UNIFIED=1`): a block of a page
    // or more is a reservation of its own backed by the driver, marked
    // [`UNIFIED_BLOCK`] in its header (VIctory-xmem).
    if attributes & ALLOC_32BIT == 0 && unified() && size >= PAGE {
        let align = 1usize << (attributes >> ALIGNMENT_SHIFT & 0x1f).max(4);
        if align <= victory_gpu::um::CELL
            && let Some(total) = size.checked_add(align)
        {
            let block = allocate_unified(total);
            if !block.is_null() {
                // SAFETY: the block holds `align` bytes (at least the header)
                // and then `size`.
                unsafe {
                    let user = block.cast::<u8>().add(align);
                    user.sub(HEADER).cast::<[usize; 2]>().write([UNIFIED_BLOCK, align]);
                    return user.cast();
                }
            }
        }
    }
    if attributes & ALLOC_32BIT != 0 {
        return XMemVirtualAlloc(
            std::ptr::null_mut(),
            size,
            MEM_RESERVE | MEM_COMMIT,
            GRAPHICS | ADDRESS_32BIT,
            PAGE_READWRITE,
        );
    }
    if let Some(block) = graphics_block(size, attributes) {
        return block;
    }
    let Some(layout) = layout(size, attributes) else {
        return std::ptr::null_mut();
    };
    // shortcut: the host heap's addresses lie above 2^40, unlike the
    // console's; nothing seen builds ray-tracing structures in this memory
    // (the title uses its GPU heap). Sub-allocate from a
    // reservation below 2^40 if one does.
    // SAFETY: the layout has a non-zero size.
    let block = unsafe { alloc(layout) };
    if block.is_null() {
        tracing::warn!(size, "XMemAllocDefault: the host heap is out of memory");
        return block.cast();
    }
    // SAFETY: the block holds the alignment (at least the header) and then
    // `size` bytes.
    unsafe {
        let user = block.add(layout.align());
        user.sub(HEADER)
            .cast::<[usize; 2]>()
            .write([layout.size(), layout.align()]);
        user.cast()
    }
}

/// Frees what [`XMemAllocDefault`] returned, given the same attributes.
pub extern "system" fn XMemFreeDefault(address: *mut c_void, attributes: u64) {
    if address.is_null() {
        return;
    }
    // SAFETY: the address came from `XMemAlloc` with these attributes: a
    // whole reservation, or a header-prefixed block.
    unsafe {
        let watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner()).remove(&(address as usize));
        if attributes & ALLOC_32BIT != 0 || watched {
            VirtualFree(address, 0, MEM_RELEASE);
            return;
        }
        let user = address.cast::<u8>();
        let [size, align] = user.sub(HEADER).cast::<[usize; 2]>().read();
        if size == UNIFIED_BLOCK {
            let block = user.sub(align);
            victory_gpu::title_memory_freed(block as usize, 0);
            unback(block as usize);
            victory_gpu::um::span_gone(block as usize);
            VirtualFree(block.cast(), 0, MEM_RELEASE);
            return;
        }
        dealloc(
            user.sub(align),
            Layout::from_size_align_unchecked(size, align),
        );
    }
}

/// A retail console has no tools memory.
pub extern "system" fn XMemIsToolsMemAvailable() -> BOOL {
    0
}

// Physical pages: on the console, 64 KiB frames a title maps into its own
// reservations, at more than one address if it likes. Here each allocation
// is a pagefile-backed section, its pages are 64 KiB slices of it, and a
// mapping is a view of consecutive slices in place of a host placeholder.

const PAGE: usize = 64 << 10;

/// The handle a section of driver memory (`victory_gpu::um`) goes by: no
/// host section, this or'ed with its pool.
const UNIFIED_HANDLE: usize = 0x7556_0000_0000;

/// [`XMemAllocDefault`]'s header mark of a block of driver memory.
const UNIFIED_BLOCK: usize = usize::MAX;

/// Whether driver-mapped unified memory is on (`VICTORY_UNIFIED=1` or `auto` and a
/// patched driver; `victory_gpu::um::on`).
fn unified() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(victory_gpu::um::on);
    *ON
}

/// Whether, with driver-mapped unified memory, the title's 32-bit graphics
/// heap is told to `victory_gpu::um` as a stretch of title addresses
/// (`VICTORY_UNIFIED_LOW_HEAP`, on by default; `0`: as before). Read once:
/// the reservation is made at the title's start.
///
/// The title reserves that heap (185 MB below 4 GiB in Grand Theft Auto VI)
/// with kind 0x42000, without the 64 KiB page bits, so `XMemVirtualAlloc`
/// did not take it for a placeholder of physical pages and never told
/// `um::span` of it. Its pages were the driver's and shown there
/// (`show_unified`), but `um::place_for` found the range "outside the
/// unified stretches" and the title buffer over all of it (174 MB, the one
/// the title's shaders write most) became a host copy in the card's memory:
/// in runs um-on/um-on2 of 2026-11-28 that copy had 5,582 pieces compared on
/// the card and 55 fetched a frame, the landing thread waited 22-25 ms a
/// frame for those fetches ("copying back"; 2-5 ms with the page pool, which
/// has the same buffer in place) and 16 MB a frame went up to it in 8,208
/// ranges. Not measured with the switch on.
fn low_heap() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_UNIFIED_LOW_HEAP").is_none_or(|v| v != "0"));
    *ON
}

/// Unmaps what shows `[at, at + len)`, which becomes a placeholder again:
/// a view of a section, or (`unified`) driver memory shown there.
fn hide(at: usize, len: usize, unified: bool) -> bool {
    if unified {
        victory_gpu::um::unalias(at, len);
        // SAFETY: committed memory of ours (`show_unified`), a placeholder again.
        return unsafe { VirtualFree(at as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) } != 0;
    }
    victory_gpu::um::foreign_gone(at, len);
    // SAFETY: a view we mapped; it becomes a placeholder again.
    unsafe {
        UnmapViewOfFile2(
            GetCurrentProcess(),
            MEMORY_MAPPED_VIEW_ADDRESS { Value: at as *mut c_void },
            MEM_PRESERVE_PLACEHOLDER,
        ) != 0
    }
}

/// [`show_with`] for a section of driver memory: the placeholder is
/// committed (an address range the host knows), then the driver shows pool
/// `id` from page `index` on over it.
fn show_unified(base: usize, len: usize, id: u32, index: usize, own: bool) -> bool {
    let commit = || {
        // SAFETY: replaces a placeholder only.
        counted(Call::Map, || unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                base as *const c_void,
                len,
                MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        })
    };
    let mut at = if own { commit() } else { std::ptr::null_mut() };
    if at as usize != base {
        split(base, len);
        at = commit();
    }
    if at as usize != base {
        tracing::warn!(
            address = format_args!("{base:#x}"),
            len,
            error = %std::io::Error::last_os_error(),
            "mapping unified pages failed (not a placeholder?)"
        );
        return false;
    }
    if !victory_gpu::um::alias(id, (index * PAGE) as u64, len, base) {
        tracing::warn!(address = format_args!("{base:#x}"), len, "unified pages not shown by the driver");
        // SAFETY: committed just now, a placeholder again.
        unsafe { VirtualFree(base as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
        return false;
    }
    let mut old = 0;
    // SAFETY: the range committed above.
    if unsafe { VirtualProtect(base as *const c_void, len, PAGE_READWRITE, &mut old) } == 0 {
        tracing::warn!(address = format_args!("{base:#x}"), len, error = %std::io::Error::last_os_error(), "unified pages not opened to the title");
    }
    true
}

struct Section {
    handle: HANDLE,
    /// Driver memory (`victory_gpu::um`): its pool; `handle` is then no
    /// host section ([`UNIFIED_HANDLE`]).
    um: Option<u32>,
    pages: usize,
    /// A view of the whole section, kept ([`Section::window`]); 0 if the
    /// host gave none.
    window: std::sync::OnceLock<usize>,
    /// A bit per page: committed, as far as [`Section::window`] asked.
    committed: Box<[std::sync::atomic::AtomicU64]>,
}

impl Section {
    /// Where bytes of `n` pages from page `index` on can be written,
    /// whether or not the pages are mapped anywhere, committed.
    ///
    /// Every DirectStorage write mapped a view of its pages, committed it,
    /// faulted each of its 4 KiB pages in and unmapped it again, all of it
    /// under the process's one address-space lock, with 24 workers, the
    /// title's own mapping calls (about 100,000 views of one page) and our
    /// guards asking for the same lock. One view of the section, kept,
    /// costs that once per page.
    /// `VICTORY_SECTION_WINDOW=0`: a view for each write, as before.
    fn window(&self, index: usize, n: usize) -> Option<usize> {
        use std::sync::atomic::Ordering;
        use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, MapViewOfFile};
        static ON: LazyLock<bool> =
            LazyLock::new(|| std::env::var_os("VICTORY_SECTION_WINDOW").is_none_or(|v| v != "0"));
        if (!*ON && self.um.is_none()) || index + n > self.pages {
            return None;
        }
        let base = *self.window.get_or_init(|| {
            // SAFETY: the whole of a section we own.
            unsafe { MapViewOfFile(self.handle, FILE_MAP_WRITE, 0, 0, self.pages * PAGE) }.Value as usize
        });
        if base == 0 {
            return None;
        }
        let missing = |page: usize| self.committed[page / 64].load(Ordering::Acquire) >> (page % 64) & 1 == 0;
        let mut page = index;
        while page < index + n {
            if !missing(page) {
                page += 1;
                continue;
            }
            let run = (page..index + n).take_while(|&p| missing(p)).count();
            if run == 0 {
                continue; // another worker committed it meanwhile
            }
            if !commit(base + page * PAGE, run * PAGE) {
                return None;
            }
            for p in page..page + run {
                self.committed[p / 64].fetch_or(1 << (p % 64), Ordering::AcqRel);
            }
            page += run;
        }
        Some(base + index * PAGE)
    }
}

impl Section {
    /// Commits the pages from `index` on that a view at `base` shows, unless
    /// all of them are ([`lean`]): committed for one view is for all.
    fn commit_shown(&self, index: usize, base: usize, len: usize) -> bool {
        use std::sync::atomic::Ordering;
        let pages = index..(index + len / PAGE).min(self.pages);
        let bit = |p: usize| (&self.committed[p / 64], 1 << (p % 64));
        let done = || {
            pages.clone().all(|p| {
                let (word, bit) = bit(p);
                word.load(Ordering::Acquire) & bit != 0
            })
        };
        if lean() && done() {
            return true;
        }
        if !counted(Call::Commit, || commit(base, len)) {
            return false;
        }
        for p in pages {
            let (word, bit) = bit(p);
            word.fetch_or(bit, Ordering::AcqRel);
        }
        true
    }
}

// SAFETY: a section handle may be used from any thread.
unsafe impl Send for Section {}
// SAFETY: as above.
unsafe impl Sync for Section {}

impl Drop for Section {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Memory::UnmapViewOfFile;
        // Driver memory: its window is the driver's mapping, which goes with
        // the pool.
        if let Some(id) = self.um {
            victory_gpu::title_memory_section_gone(self.handle as usize);
            victory_gpu::um::pool_gone(id);
            return;
        }
        if let Some(&base) = self.window.get()
            && base != 0
        {
            // SAFETY: our view; whoever writes through it holds the section.
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: base as *mut c_void,
                })
            };
        }
        victory_gpu::title_memory_section_gone(self.handle as usize);
        // SAFETY: our handle; views keep the section alive on their own.
        unsafe { CloseHandle(self.handle) };
    }
}

/// Where a page lives, or what a view starts with: a section and a page
/// index in it.
#[derive(Clone)]
struct Slice {
    section: Arc<Section>,
    index: usize,
}

#[derive(Default)]
struct Physical {
    /// Mapped views by address: their length and what they show.
    views: BTreeMap<usize, (usize, Slice)>,
    /// Placeholders that are some view's own, left by its unmapping: address
    /// and length. The title may have joined one with others since.
    holes: HashMap<usize, usize>,
}

impl Physical {
    /// What the page at `at` shows.
    fn slice_at(&self, at: usize) -> Option<Slice> {
        self.views
            .range(..=at)
            .next_back()
            .filter(|(base, (size, _))| at < *base + size)
            .map(|(base, (_, s))| Slice {
                index: s.index + (at - base) / PAGE,
                section: s.section.clone(),
            })
    }
}

/// The title's pages by number.
struct Pages {
    next_page: usize,
    pages: HashMap<usize, Slice>,
}

/// The first page number given out; 0 stays unused.
const FIRST_PAGE: usize = 0x10_0000;
/// Numbers from here on do not survive the title's 21-bit `number >> 4`
/// ([`FRAMES`]).
const PAGE_LIMIT: usize = 1 << 25;

impl Pages {
    /// The first of `n` numbers, [`FRAMES`] apart, for new pages: after the
    /// last given while they fit the title's 21 bits (as before), then the
    /// lowest run of `n` freed ones. `None` if there is no such run.
    /// Driver-mapped pages (`VICTORY_UNIFIED`) are numbered here like the
    /// sections' pages, so both get it.
    fn take(&mut self, n: usize) -> Option<usize> {
        let len = n.checked_mul(FRAMES)?;
        let end = self.next_page.checked_add(len);
        if let Some(end) = end.filter(|&end| end <= PAGE_LIMIT) {
            let first = self.next_page;
            self.next_page = end;
            return Some(first);
        }
        static REUSING: std::sync::Once = std::sync::Once::new();
        REUSING.call_once(|| {
            tracing::info!("page numbers reach the title's 21 bits: freed ones given again");
        });
        let mut used: Vec<usize> = self.pages.keys().copied().collect();
        used.sort_unstable();
        free_run(used, len)
    }
}

/// The lowest `start` from [`FIRST_PAGE`] where `len` (a multiple of
/// [`FRAMES`]) numbers up to [`PAGE_LIMIT`] are all outside `used`
/// (sorted).
fn free_run(used: impl IntoIterator<Item = usize>, len: usize) -> Option<usize> {
    let mut start = FIRST_PAGE;
    for at in used.into_iter().chain([PAGE_LIMIT]) {
        if at.checked_sub(start).is_some_and(|gap| gap >= len) {
            return Some(start);
        }
        start = start.max(at.checked_add(FRAMES)?);
    }
    None
}

/// Where the title sees its pages: [`Physical::views`] the other way.
/// Locked apart from them, and only for a moment ([`PAGES`]).
#[derive(Default)]
struct Shown {
    /// The addresses that show a page, by the page's section and index.
    /// Views of more than [`SHORT`] pages are in `long`.
    pages: HashMap<(usize, usize), Vec<usize>>,
    /// Address, bytes, section, first page.
    long: Vec<(usize, usize, usize, usize)>,
}

/// Pages of a view noted page by page in [`Shown::pages`].
const SHORT: usize = 64;

/// Taken after [`PHYSICAL`] where both are.
static SHOWN: LazyLock<RwLock<Shown>> = LazyLock::new(Default::default);

fn shown_mut() -> RwLockWriteGuard<'static, Shown> {
    SHOWN.write().unwrap_or_else(|e| e.into_inner())
}

impl Shown {
    fn note(&mut self, base: usize, len: usize, slice: &Slice) {
        let section = Arc::as_ptr(&slice.section) as usize;
        if len / PAGE > SHORT {
            self.long.push((base, len, section, slice.index));
            return;
        }
        for k in 0..len / PAGE {
            self.pages.entry((section, slice.index + k)).or_default().push(base + k * PAGE);
        }
    }

    fn forget(&mut self, base: usize, len: usize, slice: &Slice) {
        if len / PAGE > SHORT {
            self.long.retain(|view| view.0 != base);
            return;
        }
        let section = Arc::as_ptr(&slice.section) as usize;
        for k in 0..len / PAGE {
            let key = (section, slice.index + k);
            if let Some(at) = self.pages.get_mut(&key) {
                at.retain(|&at| at != base + k * PAGE);
                if at.is_empty() {
                    self.pages.remove(&key);
                }
            }
        }
    }

    /// Where the title sees the page at `slice`: addresses and bytes.
    fn at(&self, slice: &Slice) -> Vec<(usize, usize)> {
        let section = Arc::as_ptr(&slice.section) as usize;
        let mut out: Vec<(usize, usize)> =
            self.pages.get(&(section, slice.index)).into_iter().flatten().map(|&at| (at, PAGE)).collect();
        for &(base, len, of, index) in &self.long {
            if of == section && (index..index + len / PAGE).contains(&slice.index) {
                out.push((base + (slice.index - index) * PAGE, PAGE));
            }
        }
        out
    }
}

/// See [`pages_written`].
pub(crate) fn stream_notice() -> bool {
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var_os("VICTORY_STREAM_NOTICE").is_none_or(|v| v != "0"));
    *ON
}

/// The views, changed by the title's mapping calls; held for as long as
/// those take (the host maps, commits and unmaps under it).
static PHYSICAL: LazyLock<Mutex<Physical>> = LazyLock::new(Default::default);

fn physical() -> Held {
    let guard = PHYSICAL.lock().unwrap_or_else(|e| e.into_inner());
    HOLDING.set(true);
    Held(guard)
}

thread_local! {
    /// This thread holds [`PHYSICAL`]: a fault of its own in a view kept in
    /// the books alone cannot be made real here ([`soft::materialize_for`]).
    static HOLDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// [`PHYSICAL`] held, and [`HOLDING`] said while it is.
struct Held(MutexGuard<'static, Physical>);

impl std::ops::Deref for Held {
    type Target = Physical;
    fn deref(&self) -> &Physical {
        &self.0
    }
}

impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Physical {
        &mut self.0
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        HOLDING.set(false);
    }
}

/// The title's pages. Apart from the views: DirectStorage looks pages up at
/// every request, from 24 workers, and used to wait there for the title's
/// mapping calls (12,000 waits of 1 to 170 ms in a load of 90 s). Written
/// only where the title allocates or frees pages. Taken after [`PHYSICAL`]
/// where both are.
static PAGES: LazyLock<RwLock<Pages>> = LazyLock::new(|| {
    RwLock::new(Pages {
        // Page numbers are opaque to titles.
        next_page: FIRST_PAGE,
        pages: HashMap::new(),
    })
});

fn page_table() -> RwLockReadGuard<'static, Pages> {
    PAGES.read().unwrap_or_else(|e| e.into_inner())
}

fn page_table_mut() -> RwLockWriteGuard<'static, Pages> {
    PAGES.write().unwrap_or_else(|e| e.into_inner())
}

/// `count` is in and out (pages wanted, pages given); all or nothing here.
pub extern "system" fn XMemAllocatePhysicalPages(
    flags: u64,
    count: *mut usize,
    pages: *mut usize,
) -> BOOL {
    if count.is_null() || pages.is_null() {
        return 0;
    }
    // SAFETY: checked non-null.
    let n = unsafe { *count };
    let Some(size) = n.checked_mul(PAGE).filter(|&s| s > 0) else {
        return 0;
    };
    // Driver-mapped unified memory (`VICTORY_UNIFIED=1`): the pages are a
    // pool of the driver's, mapped where the title maps them
    // ([`show_unified`]); where the driver gives none, a section as below.
    let wanted = unified();
    let unified = if wanted { victory_gpu::um::pool(size as u64, false) } else { None };
    if wanted && unified.is_none() {
        victory_gpu::um::refuse();
    }
    if wanted {
        tracing::info!(mb = size >> 20, flags = format_args!("{flags:#x}"), unified = unified.is_some(), "XMemAllocatePhysicalPages");
    }
    // A pagefile-backed section of `size` bytes, its pages committed when
    // first mapped or written (`commit`): the title asks for 6.1
    // GiB at once, which a busy host often cannot commit (error 1450).
    // SAFETY: plain section creation.
    let handle = if let Some((id, _)) = unified {
        (UNIFIED_HANDLE | id as usize) as HANDLE
    } else {
        unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            // Under Wine a committed section is a sparse file, free until
            // touched, and committing a reserved one page by page costs a
            // wineserver request each that scans every range committed so
            // far: commit it whole there.
            PAGE_READWRITE | if on_wine() { SEC_COMMIT } else { SEC_RESERVE },
            (size as u64 >> 32) as u32,
            size as u32,
            std::ptr::null(),
        )
        }
    };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        tracing::warn!(n, %error, "XMemAllocatePhysicalPages failed");
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
        return 0;
    }
    tracing::debug!(
        n,
        flags = format_args!("{flags:#x}"),
        "XMemAllocatePhysicalPages"
    );
    if census::on() {
        census::add(census::What::Allocs, 1);
        census::add(census::What::AllocPages, n as u64);
    }
    // For the GPU side's in-place census: only a committed section can be
    // opened as a host heap.
    victory_gpu::title_memory_section(handle as usize, size as u64, on_wine());
    if let Some((_, window)) = unified {
        victory_gpu::title_memory_section_window(handle as usize, window);
    }
    let section = Arc::new(Section {
        handle,
        um: unified.map(|u| u.0),
        pages: n,
        // Driver memory: its window is the driver's mapping, all committed.
        window: unified.map_or_else(std::sync::OnceLock::new, |u| std::sync::OnceLock::from(u.1)),
        committed: (0..n.div_ceil(64))
            .map(|_| std::sync::atomic::AtomicU64::new(if unified.is_some() { u64::MAX } else { 0 }))
            .collect(),
    });
    let mut table = page_table_mut();
    let Some(first) = table.take(n) else {
        drop(table);
        // The title keeps 21 bits of a number (`FRAMES`).
        tracing::warn!(n, "XMemAllocatePhysicalPages: out of page numbers");
        // SAFETY: checked non-null. The section (or the driver's pool) goes
        // with `section`.
        unsafe { count.write(0) };
        return 0;
    };
    for index in 0..n {
        let slice = Slice {
            section: section.clone(),
            index,
        };
        table.pages.insert(first + index * FRAMES, slice);
    }
    // Title memory is touched without our locks: a fault there may wait for
    // a mapping call, which takes them.
    drop(table);
    for index in 0..n {
        // SAFETY: the title passes room for `n` page numbers.
        unsafe { pages.add(index).write(first + index * FRAMES) };
    }
    1
}

/// Page numbers count 4 KiB frames, so a 64 KiB page's is a multiple of
/// 16: the title keeps them as 21-bit `number >> 4` and rebuilds
/// them with `<< 4` (128 GiB of pages at most).
const FRAMES: usize = PAGE >> 12;

/// Pages still mapped stay readable through their views until unmapped.
pub extern "system" fn XMemFreePhysicalPages(n: usize, pages: *const usize) -> BOOL {
    if pages.is_null() {
        return 0;
    }
    // SAFETY: the title passes `n` page numbers.
    let numbers = unsafe { std::slice::from_raw_parts(pages, n) }.to_vec();
    if census::on() {
        census::add(census::What::Frees, 1);
        census::add(census::What::FreePages, n as u64);
    }
    let mut table = page_table_mut();
    // Dropped without the lock: the last page of a section unmaps its window.
    let gone: Vec<Slice> = numbers.iter().filter_map(|number| table.pages.remove(number)).collect();
    drop(table);
    drop(gone);
    1
}

/// A view of our own on consecutive slices of one section, committed and
/// writable, unmapped when dropped.
struct View {
    at: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl View {
    /// Maps `n` slices from `slice` on.
    fn map(slice: &Slice, n: usize) -> Option<View> {
        use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, MapViewOfFile};
        let (offset, len) = ((slice.index * PAGE) as u64, n * PAGE);
        // SAFETY: slices of a section we own; the view is ours until dropped.
        let at = unsafe {
            MapViewOfFile(
                slice.section.handle,
                FILE_MAP_WRITE,
                (offset >> 32) as u32,
                offset as u32,
                len,
            )
        };
        if at.Value.is_null() {
            tracing::warn!(error = %std::io::Error::last_os_error(), n, "physical pages not mapped for a write");
            return None;
        }
        let view = View { at, len };
        if !commit(at.Value as usize, len) {
            tracing::warn!(error = %std::io::Error::last_os_error(), n, "physical pages not committed for a write");
            return None;
        }
        Some(view)
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the view holds `len` committed read-write bytes, ours
        // alone while `self` lives (other views of the slices only alias
        // them, as the console's do).
        unsafe { std::slice::from_raw_parts_mut(self.at.Value.cast(), self.len) }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Memory::UnmapViewOfFile;
        // SAFETY: our view.
        unsafe { UnmapViewOfFile(self.at) };
    }
}

/// The pages behind bytes `[offset, offset + len)` of `pages` (64 KiB
/// each), as runs of consecutive slices of one section: each run's first
/// slice and its length in pages. One look at the page table. `None`
/// if a page is unknown or `pages` ends early.
fn runs(pages: &[usize], offset: usize, len: usize) -> Option<Vec<(Slice, usize)>> {
    let end = offset.checked_add(len)?;
    let pages = pages.get(offset / PAGE..end.div_ceil(PAGE))?;
    let table = page_table();
    let mut runs: Vec<(Slice, usize)> = Vec::new();
    for page in pages {
        let Some(slice) = table.pages.get(page) else {
            tracing::warn!(page, offset, len, "a physical page the title does not own (any more)");
            return None;
        };
        match runs.last_mut() {
            Some((first, n))
                if Arc::ptr_eq(&first.section, &slice.section)
                    && slice.index == first.index + *n =>
            {
                *n += 1;
            }
            _ => runs.push((slice.clone(), 1)),
        }
    }
    Some(runs)
}

/// Whether the title owns every page under bytes `[offset, offset + len)`.
pub(crate) fn pages_known(pages: &[usize], offset: usize, len: usize) -> bool {
    let table = page_table();
    pages
        .get(offset / PAGE..(offset + len).div_ceil(PAGE))
        .is_some_and(|pages| pages.iter().all(|page| table.pages.contains_key(page)))
}

/// Where the title sees the pages under bytes `[offset, offset + len)` now,
/// in order (for the streaming trace: whether that changed while a request
/// wrote them).
pub(crate) fn pages_shown(pages: &[usize], offset: usize, len: usize) -> Vec<(usize, usize)> {
    let numbers = pages.get(offset / PAGE..(offset + len).div_ceil(PAGE)).unwrap_or_default();
    let slices: Vec<Slice> = {
        let table = page_table();
        numbers.iter().filter_map(|n| table.pages.get(n)).cloned().collect()
    };
    let shown = SHOWN.read().unwrap_or_else(|e| e.into_inner());
    let mut at: Vec<(usize, usize)> = slices.iter().flat_map(|slice| shown.at(slice)).collect();
    at.sort_unstable();
    at
}

/// Copies `data` into physical pages, from `offset` bytes into the first,
/// whether or not they are mapped anywhere (DirectStorage destinations).
/// One view per run of consecutive pages, not one per page: each view
/// costs a map, a commit and an unmap (which flushes every core's TLB).
/// False if a page is unknown or the host fails.
pub(crate) fn write_physical(pages: &[usize], offset: usize, data: &[u8]) -> bool {
    let Some(runs) = runs(pages, offset, data.len()) else {
        return false;
    };
    let (mut within, mut done) = (offset % PAGE, 0);
    for (slice, n) in &runs {
        let k = (n * PAGE - within).min(data.len() - done);
        if let Some(at) = slice.section.window(slice.index, *n) {
            // SAFETY: committed bytes of the section's view, which `runs`
            // holds; the title's other uses of them race as on the console.
            unsafe { std::ptr::copy_nonoverlapping(data[done..].as_ptr(), (at + within) as *mut u8, k) };
        } else {
            let Some(mut view) = View::map(slice, *n) else {
                return false;
            };
            view.bytes()[within..within + k].copy_from_slice(&data[done..done + k]);
        }
        (within, done) = (0, done + k);
    }
    true
}

/// Bytes `[offset, offset + len)` of physical pages, writable in place
/// until dropped: DirectStorage decodes into it instead of a buffer it
/// would then copy.
pub(crate) struct PageWindow {
    view: Window,
    within: usize,
    len: usize,
}

enum Window {
    /// In the section's own view, which the section holds.
    Kept(usize, #[expect(dead_code, reason = "held for the view")] Arc<Section>),
    Own(View),
}

impl PageWindow {
    pub(crate) fn bytes(&mut self) -> &mut [u8] {
        let (within, len) = (self.within, self.len);
        match &mut self.view {
            // SAFETY: committed bytes of the section's view, ours alone as
            // far as the runtime goes (other views alias them, as the
            // console's do).
            Window::Kept(at, _) => unsafe { std::slice::from_raw_parts_mut((*at + within) as *mut u8, len) },
            Window::Own(view) => &mut view.bytes()[within..within + len],
        }
    }
}

/// A window on bytes `[offset, offset + len)` of `pages` when they are
/// consecutive pages of one allocation (how titles usually hand them out);
/// `None` otherwise (pages of several allocations, out of order, or
/// unknown, or a host failure), which `write_physical` then handles or
/// reports.
pub(crate) fn page_window(pages: &[usize], offset: usize, len: usize) -> Option<PageWindow> {
    let runs = runs(pages, offset, len)?;
    let [(slice, n)] = runs.as_slice() else {
        return None;
    };
    let view = match slice.section.window(slice.index, *n) {
        Some(at) => Window::Kept(at, slice.section.clone()),
        None => Window::Own(View::map(slice, *n)?),
    };
    Some(PageWindow {
        view,
        within: offset % PAGE,
        len,
    })
}

/// The title addresses that show bytes `[offset, offset + len)` of `pages`
/// now, byte for byte, as runs (address, bytes) in address order: a write
/// to the pages through a view of our own ([`page_window`],
/// [`write_physical`]) lands there too, and nothing that watches those
/// addresses sees it. Empty if no view shows them. Byte for byte, not by
/// whole pages: the title packs several small textures into one page and
/// fills each with a request of its own.
pub(crate) fn shown_at(pages: &[usize], offset: usize, len: usize) -> Vec<(usize, usize)> {
    let Some(end) = offset.checked_add(len) else {
        return Vec::new();
    };
    let first = offset / PAGE;
    let Some(touched) = pages.get(first..end.div_ceil(PAGE)) else {
        return Vec::new();
    };
    let slices: Vec<Option<Slice>> = {
        let table = page_table();
        touched.iter().map(|page| table.pages.get(page).cloned()).collect()
    };
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    {
        let shown = SHOWN.read().unwrap_or_else(|e| e.into_inner());
        for (i, slice) in slices.iter().enumerate() {
            let Some(slice) = slice else { continue };
            // The bytes of this page that the write covers.
            let lo = if i == 0 { offset % PAGE } else { 0 };
            let hi = (end - (first + i) * PAGE).min(PAGE);
            pieces.extend(shown.at(slice).into_iter().map(|(at, _)| (at + lo, hi - lo)));
        }
    }
    pieces.sort_unstable();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (at, bytes) in pieces {
        match runs.last_mut() {
            Some((start, n)) if *start + *n == at => *n += bytes,
            _ => runs.push((at, bytes)),
        }
    }
    runs
}

/// DirectStorage has put bytes `[offset, offset + len)` of `pages` into
/// memory, through a view of our own: the GPU side is told where the title
/// sees them, so that what it copied there before they arrived (a texture
/// uploaded when its view was written holds whatever the pages held then)
/// is copied again. Call when the bytes are there.
/// `VICTORY_STREAM_NOTICE=0`: not told; what is then done is
/// `VICTORY_PAGE_WRITES`' to say (`victory_gpu::title_memory_written`).
pub(crate) fn pages_written(pages: &[usize], offset: usize, len: usize) {
    if len == 0 {
        return;
    }
    for (at, bytes) in shown_at(pages, offset, len) {
        if stream_notice() {
            victory_gpu::kernel_will_write(at, bytes);
        } else {
            victory_gpu::title_memory_written(at, bytes, true);
        }
    }
}

/// What the title's mapping calls cost since the last asking, for the
/// streaming log, counted only while that log is on: calls, pages,
/// milliseconds in all, the longest one's and waiting for the lock; the same
/// of the GPU's page-mapping copies ([`map_alias`]; calls and milliseconds);
/// and by system call (unmap, split, map, commit) how many and their
/// milliseconds.
static MAPPING: [std::sync::atomic::AtomicU64; 15] = [const { std::sync::atomic::AtomicU64::new(0) }; 15];

pub(crate) fn map_costs() -> Option<String> {
    let n: [u64; 15] = std::array::from_fn(|i| MAPPING[i].swap(0, Ordering::Relaxed));
    let time = |i: usize| matches!(i, 2 | 3 | 4 | 6 | 8 | 10 | 12 | 14);
    (n[0] + n[5] > 0).then(|| {
        let all: Vec<String> = n
            .iter()
            .enumerate()
            .map(|(i, &n)| if time(i) { n / 1_000_000 } else { n })
            .map(|n| n.to_string())
            .collect();
        all.join("\t")
    })
}

/// The system calls that change a mapping, as [`MAPPING`] counts them.
#[derive(Clone, Copy)]
enum Call {
    Unmap = 7,
    Split = 9,
    Map = 11,
    Commit = 13,
}

/// Runs `f`, a system call, and counts it while the streaming log is on.
fn counted<T>(call: Call, f: impl FnOnce() -> T) -> T {
    if !super::dstorage::stream_log::on() {
        return f();
    }
    let started = std::time::Instant::now();
    let done = f();
    MAPPING[call as usize].fetch_add(1, Ordering::Relaxed);
    MAPPING[call as usize + 1].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    done
}

/// Counts a mapping call when dropped.
struct Costed {
    started: std::time::Instant,
    /// `None`: a copy of mappings.
    pages: Option<usize>,
    waited: u64,
}

impl Costed {
    fn begin(pages: Option<usize>) -> Option<Costed> {
        super::dstorage::stream_log::on().then(|| Costed { started: std::time::Instant::now(), pages, waited: 0 })
    }
}

impl Drop for Costed {
    fn drop(&mut self) {
        let ns = self.started.elapsed().as_nanos() as u64;
        let Some(pages) = self.pages else {
            MAPPING[5].fetch_add(1, Ordering::Relaxed);
            MAPPING[6].fetch_add(ns, Ordering::Relaxed);
            return;
        };
        for (i, n) in [1, pages as u64, ns].into_iter().enumerate() {
            MAPPING[i].fetch_add(n, Ordering::Relaxed);
        }
        MAPPING[3].fetch_max(ns, Ordering::Relaxed);
        MAPPING[4].fetch_add(self.waited, Ordering::Relaxed);
    }
}

/// Whether a mapping change asks the host only for what it needs: no split
/// of a placeholder that is already the view's own, no commit of section
/// pages that are committed (`VICTORY_MAP_LEAN=0`: both every time, as
/// before).
///
/// All of the title's streaming goes through one thread, which maps the
/// pages of a batch and then submits it. Each call waits for the process's
/// one address-space lock, behind the guards' and the driver's: 200 to 400
/// us a page in the world against 10 in a menu, 2 to 4 s of every 5 s of
/// that thread (runs stream-1 and -2; all six stacks taken of it in the
/// opening were in these calls), so that models came as fast as their pages
/// could be mapped. A page took up to four calls (unmap, split, map,
/// commit), twice: the title maps a page into its pool and then has the GPU
/// map it into its tiled heap.
fn lean() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_MAP_LEAN").is_none_or(|v| v != "0"));
    *ON
}

/// The title's streaming thread runs below normal priority, as do sixteen
/// workers of ours when pipelines are made; on the console nothing else
/// wants its core. Called where that thread maps and submits: lifts a
/// thread that is below normal to above it (`VICTORY_STREAM_PRIORITY=0`:
/// left as the title set it).
pub(crate) fn lift_thread() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var_os("VICTORY_STREAM_PRIORITY").is_none_or(|v| v != "0"));
    if !*ON {
        return;
    }
    // SAFETY: plain calls on this thread.
    unsafe {
        let thread = GetCurrentThread();
        if matches!(GetThreadPriority(thread), -2..0) {
            SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }
}

/// Renderer port 1 (`VICTORY_PORT_CONSTANTS=1`; the GPU side's half is
/// `victory_gpu`'s `port`): read here for xmem's part, [`arrange`].
fn port_on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("VICTORY_PORT_CONSTANTS").is_ok_and(|v| v.trim() == "1"));
    *ON
}

/// The title's reservations of 64 KiB pages for 32-bit graphics memory:
/// base and bytes (one, of 185 MB, in the title).
static LOW_RESERVATIONS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Pages given another place in their section so far by [`arrange`], and
/// the times it found a page that was not fresh.
static ARRANGED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Before `pages` are mapped at `base`: if `base` lies in a 32-bit graphics
/// reservation ([`LOW_RESERVATIONS`]) whose pages are all one section of
/// the same size, the page numbers are given the slices of that section in
/// the reservation's address order (each page at its offset in the
/// reservation), so that the reservation becomes one stretch of the section
/// and the GPU side can open it as one heap.
///
/// The title takes all the pages of its 185 MB heap in one call
/// and maps its five pieces in another order than their addresses (run
/// port1-1: "Scattered"). Only fresh slices are exchanged: never mapped,
/// never written (no commit bit), so every page still reads as zeros and
/// which slice a number names is not observable by the title.
fn arrange(base: usize, pages: &[usize]) {
    let Some((first, bytes)) = LOW_RESERVATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .copied()
        .find(|&(at, len)| at <= base && base + pages.len() * PAGE <= at + len)
    else {
        return;
    };
    let mut table = page_table_mut();
    let Some(section) = pages.first().and_then(|p| table.pages.get(p)).map(|s| s.section.clone()) else {
        return;
    };
    if section.pages * PAGE < bytes
        || !pages.iter().all(|p| table.pages.get(p).is_some_and(|s| Arc::ptr_eq(&s.section, &section)))
    {
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 4 {
            tracing::warn!(
                at = format_args!("{base:#x}"),
                pages = pages.len(),
                section_pages = section.pages,
                reservation = bytes / PAGE,
                "renderer port 1: pages mapped into the 32-bit heap are not of one section as big as it: left where they are"
            );
        }
        return;
    }
    let fresh = |index: usize| section.committed[index / 64].load(Ordering::Acquire) >> (index % 64) & 1 == 0;
    // Which number has which slice of the section.
    let mut owner: HashMap<usize, usize> = table
        .pages
        .iter()
        .filter(|(_, s)| Arc::ptr_eq(&s.section, &section))
        .map(|(&number, s)| (s.index, number))
        .collect();
    let mut moved = 0u64;
    for (i, number) in pages.iter().enumerate() {
        let want = (base - first) / PAGE + i;
        let Some(have) = table.pages.get(number).map(|s| s.index) else {
            continue;
        };
        if have == want {
            continue;
        }
        if !fresh(have) || !fresh(want) {
            ARRANGED[1].fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if let Some(other) = owner.get(&want).copied()
            && let Some(slice) = table.pages.get_mut(&other)
        {
            slice.index = have;
            owner.insert(have, other);
        }
        if let Some(slice) = table.pages.get_mut(number) {
            slice.index = want;
        }
        owner.insert(want, *number);
        moved += 1;
    }
    if moved > 0 {
        let all = ARRANGED[0].fetch_add(moved, Ordering::Relaxed) + moved;
        tracing::info!(
            at = format_args!("{base:#x}"),
            pages = pages.len(),
            moved,
            all,
            not_fresh = ARRANGED[1].load(Ordering::Relaxed),
            "renderer port 1: the title's 32-bit graphics pages given their section's slices in address order"
        );
    }
}

/// Maps `n` pages at `address`, in place of what is mapped there; null
/// `pages` unmaps. Returns `address`, or null if a page or the host fails.
pub extern "system" fn XMemMapPhysicalPages(
    address: *mut c_void,
    n: usize,
    pages: *const usize,
) -> *mut c_void {
    let base = address as usize;
    // The GPU arena's views are no placeholders of the title's.
    if arena::touches(base, n * PAGE) {
        arena::refuse_map("XMemMapPhysicalPages", base, n * PAGE);
        return std::ptr::null_mut();
    }
    // Read before any lock is taken: a fault in title memory may wait for
    // the mapping call that holds them.
    // SAFETY: the title passes `n` page numbers, or null.
    let pages = (!pages.is_null()).then(|| unsafe { std::slice::from_raw_parts(pages, n) }.to_vec());
    if census::on() {
        let (calls, count) = if pages.is_some() { (census::What::Maps, census::What::MapPages) } else { (census::What::Unmaps, census::What::UnmapPages) };
        census::add(calls, 1);
        census::add(count, n as u64);
    }
    if port_on()
        && let Some(pages) = &pages
    {
        arrange(base, pages);
    }
    let mut costed = Costed::begin(Some(n));
    static SAID: AtomicU64 = AtomicU64::new(0);
    let _slow = Slow::begin(n, "XMemMapPhysicalPages", &SAID);
    let _called = victory_gpu::timeline::span("the title's XMemMapPhysicalPages");
    let _busy = Busy::begin();
    // Until the pages are mapped again: `unmap` takes whole views away and
    // maps what stays of them again, and a mapped view is a reservation
    // until it is committed. A read of title memory in place must not fall
    // into that gap (`victory_gpu::title_memory_remapping`). Taken before
    // the views, as everywhere: a reader that holds the reading lock may
    // fault into a view kept in the books alone and need the views to make
    // it real ([`soft::materialize_for`]).
    let _changing = victory_gpu::title_memory_remapping();
    let mut physical = physical();
    if let Some(costed) = &mut costed {
        costed.waited = costed.started.elapsed().as_nanos() as u64;
    }
    unmap(&mut physical, base, n * PAGE);
    let Some(pages) = pages else {
        return address;
    };
    let slices: Vec<Option<Slice>> = {
        let table = page_table();
        pages.iter().map(|page| table.pages.get(page).cloned()).collect()
    };
    let mut i = 0;
    while i < n {
        let Some(first) = slices[i].clone() else {
            tracing::warn!(page = pages[i], "XMemMapPhysicalPages: unknown page");
            return std::ptr::null_mut();
        };
        // One view per run of consecutive slices of one section.
        let run = 1 + slices[i + 1..]
            .iter()
            .zip(1..)
            .take_while(|&(slice, k)| {
                slice.as_ref().is_some_and(|s| {
                    Arc::ptr_eq(&s.section, &first.section) && s.index == first.index + k
                })
            })
            .count();
        let at = base + i * PAGE;
        if private_backing(at, run * PAGE, &first, run) {
            i += run;
            continue;
        }
        // Kept in the books alone (`VICTORY_SOFT_VIEWS=pool`), not in
        // renderer port 1's 32-bit heaps; else as below.
        if soft::pool() && !in_low(at, run * PAGE) && soft::note(&mut physical, at, run * PAGE, &first, Some(soft::Soft::NotedPool)) {
            i += run;
            continue;
        }
        // With runs on ([`runs_on`]): a run over several placeholders (the
        // pages were mapped one by one before) is joined or mapped piece by
        // piece, where it was refused.
        let mapped = if runs_on() {
            map_run(&mut physical, at, run * PAGE, first).is_some()
        } else {
            map(&mut physical, at, run * PAGE, first)
        };
        if !mapped {
            return std::ptr::null_mut();
        }
        i += run;
    }
    address
}

/// Renderer port 1 under Wine (`VICTORY_PORT_CONSTANTS=1`): runs of fresh
/// pages mapped into a 32-bit graphics reservation ([`LOW_RESERVATIONS`])
/// get private memory instead of a view of their section. vkd3d-proton
/// opens a heap from an address by giving the pages to the AMD driver as a
/// user pointer, and the driver takes anonymous memory only: on a view of
/// Wine's sections (shared, file-backed memory) the card read nothing of
/// the title's and the picture stayed black. The pages are fresh (never
/// written: zeros), so which memory holds them is not observable; nothing
/// else shows them (the heap's pages are never tile-mapped). Unmapping the
/// range gives the private memory back (`release_private`).
/// `VICTORY_PORT_PRIVATE=0`: views as before.
fn private_backing(at: usize, len: usize, first: &Slice, run: usize) -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        port_on() && on_wine() && std::env::var_os("VICTORY_PORT_PRIVATE").is_none_or(|v| v != "0")
    });
    if !*ON {
        return false;
    }
    let inside = LOW_RESERVATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|&(r, rlen)| r <= at && at + len <= r + rlen);
    let section = &first.section;
    let fresh = (first.index..first.index + run)
        .all(|p| section.committed[p / 64].load(Ordering::Acquire) >> (p % 64) & 1 == 0);
    if !inside || !fresh {
        return false;
    }
    // SAFETY: a placeholder of the title's reservation (`unmap` just left
    // it one), replaced by committed private memory of the same bounds.
    let made = unsafe {
        VirtualAlloc2(
            GetCurrentProcess(),
            at as *const c_void,
            len,
            MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER,
            PAGE_READWRITE,
            std::ptr::null_mut(),
            0,
        )
    };
    if made.is_null() {
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 4 {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                len,
                error = %std::io::Error::last_os_error(),
                "renderer port 1: private memory refused for the 32-bit heap: a view as before"
            );
        }
        return false;
    }
    PRIVATE.lock().unwrap_or_else(|e| e.into_inner()).insert(at, len);
    victory_gpu::title_memory_remapped(at, len);
    victory_gpu::port_private(at, len);
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
        tracing::info!(
            at = format_args!("{at:#x}"),
            len,
            "renderer port 1: pages of the 32-bit heap are private memory (Wine: a heap opens on anonymous memory only)"
        );
    }
    true
}

/// Private memory given by [`private_backing`]: base and bytes.
static PRIVATE: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

/// Gives back the private memory of [`private_backing`] that `[base, base +
/// len)` touches, each allocation whole, as placeholders again.
fn release_private(base: usize, len: usize) {
    let mut private = PRIVATE.lock().unwrap_or_else(|e| e.into_inner());
    if private.is_empty() {
        return;
    }
    let end = base + len;
    let gone: Vec<(usize, usize)> = private
        .range(..end)
        .filter(|&(&at, &n)| at + n > base)
        .map(|(&at, &n)| (at, n))
        .collect();
    for (at, n) in gone {
        private.remove(&at);
        // SAFETY: our own private allocation, back to a placeholder.
        unsafe { VirtualFree(at as *mut c_void, n, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
        victory_gpu::title_memory_remapped(at, n);
        victory_gpu::port_private_gone(at, n);
    }
}

/// One page at each address; null `pages`, or a page number 0, unmaps
/// (the title passes 0 for addresses to clear).
pub extern "system" fn XMemMapPhysicalPagesScatter(
    addresses: *const *mut c_void,
    n: usize,
    pages: *const usize,
) -> BOOL {
    if addresses.is_null() {
        return 0;
    }
    // The GPU arena's views are no placeholders of the title's: the whole
    // call is refused before any page is mapped (the paths below that map
    // many at once do not go through `XMemMapPhysicalPages`).
    // SAFETY: the title passes `n` addresses.
    if let Some(at) = (0..n).map(|i| unsafe { *addresses.add(i) } as usize).find(|&at| arena::touches(at, PAGE)) {
        arena::refuse_map("XMemMapPhysicalPagesScatter", at, n * PAGE);
        return 0;
    }
    lift_thread();
    // (Views kept in the books alone are noted by `XMemMapPhysicalPages`,
    // one call after the other: no system call to stand in line for.)
    if side_by_side() > 1 && n > 1 && !soft::pool() {
        // Read before any lock is taken, as in `XMemMapPhysicalPages`.
        let wanted: Vec<(usize, usize)> = (0..n)
            // SAFETY: the title passes `n` addresses and, unless null, `n` pages.
            .map(|i| unsafe { (*addresses.add(i) as usize, if pages.is_null() { 0 } else { *pages.add(i) }) })
            .collect();
        if wanted.iter().all(|w| w.0 % PAGE == 0) {
            if census::on() {
                census::add(census::What::Scatters, 1);
                census::add(census::What::ScatterPages, n as u64);
            }
            return scatter(&wanted).into();
        }
    } else if runs_on() && n > 1 {
        // As above.
        let wanted: Vec<(usize, usize)> = (0..n)
            // SAFETY: the title passes `n` addresses and, unless null, `n` pages.
            .map(|i| unsafe { (*addresses.add(i) as usize, if pages.is_null() { 0 } else { *pages.add(i) }) })
            .collect();
        if wanted.iter().all(|w| w.0 % PAGE == 0) {
            return scatter_runs(&wanted).into();
        }
    }
    for i in 0..n {
        // SAFETY: the title passes `n` addresses and, unless null, `n` pages.
        let (address, page) = unsafe {
            (
                *addresses.add(i),
                if pages.is_null() || *pages.add(i) == 0 {
                    std::ptr::null()
                } else {
                    pages.add(i)
                },
            )
        };
        if XMemMapPhysicalPages(address, 1, page).is_null() {
            return 0;
        }
    }
    1
}

/// [`XMemMapPhysicalPagesScatter`] with one thread ([`runs_on`]): a run of
/// addresses that follow each other, given pages that follow each other in
/// one section (or all unmapped), is one [`XMemMapPhysicalPages`] of the
/// run, which maps it as one view, in place of one a page. In the list's
/// order, so an address given twice ends as the last one says; false at the
/// first page that is not the title's or that the host refuses, as page by
/// page.
fn scatter_runs(wanted: &[(usize, usize)]) -> bool {
    static SAID: AtomicU64 = AtomicU64::new(0);
    let _slow = Slow::begin(wanted.len(), "XMemMapPhysicalPagesScatter", &SAID);
    // How the pages lie now decides only where the runs are cut:
    // `XMemMapPhysicalPages` looks the pages up again.
    let low: Vec<(usize, usize)> =
        if port_on() { LOW_RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner()).clone() } else { Vec::new() };
    let wants: Vec<Want> = {
        let table = page_table();
        wanted
            .iter()
            .map(|&(at, page)| {
                let low = low.iter().any(|&(r, n)| r <= at && at < r + n);
                match (page, table.pages.get(&page)) {
                    (0, _) => Want { at, place: None, alone: low },
                    (_, Some(slice)) => Want { at, place: Some(place(slice)), alone: low },
                    (_, None) => Want { at, place: None, alone: true },
                }
            })
            .collect()
    };
    for (first, n) in split_runs(&wants, SHORT) {
        let address = wanted[first].0 as *mut c_void;
        let pages: Vec<usize> = wanted[first..first + n].iter().map(|w| w.1).collect();
        // Page 0 unmaps, as one by one.
        let pages = if pages[0] == 0 { std::ptr::null() } else { pages.as_ptr() };
        if XMemMapPhysicalPages(address, n, pages).is_null() {
            return false;
        }
        if n > 1 {
            RUNS[2].fetch_add(n as u64, Ordering::Relaxed);
            RUNS[3].fetch_add(1, Ordering::Relaxed);
        }
    }
    say_runs();
    true
}

/// Maps the physical pages shown at `[from, from + len)` at `to` as well,
/// in place of what `to` shows; `from` 0 unmaps. The GPU's page-mapping
/// copies (`victory_gpu`, queue `CopyPageMappingsBatchX`):
/// the title maps pages into a pool view, then has the GPU map them into its tiled
/// heap. A view a run of source pages that follow each other in one section
/// ([`runs_on`]; page by page with it off); false if a source page is not
/// mapped physical memory.
pub fn map_alias(to: u64, from: u64, len: u64) -> bool {
    alias_soft(to, from, len, soft::copies())
}

/// [`map_alias`]; `soft`: the views are kept in the books alone
/// ([`soft::copies`]).
fn alias_soft(to: u64, from: u64, len: u64, soft: bool) -> bool {
    let (to, from, len) = (to as usize, from as usize, len as usize);
    // As in `XMemMapPhysicalPages`: nothing is mapped into the GPU arena.
    if arena::touches(to, len) {
        arena::refuse_map("map_alias", to, len);
        return false;
    }
    if census::on() {
        census::add(census::What::Aliases, 1);
        census::add(census::What::AliasPages, (len / PAGE) as u64);
    }
    let _costed = Costed::begin(None);
    static SAID: AtomicU64 = AtomicU64::new(0);
    let _slow = Slow::begin(len / PAGE, "map_alias", &SAID);
    let _busy = Busy::begin();
    // As in `XMemMapPhysicalPages`: no read in place meets the gap (taken
    // before the views, as there).
    let _changing = victory_gpu::title_memory_remapping();
    let mut physical = physical();
    unmap(&mut physical, to, len);
    // Kept in the books alone (`VICTORY_SOFT_VIEWS=copies`), a page each
    // (each page's own placeholder after the first time, so no call at
    // all), never in renderer port 1's 32-bit heaps. A page that cannot be
    // noted is mapped as before.
    if from != 0 && soft && !in_low(to, len) {
        for k in (0..len).step_by(PAGE) {
            let Some(slice) = physical.slice_at(from + k) else {
                return false;
            };
            if !soft::note(&mut physical, to + k, PAGE, &slice, Some(soft::Soft::NotedCopies)) && !map(&mut physical, to + k, PAGE, slice) {
                return false;
            }
        }
        return true;
    }
    if from != 0 && runs_on() && !in_low(to, len) {
        // Each run's source pages are read just before it is mapped, as a
        // page at a time read each: a source page in the range itself shows
        // what the runs before mapped there, and one a run would map is
        // unmapped yet, which ends the run before it.
        let mut k = 0;
        while k < len {
            let Some(slice) = physical.slice_at(from + k) else {
                return false;
            };
            let first = Want { at: to + k, place: Some(place(&slice)), alone: false };
            let mut run = 1;
            while k + run * PAGE < len {
                let Some(next) = physical.slice_at(from + k + run * PAGE) else {
                    break;
                };
                let next = Want { at: to + k + run * PAGE, place: Some(place(&next)), alone: false };
                if !joins(&first, run, &next, SHORT) {
                    break;
                }
                run += 1;
            }
            let Some(views) = map_run(&mut physical, to + k, run * PAGE, slice) else {
                return false;
            };
            RUNS[0].fetch_add(run as u64, Ordering::Relaxed);
            RUNS[1].fetch_add(views as u64, Ordering::Relaxed);
            k += run * PAGE;
        }
        say_runs();
        return true;
    }
    for k in (0..len).step_by(PAGE) {
        if from == 0 {
            break;
        }
        let at = from + k;
        let Some(slice) = physical.slice_at(at) else {
            return false;
        };
        if !map(&mut physical, to + k, PAGE, slice) {
            return false;
        }
    }
    true
}

/// [`map_alias`] of many ranges, in order.
pub fn map_aliases(ranges: &[(u64, u64, u64)]) -> bool {
    let _costed = Costed::begin(None);
    // As in `map_alias`, for the whole batch before any of it is mapped.
    if let Some(&(to, _, len)) = ranges.iter().find(|r| arena::touches(r.0 as usize, r.2 as usize)) {
        arena::refuse_map("map_alias", to as usize, len as usize);
        return false;
    }
    lift_thread();
    // (Views kept in the books alone are noted one after the other: no
    // system call to stand in line for.)
    if side_by_side() <= 1 || soft::copies() {
        return ranges.iter().all(|&(to, from, len)| map_alias(to, from, len));
    }
    // By the page: the address, and the one whose page it is to show.
    let pages: Vec<(usize, Option<usize>)> = ranges
        .iter()
        .flat_map(|&(to, from, len)| {
            (0..len as usize).step_by(PAGE).map(move |k| (to as usize + k, (from != 0).then_some(from as usize + k)))
        })
        .collect();
    if pages.iter().any(|p| p.0 % PAGE != 0 || p.1.is_some_and(|from| from % PAGE != 0)) {
        return ranges.iter().all(|&(to, from, len)| map_alias(to, from, len));
    }
    let mut ok = true;
    let mut at = 0;
    while at < pages.len() {
        let _busy = Busy::begin();
        let _changing = victory_gpu::title_memory_remapping();
        let mut physical = physical();
        let mut ops: Vec<Op> = Vec::new();
        let mut touched = std::collections::HashSet::new();
        for &(to, from) in &pages[at..] {
            // A page the group changes already, or one it would be mapped
            // from: after it.
            if ops.len() == GROUP || touched.contains(&to) || from.is_some_and(|from| touched.contains(&from)) {
                break;
            }
            let slice = from.map(|from| physical.slice_at(from));
            ok &= !matches!(slice, Some(None));
            touched.insert(to);
            ops.push(Op::new(to, slice.flatten()));
            at += 1;
        }
        ok &= change(&mut physical, ops);
    }
    ok
}

/// Maps (page number not 0) or unmaps each address; false if a page is not
/// the title's or the host refuses one.
fn scatter(wanted: &[(usize, usize)]) -> bool {
    let mut ok = true;
    let mut at = 0;
    while at < wanted.len() {
        let _busy = Busy::begin();
        let mut costed = Costed::begin(None);
        let mut ops: Vec<Op> = Vec::new();
        let _changing = victory_gpu::title_memory_remapping();
        let mut physical = physical();
        if let Some(costed) = &mut costed {
            costed.waited = costed.started.elapsed().as_nanos() as u64;
        }
        {
            let table = page_table();
            let mut touched = std::collections::HashSet::new();
            for &(to, page) in &wanted[at..] {
                if ops.len() == GROUP || !touched.insert(to) {
                    break;
                }
                let slice = table.pages.get(&page).cloned();
                if page != 0 && slice.is_none() {
                    tracing::warn!(page, "XMemMapPhysicalPagesScatter: unknown page");
                    ok = false;
                }
                ops.push(Op::new(to, slice));
                at += 1;
            }
        }
        if let Some(costed) = &mut costed {
            costed.pages = Some(ops.len());
        }
        ok &= change(&mut physical, ops);
    }
    ok
}

/// Pages changed under the locks at once.
const GROUP: usize = 64;

/// How many threads map a group of pages side by side (`VICTORY_MAP_THREADS`;
/// 8 unless set; 1: the caller alone, a page after the other; `auto`: 1 while
/// mapping takes little of the time, [`WIDE`] while the title streams as fast
/// as its pages are mapped, [`Busy`]).
///
/// shortcut: `auto` is not the default. The intro's diner was there in time
/// with it (one run, textures-d3), but in the dorm, where each call takes 0.3
/// ms of something that only one at a time gets (until a step of the mission,
/// after which it takes 0.01), 16 threads map no more pages than one, and the
/// groups hold the mapping lock: 260 ms a frame against 125 (textures-d4, -d2).
///
/// Mapping and unmapping a view wait for a lock that every protection change
/// of a view takes too, and our guards make 100,000 of those a second, from
/// many threads, in the world: 0.2 to 4 ms a page. One thread stands in that
/// queue once at a time. In a bench (60,000 views, five threads changing
/// protections) one thread mapped 1,500 pages a second, eight 30,000.
fn side_by_side() -> usize {
    // Diagnostics: 1 and 8 by turns.
    #[cfg(all(windows, feature = "diagnostics"))]
    if let Some(on) = victory_gpu::switched("VICTORY_MAP_THREADS") {
        return if on { 8 } else { 1 };
    }
    match asked_threads() {
        Some(n) => n,
        None if BUSY.2.load(Ordering::Relaxed) => WIDE,
        None => 1,
    }
}

/// Threads while the title streams fast: they stand in the host's queue side
/// by side, each for a millisecond or two a page in the world's first seconds.
const WIDE: usize = 16;

/// `VICTORY_MAP_THREADS` as a number; `None`: by how much there is to map.
fn asked_threads() -> Option<usize> {
    static ASKED: LazyLock<Option<usize>> = LazyLock::new(|| {
        match std::env::var("VICTORY_MAP_THREADS") {
            Ok(v) if v.trim() == "auto" => None,
            v => Some(v.ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8).clamp(1, 32)),
        }
    });
    *ASKED
}

/// Of the window under way: when it began, the nanoseconds spent mapping in
/// it; and whether the last one was busy.
static BUSY: (Mutex<Option<std::time::Instant>>, AtomicU64, std::sync::atomic::AtomicBool) =
    (Mutex::new(None), AtomicU64::new(0), std::sync::atomic::AtomicBool::new(false));

/// Counts the time a mapping call of the title's takes, as long as it lives.
/// More than a quarter of a window, and the calls are what loading waits for
/// (one thread of the title's makes them); less than a twentieth, they are
/// not any more.
struct Busy(std::time::Instant);

impl Busy {
    fn begin() -> Busy {
        Busy(std::time::Instant::now())
    }
}

/// Whether mapping is busy after a window of `window` with `spent` in it.
fn busy_after(was: bool, spent: std::time::Duration, window: std::time::Duration) -> bool {
    spent * if was { 20 } else { 4 } > window
}

impl Drop for Busy {
    fn drop(&mut self) {
        const WINDOW: std::time::Duration = std::time::Duration::from_millis(250);
        let now = std::time::Instant::now();
        let all = BUSY.1.fetch_add((now - self.0).as_nanos() as u64, Ordering::Relaxed) + (now - self.0).as_nanos() as u64;
        let mut began = BUSY.0.lock().unwrap_or_else(|e| e.into_inner());
        let window = now - *began.get_or_insert(self.0);
        if window < WINDOW {
            return;
        }
        *began = Some(now);
        BUSY.1.store(0, Ordering::Relaxed);
        let was = BUSY.2.load(Ordering::Relaxed);
        let is = busy_after(was, std::time::Duration::from_nanos(all), window);
        if was != is {
            BUSY.2.store(is, Ordering::Relaxed);
            static SAID: AtomicU64 = AtomicU64::new(0);
            if asked_threads().is_none() && SAID.fetch_add(1, Ordering::Relaxed) < 200 {
                tracing::info!(
                    "title pages are mapped by {} (VICTORY_MAP_THREADS): {:.0} ms of the last {:.0} ms went into mapping calls",
                    if is { "several threads" } else { "the caller alone" },
                    all as f64 / 1e6,
                    window.as_secs_f64() * 1e3
                );
            }
        }
    }
}

/// A page of address space to unmap and, with a slice, map anew.
struct Op {
    at: usize,
    slice: Option<Slice>,
    /// What is there to unmap is driver memory ([`hide`]).
    had_unified: bool,
    /// A view of this page alone is there, to be unmapped.
    had: bool,
    /// The placeholder is the page's own (or will be, after the unmapping).
    own: bool,
}

impl Op {
    fn new(at: usize, slice: Option<Slice>) -> Op {
        Op { at, slice, had_unified: false, had: false, own: false }
    }

    /// The system calls; whether the host did as asked.
    fn run(&self) -> bool {
        if self.had {
            let gone = counted(Call::Unmap, || hide(self.at, PAGE, self.had_unified));
            if !gone {
                return false;
            }
        }
        let Some(slice) = &self.slice else {
            return true;
        };
        show(self.at, PAGE, slice, self.own)
    }
}

/// Whether [`change`] passes over a page asked to show what it shows
/// already (`VICTORY_MAP_SAME=1`; off unless asked for; `VICTORY_AB` turns it
/// on and off while the title runs, release builds too). Idea from
/// eikkapine/victory-amd (RAZDA4A-XEN dev).
fn map_same() -> bool {
    static BIT: std::sync::OnceLock<Result<bool, u32>> = std::sync::OnceLock::new();
    match BIT.get_or_init(|| match victory_gpu::live_bit("VICTORY_MAP_SAME") {
        Some(bit) => Err(bit),
        None => Ok(std::env::var_os("VICTORY_MAP_SAME").is_some_and(|v| v != "0")),
    }) {
        Ok(on) => *on,
        Err(bit) => victory_gpu::live_on(*bit),
    }
}

/// Pages [`change`] was asked to show what they showed already: passed over
/// ([`map_same`] on), and mapped again (off).
static SAME: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Logs [`SAME`] every 10 s or so while there is something to say.
fn same_said() {
    static LAST: Mutex<Option<(std::time::Instant, [u64; 2])>> = Mutex::new(None);
    let Ok(mut last) = LAST.try_lock() else {
        return;
    };
    let now = std::time::Instant::now();
    let n: [u64; 2] = std::array::from_fn(|i| SAME[i].load(Ordering::Relaxed));
    let (when, before) = last.get_or_insert((now, [0; 2]));
    let seconds = (now - *when).as_secs_f64();
    if seconds < 10.0 {
        return;
    }
    let since = [n[0] - before[0], n[1] - before[1]];
    *last = Some((now, n));
    tracing::info!(
        "xmem: pages asked to show what they showed already, last {seconds:.0} s: {} passed over, {} mapped again (VICTORY_MAP_SAME); {} and {} in all",
        since[0],
        since[1],
        n[0],
        n[1]
    );
}

/// Does `ops`, each of another page, side by side: first what is noted of
/// the pages goes, then the system calls, then what is there now is noted.
/// With [`PHYSICAL`] and the change of mapping (`title_memory_remapping`)
/// held.
fn change(physical: &mut Physical, mut ops: Vec<Op>) -> bool {
    // A page asked to show the page of the section it shows already, as a
    // view of its own: unmapping and mapping it again changes nothing the
    // title can read, but costs two system calls (wineserver requests under
    // Wine), makes the page read-write again (its write guards are lost and
    // come back by faults) and tells the GPU side it was unmapped. A soft
    // view that matches is as good: it stays in the books as it is.
    let before = ops.len();
    let skip = map_same();
    ops.retain(|op| {
        let Some(want) = &op.slice else { return true };
        let same = matches!(physical.views.get(&op.at),
            Some((PAGE, have)) if Arc::ptr_eq(&have.section, &want.section) && have.index == want.index);
        if same && !skip {
            SAME[1].fetch_add(1, Ordering::Relaxed);
        }
        !(same && skip)
    });
    if skip && ops.len() < before {
        SAME[0].fetch_add((before - ops.len()) as u64, Ordering::Relaxed);
    }
    same_said();
    if ops.is_empty() {
        return true;
    }
    for op in &mut ops {
        let there = physical
            .views
            .range(..=op.at)
            .next_back()
            .filter(|(base, view)| op.at < **base + view.0)
            .map(|(base, view)| (*base, view.0));
        match there {
            Some((base, PAGE)) if base == op.at => {
                if let Some((size, slice)) = physical.views.remove(&op.at) {
                    shown_mut().forget(op.at, size, &slice);
                    op.had_unified = slice.section.um.is_some();
                }
                victory_gpu::title_memory_unmapping(op.at, PAGE);
                physical.holes.remove(&op.at);
                if soft::gone(op.at) {
                    // Only in our books: its own placeholder is there.
                    if op.slice.is_none() {
                        physical.holes.insert(op.at, PAGE);
                    }
                    op.own = true;
                    continue;
                }
                (op.had, op.own) = (true, lean());
            }
            // Part of a larger view.
            Some(_) => {
                unmap(physical, op.at, PAGE);
            }
            None => {}
        }
        if op.had {
            continue;
        }
        op.own = physical.holes.remove(&op.at) == Some(PAGE) && lean();
        if op.slice.is_some() && !op.own {
            // Cut out of a larger placeholder here, not side by side: a
            // thread that maps a piece while others cut the same one can
            // fail.
            split(op.at, PAGE);
            op.own = true;
        }
    }
    let done = pool::all(ops);
    let mut ok = true;
    for (op, done) in done {
        match op.slice {
            Some(slice) if done => {
                // As in `map`.
                shown_mut().note(op.at, PAGE, &slice);
                victory_gpu::title_memory_remapped(op.at, PAGE);
                victory_gpu::title_memory_view(op.at, PAGE, slice.section.handle as usize, (slice.index * PAGE) as u64);
                physical.views.insert(op.at, (PAGE, slice));
            }
            None if op.had && done => {
                physical.holes.insert(op.at, PAGE);
            }
            _ => ok &= done,
        }
    }
    ok
}

/// The threads that do the system calls of [`change`].
mod pool {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    use super::{Op, side_by_side};

    struct Batch {
        ops: Vec<(Op, AtomicBool)>,
        next: AtomicUsize,
        /// Ops not done yet.
        left: AtomicUsize,
        over: (Mutex<bool>, Condvar),
    }

    impl Batch {
        /// Does ops until none is left to begin.
        fn work(&self) {
            loop {
                let i = self.next.fetch_add(1, Ordering::Relaxed);
                let Some((op, done)) = self.ops.get(i) else {
                    return;
                };
                done.store(op.run(), Ordering::Release);
                if self.left.fetch_sub(1, Ordering::AcqRel) == 1 {
                    *self.over.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    self.over.1.notify_all();
                }
            }
        }
    }

    struct Pool {
        batches: Mutex<VecDeque<Arc<Batch>>>,
        more: Condvar,
    }

    fn pool() -> &'static Pool {
        static POOL: OnceLock<Pool> = OnceLock::new();
        static STARTED: std::sync::Once = std::sync::Once::new();
        let pool = POOL.get_or_init(|| Pool { batches: Mutex::default(), more: Condvar::new() });
        STARTED.call_once(|| {
            let started = (1..super::asked_threads().unwrap_or(super::WIDE).max(side_by_side()))
                .filter(|i| std::thread::Builder::new().name(format!("mapping {i}")).spawn(|| serve(pool)).is_ok())
                .count();
            tracing::info!(started, "threads that map pages side by side (VICTORY_MAP_THREADS=1: none)");
        });
        pool
    }

    fn serve(pool: &Pool) {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        // SAFETY: a plain call on our own thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
        let mut batches = pool.batches.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let Some(batch) = batches.front().cloned() else {
                batches = pool.more.wait(batches).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            if batch.next.load(Ordering::Relaxed) >= batch.ops.len() {
                // All begun: nobody needs to see it any more.
                if batches.front().is_some_and(|b| Arc::ptr_eq(b, &batch)) {
                    batches.pop_front();
                }
                continue;
            }
            drop(batches);
            batch.work();
            batches = pool.batches.lock().unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Runs `ops`; each with whether the host did it.
    pub(super) fn all(ops: Vec<Op>) -> Vec<(Op, bool)> {
        // Waking the others takes longer than a few quick calls.
        if ops.len() < 3 {
            return ops
                .into_iter()
                .map(|op| {
                    let done = op.run();
                    (op, done)
                })
                .collect();
        }
        let n = ops.len();
        let batch = Arc::new(Batch {
            ops: ops.into_iter().map(|op| (op, AtomicBool::new(false))).collect(),
            next: AtomicUsize::new(0),
            left: AtomicUsize::new(n),
            over: Default::default(),
        });
        let pool = pool();
        pool.batches.lock().unwrap_or_else(|e| e.into_inner()).push_back(batch.clone());
        if n > side_by_side() {
            pool.more.notify_all();
        } else {
            (1..n).for_each(|_| pool.more.notify_one());
        }
        batch.work();
        let mut over = batch.over.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*over {
            over = batch.over.1.wait(over).unwrap_or_else(|e| e.into_inner());
        }
        drop(over);
        // No worker changes it any more (one may still hold it for a moment).
        batch
            .ops
            .iter()
            .map(|(op, done)| {
                let op = Op { at: op.at, slice: op.slice.clone(), had_unified: op.had_unified, had: op.had, own: op.own };
                (op, done.load(Ordering::Acquire))
            })
            .collect()
    }
}

/// Maps `slice` and the slices after it over `[base, base + len)`, which
/// must lie in one placeholder.
fn map(physical: &mut Physical, base: usize, len: usize, slice: Slice) -> bool {
    map_with(physical, base, len, slice, true)
}

/// [`map`]; `warn` as in [`show_with`].
fn map_with(physical: &mut Physical, base: usize, len: usize, slice: Slice, warn: bool) -> bool {
    let own = physical.holes.remove(&base) == Some(len) && lean();
    if !show_with(base, len, &slice, own, warn) {
        return false;
    }
    // Noted before the GPU side is told: bytes DirectStorage put in earlier,
    // without notice at these addresses ([`pages_written`]), are there by
    // the time the copies of them go.
    shown_mut().note(base, len, &slice);
    // New contents, read-write: the GPU side's copies no longer guard it.
    victory_gpu::title_memory_remapped(base, len);
    // What the range shows now, for the GPU side's in-place census.
    victory_gpu::title_memory_view(base, len, slice.section.handle as usize, (slice.index * PAGE) as u64);
    physical.views.insert(base, (len, slice));
    true
}

/// Whether runs of pages that follow each other in the address space and in
/// one section are mapped as one view (`VICTORY_MAP_RUNS=0`: a view a page
/// in the GPU's page-mapping copies and the one-thread scatter, as before).
///
/// Under Wine every mapping call goes through the wineserver, one at a time
/// for the whole process; the title's pools are laid out in runs, and a
/// copy of mappings of thousands of pages took a call (or two, with the
/// split) a page. From gleaf-6/VIctory-7900XTX-'s `map_alias` and
/// `scatter`.
fn runs_on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_MAP_RUNS").is_none_or(|v| v != "0"));
    *ON
}

/// One entry of a list of mappings, as run splitting sees it: the address,
/// the section (by pointer) and page it is to show (`None`: unmapped), and
/// whether it must stay a call of its own (renderer port 1's 32-bit heap,
/// a page that is not the title's).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Want {
    at: usize,
    place: Option<(usize, usize)>,
    alone: bool,
}

/// Whether `next` continues the run that `first` begins, `k` pages on: the
/// next address and the next page of the same section (or unmapped both),
/// and the run not yet `cap` pages long.
fn joins(first: &Want, k: usize, next: &Want, cap: usize) -> bool {
    k < cap
        && !first.alone
        && !next.alone
        && first.at.checked_add(k * PAGE) == Some(next.at)
        && match (first.place, next.place) {
            (None, None) => true,
            (Some((s, i)), Some((t, j))) => s == t && i.checked_add(k) == Some(j),
            _ => false,
        }
}

/// `wants` cut into runs ([`joins`]), in order: first entry and length.
fn split_runs(wants: &[Want], cap: usize) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < wants.len() {
        let n = 1 + (1..wants.len() - i).take_while(|&k| joins(&wants[i], k, &wants[i + k], cap)).count();
        runs.push((i, n));
        i += n;
    }
    runs
}

/// The section of `slice` and its page, for [`Want::place`].
fn place(slice: &Slice) -> (usize, usize) {
    (Arc::as_ptr(&slice.section) as usize, slice.index)
}

/// Whether `[at, at + len)` touches one of renderer port 1's 32-bit heaps
/// ([`LOW_RESERVATIONS`]; only with the port on): there pages keep a call,
/// and private memory, of their own each as before.
fn in_low(at: usize, len: usize) -> bool {
    port_on()
        && LOW_RESERVATIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|&(r, n)| at < r + n && r < at + len.max(1))
}

/// How `[base, base + len)` lies in placeholders as far as `holes` knows
/// (no view is mapped in it): address, bytes, and whether the piece is a
/// placeholder of exactly that size. A piece that is not lies in one
/// placeholder as far as anything here knows (the title's reservation, or
/// what an unmapping left of a view that reached past it).
fn pieces(holes: &HashMap<usize, usize>, base: usize, len: usize) -> Vec<(usize, usize, bool)> {
    let end = base + len;
    let mut out = Vec::new();
    let mut at = base;
    while at < end {
        match holes.get(&at) {
            Some(&n) if n > 0 && at + n <= end => {
                out.push((at, n, true));
                at += n;
            }
            // A placeholder reaching past the range: the rest is in it.
            Some(&n) if n > 0 => {
                out.push((at, end - at, false));
                at = end;
            }
            _ => {
                let mut next = (at + PAGE).min(end);
                while next < end && !holes.contains_key(&next) {
                    next = (next + PAGE).min(end);
                }
                out.push((at, next - at, false));
                at = next;
            }
        }
    }
    out
}

/// Of the runs mapped as one ([`runs_on`]): pages and views of the GPU's
/// page-mapping copies; pages and calls of the one-thread scatter;
/// placeholders joined for a run; runs mapped piece by piece or page by
/// page after all.
static RUNS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// The line of [`RUNS`], at most every ten seconds while runs are mapped.
fn say_runs() {
    static START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = START.elapsed().as_millis() as u64 + 10_000;
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let n: [u64; 6] = std::array::from_fn(|i| RUNS[i].load(Ordering::Relaxed));
    tracing::info!(
        alias_pages = n[0],
        alias_views = n[1],
        scatter_pages = n[2],
        scatter_calls = n[3],
        saved = n[0].saturating_sub(n[1]) + n[2].saturating_sub(n[3]),
        joined = n[4],
        piecewise = n[5],
        "page runs mapped as one view (VICTORY_MAP_RUNS): map calls saved since the start"
    );
}

/// Maps a run of `slice` and the slices after it over `[base, base + len)`,
/// where nothing is mapped: one view if the range is one placeholder, or
/// its placeholders can be joined; otherwise a view a placeholder, and a
/// page at a time where even that is refused (what was done before runs).
/// How many views, or `None` if a page could not be mapped.
fn map_run(physical: &mut Physical, base: usize, len: usize, slice: Slice) -> Option<usize> {
    const MEM_COALESCE_PLACEHOLDERS: u32 = 1;
    if len <= PAGE {
        return map(physical, base, len, slice).then_some(1);
    }
    let at = |to: usize| Slice { index: slice.index + (to - base) / PAGE, section: slice.section.clone() };
    let by_pages = |physical: &mut Physical, from: usize, n: usize| -> Option<usize> {
        RUNS[5].fetch_add(1, Ordering::Relaxed);
        (from..from + n).step_by(PAGE).all(|to| map(physical, to, PAGE, at(to))).then_some(n.div_ceil(PAGE))
    };
    let parts = pieces(&physical.holes, base, len);
    if parts.len() > 2 && parts.iter().all(|p| p.2) && lean() {
        // Placeholders that views of their own left, side by side: joined,
        // then one view. The host refuses when they come from more than one
        // reservation; then each is mapped as it is.
        // SAFETY: acts only on placeholders, exactly the ones in the range.
        let joined = counted(Call::Split, || unsafe {
            VirtualFree(base as *mut c_void, len, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS)
        }) != 0;
        if joined {
            RUNS[4].fetch_add(1, Ordering::Relaxed);
            for p in &parts {
                physical.holes.remove(&p.0);
            }
            physical.holes.insert(base, len);
            if map_with(physical, base, len, slice.clone(), false) {
                return Some(1);
            }
            return by_pages(physical, base, len);
        }
    }
    let mut views = 0;
    for (to, n, _) in parts {
        views += if map_with(physical, to, n, at(to), false) { 1 } else { by_pages(physical, to, n)? };
    }
    Some(views)
}

/// Logs a page mapping call that took long, or mapped many pages, when
/// dropped: the first sixteen of each kind (from gleaf-6/VIctory-7900XTX-).
struct Slow {
    began: std::time::Instant,
    pages: usize,
    what: &'static str,
    said: &'static AtomicU64,
}

impl Slow {
    fn begin(pages: usize, what: &'static str, said: &'static AtomicU64) -> Slow {
        Slow { began: std::time::Instant::now(), pages, what, said }
    }
}

impl Drop for Slow {
    fn drop(&mut self) {
        let elapsed = self.began.elapsed();
        if (elapsed.as_millis() >= 5 || self.pages >= 256) && self.said.fetch_add(1, Ordering::Relaxed) < 16 {
            tracing::info!(
                what = self.what,
                pages = self.pages,
                ms = elapsed.as_secs_f64() * 1000.0,
                runs = runs_on(),
                "a long page mapping call"
            );
        }
    }
}

/// Cuts `[base, base + len)` out of the placeholder it is in (which fails
/// harmlessly when the range is the whole placeholder).
fn split(base: usize, len: usize) {
    // SAFETY: acts only on a placeholder.
    counted(Call::Split, || unsafe {
        VirtualFree(
            base as *mut c_void,
            len,
            MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
        )
    });
}

/// The system calls of [`map`]; `own`: the placeholder at `base` is `len`
/// long already.
fn show(base: usize, len: usize, slice: &Slice, own: bool) -> bool {
    show_with(base, len, slice, own, true)
}

/// [`show`]; `warn`: a refusal is logged (not when the caller tries
/// another way next, [`map_run`]).
fn show_with(base: usize, len: usize, slice: &Slice, own: bool, warn: bool) -> bool {
    if let Some(id) = slice.section.um {
        return show_unified(base, len, id, slice.index, own);
    }
    let map_view = || {
        // SAFETY: maps the section over a placeholder; acts only on one.
        counted(Call::Map, || unsafe {
            MapViewOfFile3(
                slice.section.handle,
                GetCurrentProcess(),
                base as *const c_void,
                (slice.index * PAGE) as u64,
                len,
                MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            )
        })
    };
    let mut view = if own { map_view() } else { MEMORY_MAPPED_VIEW_ADDRESS { Value: std::ptr::null_mut() } };
    if view.Value as usize != base {
        split(base, len);
        view = map_view();
    }
    if view.Value as usize != base {
        if !warn {
            return false;
        }
        tracing::warn!(
            address = format_args!("{base:#x}"),
            len,
            error = %std::io::Error::last_os_error(),
            "mapping physical pages failed (not a placeholder?)"
        );
        return false;
    }
    if !slice.section.commit_shown(slice.index, base, len) {
        // SAFETY: the view just mapped, back to a placeholder.
        unsafe { UnmapViewOfFile2(GetCurrentProcess(), view, MEM_PRESERVE_PLACEHOLDER) };
        return false;
    }
    // Not driver memory: unified memory leaves it to copies.
    victory_gpu::um::foreign(base, len);
    true
}

/// Commits the section pages a view shows (once per page, whichever view).
fn commit(base: usize, len: usize) -> bool {
    if on_wine() {
        return true; // sections are committed whole there
    }
    // SAFETY: `[base, base + len)` is a view of a reserved section.
    if !unsafe { VirtualAlloc(base as *const c_void, len, MEM_COMMIT, PAGE_READWRITE) }.is_null() {
        return true;
    }
    commit_refused(len, "physical pages", std::io::Error::last_os_error());
    false
}

/// Reports memory the host would not give: at the Windows commit limit to
/// `crashes.log`, since the title usually faults soon after on the null it
/// gets; otherwise as a warning.
fn commit_refused(len: usize, what: &str, error: std::io::Error) {
    if error.raw_os_error() == Some(ERROR_COMMITMENT_LIMIT as i32) {
        let mut info = PERFORMANCE_INFORMATION {
            cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
            ..Default::default()
        };
        // SAFETY: the buffer and size describe a writable PERFORMANCE_INFORMATION.
        let queried = unsafe { K32GetPerformanceInfo(&mut info, info.cb) } != 0;
        victory_loader::log_crash(&commit_limit_message(
            len,
            what,
            &error,
            queried.then_some(&info),
        ));
    } else {
        tracing::warn!(len, %error, "committing {what} failed");
    }
}

fn commit_limit_message(
    len: usize,
    what: &str,
    error: &std::io::Error,
    info: Option<&PERFORMANCE_INFORMATION>,
) -> String {
    let mut message = format!(
        "VIctory: Windows commit limit reached while committing {len} bytes of {what}: {error}.\n"
    );
    if let Some(info) = info {
        use std::fmt::Write;

        let committed = info.CommitTotal * info.PageSize / MIB;
        let limit = info.CommitLimit * info.PageSize / MIB;
        let _ = writeln!(
            message,
            "System commit: {committed} MiB of {limit} MiB in use."
        );
    }
    message.push_str(
        "Close other applications or increase the Windows paging file size, then retry.\n",
    );
    message
}

/// Returns `[base, base + len)` to placeholders; views reaching past it
/// are mapped again outside it.
fn unmap(physical: &mut Physical, base: usize, len: usize) {
    release_private(base, len);
    // No bytes: no view to return. The search below would still find the
    // view holding `base` and cut it in two there, and its range of views
    // starting inside would run backwards (which `BTreeMap` panics on).
    if len == 0 {
        return;
    }
    let end = base + len;
    // Views do not overlap: the one holding `base`, then those starting
    // inside (the GPU's page mappings make one view per page).
    let first = physical
        .views
        .range(..=base)
        .next_back()
        .filter(|(at, (size, _))| *at + size > base)
        .map(|(at, _)| *at);
    let hit: Vec<usize> = first
        .into_iter()
        .chain(physical.views.range(base + 1..end).map(|(at, _)| *at))
        .collect();
    for at in hit {
        let Some((size, slice)) = physical.views.remove(&at) else {
            continue;
        };
        shown_mut().forget(at, size, &slice);
        if at < base || at + size > end {
            // Parts of it stay, and are mapped again below.
            victory_gpu::title_memory_splitting(at, size);
        }
        victory_gpu::title_memory_unmapping(at, size);
        if soft::gone(at) {
            // A view in our books alone ([`soft::note`]): no host view to
            // unmap; its own placeholder is there, and what stays of it
            // stays in the books (or is mapped, where it cannot).
            if at >= base && at + size <= end {
                physical.holes.insert(at, size);
            }
            if at < base && !soft::note(physical, at, base - at, &slice, None) {
                map(physical, at, base - at, slice.clone());
            }
            if at + size > end {
                let rest = Slice { index: slice.index + (end - at) / PAGE, ..slice };
                if !soft::note(physical, end, at + size - end, &rest, None) {
                    map(physical, end, at + size - end, rest);
                }
            }
            continue;
        }
        let gone = counted(Call::Unmap, || hide(at, size, slice.section.um.is_some()));
        if gone && at >= base && at + size <= end {
            physical.holes.insert(at, size);
        }
        if at < base {
            map(physical, at, base - at, slice.clone());
        }
        if at + size > end {
            let index = slice.index + (end - at) / PAGE;
            map(physical, end, at + size - end, Slice { index, ..slice });
        }
    }
}

/// The oldest layout we know; newer titles pass other flag values (Minecraft
/// 0x20000001) and read the same leading fields.
#[repr(C)]
#[derive(Debug, Default)]
pub struct WorkingSet {
    pub title_limit: usize,
    pub title_used: usize,
    pub tools_limit: usize,
    pub tools_used: usize,
    pub stack_used: u32,
    pub physical_pages: u32,
    pub gpu_optimal_limit: usize,
    pub gpu_optimal_used: usize,
    pub tools_gpu_optimal_limit: usize,
    pub tools_gpu_optimal_used: usize,
    pub kernel_pool_used: u32,
    pub kernel_pool_limit: u32,
}

/// The title's budget and our process's commit as what it uses. No tools
/// memory: a retail console.
// shortcut: all fields are filled whatever the flags ask for, and use is
// not split by bandwidth class (GPU-optimal use reads 0); track
// allocations per class if a title budgets from that field.
pub extern "system" fn XMemGetWorkingSetStatistics(_which: u32, out: *mut WorkingSet) -> BOOL {
    if out.is_null() {
        return 0;
    }
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    let (gpu_optimal, standard) = victory_gpu::console::current().title_memory();
    let stats = WorkingSet {
        title_limit: gpu_optimal + standard - TRANSFERRED.load(Ordering::Relaxed),
        title_used: counters.PagefileUsage,
        gpu_optimal_limit: gpu_optimal,
        ..Default::default()
    };
    // What the title is told, logged at the first asking and at every
    // 1,024th: "used" is all the process has committed, the layer's own
    // memory and the card's included (27 GB in run 60's gameplay against a
    // limit of 13.5 GB). A title that budgets its streaming from these two
    // figures believes it is far over its limit.
    // shortcut: the figure is not yet the title's own memory alone (its
    // heaps and the pages it mapped); count those if this line shows the
    // title asking.
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let asked = ASKED.fetch_add(1, Ordering::Relaxed);
    if asked.is_multiple_of(1024) {
        tracing::info!(
            asked = asked + 1,
            which = _which,
            limit_mb = stats.title_limit >> 20,
            used_mb = stats.title_used >> 20,
            "the title asks how much memory it uses"
        );
    }
    // SAFETY: checked non-null; the title passes room for the structure.
    unsafe { out.write(stats) };
    1
}

/// Hands title memory (standard, in 2 MiB pages) to the system. The other
/// transfers involve tools memory, which a retail console has none of.
pub extern "system" fn XMemTransferMemory(kind: u32, size: usize) -> BOOL {
    const TITLE_TO_SYSTEM: u32 = 0;
    tracing::info!(kind, size, "XMemTransferMemory");
    if size == 0 {
        return 1;
    }
    let Some(size) = size.checked_next_multiple_of(2 * MIB) else {
        return 0;
    };
    let standard = victory_gpu::console::current().title_memory().1;
    let moved = kind == TITLE_TO_SYSTEM
        && TRANSFERRED
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |t| {
                t.checked_add(size).filter(|&t| t <= standard)
            })
            .is_ok();
    moved.into()
}

/// The title's own `VirtualFree`. What the GPU side noted of the memory goes
/// first: the address may be other memory's the moment it is free.
extern "system" fn title_virtual_free(address: *mut c_void, size: usize, kind: u32) -> BOOL {
    const MEM_COALESCE_PLACEHOLDERS: u32 = 1;
    // The GPU arena's memory is views of ours: answered there, never passed
    // on (a placeholder of its free room must stay ours).
    if arena::holds(address as usize) {
        if census::on() && kind & (MEM_PRESERVE_PLACEHOLDER | MEM_COALESCE_PLACEHOLDERS) == 0 {
            census::freed(address as usize, size, kind);
        }
        return arena::free(address as usize, size, kind);
    }
    // A view kept in the books alone there is a view to the title (whose
    // calls on it then fail as they did), not the placeholder the host has.
    soft::materialize_for(address as usize, size, soft::Touch::TitleCall);
    // Splitting and joining placeholders changes nothing they show.
    if kind & (MEM_PRESERVE_PLACEHOLDER | MEM_COALESCE_PLACEHOLDERS) == 0 {
        if kind & MEM_RELEASE != 0 {
            unback(address as usize);
            victory_gpu::um::span_gone(address as usize);
        }
        victory_gpu::title_memory_freed(address as usize, size);
        if census::on() {
            census::freed(address as usize, size, kind);
        }
    }
    // SAFETY: the title's own arguments.
    unsafe { VirtualFree(address, size, kind) }
}

/// The title's own `VirtualAlloc`: a commit (or reset) at an address in
/// the GPU arena is answered there (its memory is views of ours); anything
/// else goes to the host untouched.
extern "system" fn title_virtual_alloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void {
    if !address.is_null() && arena::holds(address as usize) {
        let protect = match protect & HOST_PROTECTION {
            0 => PAGE_NOACCESS,
            p => p,
        };
        return arena::commit(address as usize, size, kind, protect);
    }
    // As in `title_virtual_free`.
    if !address.is_null() {
        soft::materialize_for(address as usize, size, soft::Touch::TitleCall);
    }
    // Driver-mapped unified memory (`VICTORY_UNIFIED=1`): a plain commit at
    // an address of the host's choosing is driver memory (VIctory-xmem).
    let backed = unified()
        && address.is_null()
        && kind & MEM_COMMIT != 0
        && kind & !(MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH | 0x10_0000) == 0
        && protect == PAGE_READWRITE
        && size >= PAGE;
    if backed {
        let at = allocate_unified(size);
        if !at.is_null() {
            return at;
        }
    }
    // SAFETY: the title's own arguments.
    unsafe { VirtualAlloc(address, size, kind, protect) }
}

/// Reserves (and with `kind`, commits) whole cells of the space driver
/// memory takes (`victory_gpu::um::SPACE`); `low`: below 4 GiB.
fn reserve_unified(size: usize, kind: u32, low: bool) -> *mut c_void {
    let space = victory_gpu::um::SPACE;
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: if low { space.0 } else { 1 << 32 } as *mut c_void,
        HighestEndingAddress: (if low { u32::MAX as usize } else { space.1 - 1 }) as *mut c_void,
        Alignment: victory_gpu::um::CELL,
    };
    let mut parameter = MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // SAFETY: a reservation at an address of the host's choosing; the
    // parameter points at `requirements`, which outlives the call.
    unsafe {
        VirtualAlloc2(
            GetCurrentProcess(),
            std::ptr::null_mut(),
            size.next_multiple_of(victory_gpu::um::CELL),
            kind,
            PAGE_READWRITE,
            &mut parameter,
            1,
        )
    }
}

/// Committed memory of `size` bytes backed by the driver ([`back`]), in a
/// stretch of its own; null if the host refuses.
fn allocate_unified(size: usize) -> *mut c_void {
    let at = reserve_unified(size, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, false);
    if !at.is_null() {
        victory_gpu::title_memory_allocated(at as usize, size);
        victory_gpu::um::span(at as usize, size.next_multiple_of(victory_gpu::um::CELL));
        back(at as usize, size.next_multiple_of(4096), false);
    }
    at
}

pub(crate) fn module() -> HleModule {
    // With views kept in the books alone (`VICTORY_SOFT_VIEWS`), the title's
    // `VirtualQuery` and `VirtualProtect` make such a view real first.
    let asks = [
        crate::HleExport { name: "VirtualQuery", address: soft::title_virtual_query as *const () as usize },
        crate::HleExport { name: "VirtualProtect", address: soft::title_virtual_protect as *const () as usize },
    ];
    HleModule {
        name: "xmem",
        dlls: &["xmem.dll", "kernel32.dll", "kernelbase.dll", "api-ms-win-core-memory-*"],
        exports: soft::asked().then_some(asks).into_iter().flatten().chain([
            crate::HleExport { name: "VirtualFree", address: title_virtual_free as *const () as usize },
            crate::HleExport { name: "VirtualAlloc", address: title_virtual_alloc as *const () as usize },
            hle_export!(XMemAlloc),
            hle_export!(XMemFree),
            hle_export!(XMemAllocDefault),
            hle_export!(XMemFreeDefault),
            hle_export!(XMemIsToolsMemAvailable),
            hle_export!(XMemAllocatePhysicalPages),
            hle_export!(XMemFreePhysicalPages),
            hle_export!(XMemMapPhysicalPages),
            hle_export!(XMemMapPhysicalPagesScatter),
            hle_export!(XMemVirtualAlloc),
            hle_export!(XMemVirtualQuery),
            hle_export!(XMemGetWorkingSetStatistics),
            hle_export!(XMemTransferMemory),
        ])
        .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs join the next address and the next page of one section only,
    /// unmapping with unmapping, never an entry that must stay alone, and
    /// no longer than the cap.
    #[test]
    fn runs_are_cut_where_address_or_page_does_not_follow() {
        let w = |at: usize, place: Option<(usize, usize)>| Want { at: at * PAGE, place, alone: false };
        let wants = [
            w(10, Some((1, 5))),
            w(11, Some((1, 6))),
            w(12, Some((1, 7))),
            // Another section.
            w(13, Some((2, 8))),
            // The next page, not the next address.
            w(15, Some((2, 9))),
            // The next address, not the next page.
            w(16, Some((2, 11))),
            // Unmapped, twice in a row.
            w(17, None),
            w(18, None),
            // Must stay alone.
            Want { at: 19 * PAGE, place: None, alone: true },
            w(20, None),
            // An address that goes back.
            w(19, None),
        ];
        assert_eq!(split_runs(&wants, 64), [(0, 3), (3, 1), (4, 1), (5, 1), (6, 2), (8, 1), (9, 1), (10, 1)]);
        assert_eq!(split_runs(&wants[..3], 2), [(0, 2), (2, 1)]);
        assert_eq!(split_runs(&wants[..3], 1), [(0, 1), (1, 1), (2, 1)]);
        assert!(split_runs(&[], 64).is_empty());
    }

    /// The placeholders a range lies in, from what unmappings left.
    #[test]
    fn a_range_is_cut_into_the_placeholders_views_left() {
        let holes: HashMap<usize, usize> =
            [(PAGE, PAGE), (2 * PAGE, 2 * PAGE), (6 * PAGE, 4 * PAGE)].into_iter().collect();
        assert_eq!(
            pieces(&holes, 0, 8 * PAGE),
            [(0, PAGE, false), (PAGE, PAGE, true), (2 * PAGE, 2 * PAGE, true), (4 * PAGE, 2 * PAGE, false), (6 * PAGE, 2 * PAGE, false)]
        );
        assert_eq!(pieces(&holes, PAGE, 3 * PAGE), [(PAGE, PAGE, true), (2 * PAGE, 2 * PAGE, true)]);
        assert_eq!(pieces(&HashMap::new(), PAGE, 3 * PAGE), [(PAGE, 3 * PAGE, false)]);
    }

    /// Pages mapped and unmapped one at a time leave a placeholder each; a
    /// run over them is still mapped, as one view with runs on, by the
    /// title and by the GPU's copy of mappings.
    #[test]
    fn a_run_over_pages_unmapped_one_by_one_is_one_view() {
        let pages = allocate(4);
        let a = XMemVirtualAlloc(std::ptr::null_mut(), 8 * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE);
        assert!(!a.is_null());
        let at = |k: usize| a.wrapping_byte_add(k * PAGE);
        for k in 0..8 {
            assert_eq!(XMemMapPhysicalPages(at(k), 1, &pages[k % 4]), at(k));
            // SAFETY: mapped read-write.
            unsafe { at(k).cast::<u64>().write(k as u64 % 4 + 1) };
        }
        for k in 0..8 {
            assert_eq!(XMemMapPhysicalPages(at(k), 1, std::ptr::null()), at(k));
        }
        assert_eq!(XMemMapPhysicalPages(at(0), 4, pages.as_ptr()), at(0));
        assert!(map_alias(at(4) as u64, at(0) as u64, (4 * PAGE) as u64));
        // The scatter of a run: the same pages once more, as one call.
        let to: Vec<*mut c_void> = (4..8).map(at).collect();
        assert_eq!(XMemMapPhysicalPagesScatter(to.as_ptr(), 4, pages.as_ptr()), 1);
        for k in 0..8 {
            // SAFETY: mapped read-write.
            assert_eq!(unsafe { at(k).cast::<u64>().read() }, k as u64 % 4 + 1);
        }
        if runs_on() {
            assert_eq!(physical().views.get(&(at(0) as usize)).map(|v| v.0), Some(4 * PAGE));
            if side_by_side() <= 1 {
                assert_eq!(physical().views.get(&(at(4) as usize)).map(|v| v.0), Some(4 * PAGE));
            }
        }
        assert_eq!(XMemMapPhysicalPages(at(0), 8, std::ptr::null()), at(0));
        assert_eq!(XMemFreePhysicalPages(4, pages.as_ptr()), 1);
    }

    fn query(address: *const c_void) -> BasicInformation {
        // SAFETY: plain data; zero is a valid value.
        let mut info: BasicInformation = unsafe { std::mem::zeroed() };
        // SAFETY: a pseudo handle needs no closing.
        let process = unsafe { GetCurrentProcess() };
        assert_eq!(XMemVirtualQuery(process, address, &mut info), 1);
        info
    }

    #[test]
    fn alloc_honours_alignment_and_frees() {
        for (field, align) in [(0, 16), (4, 16), (0xc, 4096), (0x10, 64 * 1024)] {
            let attributes = field << ALIGNMENT_SHIFT | 1 << 29; // a graphics type
            let p = XMemAlloc(100, attributes);
            assert!(!p.is_null());
            assert_eq!(p as usize % align, 0, "field {field:#x}");
            // SAFETY: 100 bytes were allocated.
            unsafe { p.cast::<u8>().write_bytes(0xab, 100) };
            XMemFree(p, attributes);
        }
        let p = XMemAlloc(4096, ALLOC_32BIT);
        assert!(!p.is_null() && (p as usize) < 1 << 32);
        XMemFree(p, ALLOC_32BIT);
    }

    /// Graphics blocks of a page or more get a write-watched reservation of
    /// their own (the GPU side copies only the pages written into their host
    /// copy) and go back to the system when freed; smaller ones, and other
    /// allocators' blocks, come from the host heap as before.
    #[test]
    fn large_graphics_blocks_are_write_watched() {
        use windows_sys::Win32::System::Memory::{GetWriteWatch, MEM_FREE, VirtualQuery};
        // (Off by default: nothing to test without the switch.)
        if !graphics_watched() {
            return;
        }
        let watched = |at: *mut c_void, len: usize| {
            let (mut found, mut count, mut granularity) = (0usize, 1usize, 0u32);
            // SAFETY: room for one answer; no reset.
            unsafe { GetWriteWatch(0, at, len, (&raw mut found).cast(), &mut count, &mut granularity) == 0 }
        };
        let graphics = D3D_ALLOCATOR << 16 | 0x10 << ALIGNMENT_SHIFT;
        let len = 3 * WATCHED_FROM + 100;
        let p = XMemAllocDefault(len, graphics);
        assert!(!p.is_null());
        assert_eq!(p as usize % WATCHED_FROM, 0, "64 KiB aligned");
        assert!(watched(p, len), "write-watched");
        // SAFETY: the bytes just allocated.
        unsafe { p.cast::<u8>().add(len - 1).write_volatile(7) };
        XMemFreeDefault(p, graphics);
        // SAFETY: plain query of an address.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        unsafe { VirtualQuery(p, &mut info, size_of_val(&info)) };
        assert_eq!(info.State, MEM_FREE, "released");
        for (size, attributes) in [(1000, graphics), (len, 0x10 << ALIGNMENT_SHIFT)] {
            let q = XMemAllocDefault(size, attributes);
            assert!(!q.is_null() && !watched(q, size), "{size} bytes, {attributes:#x}: from the heap");
            XMemFreeDefault(q, attributes);
        }
    }

    #[test]
    fn virtual_alloc_meets_console_constraints() {
        const GPU_READ_WRITE: u32 = 0x2000;
        let p = XMemVirtualAlloc(
            std::ptr::null_mut(),
            4 * MIB,
            PAGES_2M | MEM_RESERVE | MEM_COMMIT,
            GRAPHICS | 7 << 12, // 40-bit addresses
            PAGE_READWRITE | GPU_READ_WRITE,
        );
        assert!(!p.is_null());
        assert_eq!(p as usize % (2 * MIB), 0);
        assert!((p as usize) < 1 << 40);
        let info = query(p);
        assert_eq!(info.host.State, MEM_COMMIT);
        assert_eq!(info.host.Protect, PAGE_READWRITE);
        assert_eq!(info.flags & GRAPHICS, GRAPHICS);
        // Write-watched, for the GPU side's copies.
        let (mut found, mut count, mut granularity) = ([0usize; 4], 4, 0);
        // SAFETY: room for `count` addresses.
        let watched = unsafe {
            windows_sys::Win32::System::Memory::GetWriteWatch(
                0,
                p,
                4 * MIB,
                found.as_mut_ptr().cast(),
                &mut count,
                &mut granularity,
            )
        };
        assert_eq!(watched, 0);
        // SAFETY: our own reservation.
        assert_ne!(unsafe { VirtualFree(p, 0, MEM_RELEASE) }, 0);
        assert_eq!(query(p).flags, 0);
        // No address field: above the 32-bit range and below 2^40, where
        // the console keeps it.
        let p = XMemVirtualAlloc(
            std::ptr::null_mut(),
            16 << 30,
            MEM_RESERVE,
            GRAPHICS,
            PAGE_NOACCESS,
        );
        assert!(!p.is_null() && (p as usize) >= 1 << 32, "{p:p}");
        assert!((p as usize) + (16 << 30) <= 1 << 40, "{p:p}");
        // SAFETY: our own reservation.
        assert_ne!(unsafe { VirtualFree(p, 0, MEM_RELEASE) }, 0);
    }

    #[test]
    fn transfers_shrink_the_title_budget() {
        let mut before = WorkingSet::default();
        assert_eq!(XMemGetWorkingSetStatistics(0x2000_0001, &mut before), 1);
        assert!(before.title_used > 0);
        assert_eq!(XMemTransferMemory(0, 128 * MIB - 1), 1);
        assert_eq!(XMemTransferMemory(2, MIB), 0, "no tools memory");
        let standard = victory_gpu::console::current().title_memory().1;
        assert_eq!(XMemTransferMemory(0, standard), 0, "over budget");
        let mut after = WorkingSet::default();
        XMemGetWorkingSetStatistics(0x2000_0001, &mut after);
        assert_eq!(before.title_limit - after.title_limit, 128 * MIB);
    }

    #[test]
    fn statistics_have_the_console_layout() {
        assert_eq!(size_of::<WorkingSet>(), 0x50);
        assert_eq!(size_of::<BasicInformation>(), 0x40);
        assert_eq!(std::mem::offset_of!(WorkingSet, gpu_optimal_limit), 0x28);
    }

    #[test]
    fn commit_limit_report_includes_request_and_system_commit() {
        let error = std::io::Error::from_raw_os_error(ERROR_COMMITMENT_LIMIT as i32);
        let info = PERFORMANCE_INFORMATION {
            CommitTotal: 512,
            CommitLimit: 768,
            PageSize: 4096,
            ..Default::default()
        };
        let report = commit_limit_message(4 * MIB, "physical pages", &error, Some(&info));
        assert!(report.contains("4194304 bytes of physical pages"));
        assert!(report.contains("2 MiB of 3 MiB in use"));
        let fallback = commit_limit_message(4 * MIB, "virtual memory", &error, None);
        assert!(fallback.contains("4194304 bytes of virtual memory"));
        for report in [&report, &fallback] {
            assert!(report.contains("os error 1455"));
            assert!(report.contains("Windows paging file size"));
        }
        assert!(!fallback.contains("System commit:"));
    }

    #[test]
    fn the_32_bit_heap_gets_its_slices_in_address_order() {
        // As the title's heap: a 32-bit reservation of 64 KiB pages, all of
        // its pages from one call, mapped piece by piece in another order.
        // The title's own kind: reserve and 0x40000, no 64 KiB page bits.
        let base = XMemVirtualAlloc(std::ptr::null_mut(), 4 * PAGE, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, GRAPHICS | ADDRESS_32BIT, PAGE_NOACCESS);
        assert!(!base.is_null() && (base as usize) < 1 << 32);
        assert!(LOW_RESERVATIONS.lock().unwrap().iter().any(|r| r.0 == base as usize), "the reservation is known");
        let pages = allocate(4);
        let index = |number: usize| page_table().pages.get(&number).map(|s| s.index);
        let at = |page: usize| base.wrapping_byte_add(page * PAGE);
        // The last two pages' place first, from the array's start.
        arrange(at(2) as usize, &pages[..2]);
        assert_eq!(XMemMapPhysicalPages(at(2), 2, pages.as_ptr()), at(2));
        arrange(base as usize, &pages[2..]);
        assert_eq!(XMemMapPhysicalPages(base, 2, pages[2..].as_ptr()), base);
        assert_eq!([index(pages[0]), index(pages[1]), index(pages[2]), index(pages[3])], [Some(2), Some(3), Some(0), Some(1)]);
        // Mapped already: nothing moves any more.
        arrange(base as usize, &pages[..2]);
        assert_eq!(index(pages[0]), Some(2));
        // SAFETY: mapped read-write.
        unsafe { at(3).cast::<u32>().write(7) };
        assert_eq!(XMemMapPhysicalPages(base, 4, std::ptr::null()), base);
        assert_eq!(XMemFreePhysicalPages(4, pages.as_ptr()), 1);
    }

    #[test]
    fn page_numbers_freed_are_given_again_past_the_title_s_21_bits() {
        let mut table = Pages {
            next_page: PAGE_LIMIT - 2 * FRAMES,
            pages: HashMap::new(),
        };
        // The last numbers that fit, as before.
        assert_eq!(table.take(2), Some(PAGE_LIMIT - 2 * FRAMES));
        assert_eq!(table.next_page, PAGE_LIMIT);
        // Then the lowest free run, still packed into 21 bits.
        assert_eq!(table.take(3), Some(FIRST_PAGE));
        assert_eq!(table.take(usize::MAX), None);
        let f = |k: usize| FIRST_PAGE + k * FRAMES;
        assert_eq!(free_run([f(0), f(1), f(3)], FRAMES), Some(f(2)));
        assert_eq!(free_run([f(0), f(1), f(3)], 2 * FRAMES), Some(f(4)));
        assert_eq!(free_run([], PAGE_LIMIT - FIRST_PAGE), Some(FIRST_PAGE));
        assert_eq!(free_run([f(0)], PAGE_LIMIT - FIRST_PAGE), None);
        assert_eq!(free_run([], PAGE_LIMIT - FIRST_PAGE + FRAMES), None);
        let p = free_run([PAGE_LIMIT - FRAMES], FRAMES).unwrap();
        assert_eq!((p >> 4 & 0x1f_ffff) << 4, p);
    }

    #[test]
    fn physical_pages_map_alias_and_unmap() {
        let mut pages = [0usize; 3];
        let mut n = 3;
        assert_eq!(XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()), 1);
        assert_eq!(n, 3);
        // Packed into 21 bits as `number >> 4`, as the title keeps them.
        for p in pages {
            assert_eq!((p >> 4 & 0x1f_ffff) << 4, p);
        }
        // Reservations of 64 KiB pages, as titles make them for mapping.
        let reserve = || {
            XMemVirtualAlloc(
                std::ptr::null_mut(),
                3 * PAGE,
                MEM_RESERVE | PAGES_64K,
                0,
                PAGE_READWRITE,
            )
        };
        let (a, b) = (reserve(), reserve());
        assert!(!a.is_null() && !b.is_null());
        let at = |p: *mut c_void, page: usize| p.wrapping_byte_add(page * PAGE);
        assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);

        // The same page at a second address shows the same bytes.
        assert_eq!(
            XMemMapPhysicalPages(at(b, 1), 1, pages[2..].as_ptr()),
            at(b, 1)
        );
        // SAFETY: both pages are mapped read-write.
        unsafe {
            at(a, 2).cast::<u8>().write(7);
            assert_eq!(at(b, 1).cast::<u8>().read(), 7);
            a.cast::<u8>().write(1);
        }
        // Writes into pages (DirectStorage's) show through their views.
        assert!(write_physical(&pages[2..], 1, &[9]));
        // SAFETY: mapped read-write.
        assert_eq!(unsafe { at(b, 1).cast::<u8>().add(1).read() }, 9);

        // Unmapping the middle page keeps its neighbours.
        assert_eq!(
            XMemMapPhysicalPages(at(a, 1), 1, std::ptr::null()),
            at(a, 1)
        );
        assert_eq!(query(at(a, 1)).host.State, MEM_RESERVE);
        assert_eq!(query(a).host.State, MEM_COMMIT);
        assert_eq!(query(at(a, 2)).host.State, MEM_COMMIT);
        // SAFETY: still mapped.
        assert_eq!(unsafe { at(a, 2).cast::<u8>().read() }, 7);

        // A scattered page lands in the hole.
        let addresses = [at(a, 1)];
        assert_eq!(
            XMemMapPhysicalPagesScatter(addresses.as_ptr(), 1, pages.as_ptr()),
            1
        );
        // SAFETY: page 0 is now mapped at both `a` and `a + PAGE`.
        assert_eq!(unsafe { at(a, 1).cast::<u8>().read() }, 1);
        // Page number 0 unmaps.
        assert_eq!(
            XMemMapPhysicalPagesScatter(addresses.as_ptr(), 1, [0usize].as_ptr()),
            1
        );
        assert_eq!(query(at(a, 1)).host.State, MEM_RESERVE);
        // The GPU's page-mapping copy: what `a + 2 pages` shows, at `b`.
        assert!(map_alias(b as u64, at(a, 2) as u64, PAGE as u64));
        // SAFETY: mapped read-write.
        assert_eq!(unsafe { b.cast::<u8>().read() }, 7);
        assert!(map_alias(b as u64, 0, PAGE as u64));
        assert_eq!(query(b).host.State, MEM_RESERVE);
        assert!(!map_alias(b as u64, at(a, 1) as u64, PAGE as u64));
        assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
        assert_eq!(XMemIsToolsMemAvailable(), 0);
    }

    /// A thread that reads a mapped page in place, as the GPU side reads a
    /// texture, never meets the moment in which the runtime has taken the
    /// page's view away to map it again: mapping the same pages at the same
    /// address unmaps the view and maps a new one, and without the lock the
    /// reader faults on a page "reserved, never committed" (the crashes of
    /// runs 71 and 74).
    #[test]
    fn a_read_in_place_never_meets_the_gap_of_a_remapping() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut pages = [0usize; 3];
        let mut n = 3;
        assert_eq!(XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()), 1);
        let a = XMemVirtualAlloc(
            std::ptr::null_mut(),
            3 * PAGE,
            MEM_RESERVE | PAGES_64K,
            0,
            PAGE_READWRITE,
        );
        assert!(!a.is_null());
        assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);
        // SAFETY: mapped read-write.
        unsafe { a.cast::<u8>().write(1) };
        let first = a as usize;
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let reader = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut reads = 0u64;
                // (Once at least: the mapping thread may be done before this
                // one's first turn.)
                while reads == 0 || !stop.load(Ordering::Relaxed) {
                    let _reading = victory_gpu::title_memory_reading();
                    // SAFETY: the page is mapped whenever no change of
                    // mapping is under way, and none is while `_reading`
                    // is held.
                    assert_eq!(unsafe { (first as *const u8).read_volatile() }, 1);
                    reads += 1;
                }
                reads
            })
        };
        for _ in 0..2000 {
            // The same pages at the same address: the view goes and comes
            // back, with the same bytes.
            assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);
        }
        stop.store(true, Ordering::Relaxed);
        assert!(reader.join().expect("the reader never faulted") > 0);
        assert_eq!(XMemMapPhysicalPages(a, 3, std::ptr::null()), a);
        assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
    }

    /// A title thread that reads and writes a page of a view while other
    /// pages of the view are unmapped and mapped again, as the console lets
    /// it: the page was never given up.
    #[test]
    fn a_title_thread_goes_on_using_the_rest_of_a_view() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let pages = allocate(4);
        for _ in 0..200 {
            // A new reservation each time: the pieces of a view cut up stay
            // cut up.
            let a = XMemVirtualAlloc(
                std::ptr::null_mut(),
                4 * PAGE,
                MEM_RESERVE | PAGES_64K,
                0,
                PAGE_READWRITE,
            );
            assert!(!a.is_null());
            assert_eq!(XMemMapPhysicalPages(a, 4, pages.as_ptr()), a);
            let (first, stop) = (a as usize, AtomicBool::new(false));
            // SAFETY: mapped read-write.
            unsafe { (first as *mut u64).write_volatile(0) };
            std::thread::scope(|s| {
                let title = s.spawn(|| {
                    let mut n = 0u64;
                    // SAFETY (the block): the first page is the title's all
                    // the time; a fault would end the process.
                    unsafe {
                        while !stop.load(Ordering::Relaxed) {
                            assert_eq!((first as *const u64).read_volatile(), n);
                            n += 1;
                            (first as *mut u64).write_volatile(n);
                        }
                    }
                    n
                });
                // SAFETY: as above.
                while !title.is_finished() && unsafe { (first as *const u64).read_volatile() } < 100 {}
                for page in [3, 2, 1] {
                    let at = a.wrapping_byte_add(page * PAGE);
                    assert_eq!(XMemMapPhysicalPages(at, 1, std::ptr::null()), at);
                    assert_eq!(XMemMapPhysicalPages(at, 1, pages[page..].as_ptr()), at);
                }
                stop.store(true, Ordering::Relaxed);
                assert!(title.join().expect("the title's thread never faulted") > 0);
            });
            assert_eq!(XMemMapPhysicalPages(a, 4, std::ptr::null()), a);
        }
        assert_eq!(XMemFreePhysicalPages(4, pages.as_ptr()), 1);
    }

    /// Many pages in one call: mapped, moved over each other's addresses,
    /// given twice in one list, copied by the GPU's mappings and unmapped.
    #[test]
    fn a_scatter_of_many_pages_is_what_one_after_the_other_is() {
        const N: usize = 200;
        let pages = allocate(N);
        let a = XMemVirtualAlloc(std::ptr::null_mut(), 2 * N * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE) as usize;
        let at = |k: usize| (a + k * PAGE) as *mut c_void;
        let first = |k: usize| at(k).cast::<u64>();
        for round in 0..4_usize {
            // Every address shows another page each round.
            let to: Vec<*mut c_void> = (0..N).map(|i| at((i + 7 * round) % N)).collect();
            assert_eq!(XMemMapPhysicalPagesScatter(to.as_ptr(), N, pages.as_ptr()), 1);
            for i in 0..N {
                // SAFETY: mapped read-write.
                unsafe {
                    if round > 0 {
                        assert_eq!(first((i + 7 * round) % N).read(), (1000 * (round - 1) + i) as u64);
                    }
                    first((i + 7 * round) % N).write((1000 * round + i) as u64);
                }
            }
        }
        // The GPU's copies of the mappings, in ranges and one by one; a page
        // mapped from one the same call has mapped shows the same.
        let half = (N / 2 * PAGE) as u64;
        let (from, to) = (a as u64, at(N) as u64);
        assert!(map_aliases(&[(to, from, half), (to + half, to, half)]));
        for k in 0..N / 2 {
            // SAFETY: mapped read-write.
            unsafe {
                assert_eq!(first(N + k).read(), first(k).read());
                assert_eq!(first(N + N / 2 + k).read(), first(k).read());
                first(N + k).write(5);
                assert_eq!(first(k).read(), 5);
            }
        }
        // An address twice: the last one counts; page 0 unmaps.
        let to = [at(0), at(1), at(0), at(2), at(3), at(0)];
        let what = [pages[5], pages[6], 0, 0, pages[7], pages[8]];
        assert_eq!(XMemMapPhysicalPagesScatter(to.as_ptr(), 6, what.as_ptr()), 1);
        assert_eq!(query(at(2)).host.State, MEM_RESERVE);
        // SAFETY: mapped read-write; the same page at both.
        unsafe {
            first(0).write(77);
            assert_eq!(XMemMapPhysicalPagesScatter([at(2), at(4), at(6)].as_ptr(), 3, [pages[8]; 3].as_ptr()), 1);
            assert_eq!((first(2).read(), first(4).read(), first(6).read()), (77, 77, 77));
        }
        // A page the title does not own.
        assert_eq!(XMemMapPhysicalPagesScatter([at(0), at(1)].as_ptr(), 2, [pages[0], 1].as_ptr()), 0);
        // All gone, also parts of a larger view.
        assert_eq!(XMemMapPhysicalPages(at(0), 4, std::ptr::null()), at(0));
        // SAFETY: placeholders of ours, nothing mapped in them.
        unsafe { VirtualFree(at(0), 4 * PAGE, MEM_RELEASE | 1 /* MEM_COALESCE_PLACEHOLDERS */) };
        assert_eq!(XMemMapPhysicalPages(at(0), 4, pages.as_ptr()), at(0));
        assert!(map_aliases(&[(a as u64, 0, (2 * N * PAGE) as u64)]));
        assert!((0..2 * N).all(|k| query(at(k)).host.State == MEM_RESERVE));
        assert!(physical().views.range(a..a + 2 * N * PAGE).next().is_none());
        assert_eq!(XMemFreePhysicalPages(N, pages.as_ptr()), 1);
    }

    /// Pages keep what they hold however often they are mapped, moved and
    /// unmapped without a commit or a split of their own.
    #[test]
    fn pages_mapped_again_hold_what_they_held() {
        let pages = allocate(3);
        let a = XMemVirtualAlloc(std::ptr::null_mut(), 8 * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE);
        assert!(!a.is_null());
        let at = |k: usize| a.wrapping_byte_add(k * PAGE);
        for round in 0..6_usize {
            for (k, page) in pages.iter().enumerate() {
                let to = at((round + 2 * k) % 8);
                assert_eq!(XMemMapPhysicalPages(to, 1, page), to);
                let first = to.cast::<u64>();
                // SAFETY: mapped read-write; the far end of the page too.
                unsafe {
                    if round > 0 {
                        assert_eq!(first.read(), (round * 16 + k - 16) as u64);
                        assert_eq!(first.add(PAGE / 8 - 1).read(), k as u64);
                    }
                    first.write((round * 16 + k) as u64);
                    first.add(PAGE / 8 - 1).write(k as u64);
                }
            }
            for k in 0..pages.len() {
                let to = at((round + 2 * k) % 8);
                assert_eq!(XMemMapPhysicalPages(to, 1, std::ptr::null()), to);
                assert_eq!(query(to).host.State, MEM_RESERVE);
            }
            // The title joins what it unmapped: the next view splits it anew.
            if round == 3 {
                // SAFETY: placeholders of ours, nothing mapped in them.
                unsafe {
                    VirtualFree(a, 8 * PAGE, MEM_RELEASE | 1 /* MEM_COALESCE_PLACEHOLDERS */)
                };
            }
        }
        assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
    }

    #[test]
    fn mapping_no_pages_changes_nothing() {
        let pages = allocate(2);
        let a = XMemVirtualAlloc(
            std::ptr::null_mut(),
            2 * PAGE,
            MEM_RESERVE | PAGES_64K,
            0,
            PAGE_READWRITE,
        );
        assert!(!a.is_null());
        assert_eq!(XMemMapPhysicalPages(a, 2, pages.as_ptr()), a);
        // SAFETY: both pages are mapped read-write.
        unsafe { a.cast::<u8>().write(5) };
        let second = a.wrapping_byte_add(PAGE);

        // A count of 0 at the start of a view, inside it and past it: with
        // pages, without (an unmap), and as the GPU's page-mapping copy.
        for at in [a, second, a.wrapping_byte_add(2 * PAGE)] {
            assert_eq!(XMemMapPhysicalPages(at, 0, pages.as_ptr()), at);
            assert_eq!(XMemMapPhysicalPages(at, 0, std::ptr::null()), at);
            assert!(map_alias(at as u64, a as u64, 0));
            assert!(map_alias(at as u64, 0, 0));
        }

        // The view is still the one view it was.
        let view = physical().views.get(&(a as usize)).map(|v| v.0);
        assert_eq!(view, Some(2 * PAGE));
        assert_eq!(query(a).host.State, MEM_COMMIT);
        assert_eq!(query(second).host.State, MEM_COMMIT);
        // SAFETY: still mapped.
        assert_eq!(unsafe { a.cast::<u8>().read() }, 5);

        // A count of 1 still unmaps that page alone.
        assert_eq!(XMemMapPhysicalPages(second, 1, std::ptr::null()), second);
        assert_eq!(query(second).host.State, MEM_RESERVE);
        assert_eq!(query(a).host.State, MEM_COMMIT);
        assert_eq!(XMemMapPhysicalPages(a, 1, std::ptr::null()), a);
        assert_eq!(XMemFreePhysicalPages(2, pages.as_ptr()), 1);
    }

    /// What a title that maps and unmaps pages all the time costs the
    /// workers that write others: 24 threads look pages up, fill one and
    /// tell of it, as a request does, while one maps.
    /// `cargo test --release -p victory-hle --lib map_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "a benchmark"]
    fn map_bench() {
        use std::sync::atomic::AtomicU64;
        use std::time::{Duration, Instant};
        let pages = allocate(1024);
        let a = XMemVirtualAlloc(std::ptr::null_mut(), 1024 * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE) as usize;
        for mapping in [false, true] {
            let (done, waited, worst, maps) =
                (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
            let until = Instant::now() + Duration::from_secs(3);
            std::thread::scope(|s| {
                if mapping {
                    s.spawn(|| {
                        let at: Vec<*mut c_void> = (0..256).map(|i| (a + i * PAGE) as *mut c_void).collect();
                        while Instant::now() < until {
                            assert_eq!(XMemMapPhysicalPagesScatter(at.as_ptr(), 256, pages.as_ptr()), 1);
                            assert_eq!(XMemMapPhysicalPagesScatter(at.as_ptr(), 256, std::ptr::null()), 1);
                            maps.fetch_add(512, Ordering::Relaxed);
                        }
                    });
                }
                for t in 0..24 {
                    let (pages, done, waited, worst) = (&pages, &done, &waited, &worst);
                    s.spawn(move || {
                        let mut i = 256 + t * 16;
                        while Instant::now() < until {
                            let page = &pages[i..=i];
                            i = if i == 256 + t * 16 + 15 { 256 + t * 16 } else { i + 1 };
                            let began = Instant::now();
                            assert!(pages_known(page, 0, PAGE));
                            let mut window = page_window(page, 0, PAGE).unwrap();
                            let looked = began.elapsed();
                            window.bytes().fill(t as u8);
                            let began = Instant::now();
                            pages_written(page, 0, PAGE);
                            let took = (looked + began.elapsed()).as_nanos() as u64;
                            waited.fetch_add(took, Ordering::Relaxed);
                            worst.fetch_max(took, Ordering::Relaxed);
                            done.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
            let n = done.load(Ordering::Relaxed).max(1);
            println!(
                "mapping {mapping}: {:.0} requests/s, {:.1} us of each on lookups and notices (worst {:.1} ms); {:.0} maps/s",
                n as f64 / 3.0,
                waited.load(Ordering::Relaxed) as f64 / n as f64 / 1e3,
                worst.load(Ordering::Relaxed) as f64 / 1e6,
                maps.load(Ordering::Relaxed) as f64 / 3.0
            );
        }
        assert_eq!(XMemFreePhysicalPages(1024, pages.as_ptr()), 1);
    }

    /// `n` pages of one new allocation.
    fn allocate(n: usize) -> Vec<usize> {
        let (mut pages, mut given) = (vec![0; n], n);
        assert_eq!(
            XMemAllocatePhysicalPages(0, &mut given, pages.as_mut_ptr()),
            1
        );
        assert_eq!(given, n);
        pages
    }

    /// The bytes of one page, through a view of our own.
    fn page_bytes(page: usize) -> Vec<u8> {
        let slice = page_table().pages.get(&page).cloned().expect("known page");
        View::map(&slice, 1).expect("mapped").bytes().to_vec()
    }

    #[test]
    fn runs_group_consecutive_pages_of_one_allocation() {
        let (a, b) = (allocate(3), allocate(1));
        let lengths = |pages: &[usize], offset, len| {
            runs(pages, offset, len).map(|r| r.iter().map(|&(_, n)| n).collect::<Vec<_>>())
        };
        assert_eq!(lengths(&a, 0, 3 * PAGE), Some(vec![3]));
        // Only the pages the bytes reach.
        assert_eq!(lengths(&a, PAGE + 5, 10), Some(vec![1]));
        assert_eq!(lengths(&a, PAGE - 1, 2), Some(vec![2]));
        assert_eq!(lengths(&a, 0, 0), Some(vec![]));
        // Out of order, or across allocations: one run each.
        assert_eq!(
            lengths(&[a[0], a[2], a[1]], 0, 3 * PAGE),
            Some(vec![1, 1, 1])
        );
        assert_eq!(lengths(&[a[1], a[2], b[0]], 0, 3 * PAGE), Some(vec![2, 1]));
        // A slice that follows on in another section starts a run.
        assert_eq!(lengths(&[b[0], a[1]], 0, 2 * PAGE), Some(vec![1, 1]));
        // Too few pages for the bytes, or an unknown one.
        assert_eq!(lengths(&a, 0, 3 * PAGE + 1), None);
        assert_eq!(lengths(&[a[0], 0x10], 0, 2 * PAGE), None);
        assert_eq!(lengths(&a, usize::MAX, 2), None);
        assert_eq!(XMemFreePhysicalPages(3, a.as_ptr()), 1);
        assert_eq!(XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }

    #[test]
    fn writes_cross_runs_and_allocations() {
        let (a, b) = (allocate(2), allocate(1));
        let pages = [a[0], a[1], b[0]];
        let data: Vec<u8> = (0..2 * PAGE + 64).map(|i| (i * 7 % 251) as u8).collect();
        let offset = PAGE - 32;
        // Past the third page: the second run is too short.
        assert!(!write_physical(&pages, offset, &data));
        assert!(write_physical(&pages, offset, &data[..2 * PAGE]));
        let seen: Vec<u8> = pages.iter().flat_map(|&p| page_bytes(p)).collect();
        assert!(seen[..offset].iter().all(|&b| b == 0), "before the offset");
        assert_eq!(seen[offset..offset + 2 * PAGE], data[..2 * PAGE]);
        assert!(seen[offset + 2 * PAGE..].iter().all(|&b| b == 0), "after");
        assert!(
            !write_physical(&[a[0], 0x10], 0, &data[..PAGE + 1]),
            "unknown page"
        );
        assert_eq!(XMemFreePhysicalPages(2, a.as_ptr()), 1);
        assert_eq!(XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }

    /// Pages say where the title has them mapped, byte for byte (after
    /// fork PR #571's test; its runs are whole pages).
    #[test]
    fn pages_say_where_they_are_mapped() {
        let pages = allocate(3);
        let reserve = |n: usize| {
            let at = XMemVirtualAlloc(std::ptr::null_mut(), n * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE);
            assert!(!at.is_null());
            at
        };
        // `b` keeps a page unmapped at either end, so that no run at `b`
        // ever touches one at `a`, wherever the host puts the two.
        let (a, b) = (reserve(3), reserve(4));
        assert!(shown_at(&pages, 0, 3 * PAGE).is_empty(), "mapped nowhere");
        // All three at `a`; the last two at `b`, from its second page on.
        assert_eq!(XMemMapPhysicalPages(a, 3, pages.as_ptr()), a);
        let second = b.wrapping_byte_add(PAGE);
        assert_eq!(XMemMapPhysicalPages(second, 2, pages[1..].as_ptr()), second);
        let (a, second) = (a as usize, second as usize);
        let sorted = |mut runs: Vec<(usize, usize)>| {
            runs.sort_unstable();
            runs
        };
        assert_eq!(shown_at(&pages, 0, PAGE), vec![(a, PAGE)]);
        // A request for part of a page names those bytes alone.
        assert_eq!(shown_at(&pages, 0x4000, 0x3000), vec![(a + 0x4000, 0x3000)]);
        // Across two pages, shown at two addresses each: one run at each.
        assert_eq!(
            shown_at(&pages, PAGE + 1, PAGE),
            sorted(vec![(a + PAGE + 1, PAGE), (second + 1, PAGE)])
        );
        // A page unmapped in the middle of a view: the rest still shows.
        let middle = (a + PAGE) as *mut c_void;
        assert_eq!(XMemMapPhysicalPages(middle, 1, std::ptr::null()), middle);
        assert_eq!(
            shown_at(&pages, 0, 3 * PAGE),
            sorted(vec![(a, PAGE), (a + 2 * PAGE, PAGE), (second, 2 * PAGE)])
        );
        // Too few pages for the bytes: nothing (the write fails too).
        assert!(shown_at(&pages, 0, 3 * PAGE + 1).is_empty());
        for (at, n) in [(a, 3), (second, 2)] {
            let at = at as *mut c_void;
            assert_eq!(XMemMapPhysicalPages(at, n, std::ptr::null()), at);
        }
        assert!(shown_at(&pages, 0, 3 * PAGE).is_empty());
        assert_eq!(XMemFreePhysicalPages(3, pages.as_ptr()), 1);
    }

    #[test]
    fn mapping_is_busy_from_a_quarter_of_the_time_to_a_twentieth() {
        let ms = std::time::Duration::from_millis;
        assert!(!busy_after(false, ms(60), ms(250)) && busy_after(false, ms(70), ms(250)));
        assert!(busy_after(true, ms(15), ms(250)) && !busy_after(true, ms(12), ms(250)));
        // A window without a call, then one short one.
        assert!(!busy_after(true, ms(5), ms(4000)));
    }

    #[test]
    fn page_windows_cover_one_run_in_place() {
        let (a, b) = (allocate(3), allocate(1));
        let mut window = page_window(&a, PAGE + 3, PAGE).expect("one run");
        assert_eq!(window.bytes().len(), PAGE);
        window.bytes().fill(0x5a);
        drop(window);
        let (second, third) = (page_bytes(a[1]), page_bytes(a[2]));
        assert!(second[..3].iter().all(|&b| b == 0));
        assert!(second[3..].iter().all(|&b| b == 0x5a));
        assert!(third[..3].iter().all(|&b| b == 0x5a));
        assert!(third[3..].iter().all(|&b| b == 0));
        // Several runs, or an unknown page: no window.
        assert!(page_window(&[a[0], b[0]], 0, PAGE + 1).is_none());
        assert!(page_window(&[a[1], a[0]], 0, PAGE + 1).is_none());
        assert!(page_window(&[0x10], 0, 1).is_none());
        // One page of several is still one run.
        assert!(page_window(&[a[0], b[0]], 0, PAGE).is_some());
        assert_eq!(XMemFreePhysicalPages(3, a.as_ptr()), 1);
        assert_eq!(XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }

    /// Views kept in the books alone (`VICTORY_SOFT_VIEWS=copies`, from
    /// foxhound): the page-mapping copies' views are placeholders to the
    /// host, the GPU side's reads take their bytes from the pages and are
    /// told where such views are; mapped anew or unmapped they change with
    /// no view of the host's; a touch of the CPU's maps one with its page's
    /// bytes (the GPU side's fault handler), and it is a view as any other
    /// from then on.
    #[test]
    fn views_in_the_books_alone_are_read_from_their_pages() {
        soft::for_tests();
        let mut pages = [0usize; 4];
        let mut n = 4;
        assert_eq!(XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()), 1);
        let reserve = || XMemVirtualAlloc(std::ptr::null_mut(), 4 * PAGE, MEM_RESERVE | PAGES_64K, 0, PAGE_READWRITE) as usize;
        let (pool, heap) = (reserve(), reserve());
        // What the host has there, not asking the runtime.
        let host = |at: usize| {
            use windows_sys::Win32::System::Memory::VirtualQuery;
            // SAFETY: plain data filled in by the query.
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer of the right size.
            unsafe { VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
            info.State
        };
        let read = |at: usize, len: usize| {
            let mut out = vec![0xeeu8; len];
            let answer = soft::test_read(at, out.as_mut_ptr(), len);
            (answer, out)
        };
        let alias = |to: usize, from: usize| alias_soft(to as u64, from as u64, PAGE as u64, true);
        // The title maps its pool a call a page, DirectStorage fills the
        // pages by number, and the GPU maps them into the heap out of order.
        for k in 0..4 {
            let at = (pool + k * PAGE) as *mut c_void;
            assert_eq!(XMemMapPhysicalPages(at, 1, pages[k..].as_ptr()) as usize, at as usize);
            assert!(write_physical(&pages[k..k + 1], 0, &vec![k as u8 + 1; PAGE]));
        }
        for (to, from) in [(0, 2), (1, 0), (2, 3)] {
            assert!(alias(heap + to * PAGE, pool + from * PAGE));
        }
        for k in 0..4 {
            assert_eq!(soft::is_soft(heap + k * PAGE), k < 3);
            assert_eq!(host(heap + k * PAGE), MEM_RESERVE);
        }
        // Where such views are: those that touch as one, cut to the range.
        assert_eq!(soft::test_runs(heap, 4 * PAGE), [(heap, 3 * PAGE)]);
        assert_eq!(soft::test_runs(heap + PAGE / 2, PAGE), [(heap + PAGE / 2, PAGE)]);
        assert!(soft::test_runs(heap + 3 * PAGE, PAGE).is_empty());
        // Their bytes, a view at a time; from inside one, to its end.
        for (k, byte) in [(0, 3), (1, 1), (2, 4)] {
            let ((from_pages, n), out) = read(heap + k * PAGE, 3 * PAGE);
            assert!(from_pages);
            assert_eq!(n, PAGE);
            assert!(out[..PAGE].iter().all(|&b| b == byte) && out[PAGE..].iter().all(|&b| b == 0xee), "page {k}");
        }
        let (answer, out) = read(heap + PAGE - 4, 8);
        assert_eq!((answer, &out[..]), ((true, 4), &[3, 3, 3, 3, 0xee, 0xee, 0xee, 0xee][..]));
        // No such view there: as much as was asked.
        assert_eq!(read(heap + 3 * PAGE, PAGE).0, (false, PAGE));
        // None of that made a view of the host's.
        assert!((0..3).all(|k| soft::is_soft(heap + k * PAGE) && host(heap + k * PAGE) == MEM_RESERVE));
        // Mapped anew in the books: the other page's bytes.
        assert!(alias(heap, pool + PAGE));
        assert!(soft::is_soft(heap) && host(heap) == MEM_RESERVE);
        assert_eq!(read(heap, 1), ((true, 1), vec![2]));
        // Unmapped: gone, with no view of the host's ever there.
        assert!(alias_soft((heap + PAGE) as u64, 0, PAGE as u64, true));
        assert!(!soft::is_soft(heap + PAGE) && physical().views.get(&(heap + PAGE)).is_none());
        assert_eq!(soft::test_runs(heap, 4 * PAGE), [(heap, PAGE), (heap + 2 * PAGE, PAGE)]);
        assert_eq!(read(heap + PAGE, 2 * PAGE).0, (false, PAGE));
        // The CPU touches one: the handler maps it with its page's bytes,
        // and a write through it lands in the page, which the pool shows.
        // SAFETY: mapped in the title's eyes; the fault handler maps it.
        assert_eq!(unsafe { ((heap + 2 * PAGE) as *const u8).read_volatile() }, 4);
        assert!(!soft::is_soft(heap + 2 * PAGE));
        assert_eq!(host(heap + 2 * PAGE), MEM_COMMIT);
        // SAFETY: mapped now.
        unsafe { ((heap + 2 * PAGE) as *mut u8).write_volatile(77) };
        // SAFETY: the pool's view, mapped.
        assert_eq!(unsafe { ((pool + 3 * PAGE) as *const u8).read_volatile() }, 77);
        assert_eq!(read(heap + 2 * PAGE, 1).0, (false, 1));
        // The title's question about a soft view: committed memory.
        // SAFETY: room for the answer.
        let mut info: BasicInformation = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        assert_eq!(XMemVirtualQuery(unsafe { GetCurrentProcess() }, heap as *const c_void, &mut info), 1);
        assert!(!soft::is_soft(heap));
        assert!(alias_soft(heap as u64, 0, 4 * PAGE as u64, true));
        assert_eq!(XMemMapPhysicalPages(pool as *mut c_void, 4, std::ptr::null()) as usize, pool);
        assert_eq!(host(heap + 2 * PAGE), MEM_RESERVE);
        assert_eq!(XMemFreePhysicalPages(4, pages.as_ptr()), 1);
    }
}
