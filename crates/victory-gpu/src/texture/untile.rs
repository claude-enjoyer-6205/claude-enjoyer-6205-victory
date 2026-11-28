//! Stage 3 of `docs/in-place-plan.md`: title textures untiled on the card,
//! from title memory read in place (`VICTORY_TEXTURE_GPU_UNTILE=1`, off by
//! default).
//!
//! **What changes.** A texture whose memory the card can read where it is
//! ([`crate::inplace::reach::card_range`]: today the page pool's windows of
//! `VICTORY_UMA`) gets no staging buffer and no CPU detiling. Where the
//! CPU path records a copy from the staging buffer into the host copy, this
//! records the same copy from a scratch buffer of the card's own memory
//! ([`take`]); a compute pass fills that scratch buffer from the title's
//! bytes ([`record_pending`]) in the list's prelude, which runs just before
//! the list in the same `ExecuteCommandLists`. So the copy into the host
//! copy keeps its place in the list, its barriers and states, and the
//! texture is never sampled before it: only where the bytes come from
//! changed. A texture that the check at the list's submission finds changed
//! with no upload recorded (`crate::texture::prelude_upload_on`) is
//! untiled and copied in the prelude itself ([`record_now`]).
//!
//! **The shader.** One per element size (1, 2, 4, 8, 16 bytes), for every
//! mode the console's layouts address without pipe or bank XOR (linear,
//! `_S`, `_D`, 256 B / 4 KiB / 64 KiB blocks, thin and thick, mip tails):
//! an element's place is the sum of three table entries (column, row,
//! depth or array slice; `victory_formats::untile`), and its 64 KiB page is
//! looked up in a page list, so a texture whose pages the title mapped out
//! of order is read in place too. Tables are made once per layout and kept
//! ([`tables`]); the page list is made at each submission (the title maps
//! pages between frames). XOR modes have no CPU path either; textures with
//! levels on demand (`crate::tiles`), CPU-written movie planes and
//! anything not in place keep the CPU path, a texture at a time, counted
//! by reason ([`Why`]).
//!
//! **Where it writes.** Always through scratch and `CopyTextureRegion`:
//! a host copy the title fills is made without unordered access
//! (`crate::texture::title_written` is exactly the textures without it),
//! so a typed store straight into it is not possible without changing how
//! every such host copy is made (and losing its compression). Scratch comes
//! from a pool of the card's buffers by size class, held by the list until
//! it is reset and let go after two idle seconds or past
//! [`SCRATCH_FREE_MOST`].
//!
//! **Ordering relied on.** The card reads title memory when the prelude
//! runs, not when the list is submitted (the CPU path read it at
//! submission): the console's own semantics. That needs (1) the present
//! lead (`crate::host::lead`), which keeps the title from writing a later
//! frame's data while the card still runs this one; it is on while
//! anything of title memory is in place, and the untile is used only then
//! ([`Why::NoLead`]); (2) that nothing the runtime still has to put into
//! title memory for this frame comes after the card's read: the CPU path
//! does not wait for flights in the air before its detiling either, and
//! title textures are not what copy-back writes (texture read-backs and
//! `crate::texback` write render targets' memory); (3) that the pages do
//! not change under the card between the submission and the prelude
//! running: the page list is taken at submission, as the CPU path read the
//! memory then; a remap after that is a title that changes memory the card
//! reads, as on the console. A texture that is no longer in place at its
//! submission is untiled from where it was at recording ([`MOVED`]) and
//! checked again at its next use.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use victory_formats::texture::{Dimension, Layout};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_SHADER_MACRO, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{PCSTR, s};

use super::Staging;
use crate::host::HostList;
use crate::inplace::reach::{Away, Reach};

/// `VICTORY_TEXTURE_GPU_UNTILE=1`: on (off by default).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_TEXTURE_GPU_UNTILE").is_some_and(|v| v == "1");
        if on {
            tracing::info!("title textures are untiled on the card from title memory in place where they can be (VICTORY_TEXTURE_GPU_UNTILE=1)");
        }
        on
    })
}

/// Why a texture keeps the CPU path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// Unified memory off, or the card does not see our views.
    Off,
    /// Not (all) in the page pool: private memory, or partly mapped.
    NotPool,
    /// Its pages are in more than one section, or too far apart.
    Spread,
    /// A view not on 64 KiB pages.
    Unaligned,
    /// The window could not be had.
    Refused,
    /// Nothing else is in place, so the present lead is off.
    NoLead,
    /// Levels on demand (`crate::tiles`).
    OnDemand,
    /// A CPU-written movie plane (its own per-list upload).
    Movie,
    /// A layout the shader cannot take (XOR, MSAA, over 4 GiB) or rows the
    /// host copy's footprints do not hold.
    Shape,
    /// No room left for index tables.
    Tables,
    /// No scratch buffer could be made.
    Scratch,
    /// The shader did not compile.
    Pipeline,
}

