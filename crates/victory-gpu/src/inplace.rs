//! Title memory as the card's own memory: a host heap opened on memory
//! the title already has, and a buffer placed in it, so that shaders read
//! and write the title's bytes themselves and no host copy stands between
//! (the console's one memory). This file holds the two openings Direct3D
//! has, a probe that says what this PC's driver makes of them
//! (`VICTORY_INPLACE_PROBE`), and a census of which title memory could be
//! opened.
//!
//! What the Direct3D runtime and the kernel answer, measured on this PC
//! with the software adapter (the rules are theirs, not the adapter's;
//! what the card's driver adds is what the probe is for):
//!
//! - `OpenExistingHeapFromAddress` takes the base address of a whole
//!   `VirtualAlloc` allocation and nothing inside it; every page must be
//!   committed and have one protection. Opening locks every page into the
//!   PC's memory at once (256 MiB never touched: 70 ms and 256 MB of
//!   working set).
//! - `OpenExistingHeapFromAddress1` (`ID3D12Device13`) takes any committed
//!   part of an allocation, with the same rule for its pages; parts may
//!   overlap, and the whole may be opened beside them. It also takes a
//!   committed view of a section.
//! - `OpenExistingHeapFromFileMapping` takes a section made with
//!   `SEC_COMMIT` and refuses one made with `SEC_RESERVE` (how `xmem`
//!   makes the title's page pool today). The heap is the section, not a
//!   view of it: views may be unmapped, mapped elsewhere or made
//!   read-only, and the section's handle closed, with the heap alive.
//!   Opening it locks nothing (256 MiB: 0.2 ms, no working set).
//! - The heap is a custom heap in the PC's memory (write-back pages, pool
//!   L0), shared and cross-adapter shared, 64 KiB aligned. A buffer in it
//!   must have `ALLOW_CROSS_ADAPTER`; unordered access beside it is taken.
//!   A texture must be row-major with one level. Tile mappings into such
//!   a heap are refused and REMOVE THE DEVICE: never call them.
//! - While a heap opened from an address stands, the title cannot
//!   decommit, release or protect the pages in it (`VirtualFree` and
//!   `VirtualProtect` fail with error 87), nor unmap a view in it. Pages
//!   outside the opened part are free to change.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, s};
use windows_sys::Win32::System::Memory as mem;

pub(crate) mod arena;
mod gates;
pub(crate) mod pages;
pub(crate) mod reach;
pub(crate) mod shim;

/// The unit heaps and placed buffers are cut on, and the console's page.
const K64: usize = 64 << 10;
/// The host's write watching (not in windows-sys' memory module).
const MEM_WRITE_WATCH: u32 = 0x20_0000;

/// `VICTORY_INPLACE_PROBE`: 0 (unset) nothing; 1 the probe on memory of
/// its own at the first sweep with the Stage 0 tests (`gates`), and the
/// census every 30 seconds (in full at 30 and 150 seconds); 2 also opens
/// one part of the title's own memory for a moment at the first census.
pub(crate) fn probe_level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE_PROBE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// `VICTORY_INPLACE`: 0 (unset) off. 1: a window of title memory outside
/// buffers that lies in private memory committed whole is not copied: a
/// part of the title's allocation is opened as a host heap and the window
/// is a buffer placed over it ([`place_for`]). 2: title buffers too,
/// except the big ones in the card's memory.
///
/// What stage 1 covers is private memory (`XMemVirtualAlloc`'s). View
/// memory (the page pool) is turned down here: its section is made
/// reserved, which the host refuses, and what a view shows changes when
/// the title maps pages.
///
/// What it assumes, for 2: nothing reads title memory that a submission
/// not yet run writes through such a buffer. With every submission waited
/// for that holds; with submissions sent ahead (`VICTORY_LATE_WAIT`, or
/// the relay) the ranges shaders write in place are declared to the
/// flights like a copy's (`crate::shadow::Shadow::gpu_writes`), so that a
/// step that reads them on the CPU, or refreshes another host copy of
/// them, waits for the flight; nothing is snapshotted, compared or copied
/// back for them.
///
/// shortcut: while a window is in place the title cannot decommit, free
/// or protect its pages (the call fails with error 87; the probe shows
/// it). The title's heaps are allocated once and kept, and nothing of the
/// kind was seen; [`title_memory_freeing`] is there for the runtime to
/// call before such a call once it takes them over.
pub(crate) fn level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// The most title memory in place at once, in bytes
/// (`VICTORY_INPLACE_MB`, 4096): opening locks the pages into the PC's
/// memory, also those the title never touched.
fn most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| std::env::var("VICTORY_INPLACE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096) << 20)
}

/// In place now: windows and their bytes, title buffers and their bytes;
/// then, since the start: asks turned down because the memory is a view
/// or not private memory committed whole, because the host refused,
/// because of [`most`]; and what was let go because its memory changed.
static STATS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// Asks turned down since the start, and their bytes, by what the memory was: private
/// memory with only `VICTORY_UMA` asking; one run of a section that no window took; views
/// from more than one place (the title mapped its pages out of order); views with holes,
/// out of order; views with holes, on one line of a section (in the title's world: none).
static TURNED_DOWN: [[AtomicU64; 2]; 5] = [const { [const { AtomicU64::new(0) }; 2] }; 5];

fn turned_down(why: usize, len: u64) {
    TURNED_DOWN[why][0].fetch_add(1, Ordering::Relaxed);
    TURNED_DOWN[why][1].fetch_add(len, Ordering::Relaxed);
}

/// A buffer placed over title memory, and its heap.
pub(crate) struct Placed {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) heap: ID3D12Heap,
    /// The host GPU address of the title memory's first byte.
    pub(crate) gpu: u64,
    /// Bytes from the buffer's first byte to the title memory's first.
    pub(crate) bias: u64,
}

/// Opens the 64 KiB pages that hold title memory `[start, start + len)`
/// as a heap of their own and places one buffer over all of them. `Err`
/// with nothing if the memory is not private memory committed whole
/// (nothing was asked of the host), with the host's error if it refused.
pub(crate) fn place_part(device: &ID3D12Device, start: u64, len: u64) -> Result<Placed, Option<windows::core::Error>> {
    let at = start & !(K64 as u64 - 1);
    let bytes = (start + len.max(1)).next_multiple_of(K64 as u64) - at;
    if !private_whole(at as usize, bytes as usize) {
        return Err(None);
    }
    let heap = open(device, From::Part(at as usize, bytes as usize)).map_err(Some)?;
    let buffer = place(device, &heap, 0, bytes).map_err(Some)?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + (start - at);
    Ok(Placed { buffer, heap, gpu, bias: start - at })
}

/// Title memory `[start, start + len)` in place, for a window outside
/// buffers or a title buffer, if [`level`] asks for it and the memory can
/// be opened; `None` leaves the caller to make a copy, as before.
pub(crate) fn place_for(start: u64, len: u64, window: bool) -> Option<Placed> {
    // The GPU arena (`VICTORY_GPU_ARENA`, `arena`): window plus offset, nothing asked of the
    // host. What it does not place is copied (arena memory is view memory: guards, no write
    // watch).
    if arena::holds(start, len) {
        let placed = arena::place(start, len, window)?;
        let at = if window { 0 } else { 2 };
        STATS[at].fetch_add(1, Ordering::Relaxed);
        STATS[at + 1].fetch_add(len, Ordering::Relaxed);
        return Some(placed);
    }
    // `VICTORY_UMA` is about the page pool alone: private memory stays copied unless
    // `VICTORY_INPLACE` asks (the host takes it as userptr memory, whose pages the kernel
    // walks at every submission, and which the title may free under the card).
    let private = level() >= if window { 1 } else { 2 };
    if !private && uma::level() == 0 {
        return None;
    }
    // View memory: known from the runtime without asking Windows. One run of a section,
    // with `VICTORY_UMA`: a window of our own over the section (`uma`).
    let cover = cover(start as usize, len as usize);
    match cover {
        Cover::None if private => {}
        Cover::None => {
            turned_down(0, len);
            return None;
        }
        Cover::Run(section, offset) if uma::level() >= 1 => {
            if let Some(placed) = uma::window_for(section, offset, len) {
                let at = if window { 0 } else { 2 };
                STATS[at].fetch_add(1, Ordering::Relaxed);
                STATS[at + 1].fetch_add(len, Ordering::Relaxed);
                return Some(placed);
            }
            turned_down(1, len);
            STATS[4].fetch_add(1, Ordering::Relaxed);
            return None;
        }
        Cover::Scattered | Cover::Holes(_) if uma::level() >= 2 => {
            if let Some(placed) = uma::range_for(start, len) {
                let at = if window { 0 } else { 2 };
                STATS[at].fetch_add(1, Ordering::Relaxed);
                STATS[at + 1].fetch_add(len, Ordering::Relaxed);
                return Some(placed);
            }
            turned_down(if matches!(cover, Cover::Holes(_)) { 3 } else { 2 }, len);
            STATS[4].fetch_add(1, Ordering::Relaxed);
            return None;
        }
        _ => {
            turned_down(
                match cover {
                    Cover::Holes(Some(_)) => 4,
                    Cover::Holes(None) => 3,
                    _ => 2,
                },
                len,
            );
            STATS[4].fetch_add(1, Ordering::Relaxed);
            return None;
        }
    }
    if STATS[1].load(Ordering::Relaxed) + STATS[3].load(Ordering::Relaxed) + len > most() {
        STATS[6].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let host = crate::host::host()?;
    match place_part(&host.device, start, len) {
        Ok(placed) => {
            let at = if window { 0 } else { 2 };
            STATS[at].fetch_add(1, Ordering::Relaxed);
            STATS[at + 1].fetch_add(len, Ordering::Relaxed);
            Some(placed)
        }
        Err(None) => {
            STATS[4].fetch_add(1, Ordering::Relaxed);
            None
        }
        Err(Some(e)) => {
            if STATS[5].fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(start = format_args!("{start:#x}"), len, error = %e, "title memory not opened in place: a copy instead");
            }
            None
        }
    }
}

/// `VICTORY_UMA`: the console's one memory as the card's own on a PC whose GPU shares the
/// CPU's memory (an APU, under Wine with vkd3d-proton).
///
/// The page pool's sections (`title_memory_section`, committed on Wine) get windows of our
/// own: a view of `CHUNK × 2` bytes from every `CHUNK` of the section, mapped once with
/// `MapViewOfFile` and opened by its address (`OpenExistingHeapFromAddress`: the host imports
/// those pages, nothing is copied), one buffer placed over all of it. A title buffer or window
/// that is one run of a section is placed in the window that holds it ([`place_for`]):
/// shaders read and write the title's pages themselves (the probe's `own view` lines show the
/// GPU and the title's views agree). Our views never move, so the title's own maps, unmaps
/// and guards of its views leave them standing. Windows overlap by `CHUNK` so that any run of
/// up to `CHUNK` bytes fits one; they are made when first asked for.
///
/// What it needs under Wine: `tools/uma-shim`, loaded with `LD_PRELOAD` into the game and
/// wineserver. Without it Mesa asks the kernel for the view's pages as anonymous-only userptr
/// memory, the kernel refuses a file's pages, and vkd3d-proton silently gives a copy
/// ([`uma::coherent`] finds that out and leaves the windows off). With it the pages reach the
/// card as a dma-buf (udmabuf): pinned once, nothing walked at a submission.
///
/// What it costs: every page of a window is pinned when it opens (all of the pool, in the
/// end). With the shim's `userptr` way the kernel also walks the imported pages at each
/// submission (amdgpu: about 1.8 ms a GB, 4 s a frame in the title's world); with udmabuf not.
/// With submissions sent ahead (`VICTORY_LATE_WAIT`, the relay) what shaders write in place is
/// declared to the flights (see [`level`]): a later CPU-side read of it waits for the flight.
/// Private memory is not its business (`VICTORY_INPLACE`).
pub(crate) mod uma {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Graphics::Direct3D12::{ID3D12Heap, ID3D12Resource};
    use windows_sys::Win32::System::Memory as mem;

    use super::{From, Placed, K64};

