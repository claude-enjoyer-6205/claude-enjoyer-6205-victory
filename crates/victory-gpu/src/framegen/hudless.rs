//! Frame generation on Series X: the frame without the interface.
//!
//! A Series S presents its interface as a plane of its own, which frame
//! generation gets apart from the picture ([`super`]). A Series X blends
//! its interface over the frame itself, in one triangle (vertex shader
//! `0602c2384acbb3b2`, pixel shader `a78d088fa55aa495`). That is the last
//! draw into the texture it presents, so interpolating the presented
//! texture would move the interface with the picture.
//!
//! With the `series_x_upscaler` setting (the title renders through its
//! FidelityFX path there, so frame generation gets depth and motion), on
//! a Series X and while frame generation is wanted, the target is copied
//! into a texture of ours in front of that draw, at its place in the
//! title's list ([`before_target_draw`]). Once that list is sent
//! ([`sent`]), the present of the same texture takes the copy
//! ([`frame`]). The copy is brought to the back buffer's size and format
//! as the frame is ([`record`]: the same scaler, or a plain copy). It is
//! then named as the frame's colour without the interface
//! (`hudlessColor`) in frame generation's configure ([`configured`]), for
//! AMD's swap chain and for frame generation dispatched by us alike. The
//! library interpolates that one and lays the difference, the interface,
//! over the made frame.
//!
//! After readmet3xt-lab/foxhound 1d0fa87 (there for DLSS Frame
//! Generation, `kBufferTypeHUDLessColor`; GPL-3.0-or-later).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::{Resource, ffx};
use crate::host::{HostList, transition};
use crate::object::This;
use crate::pipeline::host::HostPipeline;

/// The title's interface composite on Series X: its vertex and pixel
/// shaders.
pub(crate) const INTERFACE_COMPOSITE: [&str; 2] = ["0602c2384acbb3b2", "a78d088fa55aa495"];

/// Our copies of a presented texture rest as copy destinations; the
/// textures of the back buffer's size rest as shader reads, which frame
/// generation is told.
const COPY_DEST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_DEST;
const COPY_SOURCE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_SOURCE;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// Copies of presented textures, and textures of the back buffer's size,
/// used in turn (a present may still read one while the next frames are
/// recorded, or frame generation run on the compute queue).
const COPIES: usize = 3;
const BACKS: usize = 4;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether draws are looked at: frame generation is wanted, the title is
/// told it is a Series X and `series_x_upscaler` is on (without it a
/// Series X hands frame generation no depth and motion vectors).
#[inline]
pub(crate) fn wanted() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    super::WANTED.load(Relaxed)
        && crate::console::current() == crate::console::Console::SeriesX
        && *ASKED.get_or_init(|| std::env::var("VICTORY_SERIES_X_UPSCALER").is_ok_and(|v| v.trim() == "1"))
}

/// The host textures of the last presents (their addresses).
static SHOWN: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static SHOWN_NEXT: AtomicUsize = AtomicUsize::new(0);

/// A copy of a presented texture taken in front of the interface
/// composite.
struct Copied {
    id: u64,
    /// The host list it was recorded into (its address), and whether that
    /// list was sent.
    list: usize,
    sent: bool,
    /// The host texture copied (its address).
    target: usize,
    texture: ID3D12Resource,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Copied {}

static COPIED: Mutex<Vec<Copied>> = Mutex::new(Vec::new());
static UNSENT: AtomicUsize = AtomicUsize::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Textures of one size and format, used in turn.
struct Ring {
    size: (u32, u32),
    format: DXGI_FORMAT,
    textures: Vec<ID3D12Resource>,
    next: usize,
}

// SAFETY: as above.
unsafe impl Send for Ring {}

static COPY_RING: Mutex<Option<Ring>> = Mutex::new(None);
static BACK_RING: Mutex<Option<Ring>> = Mutex::new(None);

/// The texture of the back buffer's size named in this frame's configure
/// (set by [`frame`] on the presenting thread, under the presenter's lock).
struct Current(Option<ID3D12Resource>);

// SAFETY: as above.
unsafe impl Send for Current {}

static CURRENT: Mutex<Current> = Mutex::new(Current(None));

/// Counts since the last line: copies, presents with one, presents
/// without one, draws of other pipelines into a presented texture.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const C_COPIES: usize = 0;
const C_FOUND: usize = 1;
const C_MISSING: usize = 2;
const C_OTHERS: usize = 3;

/// The next texture of `ring` for `size` and `format`, made (again) for
/// another size or format, `count` of them, in `state`.
fn next_of(
    ring: &Mutex<Option<Ring>>,
    count: usize,
    size: (u32, u32),
    format: DXGI_FORMAT,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let mut ring = lock(ring);
    if ring.as_ref().is_none_or(|r| (r.size, r.format) != (size, format)) {
        *ring = None;
        let device = &crate::host::host()?.device;
        let mut textures = Vec::with_capacity(count);
        for _ in 0..count {
            textures.push(texture(device, size, format, state)?);
        }
        *ring = Some(Ring { size, format, textures, next: 0 });
    }
    let r = ring.as_mut()?;
    let t = r.textures[r.next % r.textures.len()].clone();
    r.next = r.next.wrapping_add(1);
    Some(t)
}

fn texture(device: &ID3D12Device, size: (u32, u32), format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size.0),
        Height: size.1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    match unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) } {
        Ok(()) => made,
        Err(e) => {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!(error = %e, "frame generation: no texture for the frame without the interface; none is named"));
            None
        }
    }
}

