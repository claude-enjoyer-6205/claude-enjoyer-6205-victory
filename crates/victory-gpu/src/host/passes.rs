//! Where the card's time goes among the title's passes
//! (`VICTORY_GPU_PASSES=1`; off by default, any build).
//!
//! GPU timestamps are written between groups of the title's work and around
//! work of ours, and every few seconds the groups that took longest are
//! logged, by average milliseconds a frame:
//!
//! - in each host list the title records, a stamp where a *pass* begins: the
//!   first draw after its render targets change, a draw after a dispatch or
//!   a dispatch after a draw, a dispatch after a barrier (a compute run
//!   between barriers), and one at the list's first barrier or clear, and at
//!   its end;
//! - around work of ours recorded into the title's lists (the clamps of
//!   indirect arguments, our passes for upscaling) a stamp before and after;
//! - in each submission, a stamp (a list of ours made ahead, of nothing but
//!   the stamp) at the start of every `ExecuteCommandLists` and after each
//!   list of ours in it (a list's prelude of texture transitions and twin
//!   copies, the card's steps ahead of the lists, the compare of copies in
//!   the card's memory, the tail of bottom-of-pipe writes).
//!
//! A pass's time is from one stamp to the next: a timestamp is written once
//! everything before it has finished, so the time of a group is from the end
//! of the work before it to the end of its own. Consecutive groups overlap
//! on the card; the sum over a submission is its whole time, and each
//! group's share of it is what it adds at the end.
//!
//! Labels are what is stable from run to run: the kind of work, the first
//! pipeline's shader hashes, and the render targets' formats and sizes. The
//! same label met several times a frame is summed (and counted).
//!
//! The stamps are resolved into memory the CPU reads in the lists
//! themselves; they are read once their submission has finished and two
//! frames have begun since (nothing waits for them). Stamps are rationed a
//! frame (`VICTORY_GPU_PASSES_CAP`, 2048): past half of it work of ours in
//! the title's lists is no longer stamped apart, past three quarters compute
//! runs are no longer split at barriers, past all of it no new pass begins
//! (what follows is counted in the pass before). The report says in how many
//! frames that happened.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::{Host, HostList, host};
use crate::pipeline::host::HostPipeline;

/// `VICTORY_GPU_PASSES=1`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPU_PASSES").is_some_and(|v| v == "1"))
}

fn number(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// Stamps a frame in the title's lists (`VICTORY_GPU_PASSES_CAP`, 2048).
fn cap() -> u32 {
    static CAP: OnceLock<u32> = OnceLock::new();
    *CAP.get_or_init(|| number("VICTORY_GPU_PASSES_CAP", 2048).clamp(64, u64::from(INNER / 16)) as u32)
}

/// Seconds between reports (`VICTORY_GPU_PASSES_EVERY`, 10).
fn every_ms() -> u64 {
    static EVERY: OnceLock<u64> = OnceLock::new();
    *EVERY.get_or_init(|| number("VICTORY_GPU_PASSES_EVERY", 10).clamp(1, 3600) * 1000)
}

/// Passes in a report (`VICTORY_GPU_PASSES_TOP`, 30).
fn top() -> usize {
    static TOP: OnceLock<usize> = OnceLock::new();
    *TOP.get_or_init(|| number("VICTORY_GPU_PASSES_TOP", 30).clamp(1, 500) as usize)
}

/// Timestamps of the title's lists: a ring, handed out in chunks.
const INNER: u32 = 1 << 16;
/// Stamps of lists made ahead, for submissions: a ring after them.
const POOL: u32 = 4096;
/// Of those, at most this many a frame (the ring then lasts eight frames).
const POOL_A_FRAME: u32 = POOL / 8;

/// The labels every report knows.
const END: u32 = 0;
const LEAD: u32 = 1;
const UNSTAMPED: u32 = 2;
const DIAGNOSTICS: u32 = 3;

struct Ring {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    /// The read-back buffer, mapped: a tick count per stamp.
    data: usize,
    /// Lists of one stamp each, the stamp at `INNER` + their place.
    pool: Vec<ID3D12CommandList>,
    _allocator: ID3D12CommandAllocator,
    ticks_per_ms: f64,
    next_inner: AtomicU32,
    next_pool: AtomicU32,
}

// SAFETY: free-threaded D3D12 objects; the mapping is read and cleared under
// the lock of what is pending.
unsafe impl Send for Ring {}
// SAFETY: as above.
unsafe impl Sync for Ring {}

static RING: OnceLock<Option<Ring>> = OnceLock::new();

fn ring() -> Option<&'static Ring> {
    if !on() {
        return None;
    }
    RING.get_or_init(|| {
        let host = host()?;
        match host.make_passes_ring() {
            Ok(ring) => {
                tracing::info!(
                    "GPU passes (VICTORY_GPU_PASSES=1): timestamps at {:.3} MHz, at most {} a frame in the title's lists, a \
                     report every {} s of the {} that took longest",
                    ring.ticks_per_ms / 1000.0,
                    cap(),
                    every_ms() / 1000,
                    top()
                );
                Some(ring)
            }
            Err(e) => {
                tracing::warn!(error = %e, "GPU passes: no timestamps, nothing is timed");
                None
            }
        }
    })
    .as_ref()
}

