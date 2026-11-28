//! Stage 4 of `docs/in-place-plan.md`, the synchronization diet: the parts
//! that can be built before stages 1-3 cover everything. Each is behind a
//! switch of its own, off by default.
//!
//! - **`VICTORY_GPU_EOP_WRITES=1`**: the bottom-of-pipe writes of a
//!   submission sent ahead ([`late`]) are written by the card at the end of
//!   the submission, into title memory in place, instead of by the thread
//!   that lands it. `WriteBufferImmediate` (marker-out) for 4-byte values
//!   where vkd3d-proton has it (`WriteBufferImmediateSupportFlags`), a copy
//!   out of a small upload buffer of ours otherwise and for 8-byte values
//!   (one 8-byte copy is not torn the way two 4-byte markers may be). Only
//!   when every write of the submission can go that way and nothing else
//!   of it, and of the flights ahead of it, is left for a landing: the
//!   value tells the title that the work before it is done and in title
//!   memory. The write stays in the line as [`Written::Carded`]: waits for
//!   memory values are met by it as before (`late_met`), and the landing
//!   wakes whoever waits on the address, storing nothing.
//! - **`VICTORY_SIGNAL_EARLY_INPLACE=1`**: a fence signal behind flights is
//!   set as soon as the host fence passes them (the thread of
//!   [`signals::watcher`]) when none of the flights ahead of it left work
//!   for a landing ([`sent`], [`landed`]): what their shaders wrote is in
//!   title memory already. Unlike `VICTORY_FENCE_EARLY` it is no probe: a
//!   flight that needs landing keeps its signals behind the landing.
//! - **`VICTORY_GPU_READBACK=1`**: a texture-to-buffer copy whose buffer is
//!   title memory in place goes there on the card at its place in the list
//!   (`CopyTextureRegion` where the 512-byte offset and 256-byte pitch rules
//!   allow, else through a buffer of ours and a copy per row). Nothing is
//!   left for the landing.
//! - **`VICTORY_GPU_TEXBACK=1`**: a texture of a kind `crate::texback` copies
//!   back is tiled into its title memory in place by a compute pass at the
//!   list's end, with offset tables made from `Layout::offset` (the
//!   reverse of the Stage 0 untile), instead of read back and tiled on the
//!   CPU after the landing.
//! - **`VICTORY_INPLACE_ALL=1`**: counts only. Every submission counts the
//!   CPU steps it still makes and what it still leaves for a landing, by
//!   reason; one line beside the frame rate. The gauge of how far the
//!   other stages have come.
//!
//! What is in place for all of them ([`in_place_at`]): a title buffer whose
//! copy is title memory itself (`Shadow::in_place`: the page pool with
//! `VICTORY_UMA`, renderer port 1, the arena's), one run of a section
//! in a unified-memory window, or a range of the arena in a window it imported. Everything else goes the old way.

use std::sync::atomic::AtomicU64;

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_SHADER_MACRO, ID3DBlob};
use windows::core::{PCSTR, s};

use super::*;
use crate::queue::Written;

fn switch(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

/// `VICTORY_GPU_EOP_WRITES=1` (or `copy`: copies only, no
/// `WriteBufferImmediate`).
pub(super) fn gpu_eop() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_GPU_EOP_WRITES").is_some_and(|v| v == "1" || v == "copy");
        if on {
            tracing::info!(
                "bottom-of-pipe writes of submissions that leave nothing to land are written by the card into title memory in \
                 place (VICTORY_GPU_EOP_WRITES)"
            );
        }
        on
    })
}

/// `VICTORY_SIGNAL_EARLY_INPLACE=1`.
pub(crate) fn early_in_place() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = switch("VICTORY_SIGNAL_EARLY_INPLACE") && late();
        if on {
            tracing::info!(
                "fence signals behind flights that leave nothing to land are set when the card has run them \
                 (VICTORY_SIGNAL_EARLY_INPLACE=1)"
            );
        } else if switch("VICTORY_SIGNAL_EARLY_INPLACE") {
            tracing::warn!("VICTORY_SIGNAL_EARLY_INPLACE=1 does nothing without submissions sent ahead (VICTORY_LATE_WAIT)");
        }
        on
    })
}

/// `VICTORY_GPU_READBACK=1`.
pub(crate) fn gpu_read_back() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("VICTORY_GPU_READBACK"))
}

/// `VICTORY_GPU_TEXBACK=1`.
pub(super) fn gpu_texback() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("VICTORY_GPU_TEXBACK"))
}

/// `VICTORY_INPLACE_ALL=1`: the gauge (counts only).
pub(super) fn gauge() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = switch("VICTORY_INPLACE_ALL");
        if on {
            tracing::info!(
                "VICTORY_INPLACE_ALL=1: every submission counts the CPU steps and the landing work it still has (a gauge only; \
                 nothing changes)"
            );
        }
        on
    })
}

// ---------------------------------------------------------------- counters