/// Before a draw of `pipeline` into `target` alone (no depth), while
/// [`wanted`]: if `target` is a texture the title presents and the draw is
/// the title's interface composite (`triangle`: one triangle, one
/// instance), the target as it is now is copied into a texture of ours,
/// recorded into `list` in front of the draw. One copy a list. Other
/// pipelines that draw into a presented texture are named in the log,
/// once each: an interface one of them draws before the composite would
/// be in the copy.
pub(crate) fn before_target_draw(list: &HostList, target: This, pipeline: &HostPipeline, triangle: bool) {
    let Some(texture) = crate::resource::host_resource(target) else { return };
    let shown = texture.as_raw() as usize;
    if !SHOWN.iter().any(|s| s.load(Relaxed) == shown) {
        return;
    }
    let composite = triangle && INTERFACE_COMPOSITE.iter().all(|hash| pipeline.stages.iter().any(|s| s.shader.hash == *hash));
    if !composite {
        COUNTS[C_OTHERS].fetch_add(1, Relaxed);
        static SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let key = std::ptr::from_ref(pipeline) as usize;
        let mut seen = lock(&SEEN);
        if !seen.contains(&key) && seen.len() < 24 {
            seen.push(key);
            tracing::info!(
                pipeline = %pipeline.name,
                state = %pipeline.state,
                triangle,
                "frame generation: this pipeline draws into the texture the title presents (an interface drawn here before the interface composite would be in the frame without it)"
            );
        }
        return;
    }
    let raw = list.list.as_raw() as usize;
    if lock(&COPIED).iter().any(|c| !c.sent && c.list == raw) {
        return;
    }
    // SAFETY: a live texture.
    let desc = unsafe { texture.GetDesc() };
    let plain = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.DepthOrArraySize == 1
        && desc.MipLevels == 1
        && desc.SampleDesc.Count == 1;
    let Some(format) = crate::host::swap_format(desc.Format).filter(|_| plain) else {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                format = desc.Format.0,
                levels = desc.MipLevels,
                samples = desc.SampleDesc.Count,
                "frame generation: the presented texture cannot be copied for the frame without the interface"
            )
        });
        return;
    };
    let Some(copy) = next_of(&COPY_RING, COPIES, (desc.Width as u32, desc.Height), format, COPY_DEST) else { return };
    // The target as a copy's source; the composite's own preparation makes
    // it a render target again.
    crate::list::ensure_state(list, target, COPY_SOURCE.0 as u32);
    // SAFETY: an open list; the target is a copy source in it now, ours a
    // copy destination; one size, one level, formats of one family.
    unsafe { list.list.CopyResource(&copy, texture) };
    list.keep(&copy);
    list.keep(texture);
    let id = NEXT_ID.fetch_add(1, Relaxed) + 1;
    let mut copied = lock(&COPIED);
    copied.retain(|c| id - c.id < 16);
    copied.push(Copied { id, list: raw, sent: false, target: shown, texture: copy });
    UNSENT.store(copied.iter().filter(|c| !c.sent).count(), Relaxed);
    drop(copied);
    COUNTS[C_COPIES].fetch_add(1, Relaxed);
    static FIRST: Once = Once::new();
    FIRST.call_once(|| {
        tracing::info!(
            width = desc.Width,
            height = desc.Height,
            format = desc.Format.0,
            pipeline = %pipeline.name,
            "frame generation: the frame without the interface is copied in front of the title's interface composite (first time)"
        )
    });
}

/// The host lists `runs` go to the card: the copies recorded in them count
/// from now on.
pub(crate) fn sent(runs: &[&HostList]) {
    if UNSENT.load(Relaxed) == 0 {
        return;
    }
    let mut copied = lock(&COPIED);
    for c in copied.iter_mut().filter(|c| !c.sent) {
        if runs.iter().any(|r| r.list.as_raw() as usize == c.list) {
            c.sent = true;
        }
    }
    UNSENT.store(copied.iter().filter(|c| !c.sent).count(), Relaxed);
}