impl Ring {
    /// `size` stamps of the inner ring, not across its end.
    fn take(&self, size: u32) -> u32 {
        loop {
            let first = self.next_inner.fetch_add(size, Ordering::Relaxed) % INNER;
            if first + size <= INNER {
                return first;
            }
        }
    }

    /// The next list of one stamp, and its mark.
    fn pool_stamp(&self, label: u32) -> (ID3D12CommandList, Mark) {
        let k = self.next_pool.fetch_add(1, Ordering::Relaxed) % POOL;
        (self.pool[k as usize].clone(), Mark { q: INNER + k, label, draws: 0, dispatches: 0, fresh: true })
    }

    fn stamp_at(&self, q: u32) -> *mut u64 {
        // SAFETY: the mapping holds `INNER + POOL` tick counts.
        unsafe { (self.data as *mut u64).add(q as usize) }
    }
}

impl Host {
    fn make_passes_ring(&self) -> windows::core::Result<Ring> {
        let all = INNER + POOL;
        // SAFETY: plain object creation; lists of one allocator recorded one
        // after the other; the read-back buffer stays mapped for the run.
        unsafe {
            let ticks = self.queue.GetTimestampFrequency()?;
            if ticks == 0 {
                return Err(windows::core::Error::from(windows::Win32::Foundation::E_NOTIMPL));
            }
            let mut heap: Option<ID3D12QueryHeap> = None;
            self.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: all, NodeMask: 0 },
                &mut heap,
            )?;
            let heap = heap.ok_or_else(windows::core::Error::empty)?;
            let back = self.read_back_buffer(u64::from(all) * 8).ok_or_else(windows::core::Error::empty)?;
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data))?;
            std::ptr::write_bytes(data.cast::<u8>(), 0, all as usize * 8);
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let mut pool = Vec::with_capacity(POOL as usize);
            for k in 0..POOL {
                let q = INNER + k;
                let list: ID3D12GraphicsCommandList =
                    self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, q);
                list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, q, 1, &back, u64::from(q) * 8);
                list.Close()?;
                pool.push(list.cast()?);
            }
            Ok(Ring {
                heap,
                back,
                data: data as usize,
                pool,
                _allocator: allocator,
                ticks_per_ms: ticks as f64 / 1000.0,
                next_inner: AtomicU32::new(0),
                next_pool: AtomicU32::new(0),
            })
        }
    }
}

/// How much a stamp is wanted, for the ration of a frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    /// Always (a list's end, the end of work of ours begun).
    Forced,
    /// A new pass.
    High,
    /// A compute run split at a barrier.
    Medium,
    /// Work of ours inside the title's lists.
    Low,
}

/// The frame (or the tenth of a second) the ration is of, stamps used in
/// it, stamps of the pool used in it, and frames in which stamps were
/// refused.
static WINDOW: AtomicU64 = AtomicU64::new(u64::MAX);
static USED: AtomicU32 = AtomicU32::new(0);
static POOL_USED: AtomicU32 = AtomicU32::new(0);
static SHORT: AtomicU64 = AtomicU64::new(0);
static SHORTED: AtomicBool = AtomicBool::new(false);

fn window() {
    let key = (crate::frame::current() << 24) | ((super::coarse_ms() / 100) & 0xFF_FFFF);
    if WINDOW.load(Ordering::Relaxed) != key && WINDOW.swap(key, Ordering::Relaxed) != key {
        USED.store(0, Ordering::Relaxed);
        POOL_USED.store(0, Ordering::Relaxed);
        SHORTED.store(false, Ordering::Relaxed);
    }
}

/// Stamps of a frame below which a stamp of that need is given.
fn limit(need: Need, cap: u32) -> u32 {
    match need {
        Need::Forced => u32::MAX,
        Need::High => cap,
        Need::Medium => cap / 4 * 3,
        Need::Low => cap / 2,
    }
}

fn allow(need: Need) -> bool {
    window();
    if USED.load(Ordering::Relaxed) < limit(need, cap()) {
        USED.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    if !SHORTED.swap(true, Ordering::Relaxed) {
        SHORT.fetch_add(1, Ordering::Relaxed);
    }
    false
}

fn allow_pool(n: u32) -> bool {
    window();
    if POOL_USED.fetch_add(n, Ordering::Relaxed) + n <= POOL_A_FRAME {
        return true;
    }
    POOL_USED.fetch_sub(n, Ordering::Relaxed);
    if !SHORTED.swap(true, Ordering::Relaxed) {
        SHORT.fetch_add(1, Ordering::Relaxed);
    }
    false
}

/// Whose work a label is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Title,
    Ours,
    Other,
}

struct Label {
    /// What stays the same from run to run: kind, shaders, targets.
    key: String,
    /// A name for people, if one is known ("" if not).
    name: String,
    side: Side,
}