    /// 0: off; 1: page pool runs in windows of our own (title buffers and windows);
    /// 2: also memory whose views are out of order or leave holes, opened where it is
    /// ([`range_for`]). Unset, empty or `auto` (the settings' default): 2 under Wine with
    /// `tools/uma-shim` loaded into the process (its counters file is there, [`super::shim`]),
    /// else 0. Without the shim the host would hand back copies of the pages anyway, and
    /// a level above 0 still changes other paths (no card copies of big buffers).
    pub(crate) fn level() -> u8 {
        static LEVEL: OnceLock<u8> = OnceLock::new();
        *LEVEL.get_or_init(|| {
            let asked = std::env::var("VICTORY_UMA").ok();
            let level = match asked.as_deref().map(str::trim) {
                // Driver-mapped unified memory (`VICTORY_UNIFIED=1`/`auto`,
                // `crate::um`) passed its probe: it places the same memory, so
                // the page pool's auto mode stands back. (`um::load` reads
                // `VICTORY_UMA` itself, never this, so no loop.)
                None | Some("" | "auto") if crate::um::asked() != crate::um::Asked::Off && crate::um::on() => {
                    tracing::info!("unified memory (VICTORY_UMA) auto: off, driver-mapped unified memory (VICTORY_UNIFIED) is on");
                    0
                }
                None | Some("" | "auto") => {
                    let shim = super::shim::counts().is_some();
                    // Never by itself on a discrete card, shim or not: its
                    // memory is not the processor's, and what is imported
                    // there is copied over the bus (460 ms a frame, seen).
                    let discrete = shim && crate::um::discrete_card();
                    tracing::info!(
                        shim,
                        discrete,
                        "unified memory (VICTORY_UMA) auto: {}",
                        if discrete {
                            "off, the card is a discrete one (unified memory is for APUs)"
                        } else if shim {
                            "on, level 2"
                        } else {
                            "off, no uma shim in this process"
                        }
                    );
                    if shim && !discrete { 2 } else { 0 }
                }
                Some(v) => {
                    let level: u8 = v.parse().unwrap_or(0);
                    if level > 0 && crate::um::discrete_card() {
                        tracing::warn!(
                            level,
                            "VICTORY_UMA IS ON ON A DISCRETE CARD: unified memory is for APUs; on a card with memory of its own \
                             every page is copied over the bus and frames take several times as long. Set VICTORY_UMA=0 \
                             (unified_memory = off)"
                        );
                    }
                    level
                }
            };
            if level > 0 {
                tracing::info!(level, chunk_mb = chunk() >> 20, "unified memory: the page pool in windows of our own (VICTORY_UMA)");
            }
            level
        })
    }

    /// The windows' stride (`VICTORY_UMA_CHUNK_MB`, 1024): a window is two of them.
    pub(crate) fn chunk() -> u64 {
        static CHUNK: OnceLock<u64> = OnceLock::new();
        *CHUNK.get_or_init(|| {
            let mb = std::env::var("VICTORY_UMA_CHUNK_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(1024);
            // a window must stay under 4 GiB (one allocation's most) and is cut on 64 KiB
            (mb.clamp(64, 2047) << 20) & !(K64 as u64 - 1)
        })
    }

    struct Window {
        /// our view, kept mapped for the window's life
        view: usize,
        len: u64,
        heap: ID3D12Heap,
        buffer: ID3D12Resource,
        gpu: u64,
    }

    // D3D12 objects are free-threaded; the view is ours alone.
    unsafe impl Send for Window {}

    /// (section, chunk number) → its window; `None`: tried and refused (not again).
    static WINDOWS: Mutex<Option<HashMap<(usize, u64), Option<Window>>>> = Mutex::new(None);
    /// windows made and their bytes, refusals
    static MADE: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

    /// A section's handle is let go or given out again: its windows (buffers
    /// over the old section's pages) must not be handed out for the new one.
    /// Lists that still name one keep it alive until they have run.
    pub(crate) fn forget(section: usize) {
        if let Some(map) = WINDOWS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            map.retain(|&(s, _), _| s != section);
        }
    }

    /// The window of `section` that holds `[offset, offset + len)`, placed for title memory that
    /// begins at `offset` (`None`: too long for a window, or the host refused it).
    ///
    /// With the page list (`VICTORY_PAGE_LIST`) a section in a group is answered from the
    /// group's one import ([`super::pages::group_placed`]): no window of its own is made.
    pub(crate) fn window_for(section: usize, offset: u64, len: u64) -> Option<Placed> {
        if let Some(placed) = super::pages::group_placed(section, offset, len) {
            return Some(placed);
        }
        window_own(section, offset, len)
    }

    /// [`window_for`] in the section's own window, never a group's.
    pub(crate) fn window_own(section: usize, offset: u64, len: u64) -> Option<Placed> {
        if !coherent() {
            return None;
        }
        let c = chunk();
        let n = offset / c;
        let from = n * c;
        let size = super::views().sections.iter().find(|s| s.0 == section).map(|s| s.1)?;
        let wlen = (2 * c).min(size.saturating_sub(from));
        if offset + len > from + wlen {
            return None;
        }
        let mut g = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        let w = map.entry((section, n)).or_insert_with(|| make(section, from, wlen)).as_ref()?;
        let bias = offset - from;
        debug_assert!(w.len >= bias + len && w.view != 0);
        Some(Placed { buffer: w.buffer.clone(), heap: w.heap.clone(), gpu: w.gpu + bias, bias })
    }

    /// Whether a view of our own of a section shows the GPU the pages the title's views show
    /// (the probe's `own_view`, run once before the first window). Under Wine with amdgpu it
    /// does not by itself: a section's views are shared file mappings, Mesa asks the kernel
    /// for host memory with `AMDGPU_GEM_USERPTR_ANONONLY`, the kernel answers EPERM, and
    /// vkd3d-proton then gives a heap of its own that neither side sees. The kernel takes
    /// such memory when the flag is off: `tools/uma-shim`, loaded with `LD_PRELOAD`, takes it
    /// off, and with it the answer here is yes. Windows are made only where it is.
    pub(crate) fn coherent() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| {
            let Some(host) = crate::host::host() else { return false };
            let mut p = super::Probe::default();
            let ok = match super::Rig::new(&host.device) {
                // SAFETY: the check's own memory, made and released inside it.
                Ok(mut rig) => unsafe {
                    super::own_view(&mut p, &mut rig);
                    p.own_view_reads && p.own_view_writes
                },
                Err(_) => false,
            };
            if ok {
                tracing::info!("unified memory: the card sees the page pool's views through a view of our own: windows on");
            } else {
                tracing::warn!(
                    "unified memory: the card does NOT see the title's views through a view of our own (this host imports only anonymous memory; \
                     under Wine on amdgpu, load tools/uma-shim with LD_PRELOAD): the page pool stays copied; private memory is still in place"
                );
            }
            ok
        })
    }

    /// The most bytes of title memory in place at once for a new range to be made
    /// (`VICTORY_UMA_RANGES_MB`, 12288): the card's driver counts every range against the
    /// memory it shares with the PC.
    fn ranges_most() -> u64 {
        static MOST: OnceLock<u64> = OnceLock::new();
        *MOST.get_or_init(|| std::env::var("VICTORY_UMA_RANGES_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(12288) << 20)
    }

    /// Ranges made, refused by the host, turned down here (too many pieces, a hole that is
    /// not reserved space or too long, over the most), and the milliseconds making took.
    pub(super) static RANGES: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

    /// Level 2: title memory `[start, start + len)` whose views are out of order or leave
    /// holes, opened where it is: the host makes the heap of the views' own pages in the
    /// title's order (the shim's dma-buf; a hole shows zeroes), and one buffer is placed over
    /// it. The heap holds the pages, not the views: when the title maps the range anew the
    /// placement is let go (`title_memory_freeing`) and the next ask makes another.
    ///
    /// shortcut: the host is trusted to make such a heap whenever the check at the start
    /// passed (`scattered`) and the range is what the shim takes; a refusal inside the
    /// kernel later would leave a copy that nothing refreshes (the shim says so on stderr).
    pub(crate) fn range_for(start: u64, len: u64) -> Option<Placed> {
        use std::sync::atomic::Ordering;
        if !coherent() || !scattered_coherent() {
            return None;
        }
        let at = (start as usize) & !(K64 - 1);
        let bytes = (start as usize + len.max(1) as usize).next_multiple_of(K64) - at;
        // Views kept in the runtime's books alone (`VICTORY_SOFT_VIEWS`):
        // placeholders where a new import would look for views. A kept
        // import of the same pages in the same order (the page list) holds
        // the sections' pages, not the views, and serves; nothing new is
        // opened at these addresses.
        let soft = !crate::watch::soft_runs(at, bytes).is_empty();
        let (runs, holes) = super::pieces_in(&super::views().views, at, bytes);
        // the shim's dma-buf takes 1024 pieces, a hole 256 MiB; a hole must be reserved
        // space (private memory there is not the section's, and the shim turns it down)
        let fits = runs > 0
            && runs + holes.len() <= 1000
            && super::STATS[1].load(Ordering::Relaxed) + super::STATS[3].load(Ordering::Relaxed) + bytes as u64 <= ranges_most()
            && holes.iter().all(|&(hole, n)| n <= 256 << 20 && reserved(hole, n));
        if !fits {
            RANGES[2].fetch_add(1, Ordering::Relaxed);
            return None;
        }
        // With the page list: the same pages in the same order imported before (the title
        // mapped them anew, or elsewhere) are not imported again.
        let mut key = None;
        if super::pages::on() {
            let (hit, pieces) = super::pages::range_cached(at, bytes);
            if let Some((heap, buffer, gpu)) = hit {
                return Some(Placed { buffer, heap, gpu: gpu + (start - at as u64), bias: start - at as u64 });
            }
            key = Some(pieces);
        }
        if soft && super::soft_in(at, bytes) {
            RANGES[2].fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let host = crate::host::host()?;
        let started = std::time::Instant::now();
        let made = super::open(&host.device, From::Part(at, bytes)).and_then(|heap| {
            let buffer = super::place(&host.device, &heap, 0, bytes as u64)?;
            Ok((heap, buffer))
        });
        RANGES[3].fetch_add(started.elapsed().as_millis() as u64, Ordering::Relaxed);
        match made {
            Ok((heap, buffer)) => {
                RANGES[0].fetch_add(1, Ordering::Relaxed);
                // SAFETY: a live buffer.
                let base = unsafe { buffer.GetGPUVirtualAddress() };
                if let Some(key) = key {
                    super::pages::range_keep(key, &heap, &buffer, base);
                }
                Some(Placed { buffer, heap, gpu: base + (start - at as u64), bias: start - at as u64 })
            }
            Err(e) => {
                if RANGES[1].fetch_add(1, Ordering::Relaxed) < 8 {
                    tracing::warn!(start = format_args!("{start:#x}"), len, error = %e, "unified memory: a range of views was refused; it is copied");
                }
                None
            }
        }
    }

    /// Whether `[at, at + len)` is reserved address space with nothing committed.
    fn reserved(at: usize, len: usize) -> bool {
        let (mut reached, end) = (at, at + len);
        while reached < end {
            // SAFETY: plain data filled in by the query.
            let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer of the right size.
            let n = unsafe { mem::VirtualQuery(reached as *const std::ffi::c_void, &mut info, size_of_val(&info)) };
            if n == 0 || info.State != mem::MEM_RESERVE || info.RegionSize == 0 {
                return false;
            }
            reached = info.BaseAddress as usize + info.RegionSize;
        }
        true
    }

    /// Whether the host makes a heap of views out of order of the views' own pages (the
    /// probe's `scattered`, run once before the first range).
    fn scattered_coherent() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| {
            let Some(host) = crate::host::host() else { return false };
            let mut p = super::Probe::default();
            let ok = match super::Rig::new(&host.device) {
                // SAFETY: the check's own memory, made and released inside it.
                Ok(mut rig) => unsafe {
                    super::scattered(&mut p, &mut rig);
                    p.scattered_reads && p.scattered_writes && p.scattered_outlives_views
                },
                Err(_) => false,
            };
            if ok {
                tracing::info!("unified memory: the card sees views out of order as the title maps them: ranges on");
            } else {
                tracing::warn!("unified memory: the card does NOT see views out of order where they are (tools/uma-shim's udmabuf way does it): such memory stays copied");
            }
            ok
        })
    }

    fn make(section: usize, from: u64, len: u64) -> Option<Window> {
        use std::sync::atomic::Ordering;
        let host = crate::host::host()?;
        // SAFETY: the runtime's own section handle (kept open for the process's life by `xmem`);
        // the view is released only with the process.
        let view = unsafe { mem::MapViewOfFile(section as _, mem::FILE_MAP_WRITE, (from >> 32) as u32, from as u32, len as usize) };
        if view.Value.is_null() {
            MADE[2].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(section = format_args!("{section:#x}"), from, len, "unified memory: no view of the section; its runs are copied");
            return None;
        }
        let made = super::open(&host.device, From::Region(view.Value as usize)).and_then(|heap| {
            let buffer = super::place(&host.device, &heap, 0, len)?;
            Ok((heap, buffer))
        });
        match made {
            Ok((heap, buffer)) => {
                // SAFETY: a live buffer.
                let gpu = unsafe { buffer.GetGPUVirtualAddress() };
                crate::host::name(&buffer, || format!("page pool {section:#x}+{from:#x} in place"));
                let n = MADE[0].fetch_add(1, Ordering::Relaxed) + 1;
                let bytes = MADE[1].fetch_add(len, Ordering::Relaxed) + len;
                tracing::info!(window = n, from = format_args!("{from:#x}"), mb = len >> 20, total_mb = bytes >> 20, gpu = format_args!("{gpu:#x}"), "unified memory: a window of the page pool opened in place");
                Some(Window { view: view.Value as usize, len, heap, buffer, gpu })
            }
            Err(e) => {
                MADE[2].fetch_add(1, Ordering::Relaxed);
                tracing::warn!(from = format_args!("{from:#x}"), mb = len >> 20, error = %e, "unified memory: the window was refused; its runs are copied");
                // SAFETY: our own view, nothing placed in it.
                unsafe { mem::UnmapViewOfFile(view) };
                None
            }
        }
    }
}