/// Since the last frame-rate line.
static STATS: [AtomicU64; S_COUNT] = [const { AtomicU64::new(0) }; S_COUNT];
// Steps (gauge).
const S_COPY: usize = 0;
const S_COPY_BYTES: usize = 1;
const S_FILL_PLAIN: usize = 2;
const S_FILL_CONSTANTS: usize = 3;
const S_FILL_BUFFER: usize = 4;
const S_FILL_BYTES: usize = 5;
const S_REFRESH: usize = 6;
const S_REFRESH_IN_PLACE: usize = 7;
const S_GPU_WRITE: usize = 8;
const S_GPU_WRITE_IN_PLACE: usize = 9;
const S_TEXTURE: usize = 10;
const S_OTHER: usize = 11;
// Submissions.
const S_WAITED: usize = 12;
const S_CLEAN: usize = 13;
const S_HEAVY: usize = 14;
// Landing work by reason, in submissions sent ahead.
const L_COPIES_PC: usize = 15;
const L_COPIES_CARD: usize = 16;
const L_TEXBACK: usize = 17;
const L_READBACK: usize = 18;
const L_WRITES: usize = 19;
const L_IN_PLACE: usize = 20;
// End-of-pipe writes.
const W_CARDED: usize = 21;
const W_MARKERS: usize = 22;
const W_TIMESTAMP: usize = 23;
const W_NOT_IN_PLACE: usize = 24;
const W_HELD: usize = 25;
const W_OVERLAP: usize = 26;
const W_BUSY: usize = 27;
// Signals set early with nothing to land.
const E_EARLY: usize = 28;
// Read-backs.
const R_DIRECT: usize = 29;
const R_REPITCH: usize = 30;
const R_NOT_IN_PLACE: usize = 31;
const R_OTHER: usize = 32;
// Texbacks.
const T_CARD: usize = 33;
const T_NOT_IN_PLACE: usize = 34;
const T_OTHER: usize = 35;
const S_COUNT: usize = 36;

fn add(stat: usize, n: u64) {
    STATS[stat].fetch_add(n, Ordering::Relaxed);
}

// ---------------------------------------------------------------- in place

/// Title memory reached by the card where the title has it.
pub(crate) struct InPlace {
    /// A buffer over it.
    pub(crate) buffer: ID3D12Resource,
    /// The offset of the title byte in `buffer`.
    pub(crate) offset: u64,
    /// Its host GPU address.
    pub(crate) gpu: u64,
}

/// `[at, at + len)` in place, if it is now, without making anything new
/// but a unified-memory window over a section run: a title buffer whose
/// copy is title memory itself (`Shadow::in_place`: the page pool with
/// `VICTORY_UMA`, renderer port 1's buffers), or one run of a section in a
/// window of `crate::inplace::uma`, or a range of the GPU arena in what a
/// window imported already (`crate::inplace::arena::lookup`: a clean
/// dma-buf; nothing is imported here).
pub(crate) fn in_place_at(at: usize, len: usize) -> Option<InPlace> {
    if at == 0 || len == 0 {
        return None;
    }
    if let Some(shadow) = crate::shadow::peek(at as u64, len as u64).filter(|s| s.in_place()) {
        return Some(InPlace {
            buffer: shadow.buffer.clone(),
            offset: shadow.offset(at as u64),
            gpu: shadow.gpu(at as u64),
        });
    }
    if crate::inplace::arena::holds(at as u64, len as u64) {
        let placed = crate::inplace::arena::lookup(at as u64, len as u64)?;
        return Some(InPlace { buffer: placed.buffer, offset: placed.bias, gpu: placed.gpu });
    }
    if crate::inplace::uma::level() >= 1
        && let crate::inplace::Cover::Run(section, offset) = crate::inplace::cover(at, len)
    {
        if let Some(placed) = crate::inplace::uma::window_for(section, offset, len as u64) {
            return Some(InPlace { buffer: placed.buffer, offset: placed.bias, gpu: placed.gpu });
        }
    }
    // The page list (`VICTORY_PAGE_LIST`): pages mapped out of order whose
    // entries still make one run of one import (a value in one page always).
    if crate::inplace::pages::on()
        && let Some((buffer, offset, gpu)) = crate::inplace::pages::contiguous(at, len)
    {
        return Some(InPlace { buffer, offset, gpu });
    }
    None
}

// ---------------------------------------------------------------- landing

/// The host fence value of the newest flight sent that left work for a
/// landing, and of the newest flight whose landing is done (everything of
/// it and of those before it, the writes behind it too).
static HEAVY: AtomicU64 = AtomicU64::new(0);
static LANDED: AtomicU64 = AtomicU64::new(0);

/// A flight with host fence value `fence` goes into the line; `heavy`: it
/// leaves work for its landing.
fn sent(fence: u64, heavy: bool) {
    if heavy {
        HEAVY.fetch_max(fence, Ordering::AcqRel);
        add(S_HEAVY, 1);
    } else {
        add(S_CLEAN, 1);
    }
}