#[derive(Default)]
struct Labels {
    by_hash: HashMap<u64, u32>,
    by_key: HashMap<String, u32>,
    all: Vec<Label>,
}

static LABELS: Mutex<Option<Labels>> = Mutex::new(None);

fn with_labels<R>(f: impl FnOnce(&mut Labels) -> R) -> R {
    let mut labels = LABELS.lock().unwrap_or_else(|e| e.into_inner());
    let labels = labels.get_or_insert_with(|| {
        let mut l = Labels::default();
        for (key, side) in [
            ("(end)", Side::Other),
            ("title: in a list before its first pass, or between lists (copies, clears, barriers)", Side::Title),
            ("title: a list with no stamps in it", Side::Title),
            ("diagnostics: stamps of the timeline", Side::Other),
        ] {
            l.intern(key.to_owned(), String::new(), side);
        }
        l
    });
    f(labels)
}

impl Labels {
    fn intern(&mut self, key: String, name: String, side: Side) -> u32 {
        if let Some(&id) = self.by_key.get(&key) {
            return id;
        }
        let id = self.all.len() as u32;
        self.by_key.insert(key.clone(), id);
        self.all.push(Label { key, name, side });
        id
    }
}

/// The label of work of ours, by what it is.
fn ours_label(what: &'static str) -> u32 {
    let hash = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (1u8, what).hash(&mut h);
        h.finish()
    };
    with_labels(|l| {
        if let Some(&id) = l.by_hash.get(&hash) {
            return id;
        }
        let id = l.intern(format!("ours: {what}"), String::new(), Side::Ours);
        l.by_hash.insert(hash, id);
        id
    })
}

/// A stage's two letters.
fn stage_letters(stage: &str) -> &'static str {
    match stage {
        "vertex" => "VS",
        "pixel" => "PS",
        "compute" => "CS",
        "mesh" => "MS",
        "amplification" => "AS",
        "geometry" => "GS",
        "hull" => "HS",
        "domain" => "DS",
        _ => "??",
    }
}

/// A name for people where one is known: by the shaders' hashes (those the
/// runtime names elsewhere), else by what the shaders' own program names
/// say (`crate::pipeline::Shader::program_name`).
fn known_name(hashes: &[&str], programs: &[String], builder: bool) -> Option<&'static str> {
    if builder {
        return Some("ray-tracing structure build");
    }
    if hashes.contains(&crate::framegen::hudless::INTERFACE_COMPOSITE[1]) {
        return Some("interface composite");
    }
    if hashes.iter().any(|h| crate::draw::BAKE_PIXEL_SHADERS.contains(h)) {
        return Some("decoration bake");
    }
    const BY_PROGRAM: [(&str, &str); 12] = [
        ("RaytracingResolve", "ray-tracing resolve"),
        ("ScreenProbes", "screen probes"),
        ("CacheScreenSpaceRadiance", "radiance cache"),
        ("Inscattering", "volumetric fog"),
        ("Volumetric", "volumetric fog"),
        ("Fog", "volumetric fog"),
        ("Fsr", "FSR"),
        ("FSR", "FSR"),
        ("Ffx", "FSR"),
        ("BakeDecorations", "decoration bake"),
        ("Bvh", "ray-tracing structures"),
        ("Shadow", "shadows"),
    ];
    programs
        .iter()
        .find_map(|p| BY_PROGRAM.iter().find(|(part, _)| p.contains(part)).map(|(_, name)| *name))
}

/// The label of a pass that begins with pipeline `p`.
fn pipeline_label(p: &HostPipeline, compute: bool, targets: u32, builder: bool) -> u32 {
    let hash = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (2u8, &p.name, compute, targets, builder).hash(&mut h);
        h.finish()
    };
    if let Some(id) = with_labels(|l| l.by_hash.get(&hash).copied()) {
        return id;
    }
    // Made outside the lock: the program names are looked for in the
    // shaders' containers.
    let rays = p.stages.iter().any(|s| s.shader.translated().is_some_and(|t| t.rays));
    let kind = if builder {
        "BVH build"
    } else if rays {
        "rays"
    } else if compute {
        "compute"
    } else if p.mesh {
        "mesh draws"
    } else {
        "draws"
    };
    let hashes: Vec<&str> = p.stages.iter().map(|s| s.shader.hash.as_str()).collect();
    let shaders: Vec<String> = p.stages.iter().map(|s| format!("{} {}", stage_letters(s.shader.stage), s.shader.hash)).collect();
    let programs: Vec<String> = p.stages.iter().filter_map(|s| s.shader.program_name()).collect();
    let mut key = format!("{kind} | {}", shaders.join(" "));
    if !compute {
        key.push_str(" | ");
        key.push_str(&target_text(targets));
    }
    let name = match (known_name(&hashes, &programs, builder), programs.is_empty()) {
        (Some(known), true) => format!("[{known}]"),
        (Some(known), false) => format!("[{known}] {}", programs.join(" ")),
        (None, _) => programs.join(" "),
    };
    with_labels(|l| {
        let id = l.intern(key, name, Side::Title);
        l.by_hash.insert(hash, id);
        id
    })
}