/// Something placed elsewhere (`crate::port`) in the same form: counted as
/// [`place_for`] counts, so that [`gone`] takes it off again.
pub(crate) fn counted(window: bool, bytes: u64) {
    let at = if window { 0 } else { 2 };
    STATS[at].fetch_add(1, Ordering::Relaxed);
    STATS[at + 1].fetch_add(bytes, Ordering::Relaxed);
}

/// What [`place_for`] gave is gone.
pub(crate) fn gone(window: bool, bytes: u64) {
    let at = if window { 0 } else { 2 };
    STATS[at].fetch_sub(1, Ordering::Relaxed);
    STATS[at + 1].fetch_sub(bytes, Ordering::Relaxed);
}

/// Whether anything of title memory is in place now (here, through
/// unified memory, or renderer port 1's regions: all counted in [`STATS`]),
/// so that the card reads it when it runs, not when a submission is prepared
/// (`crate::host::lead`).
pub(crate) fn any() -> bool {
    STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) > 0
}

/// Title memory `[at, at + len)` is about to show something else, or the
/// title is about to decommit, free or protect it: what is in place there
/// is let go (the tables forget it; its heap goes when the last list and
/// slot that hold it do). Called for memory the runtime maps anew; for
/// the runtime to call before the title's own `VirtualFree` once it takes
/// that call over.
pub fn title_memory_freeing(at: usize, len: usize) {
    // First, for what is being made outside the tables' locks now
    // (`VICTORY_CREATE_UNLOCKED`): a placement over this memory begun before
    // now is not put in, also if nothing is counted in place yet.
    crate::shadow::freeing(at as u64, len as u64);
    // Renderer port 1's regions there: no longer what the title shows.
    crate::port::forget(at, len);
    // And what the ring lead made read-only there (`crate::host::lead::ring`).
    crate::host::lead::ring::forget(at, len);
    if STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) == 0 {
        return;
    }
    let gone = crate::shadow::in_place_let_go(at as u64, len as u64);
    STATS[7].fetch_add(gone, Ordering::Relaxed);
}

/// The line of what is in place, every ten seconds while [`level`] is on.
fn say() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Ordering::Relaxed)).collect();
    tracing::info!(
        "title memory in place: {} windows {} MB, {} title buffers {} MB (no copy, no refresh, no copy-back); turned down: {} view memory or not private memory committed whole, \
         {} refused by the host, {} over VICTORY_INPLACE_MB; {} let go because their memory changed",
        s[0],
        s[1] >> 20,
        s[2],
        s[3] >> 20,
        s[4],
        s[5],
        s[6],
        s[7]
    );
    if uma::level() > 0 {
        let t = |i: usize| (TURNED_DOWN[i][0].load(Ordering::Relaxed), TURNED_DOWN[i][1].load(Ordering::Relaxed) >> 20);
        tracing::info!(
            "unified memory: asks turned down since the start: private memory {:?}, one run of a section but no window {:?}, \
             views out of order {:?}, views with holes and out of order {:?}, views with holes on one line of a section {:?} (asks, MB)",
            t(0),
            t(1),
            t(2),
            t(3),
            t(4)
        );
        let r: Vec<u64> = uma::RANGES.iter().map(|r| r.load(Ordering::Relaxed)).collect();
        if r[0] + r[1] + r[2] > 0 {
            tracing::info!(
                "unified memory: ranges of views opened where they are: {} made in {} ms, {} refused by the host, {} not asked for (pieces, holes or the most)",
                r[0],
                r[3],
                r[1],
                r[2]
            );
        }
    }
}

/// What a heap is opened on.
pub(crate) enum From {
    /// A whole `VirtualAlloc` allocation, by its base address.
    Region(usize),
    /// A committed part of one: address and bytes.
    Part(usize, usize),
    /// A section made with `SEC_COMMIT`, by its handle.
    Section(usize),
}

/// Title memory turned down for opening in place at its address because
/// views the runtime keeps in its books alone (`VICTORY_SOFT_VIEWS`) lie in
/// it: asks and bytes, since the start. The host has placeholders there, and
/// an import of the addresses would take them for holes (zeros); such a
/// range is copied, its soft views read from their pages.
pub(crate) static SOFT_REFUSED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether `[at, at + bytes)` holds views kept in the runtime's books alone
/// (`VICTORY_SOFT_VIEWS`), which cannot be opened at their address: counted
/// and said at the 1st, 2nd, 4th... time.
pub(crate) fn soft_in(at: usize, bytes: usize) -> bool {
    if crate::watch::soft_runs(at, bytes).is_empty() {
        return false;
    }
    let n = SOFT_REFUSED[0].fetch_add(1, Ordering::Relaxed) + 1;
    SOFT_REFUSED[1].fetch_add(bytes as u64, Ordering::Relaxed);
    if n.is_power_of_two() {
        tracing::info!(
            n,
            mb = SOFT_REFUSED[1].load(Ordering::Relaxed) >> 20,
            at = format_args!("{at:#x}"),
            bytes,
            "title memory with views kept in the books alone (VICTORY_SOFT_VIEWS) not opened in place at its address: copied instead"
        );
    }
    true
}

/// Opens a heap on memory the process has.
pub(crate) fn open(device: &ID3D12Device, from: From) -> windows::core::Result<ID3D12Heap> {
    // Title addresses with views kept in the runtime's books alone: a
    // placeholder to the host, which would import zeros there ([`soft_in`]).
    if let From::Part(at, bytes) = from
        && soft_in(at, bytes)
    {
        return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
    }
    // SAFETY: the calls take an address or a handle and check both
    // themselves; a refusal is an error code.
    unsafe {
        match from {
            From::Region(at) => device.cast::<ID3D12Device3>()?.OpenExistingHeapFromAddress(at as *const c_void),
            From::Part(at, bytes) => device.cast::<ID3D12Device13>()?.OpenExistingHeapFromAddress1(at as *const c_void, bytes),
            From::Section(handle) => device.cast::<ID3D12Device3>()?.OpenExistingHeapFromFileMapping(HANDLE(handle as *mut c_void)),
        }
    }
}

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

/// A buffer of `size` bytes at `offset` (a multiple of 64 KiB) of an
/// opened heap, which shaders may read and write, in the common state.
pub(crate) fn place(device: &ID3D12Device, heap: &ID3D12Heap, offset: u64, size: u64) -> windows::core::Result<ID3D12Resource> {
    let mut placed: Option<ID3D12Resource> = None;
    // The heap is cross-adapter shared, so the buffer must say so too.
    let flags = D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    // SAFETY: plain creation in a live heap.
    unsafe { device.CreatePlacedResource(heap, offset, &buffer_desc(size, flags), D3D12_RESOURCE_STATE_COMMON, None, &mut placed)? };
    placed.ok_or_else(windows::core::Error::empty)
}

// The title's views of its physical pages, as the runtime maps them: the
// census needs them to say which view memory is one run of a section (one
// placed buffer could show it) and which is scattered pages.

struct Views {
    /// By address: bytes, the section's handle, the offset in it.
    views: BTreeMap<usize, (usize, usize, u64)>,
    /// By section and byte offset of a 64 KiB page: the address of that
    /// page in every view that shows it. A write through one view of a
    /// page is a write of the bytes every other view shows
    /// (`crate::watch` guards them all).
    pages: BTreeMap<(usize, u64), Vec<usize>>,
    /// Of those, how many are shown more than once.
    pages_twice: usize,
    /// Sections by handle: bytes, and whether made committed.
    sections: Vec<(usize, u64, bool)>,
    /// Our own view of a whole section, by its handle (0: the host gave
    /// none), made when first asked for ([`beside`]) and kept.
    whole: Vec<(usize, usize)>,
    /// Sections whose `whole` view the runtime lent
    /// ([`title_memory_section_window`]): not unmapped here.
    lent: Vec<usize>,
}

/// Read by many threads at once (write faults, landings), changed when the
/// runtime maps or unmaps.
static VIEWS: std::sync::RwLock<Views> = std::sync::RwLock::new(Views {
    views: BTreeMap::new(),
    pages: BTreeMap::new(),
    pages_twice: 0,
    sections: Vec::new(),
    whole: Vec::new(),
    lent: Vec::new(),
});

fn views() -> std::sync::RwLockReadGuard<'static, Views> {
    VIEWS.read().unwrap_or_else(|e| e.into_inner())
}

fn views_mut() -> std::sync::RwLockWriteGuard<'static, Views> {
    VIEWS.write().unwrap_or_else(|e| e.into_inner())
}

/// The runtime made a section of `bytes` for physical pages; `committed`
/// if with `SEC_COMMIT` (only such a section can be opened as a heap).
pub fn title_memory_section(section: usize, bytes: u64, committed: bool) {
    let mut v = views_mut();
    v.sections.retain(|s| s.0 != section);
    // A handle's number given out again: the view was of the section that
    // had it before (it stays mapped: someone may be writing through it).
    v.whole.retain(|w| w.0 != section);
    v.lent.retain(|s| *s != section);
    v.sections.push((section, bytes, committed));
    drop(v);
    uma::forget(section);
    pages::section_gone(section);
}

/// The runtime's own view of the whole of `section` at `base` (unified
/// memory, `crate::um`: the pool's window, a Vulkan mapping): [`beside`]
/// uses it rather than mapping one, and it is not unmapped here when the
/// section goes. From VIctory-xmem `inplace.rs`.
pub fn title_memory_section_window(section: usize, base: usize) {
    let mut v = views_mut();
    v.whole.retain(|w| w.0 != section);
    v.whole.push((section, base));
    if !v.lent.contains(&section) {
        v.lent.push(section);
    }
}

/// The runtime lets go of a section, and of its handle: no view the title
/// sees is of it any more, and [`beside`]'s view goes.
pub fn title_memory_section_gone(section: usize) {
    uma::forget(section);
    pages::section_gone(section);
    let whole = {
        let mut v = views_mut();
        let at = v.whole.iter().position(|w| w.0 == section);
        let whole = at.map(|i| v.whole.swap_remove(i).1);
        // A view lent by the runtime (`title_memory_section_window`) is not
        // ours to unmap.
        let lent = v.lent.iter().position(|s| *s == section).map(|i| v.lent.swap_remove(i)).is_some();
        if lent { None } else { whole }
    };
    if let Some(base) = whole.filter(|&base| base != 0) {
        // SAFETY: a view of ours. Who writes through it found the section
        // in a view the title saw and holds off its unmapping
        // (`crate::watch::title_memory_reading`), which came before this.
        unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: base as *mut c_void }) };
    }
}

/// The runtime mapped `[at, at + len)` as a view of `section` from
/// `offset` on. Call after [`crate::title_memory_remapped`] of the range.
pub fn title_memory_view(at: usize, len: usize, section: usize, offset: u64) {
    crate::watch::layout_changed(at, len);
    {
        let mut v = views_mut();
        v.views.insert(at, (len, section, offset));
        for k in 0..len.div_ceil(K64) {
            let shown = v.pages.entry((section, offset + (k * K64) as u64)).or_default();
            shown.push(at + k * K64);
            let twice = shown.len() == 2;
            v.pages_twice += usize::from(twice);
        }
    }
    // The page list marks the pages; the submitting thread resolves them.
    pages::mapped(at, len, section, offset);
    // This view is writable from now on: a guard over the same bytes at
    // another view must look at them again, and the pages are noted written
    // there (`crate::watch`).
    crate::watch::views_mapped(section, offset, len);
}