/// A landing is done with every flight up to host fence value `fence`
/// and with what followed them in the line.
pub(super) fn landed(fence: u64) {
    LANDED.fetch_max(fence, Ordering::AcqRel);
}

/// For a signal going behind the flights in the air: the newest flight
/// that will need landing, which it must wait for ([`may_tell`]).
pub(super) fn heavy_mark() -> u64 {
    HEAVY.load(Ordering::Acquire)
}

/// Whether a signal whose [`heavy_mark`] was `heavy` may be set as soon as
/// the card has run the flights ahead of it.
pub(super) fn may_tell(heavy: u64) -> bool {
    early_in_place() && heavy <= LANDED.load(Ordering::Acquire)
}

/// A signal was set early by [`may_tell`].
pub(super) fn told_early() {
    add(E_EARLY, 1);
}

/// Whether a flight in the line still needs landing.
fn heavy_pending() -> bool {
    HEAVY.load(Ordering::Acquire) > LANDED.load(Ordering::Acquire)
}

/// What a submission sent ahead leaves for its landing besides its
/// bottom-of-pipe writes.
pub(super) struct Load {
    /// Declared shader writes into copies in the PC's memory, and into
    /// copies in the card's memory (a card plan).
    pub(super) copies_pc: usize,
    pub(super) card: bool,
    /// Texture read-backs tiled on the CPU, buffer read-backs copied on it.
    pub(super) texture_backs: usize,
    pub(super) read_backs: usize,
    /// Declared shader writes in place (no landing work; counted).
    pub(super) in_place: usize,
}

impl Load {
    pub(super) fn of(runs: &[&HostList], back: &[Declared], placed: &[Declared], card: bool) -> Load {
        let (mut texture_backs, mut read_backs) = (0, 0);
        for list in runs {
            let deferred = list.deferred();
            texture_backs += deferred.texture_backs.len();
            read_backs += deferred.backs.len();
        }
        Load { copies_pc: back.iter().filter(|(s, _)| !s.carded()).count(), card, texture_backs, read_backs, in_place: placed.len() }
    }

    fn any(&self) -> bool {
        self.copies_pc > 0 || self.card || self.texture_backs > 0 || self.read_backs > 0
    }
}

/// A submission sent ahead, after its lists are prepared and before they
/// go to the queue: with [`gpu_eop`] its bottom-of-pipe writes `writes`
/// become the card's where they all can (turned into [`Written::Carded`]),
/// and the list that writes them comes back, to go behind the
/// submission's. The submission counts as needing a landing, or not
/// ([`sent`]). `fence`: the host fence value signalled behind it.
pub(super) fn sending(host: &Host, writes: &mut [(usize, Written, usize)], fence: u64, load: &Load) -> Option<ID3D12CommandList> {
    if gauge() {
        add(L_COPIES_PC, load.copies_pc as u64);
        add(L_COPIES_CARD, u64::from(load.card));
        add(L_TEXBACK, load.texture_backs as u64);
        add(L_READBACK, load.read_backs as u64);
        add(L_IN_PLACE, load.in_place as u64);
        add(L_WRITES, writes.len() as u64);
    }
    let other = load.any();
    if writes.is_empty() {
        sent(fence, other);
        return None;
    }
    if !gpu_eop() || other || heavy_pending() {
        if gpu_eop() || gauge() {
            add(W_HELD, writes.len() as u64);
        }
        sent(fence, true);
        return None;
    }
    let tail = carded(host, writes, fence);
    sent(fence, tail.is_none());
    tail
}

/// The writes of [`sending`] on the card, if every one can be: a list of
/// ours recorded with them, and the writes turned into
/// [`Written::Carded`].
fn carded(host: &Host, writes: &mut [(usize, Written, usize)], fence: u64) -> Option<ID3D12CommandList> {
    // (value, bytes, where in place), the last write to each address.
    let mut plan: Vec<(usize, u64, usize, InPlace)> = Vec::with_capacity(writes.len());
    for &(at, what, bytes) in writes.iter() {
        let Written::Value(value) = what else {
            add(W_TIMESTAMP, 1);
            return None;
        };
        if !(bytes == 4 || bytes == 8) || at % bytes != 0 {
            add(W_OVERLAP, 1);
            return None;
        }
        if let Some(i) = plan.iter().position(|p| p.0 < at + bytes && at < p.0 + p.2) {
            // The same place again: the later value counts. Another width
            // or a place that only overlaps: left to the landing.
            if plan[i].0 != at || plan[i].2 != bytes {
                add(W_OVERLAP, 1);
                return None;
            }
            plan[i].1 = value;
            continue;
        }
        let Some(place) = crate::title_memory::backend().in_place_at(at, bytes) else {
            add(W_NOT_IN_PLACE, 1);
            return None;
        };
        plan.push((at, value, bytes, place));
    }
    let list = TAILS.lock().unwrap_or_else(|e| e.into_inner()).record(host, &plan, fence)?;
    for w in writes.iter_mut() {
        if let Written::Value(v) = w.1 {
            w.1 = Written::Carded(v);
        }
    }
    add(W_CARDED, writes.len() as u64);
    Some(list)
}