/// Render target sets by what they are (formats and sizes).
static TARGETS: Mutex<Option<(HashMap<Vec<[u32; 3]>, u32>, Vec<String>)>> = Mutex::new(None);

fn target_text(id: u32) -> String {
    let targets = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    targets.as_ref().and_then(|t| t.1.get(id as usize).cloned()).unwrap_or_else(|| "no targets".to_owned())
}

/// A short name of a format.
fn format_name(f: DXGI_FORMAT) -> String {
    let name = match f {
        DXGI_FORMAT_R32G32B32A32_FLOAT => "RGBA32F",
        DXGI_FORMAT_R32G32B32A32_UINT => "RGBA32U",
        DXGI_FORMAT_R16G16B16A16_FLOAT => "RGBA16F",
        DXGI_FORMAT_R16G16B16A16_UNORM => "RGBA16",
        DXGI_FORMAT_R16G16B16A16_UINT => "RGBA16U",
        DXGI_FORMAT_R32G32_FLOAT => "RG32F",
        DXGI_FORMAT_R32G32_UINT => "RG32U",
        DXGI_FORMAT_R10G10B10A2_UNORM => "RGB10A2",
        DXGI_FORMAT_R11G11B10_FLOAT => "R11G11B10F",
        DXGI_FORMAT_R8G8B8A8_UNORM => "RGBA8",
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => "RGBA8_SRGB",
        DXGI_FORMAT_R8G8B8A8_UINT => "RGBA8U",
        DXGI_FORMAT_B8G8R8A8_UNORM => "BGRA8",
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => "BGRA8_SRGB",
        DXGI_FORMAT_R16G16_FLOAT => "RG16F",
        DXGI_FORMAT_R16G16_UNORM => "RG16",
        DXGI_FORMAT_R16G16_UINT => "RG16U",
        DXGI_FORMAT_R16G16_SNORM => "RG16S",
        DXGI_FORMAT_R32_FLOAT => "R32F",
        DXGI_FORMAT_R32_UINT => "R32U",
        DXGI_FORMAT_R8G8_UNORM => "RG8",
        DXGI_FORMAT_R16_FLOAT => "R16F",
        DXGI_FORMAT_R16_UNORM => "R16",
        DXGI_FORMAT_R16_UINT => "R16U",
        DXGI_FORMAT_R8_UNORM => "R8",
        DXGI_FORMAT_R8_UINT => "R8U",
        DXGI_FORMAT_D32_FLOAT => "D32",
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT => "D32S8",
        DXGI_FORMAT_D24_UNORM_S8_UINT => "D24S8",
        DXGI_FORMAT_D16_UNORM => "D16",
        DXGI_FORMAT_R32_TYPELESS => "R32",
        DXGI_FORMAT_R32G8X24_TYPELESS => "R32G8X24",
        DXGI_FORMAT_UNKNOWN => "?",
        _ => return format!("fmt{}", f.0),
    };
    name.to_owned()
}

/// The set of render targets a list sets (each colour target, the view's
/// format or else the texture's, and the depth target), as a number for
/// [`targets`].
pub(crate) fn target_set(
    colours: &[(Option<&ID3D12Resource>, Option<DXGI_FORMAT>)],
    depth: Option<(&ID3D12Resource, Option<DXGI_FORMAT>)>,
) -> u32 {
    let of = |texture: Option<&ID3D12Resource>, format: Option<DXGI_FORMAT>, is_depth: u32| -> [u32; 3] {
        // SAFETY: a plain query of a live texture.
        let desc = texture.map(|t| unsafe { t.GetDesc() });
        let format = format.filter(|f| f.0 != 0).or(desc.map(|d| d.Format)).unwrap_or(DXGI_FORMAT_UNKNOWN);
        let (w, h) = desc.map_or((0, 0), |d| (d.Width as u32, d.Height));
        [format.0 as u32 | (is_depth << 31), w, h]
    };
    let mut key: Vec<[u32; 3]> = colours.iter().map(|&(t, f)| of(t, f, 0)).collect();
    if let Some((t, f)) = depth {
        key.push(of(Some(t), f, 1));
    }
    let mut targets = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    let (by_key, texts) = targets.get_or_insert_with(Default::default);
    if let Some(&id) = by_key.get(&key) {
        return id;
    }
    let text: Vec<String> = key
        .iter()
        .map(|&[f, w, h]| format!("{} {w}x{h}", format_name(DXGI_FORMAT((f & 0x7fff_ffff) as i32))))
        .collect();
    let text = if text.is_empty() { "no targets".to_owned() } else { text.join(" + ") };
    let id = texts.len() as u32;
    texts.push(text);
    by_key.insert(key, id);
    id
}

/// A stamp in a list: where its tick count is, and what the time up to the
/// next stamp is.
#[derive(Clone, Copy)]
pub(crate) struct Mark {
    q: u32,
    label: u32,
    draws: u32,
    dispatches: u32,
    /// A pass that begins here (not one that goes on after work of ours).
    fresh: bool,
}

#[derive(Clone, Copy)]
struct Chunk {
    first: u32,
    size: u32,
    used: u32,
}