/// What `[at, at + len)` showed is gone ([`crate::title_memory_remapped`]):
/// the views that touch it are forgotten (the runtime tells again those it
/// maps anew).
pub(crate) fn views_gone(at: usize, len: usize) {
    let mut v = views_mut();
    if v.views.is_empty() {
        return;
    }
    let mut forgotten: Vec<(usize, usize)> = Vec::new();
    let end = at.saturating_add(len);
    let first = v.views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at).map(|(base, _)| *base);
    let gone: Vec<usize> = first.into_iter().chain(v.views.range(at.saturating_add(1)..end).map(|(base, _)| *base)).collect();
    for base in gone {
        let Some((bytes, section, offset)) = v.views.remove(&base) else {
            continue;
        };
        forgotten.push((base, bytes));
        for k in 0..bytes.div_ceil(K64) {
            let key = (section, offset + (k * K64) as u64);
            if let Some(pages) = v.pages.get_mut(&key) {
                let page = base + k * K64;
                let before = pages.len();
                pages.retain(|&shown| shown != page);
                let after = pages.len();
                if after == 0 {
                    v.pages.remove(&key);
                }
                v.pages_twice = v.pages_twice.saturating_sub(usize::from(before >= 2 && after < 2));
            }
        }
    }
    drop(v);
    for (base, bytes) in forgotten {
        pages::unmapped(base, bytes);
    }
}

/// The 64 KiB pages of `[start, end)` that the title shows at other
/// addresses too, in address order, each with those; not the ones it shows
/// in very many views (`crate::watch::MANY_VIEWS`).
pub(crate) fn shown_elsewhere(start: usize, end: usize) -> Vec<(usize, Vec<usize>)> {
    let v = views();
    let mut out = Vec::new();
    if start >= end || v.pages_twice == 0 {
        return out;
    }
    let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
        let from = start.max(base) & !(K64 - 1);
        for page in (from..end.min(base + bytes)).step_by(K64) {
            let Some(shown) = v.pages.get(&(section, offset + (page - base) as u64)) else {
                continue;
            };
            if (2..=crate::watch::MANY_VIEWS).contains(&shown.len()) {
                out.push((page, shown.iter().copied().filter(|&at| at != page).collect()));
            }
        }
    }
    out
}

/// Whether a 64 KiB page of `[start, end)` is shown in more than
/// `crate::watch::MANY_VIEWS` title views (those [`shown_elsewhere`] leaves
/// out: what the title shows where it has nothing).
pub(crate) fn shown_in_many_views(start: usize, end: usize) -> bool {
    let v = views();
    if start >= end || v.pages_twice == 0 {
        return false;
    }
    let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
        let from = start.max(base) & !(K64 - 1);
        for page in (from..end.min(base + bytes)).step_by(K64) {
            if v.pages.get(&(section, offset + (page - base) as u64)).is_some_and(|shown| shown.len() > crate::watch::MANY_VIEWS) {
                return true;
            }
        }
    }
    false
}

/// The address of the 64 KiB page shown at `page` in every title view that
/// shows it, `page`'s own address included; empty if `page` is not a view.
pub(crate) fn pages_of(page: usize) -> Vec<usize> {
    let v = views();
    let Some((&base, &(bytes, section, offset))) = v.views.range(..=page).next_back() else {
        return Vec::new();
    };
    let within = page.wrapping_sub(base);
    if within >= bytes || !within.is_multiple_of(K64) {
        return Vec::new();
    }
    v.pages.get(&(section, offset + within as u64)).cloned().unwrap_or_default()
}

/// The title views that show any of the physical bytes `[offset, offset +
/// len)` of `section`, as `(address, bytes)` ranges in address order; not
/// those of a page shown in very many views (`MANY_VIEWS`).
pub(crate) fn views_of_section(section: usize, offset: u64, len: usize) -> Vec<(usize, usize)> {
    if len == 0 {
        return Vec::new();
    }
    let v = views();
    let end = offset.saturating_add(len as u64);
    let mut pages: Vec<usize> = Vec::new();
    let mut at = offset - offset % K64 as u64;
    while at < end {
        if let Some(shown) = v.pages.get(&(section, at))
            && shown.len() <= crate::watch::MANY_VIEWS
        {
            pages.extend(shown.iter().copied());
        }
        match at.checked_add(K64 as u64) {
            Some(next) => at = next,
            None => break,
        }
    }
    pages.sort_unstable();
    pages.dedup();
    let mut runs: Vec<(usize, usize)> = Vec::with_capacity(pages.len());
    for page in pages {
        match runs.last_mut() {
            Some((first, bytes)) if *first + *bytes == page => *bytes += K64,
            _ => runs.push((page, K64)),
        }
    }
    runs
}

/// How many bytes of `[at, at + len)` views of physical pages show; `None`
/// if no view touches it (nothing is mapped there, or memory of another
/// kind). The runtime's own record of what it mapped: no question to the
/// host.
pub(crate) fn shown_bytes(at: usize, len: usize) -> Option<u64> {
    let end = at.saturating_add(len);
    let v = views();
    let first = v.views.range(..=at).next_back();
    let rest = v.views.range(at.saturating_add(1)..end.max(at.saturating_add(1)));
    let (mut there, mut any) = (0u64, false);
    for (&base, view) in first.into_iter().chain(rest) {
        let (from, to) = (base.max(at), base.saturating_add(view.0).min(end));
        if from < to {
            there += (to - from) as u64;
            any = true;
        }
    }
    any.then_some(there)
}

/// What of `[at, at + len)` views of physical pages show, in order, pieces
/// that touch as one: (address, bytes). Empty: nothing, or memory of another
/// kind.
pub(crate) fn shown_runs(at: usize, len: usize) -> Vec<(usize, usize)> {
    let end = at.saturating_add(len);
    let v = views();
    let first = v.views.range(..=at).next_back();
    let rest = v.views.range(at.saturating_add(1)..end.max(at.saturating_add(1)));
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (&base, view) in first.into_iter().chain(rest) {
        let (from, to) = (base.max(at), base.saturating_add(view.0).min(end));
        if from >= to {
            continue;
        }
        match runs.last_mut() {
            Some((run, bytes)) if *run + *bytes == from => *bytes += to - from,
            _ => runs.push((from, to - from)),
        }
    }
    runs
}

/// How the views cover `[at, at + len)`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Cover {
    /// No view holds its first byte.
    None,
    /// Views hold a part of it only. If every view there is lies on one
    /// line of one section (the bytes between them, were they mapped in
    /// step, would make it one run): the section and the offset of `at`.
    Holes(Option<(usize, u64)>),
    /// Views hold all of it, from more than one place.
    Scattered,
    /// All of it is one run of one section: the section and the offset of
    /// `at` in it.
    Run(usize, u64),
}

fn cover_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> Cover {
    let end = at + len.max(1);
    let Some((&base, &(bytes, section, offset))) = views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at) else {
        return Cover::None;
    };
    let first = (section, offset + (at - base) as u64);
    let (mut reached, mut one, mut holes) = (base + bytes, true, false);
    for (&from, &(bytes, s, o)) in views.range(base + 1..end) {
        holes |= from > reached;
        one &= s == first.0 && o == first.1 + (from - at) as u64;
        reached = from + bytes;
    }
    holes |= reached < end;
    match (holes, one) {
        (true, _) => Cover::Holes(one.then_some(first)),
        (false, true) => Cover::Run(first.0, first.1),
        (false, false) => Cover::Scattered,
    }
}

/// The pieces `[at, at + len)` is made of, as one dma-buf would hold them
/// (`tools/uma-shim`): runs of a section's pages, views that continue each
/// other counted once, and the holes between views, as `(address, bytes)`.
fn pieces_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> (usize, Vec<(usize, usize)>) {
    let end = at + len.max(1);
    let (mut runs, mut holes) = (0, Vec::new());
    let mut reached = at;
    // where the run before would go on: section and offset
    let mut next: Option<(usize, u64)> = None;
    let first = views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at);
    for (&base, &(bytes, section, offset)) in first.into_iter().chain(views.range(at + 1..end)) {
        if base > reached {
            holes.push((reached, base - reached));
            next = None;
        }
        if next != Some((section, offset)) {
            runs += 1;
        }
        next = Some((section, offset + bytes as u64));
        reached = base + bytes;
    }
    if reached < end {
        holes.push((reached, end - reached));
    }
    (runs, holes)
}

/// [`Cover`] of `[at, at + len)` by the title's views as they are now.
pub(crate) fn cover(at: usize, len: usize) -> Cover {
    cover_in(&views().views, at, len)
}

/// The whole stretch of views around `[at, at + len)` that follow one
/// another in memory and in one section alike, if the range is one run of a
/// section ([`Cover::Run`]): its first address, its bytes, the section and
/// the offset of its first byte in it.
pub(crate) fn stretch(at: usize, len: usize) -> Option<(usize, usize, usize, u64)> {
    let v = views();
    stretch_in(&v.views, at, len)
}

fn stretch_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> Option<(usize, usize, usize, u64)> {
    let Cover::Run(section, offset) = cover_in(views, at, len) else {
        return None;
    };
    // Every view of the stretch has the same address less section offset.
    let delta = at as i128 - offset as i128;
    let follows = |a: usize, s: usize, o: u64| s == section && a as i128 - o as i128 == delta;
    let (&first, &(n, _, _)) = views.range(..=at).next_back()?;
    let mut start = first;
    for (&a, &(n, s, o)) in views.range(..first).rev() {
        if a + n != start || !follows(a, s, o) {
            break;
        }
        start = a;
    }
    let mut stop = first + n;
    for (&a, &(n, s, o)) in views.range(first + 1..) {
        if a != stop || !follows(a, s, o) {
            break;
        }
        stop = a + n;
    }
    Some((start, stop - start, section, (start as i128 - delta) as u64))
}

/// Another address of the title memory `[at, at + len)`, if it is a view of
/// the title's pages, all of it one run of a section: in a view of ours of
/// the whole section, which is never guarded (`crate::watch`) nor changed.
///
/// The section's pages are reserved and the runtime commits each before it
/// shows it, which holds for every view of the section. The caller holds
/// `crate::watch::title_memory_reading`: until it lets go the title sees
/// the same pages at `at`.
pub(crate) fn beside(at: usize, len: usize) -> Option<usize> {
    let known = {
        let v = views();
        let Cover::Run(section, offset) = cover_in(&v.views, at, len) else {
            return None;
        };
        v.whole.iter().find(|w| w.0 == section).map(|w| (w.1, offset))
    };
    if let Some((base, offset)) = known {
        return (base != 0).then(|| base + offset as usize);
    }
    let mut v = views_mut();
    let Cover::Run(section, offset) = cover_in(&v.views, at, len) else {
        return None;
    };
    let base = match v.whole.iter().find(|w| w.0 == section) {
        Some(w) => w.1,
        None => {
            let &(_, bytes, _) = v.sections.iter().find(|s| s.0 == section)?;
            // SAFETY: the whole of a section the runtime made; a view the
            // title sees is of it, so its handle is open.
            let base = unsafe { mem::MapViewOfFile(section as _, mem::FILE_MAP_WRITE, 0, 0, bytes as usize) }.Value as usize;
            if base == 0 {
                tracing::warn!(error = %std::io::Error::last_os_error(), "no view of the title's pages beside its own");
            }
            v.whole.push((section, base));
            base
        }
    };
    (base != 0).then(|| base + offset as usize)
}

/// Our own address of the 64 KiB page the title sees at `page` ([`beside`]),
/// and every address the title sees it at (0: no more); `None` if the page is
/// in no view of a section, or in very many. While the caller holds
/// `crate::watch::title_memory_reading`.
pub(crate) fn beside_page(page: usize) -> Option<(usize, [usize; 8])> {
    for asked in [false, true] {
        {
            let v = views();
            let (&base, &(bytes, section, offset)) = v.views.range(..=page).next_back()?;
            let within = page.wrapping_sub(base);
            if within >= bytes || !within.is_multiple_of(K64) {
                return None;
            }
            let offset = offset + within as u64;
            if let Some(whole) = v.whole.iter().find(|w| w.0 == section) {
                let mut shown = [0; 8];
                let all = v.pages.get(&(section, offset))?;
                shown.get_mut(..all.len())?.copy_from_slice(all);
                return (whole.1 != 0).then(|| (whole.1 + offset as usize, shown));
            }
        }
        if asked || beside(page, K64).is_none() {
            return None;
        }
    }
    None
}