const WHYS: usize = 12;
const WHY_NAMES: [&str; WHYS] = [
    "unified memory off",
    "not in the page pool",
    "pages spread",
    "unaligned view",
    "window refused",
    "no present lead",
    "levels on demand",
    "movie plane",
    "shape",
    "tables full",
    "no scratch",
    "no shader",
];

impl From<Away> for Why {
    fn from(away: Away) -> Why {
        match away {
            Away::Off => Why::Off,
            Away::NotPool => Why::NotPool,
            Away::Spread => Why::Spread,
            Away::Unaligned => Why::Unaligned,
            Away::Refused => Why::Refused,
        }
    }
}

/// CPU fallbacks by [`Why`]: since the last frame-rate line, and since the
/// start.
static FALLBACKS: [[AtomicU64; WHYS]; 2] = [const { [const { AtomicU64::new(0) }; WHYS] }; 2];

/// Since the last frame-rate line: textures untiled, of them in a prelude
/// ([`record_now`]), subresources, bytes written; then since the start:
/// textures and bytes; then since the last line: textures whose pages were
/// not one run (read through the page list out of order).
static UNTILED: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Since the last frame-rate line: textures no longer in place at their
/// submission, untiled from where they were at recording.
static MOVED: AtomicU64 = AtomicU64::new(0);

/// A texture keeps (or goes back to) the CPU path.
pub(crate) fn fell_back(why: Why) {
    FALLBACKS[0][why as usize].fetch_add(1, Relaxed);
    FALLBACKS[1][why as usize].fetch_add(1, Relaxed);
}

// ---------------------------------------------------------------- shader

/// The untile, `EB` the element's bytes. One thread an element (a 32-bit
/// word's worth of them under four bytes); the element's place in the
/// texture is the sum of its column, row and depth table entries
/// (`victory_formats::untile::tables`) and `first`, the texture's first byte
/// in its first page; the page list gives each 64 KiB page's place in the
/// buffer read. `victory_formats::untile::emulate` is this, on the CPU.
const SOURCE: &str = "#define RS \"RootConstants(num32BitConstants=9, b0), SRV(t0), SRV(t1), SRV(t2), UAV(u0)\"\n\
cbuffer C : register(b0) { uint width; uint height; uint zFirst; uint rowPitch; uint depthPitch; uint colAt; uint rowAt; uint zAt; uint first; };\n\
ByteAddressBuffer src : register(t0);\n\
ByteAddressBuffer table : register(t1);\n\
ByteAddressBuffer pages : register(t2);\n\
RWByteAddressBuffer dst : register(u0);\n\
uint place(uint at) { at += first; return pages.Load((at >> 16) * 4u) + (at & 0xffffu); }\n\
[RootSignature(RS)]\n\
[numthreads(8, 8, 1)]\n\
void main(uint3 id : SV_DispatchThreadID) {\n\
  if (id.y >= height) return;\n\
  uint rowz = table.Load(rowAt + id.y * 4u) + table.Load(zAt + (zFirst + id.z) * 4u);\n\
  uint to = id.z * depthPitch + id.y * rowPitch;\n\
#if EB >= 4\n\
  if (id.x >= width) return;\n\
  uint at = place(rowz + table.Load(colAt + id.x * 4u));\n\
  to += id.x * EB;\n\
#if EB == 4\n\
  dst.Store(to, src.Load(at));\n\
#elif EB == 8\n\
  dst.Store2(to, src.Load2(at));\n\
#else\n\
  dst.Store4(to, src.Load4(at));\n\
#endif\n\
#else\n\
  uint x0 = id.x * (4u / EB);\n\
  if (x0 >= width) return;\n\
  uint word = 0u;\n\
  [unroll] for (uint i = 0u; i < 4u / EB; i++) {\n\
    uint x = x0 + i;\n\
    if (x < width) {\n\
      uint at = place(rowz + table.Load(colAt + x * 4u));\n\
      uint v = (src.Load(at & ~3u) >> ((at & 3u) * 8u)) & ((1u << (EB * 8u)) - 1u);\n\
      word |= v << (i * EB * 8u);\n\
    }\n\
  }\n\
  dst.Store(to + x0 * EB, word);\n\
#endif\n\
}\n";

type Pipe = (ID3D12RootSignature, ID3D12PipelineState);

/// The untile for `eb`-byte elements on `device` (`D3DCompile`, `cs_5_1`,
/// the root signature in the source, as the runtime's other passes).
fn compile(device: &ID3D12Device, eb: u32) -> Result<Pipe, String> {
    let text = format!("{eb}\0");
    let macros = [
        D3D_SHADER_MACRO { Name: s!("EB"), Definition: PCSTR(text.as_ptr()) },
        D3D_SHADER_MACRO { Name: PCSTR::null(), Definition: PCSTR::null() },
    ];
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; then the blob's
    // own bytes, which hold the root signature too.
    unsafe {
        let compiled = D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("texture untile"), Some(macros.as_ptr()), None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = compiled {
            let text = errors
                .map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).into_owned())
                .unwrap_or_default();
            return Err(format!("{e}: {text}"));
        }
        let code = code.ok_or("no code")?;
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).map_err(|e| e.to_string())?;
        let pso = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;
        Ok((root, pso))
    }
}

