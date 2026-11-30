//! Driver-mapped unified memory (`VICTORY_UNIFIED=1` or `auto`, off by default).
//!
//! Ported from lobomfz/VIctory-xmem, `crates/victory-gpu/src/um.rs`. Title
//! graphics memory is allocated from the Vulkan driver (exportable,
//! `HOST_VISIBLE | HOST_COHERENT | HOST_CACHED`) and shown at the title's own
//! addresses by the patched RADV (`VkMemoryAliasInfoRADV` on
//! `vkMapMemory2`, `patches/mesa.patch` of VIctory-xmem): the CPU writes the
//! driver's pages in place, and one buffer per 3.75 GiB piece of the title's
//! address space ([`SPACE`]), opened with `OpenExistingHeapFromAddress`, lets
//! the card read and write them where the title has them. With an unpatched
//! driver the probe in [`load`] fails and everything is copied as before.
//!
//! Changes from the source:
//! - Off unless `VICTORY_UNIFIED=1` or `VICTORY_UNIFIED=auto` (the source is
//!   on unless `=0`); see [`Asked`]. Both are on only if the driver passes
//!   the probe in [`load`].
//! - Integrated AMD GPUs are taken as well as discrete ones (the source asks
//!   for `VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU`); on an integrated GPU the
//!   VRAM/BAR path (`VICTORY_UNIFIED_VRAM`) is off: all memory is the
//!   system's.
//! - `records::mirrored` (VIctory-xmem `records.rs`) is not ported; the
//!   functions only records, raw views and vertex/index binding use
//!   ([`gpu_at`], [`mirror_at`], [`own`], [`reach`], ...) stay for a later
//!   port, unused for now.
//! - Separate from `VICTORY_UMA` (`crate::inplace::uma`, `tools/uma-shim`):
//!   run with `VICTORY_UMA=0` (see `docs/unified-memory.md`).
//!
//! Not measured here.
#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Memory as mem;

use crate::inplace::Placed;

const K64: usize = 64 << 10;

pub const CELL: usize = 4 << 20;
pub const SPACE: (usize, usize) = (CELL, 1 << 37);

const APPLICATION_INFO: u32 = 0;
const INSTANCE_CREATE_INFO: u32 = 1;
const DEVICE_QUEUE_CREATE_INFO: u32 = 2;
const DEVICE_CREATE_INFO: u32 = 3;
const MEMORY_ALLOCATE_INFO: u32 = 5;
const EXPORT_MEMORY_ALLOCATE_INFO: u32 = 1_000_072_002;
const MEMORY_MAP_INFO: u32 = 1_000_271_000;
const MEMORY_UNMAP_INFO: u32 = 1_000_271_001;
const MEMORY_ALIAS_INFO_RADV: u32 = 1_000_999_001;
const API_1_4: u32 = (1 << 22) | (4 << 12);
/// `VkPhysicalDeviceType`.
const INTEGRATED: u32 = 1;
const DISCRETE: u32 = 2;
const OPAQUE_WIN32: u32 = 2;
const DEVICE_LOCAL: u32 = 1;
const HOST_VISIBLE: u32 = 2;
const HOST_COHERENT: u32 = 4;
const HOST_CACHED: u32 = 8;
const READ_WRITE: u32 = 3;
const ALIAS_SPACE: u32 = 0x8000_0000;
const STRIDE: usize = 2 << 30;
const CHUNK: usize = 0xf000_0000;

#[repr(C)]
struct ApplicationInfo {
    kind: u32,
    next: *const c_void,
    name: *const u8,
    version: u32,
    engine: *const u8,
    engine_version: u32,
    api: u32,
}

#[repr(C)]
struct InstanceCreateInfo {
    kind: u32,
    next: *const c_void,
    flags: u32,
    application: *const ApplicationInfo,
    layers: u32,
    layer_names: *const *const u8,
    extensions: u32,
    extension_names: *const *const u8,
}

#[repr(C)]
struct DeviceProperties {
    api: u32,
    driver: u32,
    vendor: u32,
    device: u32,
    kind: u32,
    name: [u8; 256],
    rest: [u64; 128],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MemoryType {
    flags: u32,
    heap: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MemoryHeap {
    size: u64,
    flags: u32,
}

#[repr(C)]
struct MemoryProperties {
    types: u32,
    kinds: [MemoryType; 32],
    heaps: u32,
    heap: [MemoryHeap; 16],
}

#[repr(C)]
struct QueueCreateInfo {
    kind: u32,
    next: *const c_void,
    flags: u32,
    family: u32,
    count: u32,
    priorities: *const f32,
}

#[repr(C)]
struct DeviceCreateInfo {
    kind: u32,
    next: *const c_void,
    flags: u32,
    queues: u32,
    queue_infos: *const QueueCreateInfo,
    layers: u32,
    layer_names: *const *const u8,
    extensions: u32,
    extension_names: *const *const u8,
    features: *const c_void,
}

#[repr(C)]
struct ExportInfo {
    kind: u32,
    next: *const c_void,
    handles: u32,
}

#[repr(C)]
struct AllocateInfo {
    kind: u32,
    next: *const c_void,
    size: u64,
    memory_type: u32,
}

#[repr(C)]
struct AliasInfo {
    kind: u32,
    next: *const c_void,
    address: *mut c_void,
    size: u64,
    protection: u32,
}

#[repr(C)]
struct MapInfo {
    kind: u32,
    next: *const c_void,
    flags: u32,
    memory: u64,
    offset: u64,
    size: u64,
}

#[repr(C)]
struct UnmapInfo {
    kind: u32,
    next: *const c_void,
    flags: u32,
    memory: u64,
}

type CreateInstance = unsafe extern "system" fn(*const InstanceCreateInfo, *const c_void, *mut usize) -> i32;
type EnumerateDevices = unsafe extern "system" fn(usize, *mut u32, *mut usize) -> i32;
type GetProperties = unsafe extern "system" fn(usize, *mut DeviceProperties);
type GetMemoryProperties = unsafe extern "system" fn(usize, *mut MemoryProperties);
type CreateDevice = unsafe extern "system" fn(usize, *const DeviceCreateInfo, *const c_void, *mut usize) -> i32;
type Allocate = unsafe extern "system" fn(usize, *const AllocateInfo, *const c_void, *mut u64) -> i32;
type Free = unsafe extern "system" fn(usize, u64, *const c_void);
type Map = unsafe extern "system" fn(usize, u64, u64, u64, u32, *mut *mut c_void) -> i32;
type Map2 = unsafe extern "system" fn(usize, *const MapInfo, *mut *mut c_void) -> i32;
type Unmap2 = unsafe extern "system" fn(usize, *const UnmapInfo) -> i32;
type DestroyInstance = unsafe extern "system" fn(usize, *const c_void);
type DestroyDevice = unsafe extern "system" fn(usize, *const c_void);

pub(crate) static VRAM_READ: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

static VRAM_LOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);
static VRAM_HIGH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Pool {
    vram: bool,
    memory: u64,
    bytes: u64,
    views: u64,
    dead: bool,
    places: Vec<(usize, usize)>,
}

struct State {
    pools: Vec<Option<Pool>>,
    views: BTreeMap<usize, (usize, u32)>,
    spans: BTreeMap<usize, usize>,
    mirrors: BTreeMap<usize, (ID3D12Heap, ID3D12Resource, u64)>,
    foreign: BTreeMap<usize, usize>,
    phases: BTreeMap<(usize, u64), ID3D12Resource>,
    refused: bool,
    seq: u64,
    changed: VecDeque<(u64, usize, usize)>,
}

const CHANGES: usize = 1 << 16;

impl State {
    fn touched(&mut self, at: usize, len: usize) {
        self.seq += 1;
        if self.changed.len() == CHANGES {
            self.changed.pop_front();
        }
        self.changed.push_back((self.seq, at, len));
    }
}

struct Um {
    device: usize,
    allocate: Allocate,
    free: Free,
    map: Map,
    map2: Map2,
    unmap2: Unmap2,
    ram: u32,
    vram: Option<u32>,
    anchor: u64,
    state: Mutex<State>,
}

unsafe impl Send for Um {}
unsafe impl Sync for Um {}

static STATS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

const PAGES: usize = 1 << 21;
static COVER: [AtomicU64; PAGES / 64] = [const { AtomicU64::new(0) }; PAGES / 64];
static WANTED: AtomicU64 = AtomicU64::new(0);
static MIRRORED: AtomicU64 = AtomicU64::new(0);
static MIRROR_GPU: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
static MIRROR_BUFFER: [AtomicUsize; 64] = [const { AtomicUsize::new(0) }; 64];
static MIRROR_HEAP: [AtomicUsize; 64] = [const { AtomicUsize::new(0) }; 64];
static SHOWN: [AtomicU64; PAGES / 64] = [const { AtomicU64::new(0) }; PAGES / 64];
static CARD: [AtomicU64; PAGES / 64] = [const { AtomicU64::new(0) }; PAGES / 64];
static REFUSED: AtomicBool = AtomicBool::new(false);

fn pages(at: usize, len: usize) -> std::ops::Range<usize> {
    (at >> 16)..(at.saturating_add(len).saturating_add(K64 - 1) >> 16).min(PAGES)
}

fn mark(map: &[AtomicU64], at: usize, len: usize, on: bool) {
    for page in pages(at, len) {
        let bit = 1u64 << (page % 64);
        if on {
            map[page / 64].fetch_or(bit, Ordering::Release);
        } else {
            map[page / 64].fetch_and(!bit, Ordering::Release);
        }
    }
}

fn marked(map: &[AtomicU64], at: usize, len: usize) -> impl Iterator<Item = bool> + '_ {
    pages(at, len.max(1)).map(|page| map[page / 64].load(Ordering::Acquire) & 1 << (page % 64) != 0)
}