/// Whether `[at, at + len)` is private memory, all committed and
/// read-write: what [`From::Part`] takes. One question to Windows (it
/// walks the page tables to the end of the pages that share the first
/// one's state: a millisecond in the title's big blocks, so ask when a
/// copy is made, not when it is used).
pub(crate) fn private_whole(at: usize, len: usize) -> bool {
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == mem::MEM_COMMIT
        && info.Type == mem::MEM_PRIVATE
        && info.Protect == mem::PAGE_READWRITE
        && (info.BaseAddress as usize).saturating_add(info.RegionSize) >= at.saturating_add(len)
}

fn hr<T>(result: &windows::core::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(e) => format!("REFUSED {:#010x} ({})", e.code().0, e.message().trim()),
    }
}

/// A queue, a list and a fence of the probe's own on `device`: nothing of
/// the host's submissions is touched.
pub(crate) struct Rig {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    done: u64,
    event: HANDLE,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: our event.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

impl Rig {
    pub(crate) fn new(device: &ID3D12Device) -> windows::core::Result<Rig> {
        // SAFETY: plain creation of objects of our own.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            Ok(Rig { device: device.clone(), queue, allocator, list, fence, done: 0, event })
        }
    }

    /// Records with `record`, runs it and waits (ten seconds at most).
    fn run(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> windows::core::Result<()> {
        // SAFETY: our own list and queue, one run at a time.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            record(&self.list);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.done += 1;
            self.queue.Signal(&self.fence, self.done)?;
            self.fence.SetEventOnCompletion(self.done, self.event)?;
            if WaitForSingleObject(self.event, 10_000).0 != 0 {
                return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
            }
            self.device.GetDeviceRemovedReason()
        }
    }

    fn committed(&self, kind: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> windows::core::Result<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(size, D3D12_RESOURCE_FLAG_NONE), state, None, &mut buffer)?
        };
        buffer.ok_or_else(windows::core::Error::empty)
    }

    /// What the GPU reads of `size` bytes of `resource` from `offset`.
    pub(crate) fn fetch(&mut self, resource: &ID3D12Resource, offset: u64, size: usize) -> windows::core::Result<Vec<u8>> {
        let back = self.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_STATE_COPY_DEST)?;
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(&back, 0, resource, offset, size as u64) })?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds `size` bytes until unmapped.
        unsafe {
            back.Map(0, None, Some(&mut data))?;
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
            back.Unmap(0, None);
            Ok(bytes)
        }
    }

    /// The GPU writes `bytes` at `offset` of `resource` (a copy).
    pub(crate) fn store(&mut self, resource: &ID3D12Resource, offset: u64, bytes: &[u8]) -> windows::core::Result<()> {
        let up = self.committed(D3D12_HEAP_TYPE_UPLOAD, bytes.len() as u64, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's bytes until unmapped.
        unsafe {
            up.Map(0, None, Some(&mut data))?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast::<u8>(), bytes.len());
            up.Unmap(0, None);
        }
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(resource, offset, &up, 0, bytes.len() as u64) })
    }

    /// A compute shader stores, through a root unordered-access view at
    /// `gpu`, the sum of the buffer's first two words in its third.
    fn shade(&mut self, gpu: u64) -> windows::core::Result<()> {
        const SOURCE: &str = "#define RS \"UAV(u0)\"\nRWByteAddressBuffer b : register(u0);\n[RootSignature(RS)]\n[numthreads(1, 1, 1)]\nvoid main() { b.Store(8, b.Load(0) + b.Load(4)); }\n";
        let mut code: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through the call; then the
        // blob's own bytes, which hold the root signature too.
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("inplace"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)?;
            let code = code.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = self.device.CreateRootSignature(0, bytes)?;
            let pso = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })?;
            (root, pso)
        };
        // SAFETY: an open list of ours; the view names a live buffer.
        self.run(|list| unsafe {
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRootUnorderedAccessView(0, gpu);
            list.Dispatch(1, 1, 1);
        })
    }

    /// Milliseconds the card takes to copy `bytes` of `from` into its own
    /// memory, the best of three.
    fn copy_ms(&mut self, from: &ID3D12Resource, bytes: u64) -> windows::core::Result<f64> {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut to: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut to)?
        };
        let to = to.ok_or_else(windows::core::Error::empty)?;
        let mut best = f64::MAX;
        for _ in 0..3 {
            let started = std::time::Instant::now();
            // SAFETY: two live buffers of `bytes` bytes or more.
            self.run(|list| unsafe { list.CopyBufferRegion(&to, 0, from, 0, bytes) })?;
            best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(best)
    }
}

fn fill(at: *mut u8, len: usize, seed: u8) {
    for i in 0..len {
        // SAFETY: the caller's own committed memory of `len` bytes.
        unsafe { at.add(i).write((i as u8).wrapping_mul(31).wrapping_add(seed)) };
    }
}

fn same(at: *const u8, bytes: &[u8]) -> bool {
    // SAFETY: the caller's own committed memory of that length.
    unsafe { std::slice::from_raw_parts(at, bytes.len()) == bytes }
}

/// The process's working set in MB.
fn working_set_mb() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut counters = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(windows_sys::Win32::System::Threading::GetCurrentProcess(), &mut counters, counters.cb) };
    counters.WorkingSetSize as u64 >> 20
}

/// What the probe found. The lines are the whole account; the flags are
/// what the stages build on.
#[derive(Default)]
pub(crate) struct Probe {
    pub(crate) lines: Vec<String>,
    /// A part of private, write-watched memory opens, a buffer in it shows
    /// the memory's bytes to the GPU, also those the CPU wrote afterwards.
    pub(crate) part_reads: bool,
    /// What the GPU writes there (a copy, and a shader through unordered
    /// access) the CPU reads at the memory's address.
    pub(crate) part_writes: bool,
    /// The same two for a committed section, through a view of it.
    pub(crate) section_reads: bool,
    pub(crate) section_writes: bool,
    /// The section's heap outlives the view: the GPU's write with no view
    /// mapped shows in a view mapped afterwards.
    pub(crate) section_outlives_views: bool,
    /// A section made with `SEC_RESERVE` (as `xmem` makes the page pool)
    /// was refused.
    pub(crate) reserved_section_refused: bool,
    /// A view of our own of a committed section, opened by its address
    /// (`OpenExistingHeapFromAddress`): the GPU reads what the CPU wrote
    /// through another view of the same pages (as the title maps them), and
    /// the CPU reads there what the GPU wrote – the unified memory mode's
    /// way to the page pool (`VICTORY_UMA`).
    pub(crate) own_view_reads: bool,
    pub(crate) own_view_writes: bool,
    /// Views of a section mapped out of order with a hole between them, as
    /// the title maps its page pool, opened where they are
    /// (`OpenExistingHeapFromAddress1`): the GPU reads the views' bytes in
    /// the title's order and the CPU reads what the GPU wrote ([`scattered`]).
    pub(crate) scattered_reads: bool,
    pub(crate) scattered_writes: bool,
    /// And with a view unmapped under the heap, the heap still shows the
    /// page the view showed.
    pub(crate) scattered_outlives_views: bool,
}

/// Tries the openings on memory of the probe's own, made the way `xmem`
/// makes title memory, with a queue of its own on `device`; `memory`
/// gives the card's memory account (`Host::video_memory`) where there is
/// one. Nothing of the title's is touched. `mb` is the size of the cost
/// measurement (0 leaves it out).
pub(crate) fn probe(device: &ID3D12Device, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) -> Probe {
    let mut p = Probe::default();
    let mut rig = match Rig::new(device) {
        Ok(rig) => rig,
        Err(e) => {
            p.lines.push(format!("no queue of its own: {e}"));
            return p;
        }
    };
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query that fills our structure.
    let _ = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) };
    p.lines.push(format!(
        "the device: ID3D12Device3 {}, ID3D12Device13 {} (parts of an allocation); cross-adapter row-major textures {}; heap tier {}",
        device.cast::<ID3D12Device3>().is_ok(),
        device.cast::<ID3D12Device13>().is_ok(),
        options.CrossAdapterRowMajorTextureSupported.as_bool(),
        options.ResourceHeapTier.0
    ));
    // SAFETY: memory of the probe's own, made and released here; every
    // address used lies inside it.
    unsafe {
        private(&mut p, &mut rig);
        section(&mut p, &mut rig);
        own_view(&mut p, &mut rig);
        if mb > 0 {
            cost(&mut p, &mut rig, memory, mb);
        }
    }
    p.lines.push(format!(
        "VERDICT: private memory in place: reads {}, writes {}; the page pool's section in place: reads {}, writes {}, whatever the views do {}; \
         a reserved section is refused {} (the pool must be made committed to be opened); \
         a view of our own of the pool's section, opened by address: reads {}, writes {}",
        p.part_reads, p.part_writes, p.section_reads, p.section_writes, p.section_outlives_views, p.reserved_section_refused,
        p.own_view_reads, p.own_view_writes
    ));
    p
}

fn describe(heap: &ID3D12Heap) -> String {
    // SAFETY: a plain query.
    let d = unsafe { heap.GetDesc() };
    format!(
        "heap of {} KiB: type {} (4 = custom), CPU pages {} (3 = write-back), pool {} (1 = the PC's memory), alignment {}, flags {:#x} (0x1 shared, 0x20 cross-adapter, 0x200 write watch, 0x400 shader atomics)",
        d.SizeInBytes >> 10,
        d.Properties.Type.0,
        d.Properties.CPUPageProperty.0,
        d.Properties.MemoryPoolPreference.0,
        d.Alignment,
        d.Flags.0
    )
}

/// Private memory, reserved as `xmem` reserves the title's heaps
/// (committed, read-write, write-watched): a part of it opened.
unsafe fn private(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 64 * K64;
    // SAFETY (the whole function): the allocation below, `SIZE` bytes.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if base.is_null() {
            p.lines.push("private memory: none to try with".to_owned());
            return;
        }
        // The part: 16 pages from the 16th on.
        let (at, bytes) = (base.add(16 * K64), 16 * K64);
        let whole = open(&rig.device, From::Region(base as usize));
        p.lines.push(format!("private memory, the whole allocation (OpenExistingHeapFromAddress): {}", hr(&whole)));
        drop(whole);
        let opened = open(&rig.device, From::Part(at as usize, bytes));
        p.lines.push(format!("private memory, a part of it (OpenExistingHeapFromAddress1): {}", hr(&opened)));
        if let Ok(heap) = &opened {
            p.lines.push(format!("  {}", describe(heap)));
            let placed = place(&rig.device, heap, K64 as u64, 4 * K64 as u64);
            p.lines.push(format!("  a buffer placed in it (cross-adapter, unordered access): {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = at.add(K64);
                fill(memory, 4 * K64, 1);
                let first = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                fill(memory, 4 * K64, 77);
                let second = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                p.part_reads = first && second;
                p.lines.push(format!("  the GPU reads the memory's bytes: {first}; and those the CPU wrote afterwards, with no call in between: {second}"));
                mem::ResetWriteWatch(base.cast(), SIZE);
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x5a).collect();
                let copied = rig.store(buffer, 4096, &new).is_ok() && same(memory.add(4096), &new);
                let (mut found, mut count, mut granularity) = ([0usize; 64], 64usize, 0u32);
                let watched = mem::GetWriteWatch(0, base.cast(), SIZE, found.as_mut_ptr().cast(), &mut count, &mut granularity) == 0;
                memory.cast::<[u32; 3]>().write([40, 2, 0]);
                let shaded = rig.shade(buffer.GetGPUVirtualAddress());
                let shader = shaded.is_ok() && memory.cast::<[u32; 3]>().read()[2] == 42;
                p.part_writes = copied && shader;
                p.lines.push(format!(
                    "  the CPU reads at the memory's address what the GPU wrote: by a copy {copied}; by a shader through unordered access {shader} ({}); \
                     write watching saw {} of the copy's 16 pages{}",
                    hr(&shaded),
                    if watched { count } else { 0 },
                    if watched { "" } else { " (the asking failed)" }
                ));
            }
            // What the title can still do with the pages while the heap stands.
            let mut old = 0;
            let protect_in = mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
            if protect_in {
                mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READWRITE, &mut old);
            }
            let decommit_in = mem::VirtualFree(at.add(9 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            let decommit_out = mem::VirtualFree(base.add(40 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            p.lines.push(format!(
                "  with the heap standing, the title's own calls: read-only inside the part {protect_in}, decommit inside {decommit_in}, decommit outside {decommit_out} \
                 (false inside means the heap must go before the title frees or guards those pages)"
            ));
            drop(placed);
        }
        drop(opened);
        let freed = mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE) != 0;
        p.lines.push(format!("  released after the heap went: {freed}"));
    }
}