/// The host device's untiles, by log2 of the element size.
struct Pipes([Option<Pipe>; 5]);
// SAFETY: root signatures and pipelines are free-threaded.
unsafe impl Send for Pipes {}
// SAFETY: as above.
unsafe impl Sync for Pipes {}

fn pipe(eb: u32) -> Option<&'static Pipe> {
    static PIPES: OnceLock<Option<Pipes>> = OnceLock::new();
    let pipes = PIPES
        .get_or_init(|| {
            let host = crate::host::host()?;
            Some(Pipes(std::array::from_fn(|i| match compile(&host.device, 1 << i) {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!(element_bytes = 1 << i, error = %e, "the texture untile did not compile: such textures keep the CPU path");
                    None
                }
            })))
        })
        .as_ref()?;
    pipes.0.get(eb.trailing_zeros() as usize)?.as_ref()
}

// ---------------------------------------------------------------- tables

/// A layout's tables, all mips, in one buffer: the buffer, its GPU address,
/// and per mip the byte offsets (from that address) of the column, row and
/// depth tables.
pub(super) struct Tables {
    buffer: ID3D12Resource,
    gpu: u64,
    mips: Vec<[u32; 3]>,
}
// SAFETY: an upload buffer the CPU no longer writes; free-threaded.
unsafe impl Send for Tables {}
// SAFETY: as above.
unsafe impl Sync for Tables {}

/// The words of every mip's tables of `layout`, and where each mip's three
/// start (bytes).
fn table_words(layout: &Layout) -> Result<(Vec<u32>, Vec<[u32; 3]>), victory_formats::texture::Error> {
    let mut words = Vec::new();
    let mut mips = Vec::with_capacity(layout.mips.len());
    for mip in 0..layout.mips.len() as u32 {
        let t = victory_formats::untile::tables(layout, mip)?;
        let at = |n: usize| (n * 4) as u32;
        let col = at(words.len());
        words.extend_from_slice(&t.columns);
        let row = at(words.len());
        words.extend_from_slice(&t.rows);
        let z = at(words.len());
        words.extend_from_slice(&t.depths);
        mips.push([col, row, z]);
    }
    Ok((words, mips))
}

/// The most bytes of tables kept: they are kept for the run (one set per
/// texture shape).
const TABLES_MOST: u64 = 64 << 20;
/// Tables are cut from upload buffers of this size.
const TABLE_CHUNK: u64 = 4 << 20;

#[derive(Default)]
struct TableBook {
    /// By layout; `None`: refused (not again).
    by: HashMap<[u32; 8], Option<Arc<Tables>>>,
    /// The buffer being cut: it, its mapping, bytes cut.
    chunk: Option<(ID3D12Resource, usize, u64)>,
    bytes: u64,
}
// SAFETY: the mapping is written under the lock only.
unsafe impl Send for TableBook {}

static TABLES: Mutex<Option<TableBook>> = Mutex::new(None);

fn key(layout: &Layout) -> [u32; 8] {
    let d = &layout.desc;
    let dim = match d.dimension {
        Dimension::Tex1d => 1,
        Dimension::Tex2d => 2,
        Dimension::Tex3d => 3,
    };
    [dim, d.width, d.height, d.depth, d.mips, d.element_bytes, d.block, d.swizzle.0 | d.samples << 8]
}

/// `layout`'s tables, made on first use.
fn tables(layout: &Layout) -> Result<Arc<Tables>, Why> {
    let mut book = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let book = book.get_or_insert_with(TableBook::default);
    let key = key(layout);
    if let Some(known) = book.by.get(&key) {
        return known.clone().ok_or(Why::Shape);
    }
    let Ok((words, mips)) = table_words(layout) else {
        book.by.insert(key, None);
        return Err(Why::Shape);
    };
    let bytes = (words.len() as u64 * 4).max(4).next_multiple_of(256);
    if book.bytes + bytes > TABLES_MOST {
        return Err(Why::Tables);
    }
    let host = crate::host::host().ok_or(Why::Tables)?;
    let (buffer, base, cpu) = if bytes > TABLE_CHUNK / 4 {
        let (buffer, data) = host.upload_buffer(bytes).ok_or(Why::Tables)?;
        (buffer, 0, data as usize)
    } else {
        if book.chunk.as_ref().is_none_or(|c| c.2 + bytes > TABLE_CHUNK) {
            let (buffer, data) = host.upload_buffer(TABLE_CHUNK).ok_or(Why::Tables)?;
            crate::host::name(&buffer, || "texture untile tables".into());
            book.chunk = Some((buffer, data as usize, 0));
        }
        let chunk = book.chunk.as_mut().ok_or(Why::Tables)?;
        let at = chunk.2;
        chunk.2 += bytes;
        (chunk.0.clone(), at, chunk.1 + at as usize)
    };
    // SAFETY: `bytes` of a mapped upload buffer of ours, cut for these
    // tables alone; no list reads them before they are handed out.
    unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), cpu as *mut u32, words.len()) };
    book.bytes += bytes;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + base;
    let made = Arc::new(Tables { buffer, gpu, mips });
    book.by.insert(key, Some(made.clone()));
    Ok(made)
}