fn inside(at: usize, len: usize) -> bool {
    at >= SPACE.0 && at.checked_add(len.max(1)).is_some_and(|end| end <= SPACE.1)
}

fn card(pool: &Pool) {
    let alone = pool.vram && !pool.dead && pool.places.len() == 1;
    for &(at, len) in &pool.places {
        mark(&CARD, at, len, alone);
    }
}

fn recover(state: &State, at: usize, len: usize) {
    let first = at >> 16;
    let last = (at.saturating_add(len).saturating_add(K64 - 1) >> 16).min(PAGES);
    for page in first..last {
        let bit = 1u64 << (page % 64);
        if covered(state, page << 16, (page + 1) << 16) {
            COVER[page / 64].fetch_or(bit, Ordering::Release);
        } else {
            COVER[page / 64].fetch_and(!bit, Ordering::Release);
        }
    }
}

fn want(at: usize, len: usize) {
    if at < SPACE.0 || len == 0 {
        return;
    }
    let first = (at - SPACE.0) / STRIDE;
    let last = (at + len - 1 - SPACE.0) / STRIDE;
    for chunk in first..=last.min(63) {
        WANTED.fetch_or(1 << chunk, Ordering::Release);
    }
}

pub(crate) fn covers(at: u64, len: u64) -> bool {
    let end = at.saturating_add(len.max(1));
    if at < SPACE.0 as u64 || end > SPACE.1 as u64 {
        return false;
    }
    let (first, last) = ((at >> 16) as usize, ((end - 1) >> 16) as usize);
    (first..=last).all(|page| COVER[page / 64].load(Ordering::Acquire) & 1 << (page % 64) != 0)
}

pub(crate) fn gpu_at(at: u64, len: u64) -> Option<u64> {
    if !covers(at, len) {
        return None;
    }
    let chunk = (at as usize - SPACE.0) / STRIDE;
    let base = (SPACE.0 + chunk * STRIDE) as u64;
    if at - base + len > CHUNK as u64 {
        return None;
    }
    match MIRROR_GPU.get(chunk)?.load(Ordering::Acquire) {
        0 => None,
        gpu => Some(gpu + (at - base)),
    }
}

pub(crate) fn mirror_at(at: u64, len: u64) -> Option<(ID3D12Resource, u64)> {
    if !covers(at, len) {
        return None;
    }
    let chunk = (at as usize - SPACE.0) / STRIDE;
    let base = (SPACE.0 + chunk * STRIDE) as u64;
    if at - base + len > CHUNK as u64 {
        return None;
    }
    if let Some((_, buffer, _)) = mirrored(chunk) {
        return Some((buffer, at - base));
    }
    let um = get()?;
    let mut state = um.state();
    if !state.mirrors.contains_key(&chunk) {
        if state.refused {
            return None;
        }
        mirror(&mut state, chunk)?;
    }
    let (_, buffer, _) = state.mirrors.get(&chunk)?;
    Some((buffer.clone(), at - base))
}

pub(crate) fn mirrors() -> Vec<(usize, ID3D12Resource, u64)> {
    let Some(um) = get() else {
        return Vec::new();
    };
    let state = um.state();
    state.mirrors.iter().map(|(&chunk, (_, buffer, _))| (chunk, buffer.clone(), CHUNK.min(SPACE.1 - SPACE.0 - chunk * STRIDE) as u64)).collect()
}

pub(crate) fn mirror_wanted() {
    let missing = WANTED.load(Ordering::Acquire) & !MIRRORED.load(Ordering::Acquire);
    if missing == 0 {
        return;
    }
    let Some(um) = get() else {
        return;
    };
    let mut state = um.state();
    if state.refused {
        return;
    }
    for chunk in 0..64 {
        if missing & 1 << chunk != 0 && mirror(&mut state, chunk).is_none() {
            return;
        }
    }
}

pub(crate) fn own(bytes: usize, card: bool) -> Option<usize> {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const REACH: usize = 0xE000_0000;
    get()?;
    let (lowest, highest) = if card { (REACH, SPACE.1) } else { (SPACE.0, REACH) };
    let mut requirements = mem::MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: lowest as *mut c_void,
        HighestEndingAddress: (highest - 1) as *mut c_void,
        Alignment: CELL,
    };
    let mut parameter = mem::MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = mem::MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    let bytes = bytes.next_multiple_of(CELL);
    let at = unsafe {
        mem::VirtualAlloc2(GetCurrentProcess(), std::ptr::null_mut(), bytes, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE, &mut parameter, 1)
    } as usize;
    if at == 0 {
        return None;
    }
    let (id, _) = pool(bytes as u64, card)?;
    if !alias(id, 0, bytes, at) {
        pool_gone(id);
        return None;
    }
    span(at, bytes);
    Some(at)
}

fn symbol<T: Copy>(library: *mut c_void, name: &std::ffi::CStr) -> Option<T> {
    assert_eq!(size_of::<T>(), size_of::<usize>());
    let at = unsafe { GetProcAddress(library, name.as_ptr().cast()) }?;
    Some(unsafe { std::mem::transmute_copy(&at) })
}

fn card_memory(memory: &MemoryProperties) -> Option<u32> {
    if !std::env::var("VICTORY_UNIFIED_VRAM").is_ok_and(|v| v.trim() == "1") {
        return None;
    }
    let kinds = &memory.kinds[..memory.types as usize];
    let kind = kinds.iter().position(|k| k.flags == DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT)?;
    let reached = memory.heap[kinds[kind].heap as usize].size;
    if reached < 4 << 30 {
        tracing::warn!(
            mb = reached >> 20,
            "unified memory: the CPU reaches too little of the card's own memory (resizable BAR off); title memory stays in RAM"
        );
        return None;
    }
    Some(kind as u32)
}

/// Whether the card the host runs on is a discrete one, by the Vulkan
/// driver's own word (the test [`probe`] makes): the first card the loader
/// lists (the one vkd3d-proton takes) is `VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU`.
/// `false` where it cannot be asked (no Vulkan loader: Windows without one).
/// For the page pool's unified memory (`crate::inplace::uma::level`), which
/// must never turn itself on there: a discrete card's memory is not the
/// processor's, and every page imported is copied over the bus (seen on a
/// Radeon AI PRO R9700 with the shim loaded: 460 ms a frame).
pub(crate) fn discrete_card() -> bool {
    static DISCRETE_CARD: OnceLock<bool> = OnceLock::new();
    *DISCRETE_CARD.get_or_init(|| first_card_kind() == Some(DISCRETE))
}