/// Lists of ours that write bottom-of-pipe values, reused once the host
/// fence has passed the submission they went behind.
struct Tail {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    /// An upload buffer the values are copied out of, and its mapping.
    values: ID3D12Resource,
    cpu: *mut u8,
    /// The host fence value behind its last use.
    fence: u64,
    /// The buffers its last use wrote into.
    kept: Vec<ID3D12Resource>,
}

struct Tails(Vec<Tail>);

// SAFETY: D3D12 objects (free-threaded) and a mapping of ours, touched
// under the lock.
unsafe impl Send for Tails {}

static TAILS: Mutex<Tails> = Mutex::new(Tails(Vec::new()));
const TAILS_MOST: usize = 64;
/// Values a tail can hold (8 bytes each in `values`).
const TAIL_VALUES: usize = 512;

/// Whether vkd3d-proton writes immediates on the direct queue
/// (`VK_AMD_buffer_marker` behind it), and `VICTORY_GPU_EOP_WRITES` is not
/// `copy`.
fn markers(host: &Host) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if std::env::var_os("VICTORY_GPU_EOP_WRITES").is_some_and(|v| v == "copy") {
            return false;
        }
        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
        // SAFETY: a feature structure of its size.
        let known = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS3,
                (&raw mut o).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS3>() as u32,
            )
        };
        let on = known.is_ok() && (o.WriteBufferImmediateSupportFlags.0 & D3D12_COMMAND_LIST_SUPPORT_FLAG_DIRECT.0) != 0;
        tracing::info!(
            write_buffer_immediate = on,
            "card-written bottom-of-pipe values: 4-byte ones {} (8-byte ones are copies)",
            if on { "with WriteBufferImmediate, marker-out" } else { "copied out of an upload buffer of ours (no WriteBufferImmediate)" }
        );
        on
    })
}

impl Tails {
    fn make(host: &Host) -> windows::core::Result<Tail> {
        let (values, cpu) = host.upload_buffer((TAIL_VALUES * 8) as u64).ok_or_else(windows::core::Error::empty)?;
        name(&values, || "bottom-of-pipe values written by the card".into());
        // SAFETY: plain object creation; the list is closed at once.
        unsafe {
            let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            Ok(Tail { allocator, list, values, cpu, fence: 0, kept: Vec::new() })
        }
    }

    /// A tail recorded with `plan` (address, value, bytes, place), to go
    /// behind host fence value `fence`; `None` (counted) if none is free or
    /// it cannot be recorded.
    fn record(&mut self, host: &Host, plan: &[(usize, u64, usize, InPlace)], fence: u64) -> Option<ID3D12CommandList> {
        if plan.len() > TAIL_VALUES {
            add(W_BUSY, 1);
            return None;
        }
        // SAFETY: a plain query.
        let completed = unsafe { host.fence.GetCompletedValue() };
        let i = match self.0.iter().position(|t| t.fence <= completed) {
            Some(i) => i,
            None if self.0.len() < TAILS_MOST => match Self::make(host) {
                Ok(t) => {
                    self.0.push(t);
                    self.0.len() - 1
                }
                Err(e) => {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| tracing::warn!(error = %e, "no list for card-written bottom-of-pipe values: they stay the landing's"));
                    add(W_BUSY, 1);
                    return None;
                }
            },
            None => {
                add(W_BUSY, 1);
                return None;
            }
        };
        let markers = markers(host);
        let tail = &mut self.0[i];
        // SAFETY: the host fence has passed the tail's last use: its
        // allocator, list and values are ours again. The places are live
        // buffers, kept until the next use.
        let recorded = unsafe {
            (|| -> windows::core::Result<()> {
                tail.allocator.Reset()?;
                tail.list.Reset(&tail.allocator, None)?;
                // Everything before is done and seen first: the value says so.
                place::wait_for_all(host, &tail.list);
                let mut params = Vec::new();
                for (n, (_, value, bytes, place)) in plan.iter().enumerate() {
                    if *bytes == 4 && markers {
                        params.push(D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: place.gpu, Value: *value as u32 });
                        continue;
                    }
                    tail.cpu.add(n * 8).cast::<u64>().write_unaligned(*value);
                    tail.list.CopyBufferRegion(&place.buffer, place.offset, &tail.values, (n * 8) as u64, *bytes as u64);
                }
                if !params.is_empty() {
                    let modes = vec![D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT; params.len()];
                    let list2: ID3D12GraphicsCommandList2 = tail.list.cast()?;
                    list2.WriteBufferImmediate(params.len() as u32, params.as_ptr(), Some(modes.as_ptr()));
                    add(W_MARKERS, params.len() as u64);
                }
                tail.list.Close()
            })()
        };
        if let Err(e) = recorded {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(error = %e, "a list of card-written bottom-of-pipe values was not recorded: they stay the landing's"));
            // (Its fence stays: free.)
            add(W_BUSY, 1);
            return None;
        }
        tail.fence = fence;
        tail.kept = plan.iter().map(|p| p.3.buffer.clone()).collect();
        tail.list.cast().ok()
    }
}