fn tables_bytes() -> u64 {
    TABLES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |b| b.bytes)
}

// ---------------------------------------------------------------- scratch

/// A scratch buffer of the card's own memory, back in the pool when dropped
/// (by the list that holds it, once it was reset: every submission of it
/// has run).
pub(crate) struct Piece {
    buffer: ID3D12Resource,
    gpu: u64,
    class: u64,
}
// SAFETY: a device-local buffer only lists name; free-threaded.
unsafe impl Send for Piece {}
// SAFETY: as above.
unsafe impl Sync for Piece {}

impl Drop for Piece {
    fn drop(&mut self) {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.held -= self.class;
        pool.free_bytes += self.class;
        pool.free.push((Piece2 { buffer: self.buffer.clone(), gpu: self.gpu, class: self.class }, std::time::Instant::now()));
        let freed = pool.trim();
        drop(pool);
        drop(freed);
    }
}

/// A pooled buffer at rest (no `Drop` of its own).
struct Piece2 {
    buffer: ID3D12Resource,
    gpu: u64,
    class: u64,
}

#[derive(Default)]
struct Pool {
    free: Vec<(Piece2, std::time::Instant)>,
    free_bytes: u64,
    held: u64,
}
// SAFETY: buffers no list names (free) and counts.
unsafe impl Send for Pool {}

/// Bytes of free scratch the pool keeps at most, and how long one waits.
const SCRATCH_FREE_MOST: u64 = 256 << 20;
const SCRATCH_IDLE: std::time::Duration = std::time::Duration::from_secs(2);

impl Pool {
    /// Lets go of buffers idle too long, then the oldest past
    /// [`SCRATCH_FREE_MOST`]; returns them, to be dropped outside the lock.
    fn trim(&mut self) -> Vec<Piece2> {
        let now = std::time::Instant::now();
        let mut gone = Vec::new();
        let mut kept = Vec::with_capacity(self.free.len());
        // Newest last; walk from the newest so the oldest go first.
        let mut bytes = 0;
        for (piece, since) in std::mem::take(&mut self.free).into_iter().rev() {
            if now.duration_since(since) > SCRATCH_IDLE || bytes + piece.class > SCRATCH_FREE_MOST {
                gone.push(piece);
            } else {
                bytes += piece.class;
                kept.push((piece, since));
            }
        }
        kept.reverse();
        self.free = kept;
        self.free_bytes = bytes;
        gone
    }
}

static POOL: Mutex<Pool> = Mutex::new(Pool { free: Vec::new(), free_bytes: 0, held: 0 });

/// Scratch of at least `size` bytes: one of the pool's of its class
/// (powers of two from 64 KiB), or a new one.
fn take(size: u64) -> Option<Piece> {
    let class = size.max(64 << 10).next_power_of_two();
    {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = pool.free.iter().rposition(|(p, _)| p.class == class) {
            let (p, _) = pool.free.remove(at);
            pool.free_bytes -= class;
            pool.held += class;
            return Some(Piece { buffer: p.buffer, gpu: p.gpu, class });
        }
    }
    let buffer = crate::host::host()?.uav_buffer_for(class, false)?;
    crate::host::name(&buffer, || format!("texture untile scratch {class:#x}"));
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    POOL.lock().unwrap_or_else(|e| e.into_inner()).held += class;
    Some(Piece { buffer, gpu, class })
}

/// Lets go of idle scratch (before a submission starts, with the idle
/// staging buffers).
pub(crate) fn trim() {
    let freed = POOL.lock().unwrap_or_else(|e| e.into_inner()).trim();
    drop(freed);
}

/// Scratch alive (held by lists and free in the pool), and of it free.
fn scratch_bytes() -> [u64; 2] {
    let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    [pool.held + pool.free_bytes, pool.free_bytes]
}

// ---------------------------------------------------------------- lists

/// What a host list holds for the untile until it is reset: the untiles
/// its prelude records at each of its submissions, and the scratch of
/// those and of the prelude's own uploads.
#[derive(Default)]
pub(crate) struct ListPart {
    pending: Vec<Pending>,
    held: Vec<Piece>,
}

struct Pending {
    staging: Arc<Staging>,
    scratch: Piece,
    /// Where the texture was when the upload was recorded.
    recorded: Reach,
}

/// One subresource to untile: the title's level and array slice, and where
/// its rows go in the scratch buffer.
#[derive(Clone, Copy)]
pub(super) struct Sub {
    pub(super) mip: u32,
    pub(super) slice: u32,
    pub(super) offset: u64,
    pub(super) row_pitch: u32,
    pub(super) rows: u32,
}