/// The kind of the first real card the Vulkan loader lists.
fn first_card_kind() -> Option<u32> {
    let library = unsafe { LoadLibraryA(c"vulkan-1.dll".as_ptr().cast()) };
    if library.is_null() {
        return None;
    }
    let create_instance: CreateInstance = symbol(library, c"vkCreateInstance")?;
    let enumerate: EnumerateDevices = symbol(library, c"vkEnumeratePhysicalDevices")?;
    let properties: GetProperties = symbol(library, c"vkGetPhysicalDeviceProperties")?;
    let destroy_instance: DestroyInstance = symbol(library, c"vkDestroyInstance")?;
    let application = ApplicationInfo {
        kind: APPLICATION_INFO,
        next: std::ptr::null(),
        name: c"victory".as_ptr().cast(),
        version: 0,
        engine: c"victory".as_ptr().cast(),
        engine_version: 0,
        api: API_1_4,
    };
    let instance_info = InstanceCreateInfo {
        kind: INSTANCE_CREATE_INFO,
        next: std::ptr::null(),
        flags: 0,
        application: &application,
        layers: 0,
        layer_names: std::ptr::null(),
        extensions: 0,
        extension_names: std::ptr::null(),
    };
    let mut instance = 0usize;
    // SAFETY: plain Vulkan calls with structures of ours; the instance is
    // ours alone and destroyed before we return.
    unsafe {
        if create_instance(&instance_info, std::ptr::null(), &mut instance) != 0 {
            return None;
        }
        let mut count = 8u32;
        let mut devices = [0usize; 8];
        enumerate(instance, &mut count, devices.as_mut_ptr());
        let mut kind = None;
        for &physical in &devices[..(count as usize).min(devices.len())] {
            let mut p: DeviceProperties = std::mem::zeroed();
            properties(physical, &mut p);
            if p.kind == DISCRETE || p.kind == INTEGRATED {
                kind = Some(p.kind);
                break;
            }
        }
        destroy_instance(instance, std::ptr::null());
        kind
    }
}

/// What `VICTORY_UNIFIED` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Asked {
    /// Unset, `0` or anything else (the default): never tried, no Vulkan
    /// device of ours, everything copied as before.
    Off,
    /// `1`: on if the driver passes the probe in [`load`] (else copies, with
    /// a warning).
    On,
    /// `auto`: the same probe, but quiet when it fails, and it stands back
    /// when `VICTORY_UMA` is asked for by number (`VICTORY_UMA=1`/`2`). With
    /// `VICTORY_UMA` unset or `auto` and the probe passed, the page pool's
    /// auto mode stands back instead (`crate::inplace::uma::level`).
    Auto,
}

fn parse_asked(value: Option<&str>) -> Asked {
    match value.map(str::trim) {
        Some("1") => Asked::On,
        Some(v) if v.eq_ignore_ascii_case("auto") => Asked::Auto,
        _ => Asked::Off,
    }
}

/// `VICTORY_UNIFIED`, read once.
pub fn asked() -> Asked {
    static ASKED: OnceLock<Asked> = OnceLock::new();
    *ASKED.get_or_init(|| parse_asked(std::env::var("VICTORY_UNIFIED").ok().as_deref()))
}

/// `VICTORY_UMA` when set to a level by number (as `crate::inplace::uma::level`
/// reads it), `None` when unset or `auto`. Read here from the environment, not
/// through `uma::level`, whose auto mode asks [`on`].
fn uma_asked() -> Option<u8> {
    match std::env::var("VICTORY_UMA").ok().as_deref().map(str::trim) {
        None | Some("" | "auto") => None,
        Some(v) => Some(v.parse().unwrap_or(0)),
    }
}

/// Destroys the probe's device and instance unless [`load`] got through
/// (with an unpatched driver nothing of ours stays behind).
struct Undo {
    instance: usize,
    device: usize,
    destroy_instance: Option<DestroyInstance>,
    destroy_device: Option<DestroyDevice>,
    memory: Vec<u64>,
    free: Option<Free>,
}

impl Drop for Undo {
    fn drop(&mut self) {
        // SAFETY: our own handles, made by the same driver, used by no one
        // else (nothing was handed out before `load` got through).
        unsafe {
            if self.device != 0 {
                if let Some(free) = self.free {
                    for &memory in &self.memory {
                        free(self.device, memory, std::ptr::null());
                    }
                }
                if let Some(destroy) = self.destroy_device {
                    destroy(self.device, std::ptr::null());
                }
            }
            if self.instance != 0
                && let Some(destroy) = self.destroy_instance
            {
                destroy(self.instance, std::ptr::null());
            }
        }
    }
}

fn load() -> Option<Um> {
    let asked = asked();
    if asked == Asked::Off {
        return None;
    }
    let auto = asked == Asked::Auto;
    match uma_asked() {
        Some(level) if level > 0 && auto => {
            tracing::info!(level, "unified memory: VICTORY_UNIFIED=auto stands back, VICTORY_UMA asks for the page pool; copies as before");
            return None;
        }
        Some(level) if level > 0 => {
            tracing::warn!("unified memory: VICTORY_UNIFIED=1 with VICTORY_UMA on; the two place the same memory: set VICTORY_UMA=0");
        }
        _ => {}
    }
    let um = probe(auto);
    if um.is_none() && !auto {
        tracing::warn!("unified memory: VICTORY_UNIFIED=1 but the driver did not pass the probe (the patched RADV is needed, docs/unified-memory.md); copies as before");
    }
    um
}