// ---------------------------------------------------------------- gauge

/// [`gauge`]: the CPU steps `runs` still make at submission.
pub(super) fn count_steps(runs: &[&HostList], waited: bool) {
    if !gauge() {
        return;
    }
    if waited {
        add(S_WAITED, 1);
    }
    for list in runs {
        for step in &list.deferred().copies {
            match step {
                Step::Copy(_, _, n) => {
                    add(S_COPY, 1);
                    add(S_COPY_BYTES, *n as u64);
                }
                Step::Fill(_, _, n, to) => {
                    add(
                        match to {
                            None => S_FILL_PLAIN,
                            Some(card_steps::FillTo::Slot(..)) => S_FILL_CONSTANTS,
                            Some(card_steps::FillTo::Buffer(_)) => S_FILL_BUFFER,
                        },
                        1,
                    );
                    add(S_FILL_BYTES, *n as u64);
                }
                Step::Refresh(shadow, ..) => add(if crate::title_memory::backend().is_in_place(shadow) { S_REFRESH_IN_PLACE } else { S_REFRESH }, 1),
                Step::GpuWrite(shadow, ..) => add(if crate::title_memory::backend().is_in_place(shadow) { S_GPU_WRITE_IN_PLACE } else { S_GPU_WRITE }, 1),
                Step::Texture(_) => add(S_TEXTURE, 1),
                _ => add(S_OTHER, 1),
            }
        }
    }
}

/// For the frame-rate line.
pub(super) fn log(frames: f64) {
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0)).collect();
    if s.iter().all(|&n| n == 0.0) {
        return;
    }
    if gauge() {
        tracing::info!(
            "in-place gauge per frame (VICTORY_INPLACE_ALL=1, counts only): CPU steps still made: {:.0} title buffer copies \
             ({:.2} MB), {:.0} fills ({:.0} constants, {:.0} into buffers, {:.0} plain; {:.2} MB), {:.0} refreshes of copies \
             ({:.0} more of memory in place), {:.0} shader writes declared to copies ({:.0} more in place), {:.0} texture \
             uploads (textures stay copies: stage 3), {:.0} other steps; submissions: {:.1} waited for, {:.1} sent ahead \
             leaving nothing to land, {:.1} leaving work to land; that work: {:.1} declared writes to copies in the PC's \
             memory (memory not in place), {:.1} card copy plans, {:.1} textures tiled on the CPU (texback), {:.1} \
             read-backs copied on the CPU, {:.1} bottom-of-pipe writes ({:.1} declared writes in place, no landing work)",
            s[S_COPY],
            s[S_COPY_BYTES] / 1e6,
            s[S_FILL_PLAIN] + s[S_FILL_CONSTANTS] + s[S_FILL_BUFFER],
            s[S_FILL_CONSTANTS],
            s[S_FILL_BUFFER],
            s[S_FILL_PLAIN],
            s[S_FILL_BYTES] / 1e6,
            s[S_REFRESH],
            s[S_REFRESH_IN_PLACE],
            s[S_GPU_WRITE],
            s[S_GPU_WRITE_IN_PLACE],
            s[S_TEXTURE],
            s[S_OTHER],
            s[S_WAITED],
            s[S_CLEAN],
            s[S_HEAVY],
            s[L_COPIES_PC],
            s[L_COPIES_CARD],
            s[L_TEXBACK],
            s[L_READBACK],
            s[L_WRITES],
            s[L_IN_PLACE],
        );
    } else if s[S_CLEAN] + s[S_HEAVY] > 0.0 && (early_in_place() || gpu_eop()) {
        tracing::info!(
            "flights per frame: {:.1} leaving nothing to land, {:.1} leaving work to land (VICTORY_INPLACE_ALL=1 says what)",
            s[S_CLEAN],
            s[S_HEAVY]
        );
    }
    if gpu_eop() {
        tracing::info!(
            "card-written bottom-of-pipe values per frame (VICTORY_GPU_EOP_WRITES): {:.1} written by the card ({:.1} of them \
             WriteBufferImmediate markers, the rest copies); left to the landing: {:.1} because their submission or a flight \
             ahead lands anyway, {:.1} timestamps, {:.1} not in place, {:.1} overlapping or unaligned, {:.1} no list free",
            s[W_CARDED],
            s[W_MARKERS],
            s[W_HELD],
            s[W_TIMESTAMP],
            s[W_NOT_IN_PLACE],
            s[W_OVERLAP],
            s[W_BUSY],
        );
    }
    if early_in_place() {
        tracing::info!(
            "fence signals per frame set when the card had run their flights, nothing to land (VICTORY_SIGNAL_EARLY_INPLACE): {:.1}",
            s[E_EARLY]
        );
    }
    if gpu_read_back() {
        tracing::info!(
            "read-backs per frame (VICTORY_GPU_READBACK): {:.1} straight into title memory in place, {:.1} through a buffer and \
             a copy per row; on the CPU after the landing: {:.1} not in place, {:.1} other reasons",
            s[R_DIRECT],
            s[R_REPITCH],
            s[R_NOT_IN_PLACE],
            s[R_OTHER],
        );
    }
    if gpu_texback() {
        tracing::info!(
            "textures copied back per frame (VICTORY_GPU_TEXBACK): {:.1} tiled by the card into title memory in place; on the \
             CPU after the landing: {:.1} not in place, {:.1} other reasons (format, layout, no pipeline)",
            s[T_CARD],
            s[T_NOT_IN_PLACE],
            s[T_OTHER],
        );
    }
}