/// A section and a view of it in a placeholder, as `xmem` maps physical
/// pages: reserved (as it is made today) and committed.
unsafe fn section(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 32 * K64;
    // SAFETY (the whole function): the sections, placeholder and views
    // made below.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let reserved = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_RESERVE, 0, SIZE as u32, std::ptr::null());
        if !reserved.is_null() {
            let opened = open(&rig.device, From::Section(reserved as usize));
            p.reserved_section_refused = opened.is_err();
            p.lines.push(format!("a section made reserved, as the page pool is today (OpenExistingHeapFromFileMapping): {}", hr(&opened)));
            drop(opened);
            windows_sys::Win32::Foundation::CloseHandle(reserved);
        }
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SIZE as u32, std::ptr::null());
        let hole = mem::VirtualAlloc2(process, std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER, mem::PAGE_NOACCESS, std::ptr::null_mut(), 0).cast::<u8>();
        if handle.is_null() || hole.is_null() {
            p.lines.push("a committed section: none to try with".to_owned());
            return;
        }
        // Pages 4..12 of the section at the placeholder's start.
        mem::VirtualFree(hole.cast(), 8 * K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER);
        let view = mem::MapViewOfFile3(handle, process, hole.cast(), (4 * K64) as u64, 8 * K64, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0);
        let opened = open(&rig.device, From::Section(handle as usize));
        p.lines.push(format!("a section made committed (OpenExistingHeapFromFileMapping): {}", hr(&opened)));
        let mut unmapped = false;
        if let (Ok(heap), false) = (&opened, view.Value.is_null()) {
            p.lines.push(format!("  {}", describe(heap)));
            // The section's page 5 is the view's second page.
            let placed = place(&rig.device, heap, 5 * K64 as u64, 2 * K64 as u64);
            p.lines.push(format!("  a buffer placed at the section's offset of a view's pages: {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = hole.add(K64);
                fill(memory, 2 * K64, 3);
                p.section_reads = rig.fetch(buffer, 0, 2 * K64).is_ok_and(|got| same(memory, &got));
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x33).collect();
                p.section_writes = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The guard of `watch.rs`: the view read-only.
                let mut old = 0;
                let guarded = mem::VirtualProtect(memory.cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x44).collect();
                let through = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The view goes; the GPU writes; another view shows it.
                unmapped = mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x55).collect();
                let stored = rig.store(buffer, 0, &new).is_ok();
                let other = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, (5 * K64) as u32, K64);
                p.section_outlives_views = unmapped && stored && !other.Value.is_null() && same(other.Value.cast(), &new);
                p.lines.push(format!(
                    "  the GPU reads the view's bytes {}; the CPU reads through the view what the GPU wrote {}; the view made read-only under the heap {guarded}, \
                     and the GPU writes it all the same {through}; the view unmapped under the heap {unmapped}, the GPU's write then shows in a view mapped afterwards {}",
                    p.section_reads, p.section_writes, p.section_outlives_views
                ));
                if !other.Value.is_null() {
                    mem::UnmapViewOfFile(other);
                }
            }
        }
        drop(opened);
        if !unmapped && !view.Value.is_null() {
            mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER);
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
        // The placeholder was split in two: each half is released.
        mem::VirtualFree(hole.cast(), 0, mem::MEM_RELEASE);
        mem::VirtualFree(hole.add(8 * K64).cast(), 0, mem::MEM_RELEASE);
    }
}

/// A committed section, a view of our own of all of it opened by its
/// address, and a view of some of its pages in a placeholder (as `xmem`
/// maps physical pages for the title): what the CPU writes through the
/// title's view the GPU reads through our heap, and the other way round.
unsafe fn own_view(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 32 * K64;
    // SAFETY (the whole function): the section, views and placeholder made
    // below; every address used lies inside them.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SIZE as u32, std::ptr::null());
        if handle.is_null() {
            p.lines.push("own view of a section: none to try with".to_owned());
            return;
        }
        let ours = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, 0, SIZE);
        let hole = mem::VirtualAlloc2(process, std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER, mem::PAGE_NOACCESS, std::ptr::null_mut(), 0).cast::<u8>();
        let title = if hole.is_null() {
            mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: std::ptr::null_mut() }
        } else {
            // the section's pages 4..12 where the title would see them
            mem::MapViewOfFile3(handle, process, hole.cast(), (4 * K64) as u64, 8 * K64, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0)
        };
        if ours.Value.is_null() || title.Value.is_null() {
            p.lines.push("own view of a section: the views could not be mapped".to_owned());
        } else {
            let opened = open(&rig.device, From::Region(ours.Value as usize));
            p.lines.push(format!("a view of our own of a committed section, opened by address (OpenExistingHeapFromAddress): {}", hr(&opened)));
            if let Ok(heap) = &opened {
                // the section's page 5 = the title view's second page
                let placed = place(&rig.device, heap, 5 * K64 as u64, 2 * K64 as u64);
                if let Ok(buffer) = &placed {
                    let memory = title.Value.cast::<u8>().add(K64);
                    fill(memory, 2 * K64, 9);
                    let first = rig.fetch(buffer, 0, 2 * K64).is_ok_and(|got| same(memory, &got));
                    fill(memory, 2 * K64, 99);
                    let second = rig.fetch(buffer, 0, 2 * K64).is_ok_and(|got| same(memory, &got));
                    p.own_view_reads = first && second;
                    let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x66).collect();
                    p.own_view_writes = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                    p.lines.push(format!(
                        "  the GPU reads what the CPU wrote through the title's view: {first}, and again after another write: {second}; \
                         the CPU reads through the title's view what the GPU wrote: {}",
                        p.own_view_writes
                    ));
                } else {
                    p.lines.push(format!("  a buffer placed in it: {}", hr(&placed)));
                }
            }
            drop(opened);
        }
        if !title.Value.is_null() {
            mem::UnmapViewOfFile2(process, title, 0);
        }
        if !hole.is_null() {
            mem::VirtualFree(hole.cast(), 0, mem::MEM_RELEASE);
        }
        if !ours.Value.is_null() {
            mem::UnmapViewOfFile(ours);
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
    }
}

/// Views of a committed section mapped out of order in a placeholder, with
/// a hole between them, as the title maps its page pool; the address range
/// itself is opened as one part and one buffer placed over it. Only a host
/// that makes the heap of the views' own pages passes (under Wine on
/// amdgpu: `tools/uma-shim`, which wraps them in one dma-buf); the
/// Direct3D runtime of Windows refuses the range.
unsafe fn scattered(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 32 * K64;
    // SAFETY (the whole function): the section, views and placeholder made
    // below; every address used lies inside them.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SIZE as u32, std::ptr::null());
        let hole = mem::VirtualAlloc2(process, std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER, mem::PAGE_NOACCESS, std::ptr::null_mut(), 0).cast::<u8>();
        if handle.is_null() || hole.is_null() {
            p.lines.push("views out of order: none to try with".to_owned());
            return;
        }
        // The placeholder cut into pages 0, 1..3, 3, 4 and 5..8; the section's page 9 at 0,
        // its pages 3..5 at 1, nothing at 3, its page 20 at 4.
        for (at, n) in [(0, 1), (1, 2), (3, 1), (4, 1)] {
            mem::VirtualFree(hole.add(at * K64).cast(), n * K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER);
        }
        let view = |at: usize, n: usize, page: usize| {
            mem::MapViewOfFile3(handle, process, hole.add(at * K64).cast(), (page * K64) as u64, n * K64, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0)
        };
        let views = [view(0, 1, 9), view(1, 2, 3), view(4, 1, 20)];
        if views.iter().any(|v| v.Value.is_null()) {
            p.lines.push("views out of order: the views could not be mapped".to_owned());
        } else {
            let opened = open(&rig.device, From::Part(hole as usize, 5 * K64));
            p.lines.push(format!("views of a section out of order with a hole, opened where they are (OpenExistingHeapFromAddress1): {}", hr(&opened)));
            let placed = opened.as_ref().ok().map(|heap| place(&rig.device, heap, 0, 5 * K64 as u64));
            if let Some(Ok(buffer)) = &placed {
                // what the views show: pages 0..3 and 4 of the range
                let shown = |got: &[u8]| same(hole, &got[..3 * K64]) && same(hole.add(4 * K64), &got[4 * K64..]);
                fill(hole, 3 * K64, 21);
                fill(hole.add(4 * K64), K64, 22);
                let first = rig.fetch(buffer, 0, 5 * K64).is_ok_and(|got| shown(&got));
                // the title guards a view (`watch.rs`), writes through another
                let mut old = 0;
                mem::VirtualProtect(hole.add(4 * K64).cast(), K64, mem::PAGE_READONLY, &mut old);
                fill(hole, 3 * K64, 23);
                let second = rig.fetch(buffer, 0, 5 * K64).is_ok_and(|got| shown(&got));
                p.scattered_reads = first && second;
                // the GPU writes the range's page 2 (the section's page 4) and its guarded page 4
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x77).collect();
                let copied = rig.store(buffer, 2 * K64 as u64, &new).is_ok() && same(hole.add(2 * K64), &new);
                let guarded = rig.store(buffer, 4 * K64 as u64, &new).is_ok() && same(hole.add(4 * K64), &new);
                let other = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, (4 * K64) as u32, K64);
                let elsewhere = !other.Value.is_null() && same(other.Value.cast(), &new);
                p.scattered_writes = copied && guarded && elsewhere;
                // the view of the section's page 9 goes; the GPU writes where it was
                let unmapped = mem::UnmapViewOfFile2(process, views[0], mem::MEM_PRESERVE_PLACEHOLDER) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x78).collect();
                let stored = rig.store(buffer, 0, &new).is_ok();
                let nine = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, (9 * K64) as u32, K64);
                p.scattered_outlives_views = unmapped && stored && !nine.Value.is_null() && same(nine.Value.cast(), &new);
                p.lines.push(format!(
                    "  the GPU reads the views' bytes in the title's order: {first}, and after a guard and another write: {second}; the CPU reads what the GPU wrote: \
                     through the view {copied}, through a guarded view {guarded}, through another view of that page {elsewhere}; \
                     with a view unmapped, the GPU's write lands in the page it showed: {}",
                    p.scattered_outlives_views
                ));
                for v in [other, nine] {
                    if !v.Value.is_null() {
                        mem::UnmapViewOfFile(v);
                    }
                }
            } else if let Some(Err(e)) = &placed {
                p.lines.push(format!("  a buffer placed in it: REFUSED {e}"));
            }
            drop(placed);
            drop(opened);
        }
        for v in views {
            if !v.Value.is_null() {
                mem::UnmapViewOfFile2(process, v, mem::MEM_PRESERVE_PLACEHOLDER);
            }
        }
        for at in [0, 1, 3, 4, 5] {
            mem::VirtualFree(hole.add(at * K64).cast(), 0, mem::MEM_RELEASE);
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
    }
}

/// What opening costs, on `mb` MB each of private memory never touched
/// and of a committed section never touched: the time, the working set,
/// the card's account of the PC's memory shared with it; and how fast the
/// card copies out of such a heap against a shared buffer of today's kind.
unsafe fn cost(p: &mut Probe, rig: &mut Rig, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) {
    let bytes = mb << 20;
    let shared = || memory().map_or(0, |m| m[3] >> 20);
    let ms = |speed: Option<f64>| speed.map_or("?".to_owned(), |ms| format!("{ms:.1}"));
    // SAFETY (the whole function): the allocation and the section below.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), bytes, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if !base.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Part(base as usize, bytes));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of private memory never touched: {}; opened in {took:.1} ms; working set {set} -> {} MB; shared with the card {account} -> {} MB; \
                 the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, (bytes as u64 >> 32) as u32, bytes as u32, std::ptr::null());
        if !handle.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Section(handle as usize));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let (set_opened, account_opened) = (working_set_mb(), shared());
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of a committed section never touched: {}; opened in {took:.1} ms; working set {set} -> {set_opened} -> after the card read all of it {} MB; \
                 shared with the card {account} -> {account_opened} -> {} MB; the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
        // Today's kind of host copy, for the comparison.
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let made = rig.device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(bytes as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        );
        if let (Ok(()), Some(buffer)) = (made, buffer) {
            let speed = rig.copy_ms(&buffer, bytes as u64).ok();
            p.lines.push(format!("cost, for comparison: the card copies {mb} MB out of a shared buffer of today's kind in {} ms", ms(speed)));
        }
    }
}