/// Opens a device of ours and checks the driver shows its memory where we
/// ask (`load`). Each way out says why, once.
fn probe(auto: bool) -> Option<Um> {
    let library = unsafe { LoadLibraryA(c"vulkan-1.dll".as_ptr().cast()) };
    if library.is_null() {
        return None;
    }
    let create_instance: CreateInstance = symbol(library, c"vkCreateInstance")?;
    let enumerate: EnumerateDevices = symbol(library, c"vkEnumeratePhysicalDevices")?;
    let properties: GetProperties = symbol(library, c"vkGetPhysicalDeviceProperties")?;
    let memory_properties: GetMemoryProperties = symbol(library, c"vkGetPhysicalDeviceMemoryProperties")?;
    let create_device: CreateDevice = symbol(library, c"vkCreateDevice")?;
    let allocate: Allocate = symbol(library, c"vkAllocateMemory")?;
    let free: Free = symbol(library, c"vkFreeMemory")?;
    let map: Map = symbol(library, c"vkMapMemory")?;
    let map2: Map2 = symbol(library, c"vkMapMemory2")?;
    let unmap2: Unmap2 = symbol(library, c"vkUnmapMemory2")?;
    let mut undo = Undo {
        instance: 0,
        device: 0,
        destroy_instance: symbol(library, c"vkDestroyInstance"),
        destroy_device: symbol(library, c"vkDestroyDevice"),
        memory: Vec::new(),
        free: Some(free),
    };

    let application = ApplicationInfo {
        kind: APPLICATION_INFO,
        next: std::ptr::null(),
        name: c"victory".as_ptr().cast(),
        version: 0,
        engine: c"victory".as_ptr().cast(),
        engine_version: 0,
        api: API_1_4,
    };
    let instance_info = InstanceCreateInfo {
        kind: INSTANCE_CREATE_INFO,
        next: std::ptr::null(),
        flags: 0,
        application: &application,
        layers: 0,
        layer_names: std::ptr::null(),
        extensions: 0,
        extension_names: std::ptr::null(),
    };
    let mut instance = 0usize;
    if unsafe { create_instance(&instance_info, std::ptr::null(), &mut instance) } != 0 {
        tracing::info!("unified memory: no Vulkan 1.4 instance; copies as before");
        return None;
    }
    undo.instance = instance;
    let mut count = 8u32;
    let mut devices = [0usize; 8];
    unsafe { enumerate(instance, &mut count, devices.as_mut_ptr()) };
    // A discrete AMD card first (the source's only choice), else an
    // integrated one (an APU: all of its memory is the system's).
    let mut picked = None;
    for &physical in &devices[..(count as usize).min(devices.len())] {
        let mut p: DeviceProperties = unsafe { std::mem::zeroed() };
        unsafe { properties(physical, &mut p) };
        if p.vendor == 0x1002 && (p.kind == DISCRETE || p.kind == INTEGRATED) && picked.is_none_or(|(_, kind)| kind != DISCRETE) {
            picked = Some((physical, p.kind));
        }
    }
    let Some((physical, device_kind)) = picked else {
        tracing::info!("unified memory: no AMD GPU; copies as before");
        return None;
    };
    let mut memory: MemoryProperties = unsafe { std::mem::zeroed() };
    unsafe { memory_properties(physical, &mut memory) };
    let kinds = &memory.kinds[..memory.types as usize];
    let ram = kinds.iter().position(|k| k.flags == HOST_VISIBLE | HOST_COHERENT | HOST_CACHED)? as u32;
    let vram = if device_kind == DISCRETE {
        card_memory(&memory)
    } else {
        if std::env::var("VICTORY_UNIFIED_VRAM").is_ok_and(|v| v.trim() == "1") {
            tracing::info!("unified memory: VICTORY_UNIFIED_VRAM is for a discrete card; an integrated GPU's memory is the system's");
        }
        None
    };

    let priority = 1.0f32;
    let queue = QueueCreateInfo {
        kind: DEVICE_QUEUE_CREATE_INFO,
        next: std::ptr::null(),
        flags: 0,
        family: 0,
        count: 1,
        priorities: &priority,
    };
    let extension = c"VK_KHR_external_memory_win32".as_ptr().cast::<u8>();
    let device_info = DeviceCreateInfo {
        kind: DEVICE_CREATE_INFO,
        next: std::ptr::null(),
        flags: 0,
        queues: 1,
        queue_infos: &queue,
        layers: 0,
        layer_names: std::ptr::null(),
        extensions: 1,
        extension_names: &extension,
        features: std::ptr::null(),
    };
    let mut device = 0usize;
    if unsafe { create_device(physical, &device_info, std::ptr::null(), &mut device) } != 0 {
        tracing::info!("unified memory: no Vulkan device with VK_KHR_external_memory_win32; copies as before");
        return None;
    }
    undo.device = device;
    let mut um = Um {
        device,
        allocate,
        free,
        map,
        map2,
        unmap2,
        ram,
        vram,
        anchor: 0,
        state: Mutex::new(State {
            pools: Vec::new(),
            views: BTreeMap::new(),
            spans: BTreeMap::new(),
            mirrors: BTreeMap::new(),
            foreign: BTreeMap::new(),
            phases: BTreeMap::new(),
            refused: false,
            seq: 0,
            changed: VecDeque::new(),
        }),
    };
    let (anchor, window, _) = um.memory(K64 as u64, false)?;
    um.anchor = anchor;
    undo.memory.push(anchor);
    let probe = unsafe { mem::VirtualAlloc(std::ptr::null(), K64, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) };
    if probe.is_null() {
        return None;
    }
    let shown = um.show(anchor, 0, K64, probe as usize) && unsafe {
        (window as *mut u64).write_volatile(0x756e_6966_6965_6421);
        (probe as *const u64).read_volatile() == 0x756e_6966_6965_6421
    };
    um.hide(probe as usize, K64);
    unsafe { mem::VirtualFree(probe, 0, mem::MEM_RELEASE) };
    if !shown {
        tracing::info!("unified memory: the driver does not show card memory at an address of ours; copies as before");
        return None;
    }
    if !um.declare(SPACE.0, SPACE.1 - SPACE.0) {
        tracing::info!("unified memory: the driver does not take the title's address space; copies as before");
        return None;
    }
    // Through: the device, instance and anchor are the runtime's from here.
    undo.instance = 0;
    undo.device = 0;
    tracing::info!(ram, ?vram, integrated = device_kind == INTEGRATED, auto, "unified memory: title graphics memory is the card driver's own, shown to the title where it asks");
    Some(um)
}

fn get() -> Option<&'static Um> {
    static UM: OnceLock<Option<Um>> = OnceLock::new();
    UM.get_or_init(load).as_ref()
}

impl Um {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn memory(&self, bytes: u64, combined: bool) -> Option<(u64, usize, bool)> {
        if combined
            && let Some(kind) = self.vram
            && let Some((memory, window)) = self.memory_of(bytes, kind)
        {
            return Some((memory, window, true));
        }
        self.memory_of(bytes, self.ram).map(|(memory, window)| (memory, window, false))
    }

    fn memory_of(&self, bytes: u64, memory_type: u32) -> Option<(u64, usize)> {
        let export = ExportInfo { kind: EXPORT_MEMORY_ALLOCATE_INFO, next: std::ptr::null(), handles: OPAQUE_WIN32 };
        let info = AllocateInfo {
            kind: MEMORY_ALLOCATE_INFO,
            next: (&raw const export).cast(),
            size: bytes,
            memory_type,
        };
        let mut memory = 0u64;
        let allocated = unsafe { (self.allocate)(self.device, &info, std::ptr::null(), &mut memory) };
        if allocated != 0 {
            tracing::warn!(mb = bytes >> 20, memory_type, result = allocated, "unified memory: the driver gave no memory");
            return None;
        }
        let mut window = std::ptr::null_mut();
        let mapped = unsafe { (self.map)(self.device, memory, 0, u64::MAX, 0, &mut window) };
        if mapped != 0 || window.is_null() {
            tracing::warn!(mb = bytes >> 20, memory_type, result = mapped, "unified memory: the driver's memory not mapped");
            unsafe { (self.free)(self.device, memory, std::ptr::null()) };
            return None;
        }
        Some((memory, window as usize))
    }

    fn show(&self, memory: u64, offset: u64, len: usize, at: usize) -> bool {
        let alias = AliasInfo {
            kind: MEMORY_ALIAS_INFO_RADV,
            next: std::ptr::null(),
            address: at as *mut c_void,
            size: 0,
            protection: READ_WRITE,
        };
        let info = MapInfo { kind: MEMORY_MAP_INFO, next: (&raw const alias).cast(), flags: 0, memory, offset, size: len as u64 };
        let mut out = std::ptr::null_mut();
        unsafe { (self.map2)(self.device, &info, &mut out) == 0 && out as usize == at }
    }

    fn declare(&self, at: usize, len: usize) -> bool {
        let alias = AliasInfo {
            kind: MEMORY_ALIAS_INFO_RADV,
            next: std::ptr::null(),
            address: at as *mut c_void,
            size: 0,
            protection: ALIAS_SPACE,
        };
        let info = MapInfo { kind: MEMORY_MAP_INFO, next: (&raw const alias).cast(), flags: 0, memory: self.anchor, offset: 0, size: len as u64 };
        let mut out = std::ptr::null_mut();
        unsafe { (self.map2)(self.device, &info, &mut out) == 0 }
    }

    fn hide(&self, at: usize, len: usize) -> bool {
        let alias = AliasInfo {
            kind: MEMORY_ALIAS_INFO_RADV,
            next: std::ptr::null(),
            address: at as *mut c_void,
            size: len as u64,
            protection: 0,
        };
        let info = UnmapInfo { kind: MEMORY_UNMAP_INFO, next: (&raw const alias).cast(), flags: 0, memory: self.anchor };
        unsafe { (self.unmap2)(self.device, &info) == 0 }
    }
}

pub fn on() -> bool {
    get().is_some()
}

pub fn pool(bytes: u64, combined: bool) -> Option<(u32, usize)> {
    let um = get()?;
    let (memory, window, vram) = um.memory(bytes, combined)?;
    let mut state = um.state();
    let id = state.pools.iter().position(|p| p.is_none()).unwrap_or(state.pools.len());
    let pool = Some(Pool { memory, bytes, vram, views: 0, dead: false, places: Vec::new() });
    if id == state.pools.len() {
        state.pools.push(pool);
    } else {
        state.pools[id] = pool;
    }
    STATS[if vram { 1 } else { 0 }].fetch_add(bytes, Ordering::Relaxed);
    tracing::debug!(id, kb = bytes >> 10, vram, "unified memory: a pool of title memory in the card driver's own");
    Some((id as u32, window))
}