#[derive(Clone, Copy)]
struct Open {
    label: u32,
    compute: bool,
    targets: u32,
}

/// What a host list's recording has of stamps (in [`HostList`]).
#[derive(Default)]
pub(crate) struct ListPasses {
    chunks: Vec<Chunk>,
    marks: Vec<Mark>,
    /// The pass the list is in.
    open: Option<Open>,
    /// A barrier since the last dispatch.
    barrier: bool,
    /// The render targets set last ([`target_set`]).
    targets: u32,
    /// Work of ours begun and not ended, and whether it was stamped.
    ours: u32,
    ours_stamped: bool,
    closed: bool,
}

impl ListPasses {
    fn stamp(&mut self, list: &ID3D12GraphicsCommandList, ring: &Ring, label: u32, need: Need, fresh: bool) -> bool {
        if self.closed || !allow(need) {
            return false;
        }
        let q = match self.chunks.last_mut() {
            Some(c) if c.used < c.size => {
                c.used += 1;
                c.first + c.used - 1
            }
            _ => {
                let size = 8u32 << self.chunks.len().min(3);
                let first = ring.take(size);
                self.chunks.push(Chunk { first, size, used: 1 });
                first
            }
        };
        // SAFETY: an open list; our heap, and a stamp inside it.
        unsafe { list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, q) };
        self.marks.push(Mark { q, label, draws: 0, dispatches: 0, fresh });
        true
    }
}

fn passes(list: &HostList) -> std::sync::MutexGuard<'_, ListPasses> {
    list.passes.lock().unwrap_or_else(|e| e.into_inner())
}

/// A draw or dispatch of the title's is about to be recorded into `list`
/// with pipeline `p` (`builder`: a stage of the ray-tracing structure
/// builder).
pub(crate) fn work(list: &HostList, p: &HostPipeline, compute: bool, builder: bool) {
    let Some(ring) = ring() else {
        return;
    };
    let mut s = passes(list);
    let targets = if compute { 0 } else { s.targets };
    let split = match s.open {
        None => true,
        Some(o) if compute => !o.compute || s.barrier,
        Some(o) => o.compute || o.targets != targets,
    };
    if split && s.ours == 0 {
        let need = if s.open.is_some_and(|o| o.compute && compute) { Need::Medium } else { Need::High };
        let label = pipeline_label(p, compute, targets, builder);
        if s.stamp(&list.list, ring, label, need, true) {
            s.open = Some(Open { label, compute, targets });
        }
    }
    if let Some(m) = s.marks.last_mut() {
        if compute {
            m.dispatches += 1;
        } else {
            m.draws += 1;
        }
    }
    s.barrier = false;
}

/// The title set render targets ([`target_set`]) on `list`.
pub(crate) fn targets(list: &HostList, id: u32) {
    if on() {
        passes(list).targets = id;
    }
}

/// A barrier of the title's in `list`.
pub(crate) fn barrier(list: &HostList) {
    if !on() {
        return;
    }
    touch(list);
    passes(list).barrier = true;
}

/// Work of the title's other than draws and dispatches (a barrier, a
/// clear): the list's first stamp, if it has none yet.
pub(crate) fn touch(list: &HostList) {
    let Some(ring) = ring() else {
        return;
    };
    let mut s = passes(list);
    if s.marks.is_empty() {
        s.stamp(&list.list, ring, LEAD, Need::High, true);
    }
}

/// Work of ours recorded into a title's list while the result lives.
pub(crate) struct Ours<'a>(Option<&'a HostList>);

/// Work of ours (`what`) about to be recorded into `list`: stamped apart
/// from the title's until the result is dropped.
pub(crate) fn ours<'a>(list: &'a HostList, what: &'static str) -> Ours<'a> {
    let Some(ring) = ring() else {
        return Ours(None);
    };
    let mut s = passes(list);
    s.ours += 1;
    if s.ours == 1 {
        let label = ours_label(what);
        s.ours_stamped = s.stamp(&list.list, ring, label, Need::Low, true);
        if s.ours_stamped
            && let Some(m) = s.marks.last_mut()
        {
            m.dispatches = 1;
        }
    }
    Ours(Some(list))
}

impl Drop for Ours<'_> {
    fn drop(&mut self) {
        let (Some(list), Some(ring)) = (self.0, ring()) else {
            return;
        };
        let mut s = passes(list);
        s.ours = s.ours.saturating_sub(1);
        if s.ours == 0 && std::mem::take(&mut s.ours_stamped) {
            let resume = s.open.map_or(LEAD, |o| o.label);
            s.stamp(&list.list, ring, resume, Need::Forced, false);
        }
    }
}

/// `list` is about to close: what we record at a list's end (textures
/// back in their states, twin copies, the clamps' scratch buffers) is ours.
pub(crate) fn closing(list: &HostList) {
    let Some(ring) = ring() else {
        return;
    };
    let mut s = passes(list);
    if s.marks.is_empty() || s.closed {
        return;
    }
    let label = ours_label("a list's end (textures back, twin copies, scratch buffers)");
    if s.stamp(&list.list, ring, label, Need::Low, true) {
        s.open = None;
    }
}