// ---------------------------------------------------------------- read-backs

/// Why a read-back was not done on the card ([`gpu_read_back`]).
pub(crate) fn read_back_refused(not_in_place: bool) {
    add(if not_in_place { R_NOT_IN_PLACE } else { R_OTHER }, 1);
}

impl HostList {
    /// Our GPU work in this list writes title memory `[at, at + len)` in
    /// place: flights in the air count it as written (`Line::written`), so
    /// a later step that reads it on the CPU waits for them.
    pub(crate) fn card_wrote(&self, at: usize, len: usize) {
        self.deferred().card_written.push((at, at + len));
    }

    /// Everything recorded so far is done and seen before what follows.
    pub(crate) fn wait_for_all(&self) {
        if let Some(host) = host() {
            // SAFETY: an open list (the caller records into it).
            unsafe { place::wait_for_all(host, &self.list) };
        }
    }

    /// [`gpu_read_back`]: copies `rows` rows of `row` bytes, 256-byte pitched
    /// from the start of `between` (where the texture's copy put them), into
    /// title memory in place at `to`, pitched `pitch`. The caller recorded
    /// the copy into `between`.
    pub(crate) fn read_back_rows(&self, between: &ID3D12Resource, to: &InPlace, [row, rows, pitch]: [usize; 3]) {
        let from_pitch = row.next_multiple_of(256);
        // SAFETY: an open list; both buffers live (kept by the list), the
        // ranges inside them (checked when the read-back was recorded).
        unsafe {
            self.list.ResourceBarrier(&[transition(between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            self.wait_for_all();
            for line in 0..rows {
                self.list.CopyBufferRegion(&to.buffer, to.offset + (line * pitch) as u64, between, (line * from_pitch) as u64, row as u64);
            }
            self.wait_for_all();
        }
        add(R_REPITCH, 1);
    }

    /// [`gpu_read_back`]: the copy went straight into title memory.
    pub(crate) fn read_back_direct(&self) {
        add(R_DIRECT, 1);
    }
}

/// The most rows a read-back is copied row by row on the card.
pub(crate) const READ_BACK_ROWS: usize = 1024;

// ---------------------------------------------------------------- texback

/// The tile pass: one thread per element of a subresource; the element's
/// byte in title memory is a column part plus a row part (slice base and
/// mip offset in the row part), from the tables `Layout::offset` makes.
/// `EB`: the element's bytes.
const TILE: &str = "#define RS \"RootConstants(num32BitConstants=5, b0), SRV(t0), SRV(t1), UAV(u0)\"\n\
    cbuffer C : register(b0) { uint width; uint height; uint rowPitch; uint colTable; uint rowTable; };\n\
    ByteAddressBuffer src : register(t0);\n\
    ByteAddressBuffer table : register(t1);\n\
    RWByteAddressBuffer dst : register(u0);\n\
    [RootSignature(RS)]\n[numthreads(8, 8, 1)]\n\
    void main(uint3 id : SV_DispatchThreadID) {\n\
      if (id.x >= width || id.y >= height) return;\n\
      uint from = id.y * rowPitch + id.x * EB;\n\
      uint to = table.Load(colTable + id.x * 4u) + table.Load(rowTable + id.y * 4u);\n\
    #if EB == 4\n  dst.Store(to, src.Load(from));\n\
    #elif EB == 8\n  dst.Store2(to, src.Load2(from));\n\
    #else\n  dst.Store4(to, src.Load4(from));\n#endif\n\
    }\n";

/// The tile pipelines by element bytes (4, 8, 16); empty if none compiled.
struct Pipelines(Vec<(u32, ID3D12RootSignature, ID3D12PipelineState)>);
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pipelines {}
unsafe impl Sync for Pipelines {}

fn pipelines(device: &ID3D12Device) -> &'static Pipelines {
    static MADE: OnceLock<Pipelines> = OnceLock::new();
    MADE.get_or_init(|| {
        let mut made = Vec::new();
        for (eb, text) in [(4u32, s!("4")), (8, s!("8")), (16, s!("16"))] {
            match compute(device, TILE, &[(s!("EB"), text)]) {
                Ok((root, pso)) => made.push((eb, root, pso)),
                Err(e) => tracing::warn!(eb, error = e, "the texback tile pass was not made: such textures are tiled on the CPU"),
            }
        }
        Pipelines(made)
    })
}

/// A compute shader as the Stage 0 probe makes them (`D3DCompile`,
/// `cs_5_1`, the root signature in the source).
fn compute(device: &ID3D12Device, source: &str, defines: &[(PCSTR, PCSTR)]) -> Result<(ID3D12RootSignature, ID3D12PipelineState), String> {
    let mut macros: Vec<D3D_SHADER_MACRO> = defines.iter().map(|&(n, d)| D3D_SHADER_MACRO { Name: n, Definition: d }).collect();
    macros.push(D3D_SHADER_MACRO { Name: PCSTR::null(), Definition: PCSTR::null() });
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; then the blob's
    // own bytes, which hold the root signature too.
    unsafe {
        let compiled =
            D3DCompile(source.as_ptr().cast(), source.len(), s!("texback tile"), Some(macros.as_ptr()), None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = compiled {
            let text = errors
                .map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).into_owned())
                .unwrap_or_default();
            return Err(format!("not compiled: {e} {text}"));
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

/// The offset tables of every subresource (mip-major within a slice, as
/// D3D12 numbers them) of a layout: for each, the column part of every
/// element of a row, then the row part (slice base, mip offset and row) of
/// every row, as 32-bit words.
fn tables(layout: &victory_formats::texture::Layout, mips: u32, slices: u32) -> Option<(Vec<u32>, Vec<(u32, u32, u32, u32)>)> {
    let mut words = Vec::new();
    let mut at = Vec::new();
    for slice in 0..slices {
        for mip in 0..mips {
            let m = layout.mips.get(mip as usize)?;
            let origin = layout.offset(mip, 0, 0, slice).ok()?;
            let column = words.len() as u32;
            for x in 0..m.width {
                words.push(u32::try_from(layout.offset(mip, x, 0, slice).ok()? - origin).ok()?);
            }
            let row = words.len() as u32;
            for y in 0..m.height {
                words.push(u32::try_from(layout.offset(mip, 0, y, slice).ok()?).ok()?);
            }
            at.push((column, row, m.width, m.height));
        }
    }
    Some((words, at))
}

/// The tables of [`tables`] in an upload buffer, by the layout's
/// description; made once each.
struct Tables {
    buffer: ID3D12Resource,
    at: Vec<(u32, u32, u32, u32)>,
}
// SAFETY: D3D12 objects are free-threaded; the buffer is never written
// after it is made.
unsafe impl Send for Tables {}
unsafe impl Sync for Tables {}

fn tables_for(host: &Host, layout: &victory_formats::texture::Layout, mips: u32, slices: u32) -> Option<std::sync::Arc<Tables>> {
    static MADE: Mutex<Option<std::collections::HashMap<String, Option<std::sync::Arc<Tables>>>>> = Mutex::new(None);
    let key = format!("{:?}/{mips}/{slices}", layout.desc);
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    made.get_or_insert_with(Default::default)
        .entry(key)
        .or_insert_with(|| {
            let (words, at) = tables(layout, mips, slices)?;
            let (buffer, cpu) = host.upload_buffer((words.len() * 4).max(4) as u64)?;
            name(&buffer, || "texback tile tables".into());
            // SAFETY: the mapping holds the words.
            unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), cpu.cast::<u32>(), words.len()) };
            Some(std::sync::Arc::new(Tables { buffer, at }))
        })
        .clone()
}

impl HostList {
    /// [`gpu_texback`]: the texture of `target` (in the copy-source state)
    /// is tiled by the card into its title memory in place, at this place of
    /// the list. Whether it was; if not the caller reads it back as before.
    pub(super) fn texback_on_card(&self, target: &crate::texback::Target) -> bool {
        let done = self.texback_tile(target);
        match done {
            Ok(()) => add(T_CARD, 1),
            Err(not_in_place) => add(if not_in_place { T_NOT_IN_PLACE } else { T_OTHER }, 1),
        }
        done.is_ok()
    }