/// The parts of a texture's upload as the untile takes them, or why the
/// shader cannot fill them: every part's rows must hold the title's mip.
pub(super) fn subs(layout: &Layout, first: u32, mips: u32, footprints: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT], rows: &[u32]) -> Result<Vec<Sub>, Why> {
    let per_slice = mips.saturating_sub(first).max(1);
    let eb = layout.desc.element_bytes;
    let three_d = layout.desc.dimension == Dimension::Tex3d;
    footprints
        .iter()
        .zip(rows)
        .enumerate()
        .map(|(i, (f, &rows))| {
            let (mip, slice) = (first + i as u32 % per_slice, i as u32 / per_slice);
            let m = layout.mips.get(mip as usize).ok_or(Why::Shape)?;
            let fits = u64::from(m.width) * u64::from(eb) <= u64::from(f.Footprint.RowPitch)
                && m.height <= rows
                && (!three_d || m.depth <= f.Footprint.Depth)
                && (three_d || slice < layout.desc.depth)
                && f.Offset.is_multiple_of(4)
                && f.Footprint.RowPitch.is_multiple_of(4);
            fits.then_some(Sub { mip, slice, offset: f.Offset, row_pitch: f.Footprint.RowPitch, rows }).ok_or(Why::Shape)
        })
        .collect()
}

/// Whether a new staging state may go without a staging buffer: what can
/// be told before the memory is looked at. Counts the reason if not.
pub(super) fn plan(layout: &Layout, on_demand: bool, movie: bool, subs: Result<&[Sub], Why>) -> bool {
    let why = if on_demand {
        Why::OnDemand
    } else if movie {
        Why::Movie
    } else if !layout.addressable() || layout.size > u64::from(u32::MAX) || !matches!(layout.desc.element_bytes, 1 | 2 | 4 | 8 | 16) {
        Why::Shape
    } else if let Err(why) = subs {
        why
    } else if pipe(layout.desc.element_bytes).is_none() {
        Why::Pipeline
    } else {
        return true;
    };
    fell_back(why);
    false
}

/// Where `staging`'s texture is for the card now, if the untile can read it.
fn reach_of(staging: &Staging) -> Result<Reach, Why> {
    let memory = crate::title_memory::backend();
    if !memory.any_in_place() {
        return Err(Why::NoLead);
    }
    let reach = memory.card_range(staging.memory as usize, staging.read)?;
    // (Root views of raw buffers: on four bytes.)
    if !reach.gpu.is_multiple_of(4) || !reach.first.is_multiple_of(4) {
        return Err(Why::Unaligned);
    }
    Ok(reach)
}

/// At the recording of an upload of `staging` (no staging buffer): whether
/// the texture is in place now, or goes back to the CPU path (counted).
pub(super) fn reachable(staging: &Staging) -> Result<Reach, Why> {
    reach_of(staging).inspect_err(|&why| fell_back(why))
}

/// Records nothing yet: the scratch `staging`'s upload is copied from, and
/// the untile that fills it in the list's prelude at each submission. The
/// scratch buffer and the offset its footprints count from; `None` (counted)
/// if no scratch buffer or tables could be had.
pub(super) fn record(list: &HostList, staging: &Arc<Staging>, recorded: Reach) -> Option<(ID3D12Resource, u64)> {
    if let Err(why) = tables(&staging.layout) {
        fell_back(why);
        return None;
    }
    let Some(scratch) = take(staging.untile_bytes()) else {
        fell_back(Why::Scratch);
        return None;
    };
    let buffer = scratch.buffer.clone();
    list.untile_part(|part| part.pending.push(Pending { staging: staging.clone(), scratch, recorded }));
    Some((buffer, 0))
}

/// Whether `list`'s prelude has untiles to record.
pub(crate) fn pending(list: &HostList) -> bool {
    list.untile_part(|part| !part.pending.is_empty())
}

/// The page list of `reach` in `holder`'s upload memory (until it is reset):
/// its GPU address.
fn page_list(holder: &HostList, reach: &Reach) -> Option<u64> {
    let (gpu, cpu) = holder.scratch(reach.pages.len() as u64 * 4)?;
    // SAFETY: as many words of the list's upload memory, ours until reset.
    unsafe { std::ptr::copy_nonoverlapping(reach.pages.as_ptr(), cpu.cast::<u32>(), reach.pages.len()) };
    Some(gpu)
}

/// In `holder`'s prelude `list`, at its submission: the untiles of the
/// uploads `holder` recorded, into their scratch buffers (left in the common
/// state, from which the list's copies read them).
pub(crate) fn record_pending(holder: &HostList, list: &ID3D12GraphicsCommandList) {
    let work: Vec<(Arc<Staging>, ID3D12Resource, u64, Reach)> = holder.untile_part(|part| {
        part.pending.iter().map(|p| (p.staging.clone(), p.scratch.buffer.clone(), p.scratch.gpu, p.recorded.clone())).collect()
    });
    if work.is_empty() {
        return;
    }
    let common = D3D12_RESOURCE_STATE_COMMON;
    let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    let before: Vec<_> = work.iter().map(|w| crate::host::transition(&w.1, common, uav)).collect();
    let after: Vec<_> = work.iter().map(|w| crate::host::transition(&w.1, uav, common)).collect();
    // SAFETY: an open list; the scratch buffers are the list's, in the common
    // state at the start of every submission (buffers decay to it).
    unsafe { list.ResourceBarrier(&before) };
    for (staging, _, dst, recorded) in work {
        let now = reach_of(&staging);
        if now.is_err() {
            MOVED.fetch_add(1, Relaxed);
            // Looked at again at its next use.
            staging.dirty.store(true, Relaxed);
        }
        let reach = now.unwrap_or(recorded);
        let (Some(pages), Ok(set)) = (page_list(holder, &reach), tables(&staging.layout)) else {
            // (Its scratch is copied as it is: looked at again at its next use.)
            staging.dirty.store(true, Relaxed);
            continue;
        };
        holder.keep(&reach.buffer);
        record_texture(list, &staging, &set, &reach, pages, dst, false);
    }
    // SAFETY: as above.
    unsafe { list.ResourceBarrier(&after) };
}