pub fn pool_gone(id: u32) {
    let Some(um) = get() else {
        return;
    };
    let mut state = um.state();
    let Some(Some(pool)) = state.pools.get_mut(id as usize) else {
        return;
    };
    pool.dead = true;
    card(pool);
    if pool.views == 0 {
        let memory = pool.memory;
        state.pools[id as usize] = None;
        drop(state);
        unsafe { (um.free)(um.device, memory, std::ptr::null()) };
    }
}

pub fn alias(id: u32, offset: u64, len: usize, at: usize) -> bool {
    let Some(um) = get() else {
        return false;
    };
    let mut state = um.state();
    let Some(Some(pool)) = state.pools.get(id as usize) else {
        return false;
    };
    if offset + len as u64 > pool.bytes {
        return false;
    }
    let memory = pool.memory;
    let vram = pool.vram;
    forget(um, &mut state, at, len);
    state.touched(at, len);
    if !um.show(memory, offset, len, at) {
        return false;
    }
    if vram {
        VRAM_LOW.fetch_min(at, Ordering::Relaxed);
        VRAM_HIGH.fetch_max(at + len, Ordering::Relaxed);
    }
    want(at, len);
    let first = state.views.is_empty();
    state.views.insert(at, (len, id));
    if first {
        let spans: Vec<(usize, usize)> = state.spans.iter().map(|(&at, &len)| (at, len)).collect();
        for (at, len) in spans {
            recover(&state, at, len);
        }
    }
    mark(&SHOWN, at, len, true);
    if let Some(Some(pool)) = state.pools.get_mut(id as usize) {
        pool.views += 1;
        if pool.vram {
            pool.places.push((at, len));
            card(pool);
        }
    }
    STATS[2].fetch_add(1, Ordering::Relaxed);
    true
}

fn forget(um: &Um, state: &mut State, at: usize, len: usize) {
    let end = at + len;
    let first = state.views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at).map(|(base, _)| *base);
    let hit: Vec<usize> = first.into_iter().chain(state.views.range(at + 1..end).map(|(base, _)| *base)).collect();
    for base in hit {
        let Some((bytes, id)) = state.views.remove(&base) else {
            continue;
        };
        let mut pieces = 0;
        let mut left: [Option<(usize, usize)>; 2] = [None; 2];
        if base < at {
            state.views.insert(base, (at - base, id));
            left[0] = Some((base, at - base));
            pieces += 1;
        }
        if base + bytes > end {
            state.views.insert(end, (base + bytes - end, id));
            left[1] = Some((end, base + bytes - end));
            pieces += 1;
        }
        let (from, to) = (base.max(at), (base + bytes).min(end));
        mark(&SHOWN, from, to - from, false);
        let Some(Some(pool)) = state.pools.get_mut(id as usize) else {
            continue;
        };
        if pool.vram {
            mark(&CARD, from, to - from, false);
            pool.places.retain(|&(place, _)| place != base);
            pool.places.extend(left.into_iter().flatten());
            card(pool);
        }
        pool.views = pool.views + pieces - 1;
        if pool.dead && pool.views == 0 {
            let memory = pool.memory;
            state.pools[id as usize] = None;
            unsafe { (um.free)(um.device, memory, std::ptr::null()) };
        }
    }
}

/// The last ranges [`unalias`] hid, and when (`crate::host::now_us`), for
/// [`removal_note`].
static HIDDEN: Mutex<VecDeque<(u64, usize, usize)>> = Mutex::new(VecDeque::new());
const HIDDEN_MOST: usize = 16;

/// For the lines said when the host device goes: where the card has each
/// piece of the title's addresses, and the title memory hidden last. The
/// driver puts read-only zero pages where memory is hidden
/// (`mesa-unified.patch`, `radv_amdgpu_um_mirror_zero`), at its next
/// submission, and nothing here waits for the lists in the air first: one
/// of them still storing there is a GPU write fault inside a piece. The
/// kernel's fault address less a piece's `gpu`, plus its base, is the
/// title's address.
pub(crate) fn removal_note() -> String {
    use std::fmt::Write;
    if get().is_none() {
        return "unified memory: off".to_owned();
    }
    let mut text = "unified memory: pieces on the card (title base -> GPU address, 48 bits):".to_owned();
    for chunk in 0..MIRROR_GPU.len() {
        let gpu = MIRROR_GPU[chunk].load(Ordering::Acquire) & 0xffff_ffff_ffff;
        if gpu != 0 {
            let base = SPACE.0 + chunk * STRIDE;
            let _ = write!(text, " {base:#x}+{:#x} -> {gpu:#x};", CHUNK.min(SPACE.1 - base));
        }
    }
    let now = crate::host::now_us();
    let hidden = HIDDEN.lock().unwrap_or_else(|e| e.into_inner());
    let _ = write!(text, " title memory hidden last (ms before, address+bytes):");
    for &(at_us, at, len) in hidden.iter() {
        let _ = write!(text, " {:.1} {at:#x}+{len:#x};", now.saturating_sub(at_us) as f64 / 1000.0);
    }
    text
}

pub fn unalias(at: usize, len: usize) -> bool {
    let Some(um) = get() else {
        return false;
    };
    {
        let mut hidden = HIDDEN.lock().unwrap_or_else(|e| e.into_inner());
        if hidden.len() >= HIDDEN_MOST {
            hidden.pop_front();
        }
        hidden.push_back((crate::host::now_us(), at, len));
    }
    let mut state = um.state();
    state.touched(at, len);
    let done = um.hide(at, len);
    forget(um, &mut state, at, len);
    STATS[3].fetch_add(1, Ordering::Relaxed);
    done
}

pub fn span(at: usize, len: usize) {
    let Some(um) = get() else {
        return;
    };
    let mut state = um.state();
    state.spans.insert(at, len);
    recover(&state, at, len);
    drop(state);
    tracing::debug!(at = format_args!("{at:#x}"), kb = len >> 10, "unified memory: a stretch of title addresses");
}

pub fn span_gone(at: usize) {
    let Some(um) = get() else {
        return;
    };
    let mut state = um.state();
    if let Some(len) = state.spans.remove(&at) {
        recover(&state, at, len);
    }
}

pub fn holds(at: usize, len: usize) -> bool {
    inside(at, len) && marked(&SHOWN, at, len).all(|shown| shown)
}

pub(crate) fn dedicated_vram(at: usize, len: usize) -> bool {
    let Some(end) = at.checked_add(len) else { return false };
    if at < VRAM_LOW.load(Ordering::Relaxed) || end > VRAM_HIGH.load(Ordering::Relaxed) || len == 0 {
        return false;
    }
    inside(at, len) && marked(&CARD, at, len).all(|card| card)
}

pub(crate) fn blind(start: usize, end: usize) -> bool {
    let (start, end) = (start.max(SPACE.0), end.min(SPACE.1));
    start < end && marked(&SHOWN, start, end - start).any(|shown| shown)
}

pub fn foreign(at: usize, len: usize) {
    let Some(um) = get() else {
        return;
    };
    let mut state = um.state();
    foreign_gone_in(&mut state, at, len);
    state.foreign.insert(at, len);
    recover(&state, at, len);
}

pub fn foreign_gone(at: usize, len: usize) {
    let Some(um) = get() else {
        return;
    };
    let mut state = um.state();
    foreign_gone_in(&mut state, at, len);
    recover(&state, at, len);
}

fn foreign_gone_in(state: &mut State, at: usize, len: usize) {
    let end = at + len;
    let first = state.foreign.range(..=at).next_back().filter(|(base, bytes)| *base + **bytes > at).map(|(base, _)| *base);
    let hit: Vec<usize> = first.into_iter().chain(state.foreign.range(at + 1..end).map(|(base, _)| *base)).collect();
    for base in hit {
        let Some(bytes) = state.foreign.remove(&base) else {
            continue;
        };
        if base < at {
            state.foreign.insert(base, at - base);
        }
        if base + bytes > end {
            state.foreign.insert(end, base + bytes - end);
        }
    }
}