    /// [`HostList::texback_on_card`]; `Err(true)` if the memory is not in
    /// place, `Err(false)` for other reasons.
    fn texback_tile(&self, target: &crate::texback::Target) -> Result<(), bool> {
        use victory_formats::texture::Dimension;
        let host = host().ok_or(false)?;
        let (layout, at, end) = target.title().ok_or(false)?;
        let texture = &target.copy.texture;
        // SAFETY: a live texture.
        let desc = unsafe { texture.GetDesc() };
        let eb = layout.desc.element_bytes;
        let plain = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
            && layout.desc.dimension == Dimension::Tex2d
            && !layout.thick
            && layout.desc.block == 1
            && layout.desc.samples == 1
            && layout.addressable()
            && matches!(eb, 4 | 8 | 16);
        if !plain {
            return Err(false);
        }
        let place = crate::title_memory::backend().in_place_at(at, end - at).ok_or(true)?;
        let pipeline = pipelines(&host.device).0.iter().find(|p| p.0 == eb).ok_or(false)?;
        let mips = u32::from(desc.MipLevels.max(1));
        let slices = u32::from(desc.DepthOrArraySize.max(1));
        if mips > layout.desc.mips || slices > layout.slices {
            return Err(false);
        }
        let tables = tables_for(host, layout, mips, slices).ok_or(false)?;
        let n = (mips * slices) as usize;
        let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); n];
        let mut rows = vec![0u32; n];
        let mut total = 0u64;
        // SAFETY: out arrays of `n` entries.
        unsafe {
            host.device.GetCopyableFootprints(&desc, 0, n as u32, 0, Some(footprints.as_mut_ptr()), Some(rows.as_mut_ptr()), None, Some(&mut total))
        };
        // The texture's elements are the layout's (the host made it from
        // the title's description).
        if footprints.iter().zip(&tables.at).any(|(f, t)| f.Footprint.Width != t.2 || f.Footprint.Height != t.3 || f.Footprint.Depth != 1) {
            return Err(false);
        }
        for (f, &r) in footprints.iter().zip(&rows) {
            total = total.max(f.Offset + u64::from(f.Footprint.RowPitch) * u64::from(r));
        }
        let between = host.uav_buffer(total.next_multiple_of(1 << 16)).ok_or(false)?;
        name(&between, || "texback texels for the tile pass".into());
        self.keep(&between);
        self.keep(&place.buffer);
        self.keep(&tables.buffer);
        // SAFETY: an open list; the texture is in the copy-source state
        // (the caller's), the buffers live (kept by the list); every store
        // of the pass lies inside the texture's title memory (the tables
        // are the layout's offsets, under its size).
        unsafe {
            for (i, footprint) in footprints.iter().enumerate() {
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&between),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(texture),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
                };
                self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
            self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);
            // What the list did with the title memory before goes first.
            place::wait_for_all(host, &self.list);
            let (_, root, pso) = pipeline;
            self.list.SetComputeRootSignature(root);
            self.list.SetPipelineState(pso);
            let source = between.GetGPUVirtualAddress();
            self.list.SetComputeRootShaderResourceView(2, tables.buffer.GetGPUVirtualAddress());
            self.list.SetComputeRootUnorderedAccessView(3, place.gpu);
            for (footprint, &(column, row, width, height)) in footprints.iter().zip(&tables.at) {
                let constants = [width, height, footprint.Footprint.RowPitch, column * 4, row * 4];
                self.list.SetComputeRoot32BitConstants(0, 5, constants.as_ptr().cast(), 0);
                self.list.SetComputeRootShaderResourceView(1, source + footprint.Offset);
                self.list.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            }
            place::wait_for_all(host, &self.list);
        }
        self.card_wrote(at, end - at);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};

    /// The tile pass's tables put every element where `Layout::tile` puts
    /// it: every mip and array slice, tail included, for the modes the
    /// title's copied-back kinds use and a mipped array.
    #[test]
    fn the_tables_tile_as_the_layout_does() {
        for (swizzle, width, height, depth, mips, eb) in [
            (Swizzle::SW_64KB_D, 256, 256, 1, 1, 4),
            (Swizzle::SW_64KB_S, 128, 128, 1, 8, 8),
            (Swizzle::SW_4KB_D, 64, 64, 3, 7, 16),
            (Swizzle::SW_64KB_D, 100, 60, 2, 4, 4),
        ] {
            let desc = Desc { dimension: Dimension::Tex2d, width, height, depth, mips, element_bytes: eb, block: 1, samples: 1, swizzle };
            let layout = Layout::new(&desc).expect("a layout");
            let (words, at) = super::tables(&layout, mips, depth).expect("tables");
            let mut by_layout = vec![0u8; layout.size as usize];
            let mut by_tables = vec![0u8; layout.size as usize];
            let mut n = 0u8;
            for slice in 0..depth {
                for mip in 0..mips {
                    let (column, row, w, h) = at[(slice * mips + mip) as usize];
                    let pitch = (w * eb) as usize;
                    let linear: Vec<u8> = (0..pitch * h as usize)
                        .map(|_| {
                            n = n.wrapping_add(37);
                            n
                        })
                        .collect();
                    layout.tile(&mut by_layout, mip, slice, &linear, pitch, pitch * h as usize).expect("tiled");
                    for y in 0..h as usize {
                        for x in 0..w as usize {
                            let to = (words[column as usize + x] + words[row as usize + y]) as usize;
                            let from = y * pitch + x * eb as usize;
                            by_tables[to..to + eb as usize].copy_from_slice(&linear[from..from + eb as usize]);
                        }
                    }
                }
            }
            assert!(by_layout == by_tables, "{swizzle:?} {width}x{height}x{depth}, {mips} mips, {eb} bytes");
        }
    }
}