/// In `holder`'s prelude `list` (the host copy `texture` in the copy
/// destination state): the untile of `staging` into scratch and the copies
/// into `texture`, for a texture found changed with no upload recorded.
/// False if it could not be (the texture is looked at again at its next
/// use).
pub(super) fn record_now(holder: &HostList, list: &ID3D12GraphicsCommandList, staging: &Staging, texture: &ID3D12Resource) -> bool {
    let made = (|| {
        let reach = reach_of(staging)?;
        let set = tables(&staging.layout)?;
        let scratch = take(staging.untile_bytes()).ok_or(Why::Scratch)?;
        let pages = page_list(holder, &reach).ok_or(Why::Scratch)?;
        Ok::<_, Why>((reach, set, scratch, pages))
    })();
    let (reach, set, scratch, pages) = match made {
        Ok(m) => m,
        Err(why) => {
            fell_back(why);
            staging.dirty.store(true, Relaxed);
            return false;
        }
    };
    let (common, uav, source) = (D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    // SAFETY: an open list; our scratch buffer, in the common state.
    unsafe { list.ResourceBarrier(&[crate::host::transition(&scratch.buffer, common, uav)]) };
    record_texture(list, staging, &set, &reach, pages, scratch.gpu, true);
    // SAFETY: as above.
    unsafe { list.ResourceBarrier(&[crate::host::transition(&scratch.buffer, uav, source)]) };
    staging.copies_into(list, texture, &scratch.buffer, 0);
    // SAFETY: as above.
    unsafe { list.ResourceBarrier(&[crate::host::transition(&scratch.buffer, source, common)]) };
    holder.keep(&reach.buffer);
    holder.untile_part(|part| part.held.push(scratch));
    true
}

/// Records the untile of every part of `staging` into scratch at `dst`.
fn record_texture(list: &ID3D12GraphicsCommandList, staging: &Staging, set: &Tables, reach: &Reach, pages: u64, dst: u64, claimed: bool) {
    let layout = &staging.layout;
    let eb = layout.desc.element_bytes;
    let Some(pipe) = pipe(eb) else { return };
    let Ok(subs) = subs(layout, staging.first, staging.mips, &staging.footprints, &staging.rows) else { return };
    let bytes = record_dispatches(list, pipe, layout, &subs, set, (reach.gpu, reach.first, pages), dst);
    UNTILED[0].fetch_add(1, Relaxed);
    UNTILED[1].fetch_add(u64::from(claimed), Relaxed);
    UNTILED[2].fetch_add(subs.len() as u64, Relaxed);
    UNTILED[3].fetch_add(bytes, Relaxed);
    UNTILED[4].fetch_add(1, Relaxed);
    UNTILED[5].fetch_add(bytes, Relaxed);
    UNTILED[6].fetch_add(u64::from(!reach.run), Relaxed);
}

/// Records the dispatches of `subs` of a texture of `layout`: tables `set`,
/// the source (its buffer's GPU address, the texture's first byte in its
/// first page, the page list's GPU address), the scratch buffer's GPU
/// address. Returns the bytes written. Replaces the list's compute root
/// signature and pipeline.
fn record_dispatches(list: &ID3D12GraphicsCommandList, (root, pso): &Pipe, layout: &Layout, subs: &[Sub], set: &Tables, (src, first, pages): (u64, u32, u64), dst: u64) -> u64 {
    let eb = layout.desc.element_bytes;
    let three_d = layout.desc.dimension == Dimension::Tex3d;
    let lanes = victory_formats::untile::lanes(eb);
    let mut bytes = 0;
    // SAFETY: an open list; the root views name live buffers the caller
    // keeps until the list has run.
    unsafe {
        list.SetComputeRootSignature(root);
        list.SetPipelineState(pso);
        list.SetComputeRootShaderResourceView(1, src);
        list.SetComputeRootShaderResourceView(2, set.gpu);
        list.SetComputeRootShaderResourceView(3, pages);
        for sub in subs {
            let m = &layout.mips[sub.mip as usize];
            let [col, row, z] = set.mips[sub.mip as usize];
            let (z_first, depth) = if three_d { (0, m.depth) } else { (sub.slice, 1) };
            let constants = [m.width, m.height, z_first, sub.row_pitch, sub.row_pitch * sub.rows, col, row, z, first];
            list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
            list.SetComputeRootUnorderedAccessView(4, dst + sub.offset);
            list.Dispatch(m.width.div_ceil(lanes).div_ceil(8), m.height.div_ceil(8), depth);
            bytes += u64::from(m.width) * u64::from(m.height) * u64::from(depth) * u64::from(eb);
        }
    }
    let _ = &set.buffer;
    bytes
}

// ---------------------------------------------------------------- lines

/// The frame-rate line's: untiles per frame, megabytes, fallbacks by reason,
/// scratch, staging.
pub(crate) fn frame_line(frames: f64) {
    if !on() {
        return;
    }
    let n = |i: usize| UNTILED[i].swap(0, Relaxed) as f64 / frames;
    let (textures, claimed, subs, mb, spread) = (n(0), n(1), n(2), n(3) / 1e6, n(6));
    let moved = MOVED.swap(0, Relaxed) as f64 / frames;
    let falls: Vec<String> = (0..WHYS)
        .filter_map(|i| {
            let v = FALLBACKS[0][i].swap(0, Relaxed);
            (v > 0).then(|| format!("{} {:.1}", WHY_NAMES[i], v as f64 / frames))
        })
        .collect();
    let [scratch, free] = scratch_bytes();
    tracing::info!(
        "GPU untile per frame (VICTORY_TEXTURE_GPU_UNTILE=1): {textures:.1} textures untiled ({subs:.0} subresources, {mb:.1} MB), \
         {claimed:.1} of them in a list's prelude, {spread:.1} with pages out of order; {moved:.1} no longer in place at their submission; CPU fallbacks: {}; scratch \
         {} MB ({} MB of it free), index tables {} MB, textures' staging buffers {} MB",
        if falls.is_empty() { "none".to_owned() } else { falls.join(", ") },
        scratch >> 20,
        free >> 20,
        tables_bytes() >> 20,
        super::live_staging_bytes() >> 20,
    );
}

/// The memory line's.
pub(crate) fn memory_line() {
    if !on() {
        return;
    }
    let [scratch, free] = scratch_bytes();
    let falls: u64 = FALLBACKS[1].iter().map(|f| f.load(Relaxed)).sum();
    tracing::info!(
        "memory, GPU untile: scratch {} MB ({} MB of it free in the pool), index tables {} MB, textures' staging buffers {} MB; \
         since the start {} textures untiled, {} MB, {} CPU fallbacks",
        scratch >> 20,
        free >> 20,
        tables_bytes() >> 20,
        super::live_staging_bytes() >> 20,
        UNTILED[4].load(Relaxed),
        UNTILED[5].load(Relaxed) >> 20,
        falls
    );
}

#[cfg(test)]
mod tests {
    use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::core::Interface;

    fn buffer(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, size: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut b: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut b).unwrap() };
        b.unwrap()
    }

    fn upload(device: &ID3D12Device, words: &[u8]) -> ID3D12Resource {
        let b = buffer(device, D3D12_HEAP_TYPE_UPLOAD, words.len() as u64, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's bytes.
        unsafe {
            b.Map(0, None, Some(&mut data)).unwrap();
            std::ptr::copy_nonoverlapping(words.as_ptr(), data.cast::<u8>(), words.len());
            b.Unmap(0, None);
        }
        b
    }

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// The shader itself on the software adapter, against `Layout::detile`,
    /// with the texture's 64 KiB pages put in the source out of order (the
    /// page list): 32/64/128 bpp, 8 and 16 bpp, BC1/BC3-BC7 sizes, chains
    /// with tails, 2D arrays, thick 3D.
    #[test]
    fn warp_the_untile_matches_detile_with_pages_out_of_order() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        let d = |dimension, (width, height, depth), mips, element_bytes, block, swizzle| Desc { dimension, width, height, depth, mips, element_bytes, block, samples: 1, swizzle };
        let (t2, t3) = (Dimension::Tex2d, Dimension::Tex3d);
        let cases = [
            d(t2, (1000, 600, 1), 1, 4, 1, Swizzle::SW_64KB_D),
            d(t2, (256, 256, 1), 9, 4, 1, Swizzle::SW_64KB_S),
            d(t2, (300, 200, 1), 9, 8, 1, Swizzle::SW_4KB_D),
            d(t2, (128, 96, 1), 8, 16, 1, Swizzle::SW_64KB_D),
            d(t2, (255, 129, 1), 8, 1, 1, Swizzle::SW_64KB_S),
            d(t2, (101, 77, 1), 7, 2, 1, Swizzle::LINEAR),
            d(t2, (500, 300, 1), 1, 8, 4, Swizzle::SW_64KB_D),
            d(t2, (1024, 1024, 1), 11, 8, 4, Swizzle::SW_64KB_S),
            d(t2, (1366, 768, 1), 11, 16, 4, Swizzle::SW_64KB_S),
            d(t2, (256, 256, 6), 9, 4, 1, Swizzle::SW_64KB_D),
            d(t2, (64, 64, 3), 7, 16, 4, Swizzle::SW_4KB_S),
            d(t3, (64, 64, 64), 7, 4, 1, Swizzle::SW_64KB_S),
            d(t3, (33, 17, 9), 6, 8, 1, Swizzle::SW_4KB_S),
        ];
        let (queue, allocator, list, fence): (ID3D12CommandQueue, ID3D12CommandAllocator, ID3D12GraphicsCommandList, ID3D12Fence) =
            // SAFETY: plain creation.
            unsafe {
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                (
                    device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap(),
                    allocator.clone(),
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap(),
                    device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
                )
            };
        // SAFETY: our list.
        unsafe { list.Close().unwrap() };
        let mut done = 0u64;
        let mut seed = 0x2545_f491_4f6c_dd1d;
        let pipes: Vec<_> = (0..5).map(|i| super::compile(&device, 1 << i).unwrap()).collect();
        for desc in cases {
            let layout = Layout::new(&desc).unwrap();
            let size = layout.size as usize;
            let mut tiled = vec![0u8; size];
            for c in tiled.chunks_mut(8) {
                let r = xorshift(&mut seed).to_le_bytes();
                c.copy_from_slice(&r[..c.len()]);
            }
            // The texture starts 0x400 into its first page; its pages lie
            // reversed in the source, one free page between each.
            let first = 0x400usize;
            let n = (first + size).div_ceil(1 << 16);
            let place = |page: usize| ((n - 1 - page) * 2 + 1) << 16;
            let mut source = vec![0u8; (2 * n + 1) << 16];
            for at in 0..size {
                let virt = first + at;
                source[place(virt >> 16) + (virt & 0xffff)] = tiled[at];
            }
            let pages: Vec<u8> = (0..n).flat_map(|p| (place(p) as u32).to_le_bytes()).collect();
            let (words, mips) = super::table_words(&layout).unwrap();
            let table_bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            let eb = desc.element_bytes as usize;
            let three_d = desc.dimension == Dimension::Tex3d;
            let slices = if three_d { 1 } else { desc.depth };
            let mut subs = Vec::new();
            let mut offset = 0u64;
            for slice in 0..slices {
                for mip in 0..desc.mips {
                    let m = &layout.mips[mip as usize];
                    let row_pitch = (m.width as usize * eb).next_multiple_of(256) as u32;
                    subs.push(super::Sub { mip, slice, offset, row_pitch, rows: m.height });
                    offset = (offset + u64::from(row_pitch) * u64::from(m.height) * u64::from(m.depth)).next_multiple_of(512);
                }
            }
            let src = upload(&device, &source);
            let table = upload(&device, &table_bytes);
            let page = upload(&device, &pages);
            let dst = buffer(&device, D3D12_HEAP_TYPE_DEFAULT, offset + 256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            let back = buffer(&device, D3D12_HEAP_TYPE_READBACK, offset + 256, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            // SAFETY: live buffers of these sizes.
            let gpu = |b: &ID3D12Resource| unsafe { b.GetGPUVirtualAddress() };
            let set = super::Tables { buffer: table.clone(), gpu: gpu(&table), mips };
            done += 1;
            // SAFETY: our list, queue and fence; the buffers live through the wait.
            unsafe {
                allocator.Reset().unwrap();
                list.Reset(&allocator, None).unwrap();
                super::record_dispatches(&list, &pipes[eb.trailing_zeros() as usize], &layout, &subs, &set, (gpu(&src), first as u32, gpu(&page)), gpu(&dst));
                list.ResourceBarrier(&[crate::host::transition(&dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                list.CopyBufferRegion(&back, 0, &dst, 0, offset + 256);
                list.Close().unwrap();
                queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                queue.Signal(&fence, done).unwrap();
                fence.SetEventOnCompletion(done, windows::Win32::Foundation::HANDLE::default()).unwrap();
            }
            let mut data = std::ptr::null_mut();
            // SAFETY: the readback buffer's bytes, the list has run.
            let got = unsafe {
                back.Map(0, None, Some(&mut data)).unwrap();
                let v = std::slice::from_raw_parts(data.cast::<u8>(), (offset + 256) as usize).to_vec();
                back.Unmap(0, None);
                v
            };
            for sub in &subs {
                let m = &layout.mips[sub.mip as usize];
                let pitch = sub.row_pitch as usize;
                let depth_pitch = pitch * sub.rows as usize;
                let mut want = vec![0u8; depth_pitch * m.depth as usize];
                layout.detile(&tiled, sub.mip, sub.slice, &mut want, pitch, depth_pitch).unwrap();
                for z in 0..m.depth as usize {
                    for y in 0..m.height as usize {
                        let at = z * depth_pitch + y * pitch;
                        let row = at..at + m.width as usize * eb;
                        let from = sub.offset as usize + at;
                        assert_eq!(&got[from..from + row.len()], &want[row], "{desc:?}: mip {} slice {} z {z} row {y}", sub.mip, sub.slice);
                    }
                }
            }
        }
    }
}