/// `list` closes: its last stamp, and its stamps resolved into the
/// read-back buffer.
pub(crate) fn close(list: &HostList) {
    let Some(ring) = ring() else {
        return;
    };
    let mut s = passes(list);
    if s.marks.is_empty() || s.closed {
        return;
    }
    s.stamp(&list.list, ring, END, Need::Forced, false);
    for c in s.chunks.iter().filter(|c| c.used > 0) {
        // SAFETY: an open list; the stamps written in it, into their own
        // places of our read-back buffer.
        unsafe {
            list.list.ResolveQueryData(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, c.first, c.used, &ring.back, u64::from(c.first) * 8)
        };
    }
    s.open = None;
    s.closed = true;
}

/// `list` is reset: its recording's stamps are forgotten.
pub(crate) fn reset(list: &HostList) {
    if on() {
        *passes(list) = ListPasses::default();
    }
}

/// The stamps of a closed list, taken for its submission.
fn take_marks(list: &HostList) -> Vec<Mark> {
    let mut s = passes(list);
    if s.closed { std::mem::take(&mut s.marks) } else { Vec::new() }
}

/// What a list of a submission is, for [`arrange`].
#[derive(Clone, Copy)]
pub(crate) enum Elem {
    /// The title's: `runs[n]`.
    Title(usize),
    /// One of ours.
    Ours(&'static str),
    /// The diagnostics' own stamps.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    Diagnostics,
}

/// The stamps of one `ExecuteCommandLists`, in order, and where each of the
/// title's lists among them begins and ends.
#[derive(Default)]
struct Call {
    marks: Vec<Mark>,
    lists: Vec<(usize, usize)>,
}

struct Pending {
    /// The submission, once finished (0: none to wait for).
    submission: u64,
    frame: u64,
    at_ms: u64,
    calls: Vec<Call>,
}

static PENDING: Mutex<VecDeque<Pending>> = Mutex::new(VecDeque::new());

fn pend(submission: u64, calls: Vec<Call>) {
    if calls.iter().all(|c| c.marks.len() < 2) {
        return;
    }
    let pending = Pending { submission, frame: crate::frame::current(), at_ms: super::now_ms(), calls };
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).push_back(pending);
}

/// The lists of a submission about to be sent, `kinds` saying what each is,
/// `cuts` where a new `ExecuteCommandLists` begins: with lists of one stamp
/// put in, at each call's start and after each list that is not the
/// title's or has no stamps of its own. The submission's stamps then wait
/// to be read ([`collect`]).
pub(crate) fn arrange(
    mut lists: Vec<Option<ID3D12CommandList>>,
    kinds: &[Elem],
    cuts: Vec<usize>,
    runs: &[&HostList],
    submission: u64,
) -> (Vec<Option<ID3D12CommandList>>, Vec<usize>) {
    let Some(ring) = ring() else {
        return (lists, cuts);
    };
    if kinds.len() != lists.len() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!(lists = lists.len(), kinds = kinds.len(), "GPU passes: a submission's lists not known, not timed"));
        return (lists, cuts);
    }
    let mut marks: Vec<Vec<Mark>> = kinds
        .iter()
        .map(|k| match *k {
            Elem::Title(r) => runs.get(r).map(|l| take_marks(l)).unwrap_or_default(),
            _ => Vec::new(),
        })
        .collect();
    let stamped_list: Vec<bool> = marks.iter().map(|m| !m.is_empty()).collect();
    let stamped = |i: usize| stamped_list[i];
    let label_of = |i: usize, stamped: bool| match kinds[i] {
        Elem::Title(_) if stamped => LEAD,
        Elem::Title(_) => UNSTAMPED,
        Elem::Ours(what) => ours_label(what),
        Elem::Diagnostics => DIAGNOSTICS,
    };
    let bounds: Vec<usize> = cuts.iter().copied().chain([lists.len()]).collect();
    let calls = bounds.iter().filter(|&&b| b > 0).count() as u32;
    let others = (0..lists.len()).filter(|&i| !stamped(i)).count() as u32;
    if !allow_pool(calls + others) {
        // Without stamps between lists: each stamped list's passes alone.
        let alone = marks
            .into_iter()
            .filter(|m| !m.is_empty())
            .map(|m| Call { lists: vec![(0, m.len() - 1)], marks: m })
            .collect();
        pend(submission, alone);
        return (lists, cuts);
    }
    let mut out = Vec::with_capacity(lists.len() + (calls + others) as usize);
    let mut new_cuts = Vec::with_capacity(cuts.len());
    let mut all = Vec::with_capacity(bounds.len());
    let mut from = 0;
    for &to in &bounds {
        if from > 0 {
            new_cuts.push(out.len());
        }
        if to <= from {
            continue;
        }
        let mut call = Call::default();
        let (list, mark) = ring.pool_stamp(label_of(from, stamped(from)));
        out.push(Some(list));
        call.marks.push(mark);
        for i in from..to {
            out.push(lists[i].take());
            if stamped(i) {
                if let Some(last) = call.marks.last_mut()
                    && last.label == END
                {
                    last.label = LEAD;
                }
                let start = call.marks.len();
                call.marks.append(&mut marks[i]);
                call.lists.push((start, call.marks.len() - 1));
            } else {
                let here = label_of(i, false);
                if let Some(last) = call.marks.last_mut() {
                    last.label = here;
                }
                let next = if i + 1 < to { label_of(i + 1, stamped(i + 1)) } else { END };
                let (list, mark) = ring.pool_stamp(next);
                out.push(Some(list));
                call.marks.push(mark);
            }
        }
        all.push(call);
        from = to;
    }
    pend(submission, all);
    (out, new_cuts)
}