/// This frame's colour without the interface: the copy (a copy
/// destination), and the texture of the back buffer's size it is brought
/// to (a shader read).
pub(crate) struct Frame {
    pub(crate) source: ID3D12Resource,
    pub(crate) back: ID3D12Resource,
}

/// At a present of host texture `shown` with no interface plane
/// (`one_plane`) and a back buffer of `size` in `format`, on the presenting
/// thread: the newest copy of it sent since its last present, if any, and
/// the texture to bring it to, which this frame's configure then names
/// ([`configured`]). Nothing (and none named) while not [`wanted`].
pub(crate) fn frame(shown: &ID3D12Resource, one_plane: bool, size: (u32, u32), format: DXGI_FORMAT) -> Option<Frame> {
    let found = (one_plane && wanted()).then(|| take(shown)).flatten();
    let made = found.and_then(|source| Some(Frame { back: next_of(&BACK_RING, BACKS, size, format, READ)?, source }));
    if one_plane && wanted() {
        COUNTS[if made.is_some() { C_FOUND } else { C_MISSING }].fetch_add(1, Relaxed);
        report();
    }
    lock(&CURRENT).0 = made.as_ref().map(|f| f.back.clone());
    if made.is_some() {
        static FIRST: Once = Once::new();
        FIRST.call_once(|| tracing::info!(?size, format = format.0, "frame generation: the frame without the interface is named to it (first time)"));
    }
    made
}

/// The newest sent copy of `shown`, which is remembered as a presented
/// texture; the older sent ones of it go.
fn take(shown: &ID3D12Resource) -> Option<ID3D12Resource> {
    let shown = shown.as_raw() as usize;
    if !SHOWN.iter().any(|s| s.load(Relaxed) == shown) {
        SHOWN[SHOWN_NEXT.fetch_add(1, Relaxed) % SHOWN.len()].store(shown, Relaxed);
    }
    let mut copied = lock(&COPIED);
    let newest = copied.iter().rposition(|c| c.sent && c.target == shown).map(|i| copied.remove(i));
    copied.retain(|c| !(c.sent && c.target == shown));
    newest.map(|c| c.texture)
}

/// What this frame's configure names as the colour without the interface.
pub(crate) fn configured() -> Resource {
    lock(&CURRENT).0.as_ref().map_or(Resource::NONE, |t| Resource::of(t, ffx::STATE_COMPUTE_READ))
}

/// Records `frame`'s copy brought to its texture into `list`: as it is if
/// the frame (`from` pixels) is of the back buffer's size, else with
/// `scaler`, as the frame itself; failing that, its corner. Both textures
/// end in their resting states.
pub(crate) fn record(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    frame: &Frame,
    from: (u32, u32),
    size: (u32, u32),
    scaler: Option<&crate::upscale::Scaler>,
) {
    // SAFETY: an open list; our textures, each in the state named; of one
    // format (the swap chain's).
    unsafe {
        list.ResourceBarrier(&[transition(&frame.source, COPY_DEST, COPY_SOURCE), transition(&frame.back, READ, COPY_DEST)]);
        let scaled = from != size && scaler.is_some_and(|s| s.show(device, list, &frame.source, from, &frame.back, &[]));
        if from == size {
            list.CopyResource(&frame.back, &frame.source);
        } else if !scaled {
            let at = |resource: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(resource),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: 0, top: 0, front: 0, right: size.0.min(from.0), bottom: size.1.min(from.1), back: 1 };
            list.CopyTextureRegion(&at(&frame.back), 0, 0, 0, &at(&frame.source), Some(&part));
        }
        list.ResourceBarrier(&[transition(&frame.source, COPY_SOURCE, COPY_DEST), transition(&frame.back, COPY_DEST, READ)]);
    }
}

/// Every 600 presents looked at: the copies and the presents with and
/// without one.
fn report() {
    static PRESENTS: AtomicU64 = AtomicU64::new(0);
    if PRESENTS.fetch_add(1, Relaxed) % 600 != 599 {
        return;
    }
    let [copies, found, missing, others] = [C_COPIES, C_FOUND, C_MISSING, C_OTHERS].map(|i| COUNTS[i].swap(0, Relaxed));
    tracing::info!(
        copies,
        found,
        missing,
        others,
        "frame generation, frame without the interface, last 600 presents: copies in front of the interface composite, presents with one, presents without, draws of other pipelines into a presented texture"
    );
}