fn covered(state: &State, start: usize, end: usize) -> bool {
    if start < SPACE.0 || end > SPACE.1 || state.views.is_empty() {
        return false;
    }
    if state.foreign.range(..end).next_back().is_some_and(|(base, bytes)| base + bytes > start) {
        return false;
    }
    let mut at = start;
    while at < end {
        match state.spans.range(..=at).next_back() {
            Some((&base, &len)) if at < base + len => at = base + len,
            _ => return false,
        }
    }
    true
}

pub(crate) fn reach(at: u64) -> u64 {
    let Some(um) = get() else {
        return 0;
    };
    let state = um.state();
    if state.mirrors.is_empty() {
        return 0;
    }
    let mut end = at as usize;
    while let Some((&base, &len)) = state.spans.range(..=end).next_back() {
        if end >= base + len {
            break;
        }
        end = base + len;
    }
    if state.foreign.range(..=at as usize).next_back().is_some_and(|(base, bytes)| base + bytes > at as usize) {
        return 0;
    }
    if let Some((&first, _)) = state.foreign.range(at as usize..end).next() {
        end = first;
    }
    if end as u64 > at { end as u64 } else { 0 }
}

pub fn refuse() {
    let Some(um) = get() else {
        return;
    };
    let mut state = um.state();
    REFUSED.store(true, Ordering::Release);
    if !state.refused {
        state.refused = true;
        tracing::warn!("unified memory: title memory the driver could not back; what is asked for from here on is copied as before");
    }
}

pub(crate) fn piece_end(start: u64) -> u64 {
    let base = SPACE.0 + (start as usize).saturating_sub(SPACE.0) / STRIDE * STRIDE;
    (base + CHUNK).min(SPACE.1) as u64
}

fn mirror(state: &mut State, chunk: usize) -> Option<()> {
    use windows::core::Interface;
    if state.mirrors.contains_key(&chunk) {
        return Some(());
    }
    let base = SPACE.0 + chunk * STRIDE;
    let bytes = CHUNK.min(SPACE.1 - base);
    let host = crate::host::host()?;
    let opened = crate::inplace::open(&host.device, crate::inplace::From::Part(base, bytes))
        .and_then(|heap| crate::inplace::place(&host.device, &heap, 0, bytes as u64).map(|buffer| (heap, buffer)));
    match opened {
        Ok((heap, buffer)) => {
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            crate::host::name(&buffer, || format!("title memory unified {base:#x}+{bytes:#x}"));
            tracing::info!(
                base = format_args!("{base:#x}"),
                mb = bytes >> 20,
                gpu = format_args!("{gpu:#x}"),
                "unified memory: the card reads and writes title memory where the title has it"
            );
            STATS[4].fetch_add(1, Ordering::Relaxed);
            if let Some(shown) = MIRROR_GPU.get(chunk) {
                MIRROR_HEAP[chunk].store(heap.as_raw() as usize, Ordering::Release);
                MIRROR_BUFFER[chunk].store(buffer.as_raw() as usize, Ordering::Release);
                shown.store(gpu, Ordering::Release);
                MIRRORED.fetch_or(1 << chunk, Ordering::Release);
            }
            // (VIctory-xmem tells `records::mirrored` here; records are not
            // ported.)
            state.mirrors.insert(chunk, (heap, buffer, gpu));
            Some(())
        }
        Err(error) => {
            tracing::warn!(%error, base = format_args!("{base:#x}"), "unified memory: the title's addresses not opened on the card; copies as before");
            STATS[5].fetch_add(1, Ordering::Relaxed);
            state.refused = true;
            REFUSED.store(true, Ordering::Release);
            None
        }
    }
}

pub(crate) fn phase_buffer(heap: &ID3D12Heap, steps: u64) -> Option<ID3D12Resource> {
    use windows::core::Interface;
    let um = get()?;
    let mut state = um.state();
    let key = (heap.as_raw() as usize, steps);
    if let Some(buffer) = state.phases.get(&key) {
        return Some(buffer.clone());
    }
    let bytes = unsafe { heap.GetDesc() }.SizeInBytes;
    let offset = steps * K64 as u64;
    if offset >= bytes {
        return None;
    }
    let host = crate::host::host()?;
    match crate::inplace::place(&host.device, heap, offset, bytes - offset) {
        Ok(buffer) => {
            crate::host::name(&buffer, || format!("title memory unified, {steps} steps in"));
            state.phases.insert(key, buffer.clone());
            Some(buffer)
        }
        Err(error) => {
            tracing::warn!(%error, steps, "unified memory: no buffer further into the title's addresses on the card; a copy of the view's bytes as before");
            None
        }
    }
}

pub(crate) fn placeable(start: u64, len: u64) -> bool {
    !REFUSED.load(Ordering::Acquire) && covers(start, len)
}

fn mirrored(chunk: usize) -> Option<(ID3D12Heap, ID3D12Resource, u64)> {
    use windows::core::Interface;
    let gpu = MIRROR_GPU.get(chunk)?.load(Ordering::Acquire);
    let heap = MIRROR_HEAP[chunk].load(Ordering::Acquire) as *mut c_void;
    let buffer = MIRROR_BUFFER[chunk].load(Ordering::Acquire) as *mut c_void;
    if gpu == 0 || heap.is_null() || buffer.is_null() {
        return None;
    }
    let heap = unsafe { ID3D12Heap::from_raw_borrowed(&heap) }?.clone();
    let buffer = unsafe { ID3D12Resource::from_raw_borrowed(&buffer) }?.clone();
    Some((heap, buffer, gpu))
}