/// Lists of ours sent outside a submission of the title's (`what`): the
/// lists of one stamp that go before and after them, if they are timed.
pub(crate) fn around(what: &'static str) -> Option<[ID3D12CommandList; 2]> {
    let ring = ring()?;
    if !allow_pool(2) {
        return None;
    }
    let (before, first) = ring.pool_stamp(ours_label(what));
    let (after, last) = ring.pool_stamp(END);
    pend(0, vec![Call { marks: vec![first, last], lists: Vec::new() }]);
    Some([before, after])
}

#[derive(Default, Clone, Copy)]
struct Sum {
    ticks: u64,
    times: u64,
    draws: u64,
    dispatches: u64,
}

struct Stats {
    since_ms: u64,
    frame: u64,
    labels: HashMap<u32, Sum>,
    /// The title's lists, by the label of their first pass.
    lists: HashMap<u32, Sum>,
    /// Spans whose stamps were not there, and submissions given up on.
    bad: u64,
    dropped: u64,
}

static STATS: Mutex<Option<Stats>> = Mutex::new(None);

/// Reads the stamps of submissions that have run, and logs the report when
/// it is due. Cheap when there is nothing to do; called at each submission.
pub(crate) fn collect() {
    let Some(ring) = ring() else {
        return;
    };
    let (finished, frame, now) = (super::finished(), crate::frame::current(), super::now_ms());
    let ready: Vec<(Pending, bool)> = {
        let Ok(mut pending) = PENDING.try_lock() else {
            return;
        };
        let mut ready = Vec::new();
        while let Some(p) = pending.front() {
            let age = now.saturating_sub(p.at_ms);
            let done = p.submission == 0 || p.submission <= finished;
            if !done && age < 1000 {
                break;
            }
            if done && frame < p.frame + 2 && age < 250 {
                break;
            }
            let p = pending.pop_front().expect("looked at");
            ready.push((p, done));
        }
        ready
    };
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    let stats = stats.get_or_insert_with(|| Stats {
        since_ms: now,
        frame,
        labels: HashMap::new(),
        lists: HashMap::new(),
        bad: 0,
        dropped: 0,
    });
    for (p, done) in ready {
        if !done {
            stats.dropped += 1;
        }
        for call in &p.calls {
            // SAFETY: inside the mapping; the card wrote these words when the
            // submission ran (it has finished), and nothing writes them again
            // before the ring comes round, many frames later.
            let ticks: Vec<u64> = call.marks.iter().map(|m| unsafe { ring.stamp_at(m.q).read_volatile() }).collect();
            for m in &call.marks {
                // SAFETY: as above; cleared so that a stamp never written is
                // seen as such next time round.
                unsafe { ring.stamp_at(m.q).write_volatile(0) };
            }
            if !done {
                continue;
            }
            let span = |a: usize, b: usize| match (ticks[a], ticks[b]) {
                (0, _) | (_, 0) => None,
                (from, to) => to.checked_sub(from),
            };
            for (i, m) in call.marks.iter().enumerate().take(call.marks.len().saturating_sub(1)) {
                if m.label == END {
                    continue;
                }
                let Some(t) = span(i, i + 1) else {
                    stats.bad += 1;
                    continue;
                };
                let sum = stats.labels.entry(m.label).or_default();
                sum.ticks += t;
                sum.times += u64::from(m.fresh);
                sum.draws += u64::from(m.draws);
                sum.dispatches += u64::from(m.dispatches);
            }
            for &(from, to) in &call.lists {
                let Some(t) = span(from, to) else {
                    continue;
                };
                let first = call.marks[from..to].iter().find(|m| m.label != LEAD && m.fresh).map_or(LEAD, |m| m.label);
                let sum = stats.lists.entry(first).or_default();
                sum.ticks += t;
                sum.times += 1;
                for m in &call.marks[from..to] {
                    sum.draws += u64::from(m.draws);
                    sum.dispatches += u64::from(m.dispatches);
                }
            }
        }
    }
    if now.saturating_sub(stats.since_ms) >= every_ms() {
        let frames = frame.saturating_sub(stats.frame);
        if frames > 0 {
            report(stats, ring, frames, now.saturating_sub(stats.since_ms));
        }
        *stats = Stats { since_ms: now, frame, labels: HashMap::new(), lists: HashMap::new(), bad: 0, dropped: 0 };
    }
}