// The census: which of the title memory that has host copies today could
// be opened, and by which opening.

/// Counts and bytes by kind, in the order of [`KINDS`].
#[derive(Default, Clone, Copy)]
struct Tally([(u64, u64); 6]);

const KINDS: [&str; 6] = [
    "private, committed whole (a part can be opened)",
    "view memory, one run of a section (one placed buffer)",
    "view memory, scattered pages",
    "view memory with unmapped pages",
    "private but not committed whole, or guarded",
    "other",
];

fn kind_of(at: usize, len: usize, known: &mut Vec<(usize, usize)>) -> usize {
    match cover(at, len) {
        Cover::Run(..) => return 1,
        Cover::Scattered => return 2,
        Cover::Holes(_) => return 3,
        Cover::None => {}
    }
    let end = at + len;
    if known.iter().any(|&(from, to)| from <= at && end <= to) {
        return 0;
    }
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    if n == 0 {
        return 5;
    }
    let reach = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    if info.Type == mem::MEM_PRIVATE && info.State == mem::MEM_COMMIT && info.Protect == mem::PAGE_READWRITE {
        known.push((info.BaseAddress as usize, reach));
        return if reach >= end { 0 } else { 4 };
    }
    match info.Type {
        mem::MEM_PRIVATE => 4,
        mem::MEM_MAPPED => 3,
        _ => 5,
    }
}

/// The census lines for `spans` (start, bytes, whether a window outside
/// buffers).
fn census_of(spans: &[(u64, u64, bool)]) -> Vec<String> {
    let mut known = Vec::new();
    let (mut buffers, mut windows) = (Tally::default(), Tally::default());
    for &(start, len, window) in spans {
        let kind = kind_of(start as usize, len as usize, &mut known);
        let tally = if window { &mut windows } else { &mut buffers };
        tally.0[kind].0 += 1;
        tally.0[kind].1 += len;
    }
    let mut lines = Vec::new();
    for (name, tally) in [("title buffers", buffers), ("windows outside buffers", windows)] {
        let all = tally.0.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        lines.push(format!("census, {name}: {} of {} MB", all.0, all.1 >> 20));
        for (kind, &(n, bytes)) in KINDS.iter().zip(&tally.0) {
            if n > 0 {
                lines.push(format!("census,   {kind}: {n} of {} MB", bytes >> 20));
            }
        }
    }
    let v = views();
    let (count, bytes) = (v.views.len(), v.views.values().map(|view| view.0 as u64).sum::<u64>());
    let pages = v.views.values().filter(|view| view.0 == K64).count();
    let big = v.views.values().map(|view| view.0).max().unwrap_or(0);
    lines.push(format!(
        "census, the title's views of physical pages: {count} of {} MB; {pages} of them one 64 KiB page; the longest {} MB",
        bytes >> 20,
        big >> 20
    ));
    for &(_, bytes, committed) in &v.sections {
        lines.push(format!(
            "census, a section of {} MB, {}",
            bytes >> 20,
            if committed { "committed: it can be opened as one heap" } else { "reserved: refused as a heap until it is made with SEC_COMMIT" }
        ));
    }
    lines
}

/// With [`probe_level`] 2: one part of the title's own private memory
/// (the start of the biggest such title buffer, 4 MiB at most) is opened
/// for a moment, a buffer placed, 64 KiB read by the GPU and compared
/// with what the CPU reads there (the title may be writing it meanwhile:
/// the count of equal bytes is given), and all of it released. While the
/// heap stands (milliseconds) a `VirtualFree` of the title's on those
/// pages would fail.
fn real_part(spans: &[(u64, u64, bool)]) -> Vec<String> {
    let Some(host) = crate::host::host() else {
        return Vec::new();
    };
    let mut known = Vec::new();
    let found = spans
        .iter()
        .filter(|s| !s.2 && s.1 >= 2 * K64 as u64)
        .filter(|s| kind_of(s.0 as usize, s.1 as usize, &mut known) == 0)
        .max_by_key(|s| s.1);
    let Some(&(start, len, _)) = found else {
        return vec!["the title's memory: no title buffer in private, committed memory to try".to_owned()];
    };
    let at = (start as usize).next_multiple_of(K64);
    let bytes = ((start + len) as usize).saturating_sub(at).min(4 << 20) & !(K64 - 1);
    if bytes == 0 || !private_whole(at, bytes) {
        return vec!["the title's memory: the buffer found holds no whole 64 KiB page that is still committed".to_owned()];
    }
    let mut lines = Vec::new();
    let (set, started) = (working_set_mb(), std::time::Instant::now());
    let opened = open(&host.device, From::Part(at, bytes));
    lines.push(format!(
        "the title's memory, {} KiB at {at:#x} (of the title buffer {start:#x}+{len:#x}): {}; in {:.1} ms; working set {set} -> {} MB",
        bytes >> 10,
        hr(&opened),
        started.elapsed().as_secs_f64() * 1000.0,
        working_set_mb()
    ));
    if let Ok(heap) = &opened {
        let placed = place(&host.device, heap, 0, bytes as u64);
        lines.push(format!("  a buffer placed over it: {}", hr(&placed)));
        if let (Ok(buffer), Ok(mut rig)) = (&placed, Rig::new(&host.device)) {
            let mut before = vec![0u8; K64];
            crate::host::copy_mapped(before.as_mut_ptr(), at as *const u8, K64, false);
            let got = rig.fetch(buffer, 0, K64);
            let mut after = vec![0u8; K64];
            crate::host::copy_mapped(after.as_mut_ptr(), at as *const u8, K64, false);
            match got {
                Ok(got) => {
                    let equal = (0..K64).filter(|&i| got[i] == before[i] || got[i] == after[i]).count();
                    let zeros = got.iter().filter(|&&b| b == 0).count();
                    lines.push(format!(
                        "  the GPU read 64 KiB of the title's own bytes: {equal} of {K64} equal to what the CPU read just before or just after ({zeros} of them zero)"
                    ));
                }
                Err(e) => lines.push(format!("  the GPU's read failed: {e}")),
            }
        }
    }
    lines
}

/// Called once a second by the thread that submits, before a submission
/// (`host::sweep`): with [`probe_level`], the probe and the Stage 0 tests
/// at the first call, then the census (on a thread of its own: it asks
/// Windows about every copy) every 30 seconds.
pub(crate) fn tick() {
    arena::tick();
    if level() > 0 || uma::level() > 0 {
        say();
    }
    if probe_level() == 0 {
        return;
    }
    static STARTED: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms().max(1);
    let started = match STARTED.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => {
            let Some(host) = crate::host::host() else {
                return;
            };
            let mb = std::env::var("VICTORY_INPLACE_PROBE_MB").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(64usize);
            let took = std::time::Instant::now();
            let probe = probe(&host.device, &|| host.video_memory(), mb.min(1024));
            for line in &probe.lines {
                tracing::info!("in place probe: {line}");
            }
            tracing::info!("in place probe: took {:.0} ms", took.elapsed().as_secs_f64() * 1000.0);
            if gates::wanted() {
                gates::run(&host.device, &|| host.video_memory());
            }
            // The census counts from here (the tests may take a minute).
            let after = crate::host::now_ms().max(1);
            STARTED.store(after, Ordering::Relaxed);
            after
        }
        Err(started) => started,
    };
    // The census every 30 seconds, on a thread of its own, one at a time.
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let which = DONE.load(Ordering::Relaxed);
    if now >= started + 30_000 * (which + 1) && !BUSY.swap(true, Ordering::AcqRel) {
        DONE.store((now - started) / 30_000, Ordering::Relaxed);
        std::thread::spawn(move || {
            let spans = crate::shadow::spans();
            // In full at 30 and 150 seconds.
            if which == 0 || which == 4 {
                for line in census_of(&spans) {
                    tracing::info!("in place {line}");
                }
            }
            for line in census_summary(&spans, (now - started) / 1000) {
                tracing::info!("in-place probe: {line}");
            }
            if which == 0 && probe_level() >= 2 {
                for line in real_part(&spans) {
                    tracing::info!("in place probe: {line}");
                }
            }
            BUSY.store(false, Ordering::Release);
        });
    }
}

/// The title's `XMemVirtualAlloc` allocations by base, while the probe is
/// on: bytes, and the family (protection asked for, kind, flags), for the
/// census to say which families hold the memory the card uses.
static FAMILIES: std::sync::Mutex<BTreeMap<usize, (usize, (u32, u32, u64))>> = std::sync::Mutex::new(BTreeMap::new());

/// `xmem` gave the title `[at, at + size)` asked for as `protect`, `kind`,
/// `flags` (with `VICTORY_INPLACE_PROBE` only; nothing otherwise).
pub fn title_memory_family(at: usize, size: usize, protect: u32, kind: u32, flags: u64) {
    if probe_level() == 0 || at == 0 {
        return;
    }
    FAMILIES.lock().unwrap_or_else(|e| e.into_inner()).insert(at, (size, (protect, kind, flags)));
}

/// The title released the allocation at `at`.
pub fn title_memory_family_gone(at: usize) {
    if probe_level() == 0 {
        return;
    }
    FAMILIES.lock().unwrap_or_else(|e| e.into_inner()).remove(&at);
}

/// Whether the in-place probe and census are on (`VICTORY_INPLACE_PROBE`).
pub fn inplace_probe_on() -> bool {
    probe_level() > 0
}

/// Bytes of the union of `spans` (start, bytes).
fn union_bytes(mut spans: Vec<(u64, u64)>) -> u64 {
    spans.sort_unstable();
    let (mut total, mut reach) = (0u64, 0u64);
    for (start, len) in spans {
        let end = start + len;
        if end <= reach {
            continue;
        }
        total += end - start.max(reach);
        reach = end;
    }
    total
}