/// Which placements get a buffer of their own on the card
/// (`VICTORY_UNIFIED_OWN_BUFFERS`): `1`, the default, title buffers; `2`,
/// windows outside buffers too; `0`, none, as before (every placement is the
/// one buffer over its 3.75 GiB piece of [`SPACE`]). Read once; a placement
/// keeps the buffer it was made with.
///
/// Why: a view's first element is counted from its buffer's first byte
/// (`descriptor::host::off_elements`, `Shadow::offset`). In the one big
/// buffer that is the distance from the piece's base (4 MiB), not from the
/// title buffer's start, so views the title places on elements of its
/// buffer were off them wherever the stride does not divide that distance:
/// with the 32-bit heap in place (run um2-fix, 2026-11-28) 2,446 views a
/// frame were "off their copy's elements" (0.1 with the page pool, whose
/// buffer starts with the title's) and got host copies of their own bytes
/// (`shadow::exact`), whose refreshes read what flights write in place: 10.6
/// settles a frame for "a refresh of another host copy", 24 ms of the
/// submitting thread waiting for the card (1.0 and 15 before), 32 flights a
/// frame for 18. A buffer placed at the title buffer's own 64 KiB page, as
/// `inplace::place_part` does, counts as the title does.
fn own_buffers() -> u8 {
    static ASKED: OnceLock<u8> = OnceLock::new();
    *ASKED.get_or_init(|| std::env::var("VICTORY_UNIFIED_OWN_BUFFERS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(1))
}

/// Placements given a buffer of their own ([`own_buffers`]), and those the
/// host refused one.
static OWN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// `[start, start + len)` placed in the piece of [`SPACE`] that starts at
/// `base`, whose heap, buffer and GPU address are given: in a buffer of its
/// own from its first 64 KiB page on ([`own_buffers`]), else in the piece's.
fn placed_in(heap: ID3D12Heap, buffer: ID3D12Resource, gpu: u64, base: usize, start: u64, len: u64, window: bool) -> Placed {
    let bias = start - base as u64;
    if own_buffers() > u8::from(window)
        && let Some(host) = crate::host::host()
    {
        let at = bias & !(K64 as u64 - 1);
        let bytes = (bias + len.max(1)).next_multiple_of(K64 as u64) - at;
        match crate::inplace::place(&host.device, &heap, at, bytes) {
            Ok(own) => {
                // SAFETY: a live buffer.
                let shown = unsafe { own.GetGPUVirtualAddress() };
                crate::host::name(&own, || format!("title memory unified {start:#x}+{len:#x}"));
                OWN[0].fetch_add(1, Ordering::Relaxed);
                let gpu = if shown != 0 { shown + (bias - at) } else { gpu + bias };
                return Placed { buffer: own, heap, gpu, bias: bias - at };
            }
            Err(error) => {
                if OWN[1].fetch_add(1, Ordering::Relaxed) < 8 {
                    tracing::warn!(%error, start = format_args!("{start:#x}"), len, "unified memory: no buffer of its own for a placement; the piece's buffer as before");
                }
            }
        }
    }
    Placed { buffer, heap, gpu: gpu + bias, bias }
}

pub(crate) fn place_for(start: u64, len: u64, window: bool) -> Option<Placed> {
    if !REFUSED.load(Ordering::Acquire) && covers(start, len) {
        let chunk = (start as usize - SPACE.0) / STRIDE;
        let base = SPACE.0 + chunk * STRIDE;
        if start + len.max(1) <= (base + CHUNK.min(SPACE.1 - base)) as u64
            && let Some((heap, buffer, gpu)) = mirrored(chunk)
        {
            crate::inplace::counted(window, len);
            STATS[6].fetch_add(1, Ordering::Relaxed);
            return Some(placed_in(heap, buffer, gpu, base, start, len, window));
        }
    }
    let um = get()?;
    let mut state = um.state();
    if state.refused {
        return None;
    }
    if !covered(&state, start as usize, (start + len.max(1)) as usize) {
        if len >= K64 as u64 {
            let n = STATS[7].fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 32 || n.is_power_of_two() {
                let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                unsafe { mem::VirtualQuery(start as *const c_void, &mut info, size_of_val(&info)) };
                // Why: memory of another kind mapped in it, or addresses
                // no stretch was told of (`span`).
                let end = (start + len.max(1)) as usize;
                let foreign = state.foreign.range(..end).next_back().is_some_and(|(base, bytes)| base + bytes > start as usize);
                let spanned = state.spans.range(..=start as usize).next_back().is_some_and(|(base, bytes)| base + bytes > start as usize);
                tracing::info!(
                    start = format_args!("{start:#x}"),
                    len,
                    window,
                    foreign,
                    spanned,
                    allocation = format_args!("{:p}", info.AllocationBase),
                    region = format_args!("{:p}+{:#x}", info.BaseAddress, info.RegionSize),
                    kind = format_args!("{:#x}/{:#x}/{:#x}", info.State, info.Type, info.AllocationProtect),
                    "unified memory: title memory outside the unified stretches; a copy as before"
                );
            }
        }
        return None;
    }
    let chunk = (start as usize - SPACE.0) / STRIDE;
    let base = SPACE.0 + chunk * STRIDE;
    let bytes = CHUNK.min(SPACE.1 - base);
    if start + len.max(1) > (base + bytes) as u64 {
        let n = STATS[7].fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 32 || n.is_power_of_two() {
            tracing::info!(start = format_args!("{start:#x}"), len, window, "unified memory: a range longer than the card takes in one piece; a copy as before");
        }
        return None;
    }
    mirror(&mut state, chunk)?;
    let (heap, buffer, gpu) = state.mirrors.get(&chunk)?.clone();
    drop(state);
    crate::inplace::counted(window, len);
    STATS[6].fetch_add(1, Ordering::Relaxed);
    Some(placed_in(heap, buffer, gpu, base, start, len, window))
}

pub(crate) fn checking() -> usize {
    static MB: OnceLock<usize> = OnceLock::new();
    *MB.get_or_init(|| std::env::var("VICTORY_UNIFIED_CHECK").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

const PIECE: usize = 1 << 20;
static CHECKED: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(crate) fn check(host: &crate::host::Host) {
    let budget = checking() << 20;
    let Some(um) = get() else {
        return;
    };
    if budget == 0 {
        return;
    }
    static LAST: AtomicU64 = AtomicU64::new(0);
    static CURSOR: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    if now < LAST.load(Ordering::Relaxed) + 1000 {
        return;
    }
    let mut pieces: Vec<(usize, usize, ID3D12Resource, u64, u32)> = Vec::new();
    let began;
    {
        let mut state = um.state();
        if state.refused {
            return;
        }
        began = state.seq;
        let cursor = CURSOR.load(Ordering::Relaxed) as usize;
        let inside = state.views.range(..cursor).next_back().filter(|(at, view)| **at + view.0 > cursor).map(|(&at, &(len, id))| (cursor, at + len - cursor, id));
        let views: Vec<(usize, usize, u32)> = inside
            .into_iter()
            .chain(state.views.range(cursor..).map(|(&at, &(len, id))| (at, len, id)))
            .chain(state.views.range(..cursor).map(|(&at, &(len, id))| (at, len.min(cursor - at), id)))
            .collect();
        let mut total = 0;
        let mut next = None;
        let mut wrapped = false;
        'views: for (at, len, id) in views {
            wrapped |= at < cursor;
            let mut from = at;
            while from < at + len {
                let chunk = (from - SPACE.0) / STRIDE;
                let base = SPACE.0 + chunk * STRIDE;
                let n = PIECE.min(at + len - from).min(base + CHUNK.min(SPACE.1 - base) - from);
                if total + n > budget {
                    next = Some(from);
                    break 'views;
                }
                if mirror(&mut state, chunk).is_none() {
                    return;
                }
                let Some((_, buffer, _)) = state.mirrors.get(&chunk) else {
                    return;
                };
                pieces.push((from, n, buffer.clone(), (from - base) as u64, id));
                total += n;
                from += n;
            }
        }
        CURSOR.store(next.unwrap_or(cursor) as u64, Ordering::Relaxed);
        if wrapped || next.is_none() {
            CHECKED[4].fetch_add(1, Ordering::Relaxed);
        }
    }
    if pieces.is_empty() {
        return;
    }
    let total: usize = pieces.iter().map(|p| p.1).sum();
    let mut before = vec![0u8; total];
    let mut readable = vec![false; pieces.len()];
    let mut out = 0;
    for (i, &(at, n, ..)) in pieces.iter().enumerate() {
        readable[i] = crate::host::read_into(at as *const u8, &mut before[out..out + n]);
        out += n;
    }
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: total as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut back: Option<ID3D12Resource> = None;
    let made = unsafe {
        host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
    };
    let Some(back) = back.filter(|_| made.is_ok()) else {
        tracing::warn!(mb = total >> 20, "unified memory check: no buffer to read the card's side into");
        return;
    };
    let ran = host.run_own(|list| {
        let mut out = 0u64;
        for (_, n, buffer, offset, _) in &pieces {
            unsafe { list.CopyBufferRegion(&back, out, buffer, *offset, *n as u64) };
            out += *n as u64;
        }
    });
    if ran.is_none() {
        tracing::warn!("unified memory check: the card's side could not be read");
        return;
    }
    let mut data = std::ptr::null_mut();
    if unsafe { back.Map(0, None, Some(&mut data)) }.is_err() || data.is_null() {
        tracing::warn!("unified memory check: the card's side could not be mapped");
        return;
    }
    let card = unsafe { std::slice::from_raw_parts(data as *const u8, total) };
    let mut after = vec![0u8; PIECE];
    let changed: Option<Vec<(usize, usize)>> = {
        let state = um.state();
        let all = state.changed.front().is_none_or(|&(seq, ..)| seq <= began + 1) || state.seq == began;
        all.then(|| state.changed.iter().filter(|&&(seq, ..)| seq > began).map(|&(_, at, len)| (at, len)).collect())
    };
    let (mut bytes, mut skipped, mut passing) = (0u64, 0u64, 0u64);
    let mut flagged: Vec<(usize, u32, ID3D12Resource, u64, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut out = 0;
    for (i, (at, n, buffer, offset, id)) in pieces.iter().enumerate() {
        let (at, n) = (*at, *n);
        let (was, got) = (&before[out..out + n], &card[out..out + n]);
        out += n;
        let moved = changed.as_ref().is_none_or(|c| c.iter().any(|&(a, l)| a < at + n && a + l > at));
        if !readable[i] || moved || !crate::host::read_into(at as *const u8, &mut after[..n]) {
            skipped += n as u64;
            continue;
        }
        bytes += n as u64;
        if was == got {
            continue;
        }
        for page in (0..n).step_by(4096) {
            let end = (page + 4096).min(n);
            let (w, g, a) = (&was[page..end], &got[page..end], &after[page..end]);
            if (0..end - page).any(|k| w[k] == a[k] && g[k] != w[k]) {
                passing += 1;
                if flagged.len() < 1024 {
                    flagged.push((at + page, *id, buffer.clone(), offset + page as u64, w.to_vec(), g.to_vec()));
                }
            }
        }
    }
    unsafe { back.Unmap(0, None) };
    let (mut pages, mut wrong) = (0u64, 0u64);
    if !flagged.is_empty() {
        let mut second = vec![0u8; 4096];
        let mut third = vec![0u8; 4096];
        let seen: Vec<Option<Vec<u8>>> = flagged
            .iter()
            .map(|(at, _, _, _, w, _)| crate::host::read_into(*at as *const u8, &mut second[..w.len()]).then(|| second[..w.len()].to_vec()))
            .collect();
        let ran = host.run_own(|list| {
            for (i, (_, _, buffer, offset, w, _)) in flagged.iter().enumerate() {
                unsafe { list.CopyBufferRegion(&back, (i * 4096) as u64, buffer, *offset, w.len() as u64) };
            }
        });
        let mut data = std::ptr::null_mut();
        if ran.is_some() && unsafe { back.Map(0, None, Some(&mut data)) }.is_ok() && !data.is_null() {
            let card = unsafe { std::slice::from_raw_parts(data as *const u8, flagged.len() * 4096) };
            let moved: Vec<(usize, usize)> = {
                let state = um.state();
                state.changed.iter().filter(|&&(seq, ..)| seq > began).map(|&(_, at, len)| (at, len)).collect()
            };
            let mut shown = 0;
            for (i, (at, id, _, _, w, g)) in flagged.iter().enumerate() {
                let n = w.len();
                let Some(c2) = &seen[i] else {
                    continue;
                };
                if moved.iter().any(|&(a, l)| a < at + n && a + l > *at) || !crate::host::read_into(*at as *const u8, &mut third[..n]) {
                    continue;
                }
                let g2 = &card[i * 4096..i * 4096 + n];
                let stable = |k: usize| g[k] == g2[k] && w[k] == c2[k] && c2[k] == third[k] && g[k] != w[k];
                let differing = (0..n).filter(|&k| stable(k)).count();
                if differing == 0 {
                    continue;
                }
                pages += 1;
                wrong += differing as u64;
                if shown < 12 {
                    shown += 1;
                    let first = (0..n).find(|&k| stable(k)).unwrap_or(0) & !7;
                    let word = |b: &[u8]| u64::from_le_bytes(b[first..first + 8].try_into().unwrap_or([0; 8]));
                    tracing::warn!(
                        at = format_args!("{at:#x}"),
                        pool = id,
                        bytes = differing,
                        offset = first,
                        title = format_args!("{:#018x}", word(w)),
                        card = format_args!("{:#018x}", word(g)),
                        card_zero = g.iter().all(|&b| b == 0),
                        title_zero = w.iter().all(|&b| b == 0),
                        "unified memory check: the card does not read what the title has there"
                    );
                }
            }
            unsafe { back.Unmap(0, None) };
        }
    }
    CHECKED[0].fetch_add(bytes, Ordering::Relaxed);
    CHECKED[1].fetch_add(skipped, Ordering::Relaxed);
    CHECKED[2].fetch_add(pages, Ordering::Relaxed);
    CHECKED[3].fetch_add(wrong, Ordering::Relaxed);
    CHECKED[5].fetch_add(passing, Ordering::Relaxed);
    tracing::info!(
        "unified memory check: {} MB compared now ({} MB left out: remapped or not readable meanwhile), {} pages differ ({} more only while the title wrote them); so far {} MB, {} pages ({} bytes) differ, {} only in passing, {} times round all of it; {} ms",
        bytes >> 20,
        skipped >> 20,
        pages,
        passing - pages.min(passing),
        CHECKED[0].load(Ordering::Relaxed) >> 20,
        CHECKED[2].load(Ordering::Relaxed),
        CHECKED[3].load(Ordering::Relaxed),
        CHECKED[5].load(Ordering::Relaxed),
        CHECKED[4].load(Ordering::Relaxed),
        crate::host::now_ms() - now
    );
    LAST.store(crate::host::now_ms(), Ordering::Relaxed);
}

pub(crate) fn line() -> Option<String> {
    get()?;
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return None;
    }
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Ordering::Relaxed)).collect();
    let (pools, views) = {
        let state = get()?.state();
        (state.pools.iter().flatten().count(), state.views.len())
    };
    Some(format!(
        "unified memory: {} MB in RAM, {} MB in VRAM in {pools} pools shown at {views} places; {} maps, {} unmaps; on the card {} ({} refused); {} title buffers and windows in place ({} in buffers of their own, VICTORY_UNIFIED_OWN_BUFFERS={}), {} of 64 KiB or more left to copies; {} MiB streamed from VRAM, {} MiB of duplicate texture checks skipped",
        s[0] >> 20,
        s[1] >> 20,
        s[2],
        s[3],
        s[4],
        s[5],
        s[6],
        OWN[0].load(Ordering::Relaxed),
        own_buffers(),
        s[7],
        VRAM_READ[0].load(Ordering::Relaxed) >> 20,
        VRAM_READ[1].load(Ordering::Relaxed) >> 20
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_is_asked_for_by_one_or_auto_only() {
        assert_eq!(parse_asked(None), Asked::Off);
        assert_eq!(parse_asked(Some("")), Asked::Off);
        assert_eq!(parse_asked(Some("0")), Asked::Off);
        assert_eq!(parse_asked(Some("yes")), Asked::Off);
        assert_eq!(parse_asked(Some("2")), Asked::Off);
        assert_eq!(parse_asked(Some(" 1 ")), Asked::On);
        assert_eq!(parse_asked(Some("auto")), Asked::Auto);
        assert_eq!(parse_asked(Some("AUTO")), Asked::Auto);
    }

    /// With `VICTORY_UNIFIED=1` and the patched RADV picked by
    /// `VK_DRIVER_FILES`: a pool of the driver's is shown at an address of
    /// ours inside [`SPACE`] (through winevulkan under Wine), both sides see
    /// each other's writes, and it goes again. Ignored: it needs that
    /// driver (`docs/unified-memory.md`).
    #[test]
    #[ignore]
    fn driver_shows_a_pool_where_asked() {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        assert!(on(), "unified memory is off: VICTORY_UNIFIED=1 and the patched driver are needed");
        let bytes = CELL;
        let mut requirements = mem::MEM_ADDRESS_REQUIREMENTS {
            LowestStartingAddress: (1usize << 32) as *mut c_void,
            HighestEndingAddress: (SPACE.1 - 1) as *mut c_void,
            Alignment: CELL,
        };
        let mut parameter = mem::MEM_EXTENDED_PARAMETER::default();
        parameter.Anonymous1._bitfield = mem::MemExtendedParameterAddressRequirements as u64;
        parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
        // SAFETY: a fresh reservation of ours.
        let at = unsafe {
            mem::VirtualAlloc2(GetCurrentProcess(), std::ptr::null_mut(), bytes, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE, &mut parameter, 1)
        } as usize;
        assert_ne!(at, 0);
        let (id, window) = pool(bytes as u64, false).expect("a pool of the driver's");
        assert!(alias(id, 0, bytes, at), "the driver did not show the pool at {at:#x}");
        span(at, bytes);
        assert!(holds(at, bytes));
        // SAFETY: both are `bytes` long and read-write: the driver's mapping
        // and the same pages shown at `at`.
        unsafe {
            (window as *mut u64).add(1000).write_volatile(0x756e_6966_6965_6421);
            assert_eq!((at as *const u64).add(1000).read_volatile(), 0x756e_6966_6965_6421);
            (at as *mut u64).add(2000).write_volatile(42);
            assert_eq!((window as *const u64).add(2000).read_volatile(), 42);
        }
        assert!(unalias(at, bytes));
        assert!(!holds(at, bytes));
        span_gone(at);
        pool_gone(id);
        // SAFETY: our reservation.
        unsafe { mem::VirtualFree(at as *mut c_void, 0, mem::MEM_RELEASE) };
    }
}