fn report(stats: &Stats, ring: &Ring, frames: u64, ms: u64) {
    let f = frames as f64;
    let per_frame = |ticks: u64| ticks as f64 / ring.ticks_per_ms / f;
    let wall = ms as f64 / f;
    let pct = |ms: f64| ms * 100.0 / wall.max(1e-9);
    with_labels(|labels| {
        let side = |id: u32| labels.all.get(id as usize).map_or(Side::Other, |l| l.side);
        let total = |which: Side| stats.labels.iter().filter(|(id, _)| side(**id) == which).map(|(_, s)| s.ticks).sum::<u64>();
        let (title, ours, other) = (per_frame(total(Side::Title)), per_frame(total(Side::Ours)), per_frame(total(Side::Other)));
        let of = |id: u32| per_frame(stats.labels.get(&id).map_or(0, |s| s.ticks));
        tracing::info!(
            "GPU passes over {:.1} s, {frames} frames ({wall:.1} ms a frame): timed {:.2} ms a frame; the title {title:.2} ms \
             ({:.1}%), of which outside its passes {:.2} ms and in lists without stamps {:.2} ms; ours {ours:.2} ms ({:.1}%); \
             diagnostics {other:.2} ms. Stamps were rationed in {} frames, {} spans could not be read, {} submissions were \
             given up on",
            ms as f64 / 1000.0,
            title + ours + other,
            pct(title),
            of(LEAD),
            of(UNSTAMPED),
            pct(ours),
            SHORT.swap(0, Ordering::Relaxed),
            stats.bad,
            stats.dropped
        );
        let mut sorted: Vec<(&u32, &Sum)> = stats.labels.iter().filter(|(id, _)| **id != END).collect();
        sorted.sort_unstable_by(|a, b| b.1.ticks.cmp(&a.1.ticks).then(a.0.cmp(b.0)));
        for (rank, (id, sum)) in sorted.iter().take(top()).enumerate() {
            let Some(label) = labels.all.get(**id as usize) else {
                continue;
            };
            let ms = per_frame(sum.ticks);
            let who = match label.side {
                Side::Title => "title",
                Side::Ours => "ours",
                Side::Other => "other",
            };
            tracing::info!(
                "GPU pass {:>2}: {ms:6.2} ms {:5.1}% | {who} | {} | {} | {:.1} a frame, {:.0} draws, {:.0} dispatches a frame",
                rank + 1,
                pct(ms),
                label.key,
                if label.name.is_empty() { "-" } else { &label.name },
                sum.times as f64 / f,
                sum.draws as f64 / f,
                sum.dispatches as f64 / f
            );
        }
        let mut ours: Vec<(&u32, &Sum)> = stats.labels.iter().filter(|(id, _)| side(**id) == Side::Ours).collect();
        ours.sort_unstable_by_key(|o| std::cmp::Reverse(o.1.ticks));
        let ours: Vec<String> = ours
            .iter()
            .filter_map(|(id, s)| Some(format!("{} {:.2} ms", labels.all.get(**id as usize)?.key, per_frame(s.ticks))))
            .collect();
        if !ours.is_empty() {
            tracing::info!("GPU passes of ours a frame: {}", ours.join(", "));
        }
        let mut lists: Vec<(&u32, &Sum)> = stats.lists.iter().collect();
        lists.sort_unstable_by(|a, b| b.1.ticks.cmp(&a.1.ticks).then(a.0.cmp(b.0)));
        for (rank, (id, sum)) in lists.iter().take(10).enumerate() {
            let Some(label) = labels.all.get(**id as usize) else {
                continue;
            };
            let ms = per_frame(sum.ticks);
            tracing::info!(
                "GPU list {:>2}: {ms:6.2} ms {:5.1}% | {:.1} lists a frame, {:.0} draws, {:.0} dispatches a frame | first pass: {} {}",
                rank + 1,
                pct(ms),
                sum.times as f64 / f,
                sum.draws as f64 / f,
                sum.dispatches as f64 / f,
                label.key,
                label.name
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_have_short_names() {
        assert_eq!(format_name(DXGI_FORMAT_R16G16B16A16_FLOAT), "RGBA16F");
        assert_eq!(format_name(DXGI_FORMAT(200)), "fmt200");
    }

    #[test]
    fn known_passes_are_named() {
        assert_eq!(known_name(&["a78d088fa55aa495"], &[], false), Some("interface composite"));
        assert_eq!(known_name(&["x"], &["CS_RaytracingResolve".into()], false), Some("ray-tracing resolve"));
        assert_eq!(known_name(&["x"], &["CS_Other".into()], true), Some("ray-tracing structure build"));
        assert_eq!(known_name(&["x"], &["PS_Plain".into()], false), None);
    }

    #[test]
    fn the_ration_refuses_less_wanted_stamps_first() {
        let used = 1024;
        assert!(used >= limit(Need::Low, 2048));
        assert!(used < limit(Need::Medium, 2048));
        assert!(2048 >= limit(Need::High, 2048));
        assert!(2048 < limit(Need::Forced, 2048));
    }
}