/// The census in a few lines: the title memory the card uses (that has
/// host copies today), private against the page pool, and which allocation
/// families hold the private part (the S2 gate of `docs/in-place-plan.md`).
fn census_summary(spans: &[(u64, u64, bool)], seconds: u64) -> Vec<String> {
    let mut known = Vec::new();
    let mut by: [Vec<(u64, u64)>; 3] = Default::default();
    for &(start, len, _) in spans {
        let class = match kind_of(start as usize, len as usize, &mut known) {
            0 | 4 => 0,
            1..=3 => 1,
            _ => 2,
        };
        by[class].push((start, len));
    }
    let families = FAMILIES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut per: BTreeMap<Option<(u32, u32, u64)>, Vec<(u64, u64)>> = BTreeMap::new();
    for &(start, len) in &by[0] {
        let family = families.range(..=start as usize).next_back().filter(|(base, f)| *base + f.0 > start as usize).map(|(_, f)| f.1);
        per.entry(family).or_default().push((start, len));
    }
    let counts = [by[0].len(), by[1].len(), by[2].len()];
    let bytes: Vec<u64> = by.into_iter().map(union_bytes).collect();
    let mut fams: Vec<(Option<(u32, u32, u64)>, usize, u64)> = per.into_iter().map(|(f, v)| (f, v.len(), union_bytes(v))).collect();
    fams.sort_by(|a, b| b.2.cmp(&a.2));
    let private = bytes[0].max(1);
    let top3: u64 = fams.iter().take(3).map(|f| f.2).sum();
    let named = fams
        .iter()
        .take(8)
        .map(|(f, n, b)| {
            let name = match f {
                Some((p, k, fl)) => format!("protect {p:#x} kind {k:#x} flags {fl:#x}{}", if p & !0x7ff != 0 { " (GPU access bits)" } else { "" }),
                None => "no XMemVirtualAlloc family known".to_owned(),
            };
            format!("{name}: {} MB in {n} ({:.0}%)", b >> 20, *b as f64 * 100.0 / private as f64)
        })
        .collect::<Vec<_>>()
        .join("; ");
    vec![
        format!(
            "census at {seconds} s: title memory the card uses (host copies today): private {} MB in {} spans, page pool {} MB in {}, other {} MB in {}",
            bytes[0] >> 20,
            counts[0],
            bytes[1] >> 20,
            counts[1],
            bytes[2] >> 20,
            counts[2]
        ),
        format!(
            "census at {seconds} s: the private part by allocation family: {}; the top 3 families hold {:.0}% (the S2 gate wants >= 70% in a few families)",
            if named.is_empty() { "none".to_owned() } else { named },
            top3 as f64 * 100.0 / private as f64
        ),
    ]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Views as the runtime tells them: a range inside one view, or over
    /// views that continue each other in one section, is one run; over
    /// views from elsewhere it is scattered; over a gap it has holes.
    #[test]
    fn the_views_say_how_much_of_a_range_is_there() {
        const K64: usize = 64 << 10;
        // Addresses nothing has: only the record is asked.
        let at = 0x7ff1_0000_0000_usize;
        for (block, blocks) in [(0, 1), (1, 1), (4, 2)] {
            super::title_memory_view(at + block * K64, blocks * K64, 7, 0);
        }
        let shown = |from: usize, len: usize| super::shown_bytes(at + from, len);
        assert_eq!(shown(0, 8 * K64), Some(4 * K64 as u64));
        assert_eq!(shown(100, K64), Some(K64 as u64));
        assert_eq!(shown(K64 + 100, 2 * K64), Some(K64 as u64 - 100));
        assert_eq!(shown(5 * K64 + 1, 10), Some(10));
        assert_eq!(shown(2 * K64, 2 * K64), None);
        assert_eq!(shown(6 * K64, 2 * K64), None);
        // The same as runs: views that touch are one, cut to the range.
        let runs = |from: usize, len: usize| super::shown_runs(at + from, len);
        assert_eq!(runs(0, 8 * K64), vec![(at, 2 * K64), (at + 4 * K64, 2 * K64)]);
        assert_eq!(runs(100, K64), vec![(at + 100, K64)]);
        assert_eq!(runs(5 * K64 + 1, 10), vec![(at + 5 * K64 + 1, 10)]);
        assert_eq!(runs(2 * K64, 2 * K64), vec![]);
        super::views_gone(at + K64, K64);
        assert_eq!(shown(0, 2 * K64), Some(K64 as u64));
        assert_eq!(runs(0, 2 * K64), vec![(at, K64)]);
        super::views_gone(at, 8 * K64);
        assert_eq!(shown(0, 8 * K64), None);
    }

    #[test]
    fn views_say_what_one_placed_buffer_could_show() {
        let mut views = BTreeMap::new();
        let at = 0x7_0000_0000usize;
        views.insert(at, (4 * K64, 9, 16 * K64 as u64));
        // Continues the first in the section.
        views.insert(at + 4 * K64, (2 * K64, 9, 20 * K64 as u64));
        // Follows in address, from elsewhere in the section.
        views.insert(at + 6 * K64, (K64, 9, 3 * K64 as u64));
        // After a gap of one page.
        views.insert(at + 8 * K64, (K64, 9, 4 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 2 * K64), Cover::Run(9, 17 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 5 * K64), Cover::Run(9, 17 * K64 as u64));
        assert_eq!(cover_in(&views, at, 7 * K64), Cover::Scattered);
        assert_eq!(cover_in(&views, at + 6 * K64, 3 * K64), Cover::Holes(None));
        // As pieces of one dma-buf: views that continue each other are one run.
        assert_eq!(pieces_in(&views, at, 9 * K64), (3, vec![(at + 7 * K64, K64)]));
        assert_eq!(pieces_in(&views, at + K64, 4 * K64), (1, vec![]));
        assert_eq!(pieces_in(&views, at + 7 * K64, 3 * K64), (1, vec![(at + 7 * K64, K64), (at + 9 * K64, K64)]));
        // Over a gap, with the views on one line of the section; and ending in a gap.
        views.insert(at + 10 * K64, (K64, 9, 30 * K64 as u64));
        views.insert(at + 12 * K64, (K64, 9, 32 * K64 as u64));
        assert_eq!(cover_in(&views, at + 10 * K64, 3 * K64), Cover::Holes(Some((9, 30 * K64 as u64))));
        assert_eq!(cover_in(&views, at + 8 * K64 + 16, K64), Cover::Holes(Some((9, 4 * K64 as u64 + 16))));
        assert_eq!(cover_in(&views, at + 7 * K64, K64), Cover::None);
        assert_eq!(cover_in(&views, at - K64, 2 * K64), Cover::None);
    }

    /// The stretch around a run: views on both sides that follow in memory
    /// and in the section, up to a view from elsewhere or a gap.
    #[test]
    fn a_stretch_is_the_views_around_a_run_that_follow_in_the_section() {
        let mut views = BTreeMap::new();
        let at = 0x7_2000_0000usize;
        // From elsewhere in the section, just below.
        views.insert(at - K64, (K64, 9, 40 * K64 as u64));
        for (k, n) in [(0usize, 2usize), (2, 3), (5, 1)] {
            views.insert(at + k * K64, (n * K64, 9, ((10 + k) * K64) as u64));
        }
        // Next in memory, of another section; then a gap.
        views.insert(at + 6 * K64, (K64, 8, 16 * K64 as u64));
        views.insert(at + 8 * K64, (K64, 9, 18 * K64 as u64));
        let whole = Some((at, 6 * K64, 9, 10 * K64 as u64));
        assert_eq!(stretch_in(&views, at + 3 * K64 + 5, 10), whole);
        assert_eq!(stretch_in(&views, at, 6 * K64), whole);
        assert_eq!(stretch_in(&views, at + 5 * K64, 2 * K64), None, "into the other section");
        assert_eq!(stretch_in(&views, at + 6 * K64, K64), Some((at + 6 * K64, K64, 8, 16 * K64 as u64)));
        assert_eq!(stretch_in(&views, at + 7 * K64, K64), None, "the gap");
    }

    /// What the runtime forgets when memory is mapped anew.
    #[test]
    fn remapped_memory_forgets_its_views() {
        let at = 0x7_4000_0000usize;
        title_memory_view(at, 4 * K64, 77, 0);
        title_memory_view(at + 4 * K64, K64, 77, 4 * K64 as u64);
        assert_eq!(cover(at, 5 * K64), Cover::Run(77, 0));
        // One page inside the first view goes: the whole view is forgotten
        // (the runtime maps and tells again what stays of it).
        views_gone(at + K64, K64);
        assert_eq!(cover(at, K64), Cover::None);
        assert_eq!(cover(at + 4 * K64, K64), Cover::Run(77, 4 * K64 as u64));
        views_gone(at + 4 * K64, K64);
        assert_eq!(cover(at + 4 * K64, K64), Cover::None);
    }

    /// Only private memory committed whole, read-write, is taken for a part.
    #[test]
    fn only_private_memory_committed_whole_is_a_part() {
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE, mem::PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            assert!(!private_whole(base as usize, K64), "reserved only");
            mem::VirtualAlloc(base.cast(), 4 * K64, mem::MEM_COMMIT, mem::PAGE_READWRITE);
            assert!(private_whole(base as usize, 4 * K64));
            assert!(private_whole(base as usize + K64, 2 * K64));
            assert!(!private_whole(base as usize, 5 * K64), "reaches into the reserved half");
            let mut old = 0;
            mem::VirtualProtect(base.cast(), K64, mem::PAGE_READONLY, &mut old);
            assert!(!private_whole(base as usize, 2 * K64), "a guarded page");
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    pub(crate) fn warp() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::*;
        // SAFETY: plain DXGI queries and device creation on the software
        // adapter; a card is never opened.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let desc = adapter.cast::<IDXGIAdapter1>().ok()?.GetDesc1().ok()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                return None;
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            device
        }
    }

    /// The card itself (under Wine: vkd3d-proton and the kernel's driver),
    /// for what only its driver can say.
    fn card() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).ok()? };
        device
    }

    /// On the card: whether it sees a section through a view of our own
    /// (`own_view`, what `VICTORY_UMA` builds on), and through the title's
    /// kind of views, out of order (`scattered`). It prints what it
    /// finds; with `VICTORY_TEST_UMA=1` (set where the userptr shim of
    /// `tools/uma-shim` is loaded) the card must see the section.
    #[test]
    fn card_sees_a_section_through_a_view_of_our_own() {
        let Some(device) = card() else {
            eprintln!("card probe: no card here");
            return;
        };
        let Ok(mut rig) = Rig::new(&device) else { return };
        let mut p = Probe::default();
        // SAFETY: the probe's own memory.
        unsafe {
            own_view(&mut p, &mut rig);
            scattered(&mut p, &mut rig);
        }
        for line in &p.lines {
            eprintln!("card probe: {line}");
        }
        if std::env::var("VICTORY_TEST_UMA").is_ok_and(|v| v == "1") {
            assert!(p.own_view_reads, "the card reads the section's pages through our view");
            assert!(p.own_view_writes, "the card's writes land in the section's pages");
            assert!(p.scattered_reads, "the card reads views out of order in the title's order");
            assert!(p.scattered_writes, "the card's writes land in the pages the views show");
            assert!(p.scattered_outlives_views, "the heap holds pages, not mappings");
        }
    }

    /// The probe, whole, on the software adapter: the same calls the card
    /// gets. The runtime's and the kernel's rules hold there; the card's
    /// driver is what a run with `VICTORY_INPLACE_PROBE=1` adds.
    #[test]
    fn warp_probe_opens_title_like_memory_and_the_gpu_sees_its_bytes() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            eprintln!("no ID3D12Device13 here: parts of an allocation cannot be opened");
            return;
        }
        let probe = probe(&device, &|| None, 4);
        for line in &probe.lines {
            eprintln!("in place probe: {line}");
        }
        assert!(probe.part_reads, "the GPU reads private memory in place");
        assert!(probe.part_writes, "GPU writes land in private memory");
        assert!(probe.section_reads && probe.section_writes, "a committed section in place");
        assert!(probe.section_outlives_views, "the section's heap does not depend on views");
        assert!(probe.reserved_section_refused, "a reserved section is refused");
    }

    /// Stage 1's own call on the software adapter: a title buffer that
    /// begins and ends off the 64 KiB lines is placed over its pages, the
    /// GPU reads the buffer's bytes at the offset the views use, and its
    /// write lands at the title's address. Memory that is not committed
    /// whole is turned down without asking the host.
    #[test]
    fn warp_a_title_buffer_in_place_shows_its_bytes_at_its_offset() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
            let (start, len) = (base as u64 + K64 as u64 + 0x1230, 2 * K64 as u64 + 5);
            let placed = place_part(&device, start, len).unwrap_or_else(|e| panic!("not placed: {e:?}"));
            assert_eq!(placed.bias, 0x1230);
            assert_eq!(placed.gpu, placed.buffer.GetGPUVirtualAddress() + 0x1230);
            assert_eq!(placed.buffer.GetDesc().Width, 3 * K64 as u64, "the pages that hold the buffer");
            let mut rig = Rig::new(&device).unwrap();
            fill(start as *mut u8, len as usize, 7);
            let got = rig.fetch(&placed.buffer, placed.bias, len as usize).unwrap();
            assert!(same(start as *const u8, &got), "the GPU reads the title buffer's bytes");
            rig.store(&placed.buffer, placed.bias + 16, &[0xa5; 64]).unwrap();
            assert!(same((start + 16) as *const u8, &[0xa5; 64]), "the GPU's write is at the title's address");
            drop(placed);
            // Half of it decommitted: turned down, the host not asked.
            // The heap lets go of the pages a moment after its last
            // reference, if the adapter is busy with other tests' work.
            let gone = (0..500).any(|_| {
                let done = mem::VirtualFree(base.add(2 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            assert!(gone, "the heap keeps the pages");
            assert!(matches!(place_part(&device, start, len), Err(None)));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    /// The census names each kind of memory.
    #[test]
    fn census_tells_private_memory_from_views() {
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) as u64;
            let view = 0x7_8000_0000u64;
            title_memory_view(view as usize, 2 * K64, 5, 0);
            title_memory_view(view as usize + 2 * K64, K64, 5, 9 * K64 as u64);
            let lines = census_of(&[(base, 2 * K64 as u64, false), (base + 4 * K64 as u64, K64 as u64, true), (view, K64 as u64, true), (view, 3 * K64 as u64, false)]);
            let text = lines.join("\n");
            assert!(text.contains("census, title buffers: 2 of"), "{text}");
            assert!(text.contains("census,   private, committed whole (a part can be opened): 1 of"), "{text}");
            assert!(text.contains("census,   view memory, scattered pages: 1 of"), "{text}");
            assert!(text.contains("census,   view memory, one run of a section (one placed buffer): 1 of"), "{text}");
            views_gone(view as usize, 3 * K64);
            mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE);
        }
    }
}
