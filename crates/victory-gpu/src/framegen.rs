//! Frame generation: AMD's FidelityFX frame interpolation (FSR 3.1's, or
//! FSR 4's on cards that have it) makes a frame between each two the title
//! presents, and AMD's frame-generation swap chain shows both, paced.
//!
//! **What is made when.** Where AMD's frame-generation library is in the
//! FSR folder (`amd_fidelityfx_framegeneration_dx12.dll` beside the
//! loader, [`crate::ffx`]) and the `upscaler` setting is `fsr4`, the
//! presenter's swap chain is the library's (`Host::presenter`): made for
//! the window by the library, on our queue, it is an `IDXGISwapChain4` like
//! the system's and is used as one, frame generation or not (with it off it
//! copies each frame once more and presents it). Turning frame generation
//! on and off while running only configures it, except from `none` with
//! the system's swap chain: then the swap chain is made again as the
//! library's at the next present, and the system's again once the setting
//! is back to `none` ([`live_swap_chain_api`], [`back_to_plain`],
//! `Host::switch_swap_chain`). The frame-generation
//! context is made when frame generation is on and the title's frames go
//! through AMD's upscaler, for the back buffer's size and format and the
//! title's largest render size; it is let go when the setting is turned
//! off and made again for another size. `VICTORY_FRAME_GEN_SWAPCHAIN=0`
//! keeps the system's swap chain (and frame generation off).
//!
//! **What it is fed.** Frame generation interpolates the back buffer: the
//! title's game picture, scaled to the window (our scaler), without its
//! interface. Besides, each frame it needs the depth and motion vectors
//! (at render size), the camera's jitter, near and far planes and field of
//! view, and the frame time: what the title hands its upscaler. They are
//! taken where the upscaler runs, at its place in the title's list
//! ([`capture`], through `crate::list::own_pass` as the upscaling itself,
//! so in order with threaded list translation): the depth and motion
//! vectors are copied into textures of ours (three of each, more while
//! all are still read: [`Ring`]) and the rest written down. The library's preparation pass is recorded when
//! the frame is presented, on the presenting thread, into the list that
//! copies the frame to the back buffer, right after the frame's configure
//! and right before the present. Recorded where the upscaling is, it
//! would be out of order with the presents: lists are translated ahead of
//! the presents of the frames before them, and the library keeps state
//! between a frame's configure, its preparation and its present (it flips
//! between two sets of its own textures at each preparation, and wants
//! one frame number for all three). Which capture belongs to which present
//! is told by the submissions: a capture counts once the list it was
//! recorded in is sent to the card (`Host::submit` calls [`sent`]), and the
//! present takes the newest of those, as the title's present comes after
//! the submission of its frame in the line.
//!
//! **The interface.** The title's interface is a present plane of its own
//! (a Series S presents it over the game picture). With frame generation
//! on it is not laid over the back buffer but scaled into a texture of
//! ours of the back buffer's size, with its alpha (`upscale::record_ui`), and
//! the settings menu and the performance graph are copied onto that one
//! too; the texture is registered with the swap chain each frame, which
//! lays it over the title's frame and over the made one (with its own
//! copy of it, so ours is free again once the present returns). So the
//! interface and our menu are never moved with the picture. A title that
//! draws its interface into the game picture itself (no second plane)
//! has it interpolated with the rest, except on a Series X with the
//! `series_x_upscaler` setting: there the frame is copied in front of the
//! title's interface composite and named as the colour without the
//! interface ([`hudless`]).
//!
//! **Threads.** The library's swap chain is presented from our presenting
//! code, under the presenter's lock, on whichever thread presents; it runs
//! two threads of its own (pacing and presenting) and two queues of its
//! own (presenting, and async compute for the interpolation when that is
//! allowed), and puts work on our queue from inside its present (it waits
//! there for the previous frame's composition, copies the interface and,
//! without async compute, runs the interpolation). The frame-generation
//! context is configured, prepared, dispatched (by the swap chain calling
//! [`generate`] inside the present) and let go only under the same lock,
//! which is the guard AMD's documentation asks for.
//!
//! **At what size.** Frame generation's cost goes with the pixels it works
//! on (the optical flow, the interpolation, the swap chain's copies and
//! presents), so the `frame_gen_resolution` setting holds it to fewer lines
//! than a large window has: while AMD's swap chain presents and frame
//! generation is asked for, the swap chain's buffers are of that size (the
//! window's shape kept, [`presented_size`]), our scaler brings the title's
//! frame to it, the interface's texture and the context are made for it,
//! and the system stretches each frame the swap chain presents, made or
//! the title's, to the window (`DXGI_SCALING_STRETCH`; under Proton the
//! blit vkd3d-proton presents with, which is there whatever the size). A
//! change resizes the buffers as a window resize does (live). Frame
//! generation without AMD's swap chain (dispatching it ourselves and
//! presenting both frames) or a scale in the swap chain's present callback
//! would do the same with more of our own pacing or another pass; the
//! stretch costs neither.
//!
//! **Without AMD's swap chain.** With the `frame_gen_mode` setting
//! `direct`, the presenter keeps the system's swap chain, and we dispatch
//! frame generation and present both frames ourselves ([`direct`]).
//!
//! `frame_generation` is a multiplier: `2x` shows a made frame between each
//! two of the title's; `1x` (the switch alone) runs the swap chain and the
//! context but makes nothing (the cost of the pacing and the preparation
//! alone); `3x` and `4x` show two and three frames between, AMD's one and
//! frames of ours about it ([`warp`]), always dispatched by us: AMD's swap
//! chain shows one made frame at most ([`MOST_SHOWN`]).
//!
//! Settings: `frame_generation`, `frame_gen_mode`, `frame_gen_resolution`, `frame_gen_async`,
//! `frame_gen_pacing`, `frame_gen_min_fps`, `frame_gen_debug` (`victory_settings`, all live).
//!
//! The structures are the SDK's (FidelityFX SDK 2.3.0:
//! `ffx_framegeneration.h` of frame generation 4.0.1,
//! `ffx_framegeneration_api_types.h`, and `dx12/ffx_api_framegeneration_dx12.h`
//! of the swap chain 3.1.7), written out again:
//!
//! Copyright (C) 2026 Advanced Micro Devices, Inc.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files(the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and /or sell copies of the Software, and to
//! permit persons to whom the Software is furnished to do so, subject to
//! the following conditions :
//!
//! The above copyright notice and this permission notice shall be included
//! in all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//! OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//! MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//! NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//! DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//! OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
//! USE OR OTHER DEALINGS IN THE SOFTWARE.

use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use crate::ffx::{self, Api, CreateBackendDx12, DispatchUpscale, Header, Resource, Size};
use crate::host::{HostList, transition};
use crate::object::This;

mod direct;
mod warp;
pub(crate) use direct::{Direct, line as direct_line, totals as direct_totals, wanted as direct_wanted};
pub(crate) mod hudless;

const EFFECT: u64 = 0x0002_0000;
const CREATE: u64 = EFFECT | 0x01;
const CONFIGURE: u64 = EFFECT | 0x02;
/// `FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION`: the frame made, called by
/// AMD's swap chain ([`generate`]) or by us ([`direct`]).
const DISPATCH: u64 = EFFECT | 0x03;
const DISPATCH_PREPARE_V2: u64 = EFFECT | 0x0c;
const CREATE_VERSION: u64 = EFFECT | 0x0e;
/// The frame-generation API these structures are of: 4.0.1.
const VERSION: u32 = 4 << 22 | 1;

const SWAP_CHAIN: u64 = 0x0003_0000;
const SWAP_CHAIN_REGISTER_UI: u64 = SWAP_CHAIN | 0x02;
const SWAP_CHAIN_FOR_HWND: u64 = SWAP_CHAIN | 0x06;
const SWAP_CHAIN_WAIT_FOR_PRESENTS: u64 = SWAP_CHAIN | 0x07;
const SWAP_CHAIN_KEY_VALUE: u64 = SWAP_CHAIN | 0x08;
const SWAP_CHAIN_VERSION: u64 = SWAP_CHAIN | 0x0b;
/// The swap chain API these structures are of: 3.1.7.
const SWAP_CHAIN_API: u32 = 3 << 22 | 1 << 12 | 7;
/// `FFX_API_CONFIGURE_FG_SWAPCHAIN_KEY_FRAMEPACINGTUNING`.
const KEY_FRAME_PACING_TUNING: u64 = 2;

/// `ffxConfigureDescGlobalDebug1`, and its level for warnings and errors.
const GLOBAL_DEBUG1: u64 = 1;
const DEBUG_WARNINGS: u32 = 2;

/// Flags of a context (`FfxApiCreateContextFramegenerationFlags`).
const ASYNC_WORKLOAD_SUPPORT: u32 = 1 << 0;
/// The ones that say how depth and motion vectors are written: at the same
/// places as the upscaler's flags (display-size motion vectors, jitter in
/// the motion vectors, inverted depth, infinite depth).
const DEPTH_AND_MOTION: u32 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 4;

/// Flags of a frame (`FfxApiDispatchFramegenerationFlags`).
const DRAW_DEBUG_TEAR_LINES: u32 = 1 << 0;
const DRAW_DEBUG_RESET_INDICATORS: u32 = 1 << 1;
/// `FFX_FRAMEGENERATION_FLAG_NO_SWAPCHAIN_CONTEXT_NOTIFY`: the configure
/// does not reach a swap chain (frame generation dispatched by us).
const NO_SWAPCHAIN_CONTEXT_NOTIFY: u32 = 1 << 3;

/// Flags of the interface's texture (`FfxApiUiCompositionFlags`).
const UI_PREMULTIPLIED: u32 = 1 << 0;
const UI_DOUBLE_BUFFERED: u32 = 1 << 1;

/// The swap chain's buffers: one more than the system's swap chain gets
/// (two), as its present waits until the next back buffer is free and the
/// one before has only just been composed then.
pub(crate) const BUFFERS: u32 = 3;

#[repr(C)]
struct CreateFrameGeneration {
    header: Header,
    flags: u32,
    display_size: Size,
    max_render_size: Size,
    back_buffer_format: u32,
}

#[repr(C)]
struct CreateVersion {
    header: Header,
    version: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

/// What the swap chain hands [`generate`] (`ffxDispatchDescFrameGeneration`).
#[repr(C)]
struct DispatchFrameGeneration {
    header: Header,
    command_list: *mut c_void,
    present_color: Resource,
    outputs: [Resource; 4],
    generated_frames: u32,
    reset: bool,
    back_buffer_transfer_function: u32,
    min_max_luminance: [f32; 2],
    generation_rect: Rect,
    frame_id: u64,
}

type GenerateFn = extern "C" fn(*mut DispatchFrameGeneration, *mut c_void) -> u32;

/// `ffxConfigureDescFrameGeneration`.
#[repr(C)]
struct ConfigureFrameGeneration {
    header: Header,
    swap_chain: *mut c_void,
    present_callback: Option<extern "C" fn(*mut c_void, *mut c_void) -> u32>,
    present_callback_context: *mut c_void,
    generation_callback: Option<GenerateFn>,
    generation_callback_context: *mut c_void,
    enabled: bool,
    allow_async_workloads: bool,
    hudless_color: Resource,
    flags: u32,
    only_present_generated: bool,
    generation_rect: Rect,
    frame_id: u64,
}

/// `ffxDispatchDescFrameGenerationPrepareV2`.
#[repr(C)]
struct PrepareV2 {
    header: Header,
    frame_id: u64,
    flags: u32,
    command_list: *mut c_void,
    render_size: Size,
    jitter_offset: [f32; 2],
    motion_vector_scale: [f32; 2],
    frame_time_delta: f32,
    reset: bool,
    camera_near: f32,
    camera_far: f32,
    camera_fov_angle_vertical: f32,
    view_space_to_meters_factor: f32,
    depth: Resource,
    motion_vectors: Resource,
    camera_position: [f32; 3],
    camera_up: [f32; 3],
    camera_right: [f32; 3],
    camera_forward: [f32; 3],
}

/// `ffxConfigureDescGlobalDebug1`.
#[repr(C)]
struct GlobalDebug1 {
    header: Header,
    message: Option<extern "C" fn(u32, *const u16)>,
    level: u32,
}

/// `ffxCreateContextDescFrameGenerationSwapChainForHwndDX12`.
#[repr(C)]
struct CreateSwapChainForHwnd {
    header: Header,
    swap_chain: *mut *mut c_void,
    hwnd: *mut c_void,
    desc: *mut DXGI_SWAP_CHAIN_DESC1,
    fullscreen_desc: *mut c_void,
    factory: *mut c_void,
    game_queue: *mut c_void,
}

/// `ffxConfigureDescFrameGenerationSwapChainRegisterUiResourceDX12`.
#[repr(C)]
struct RegisterUi {
    header: Header,
    ui: Resource,
    flags: u32,
}

/// `ffxConfigureDescFrameGenerationSwapChainKeyValueDX12`.
#[repr(C)]
struct KeyValue {
    header: Header,
    key: u64,
    u64: u64,
    ptr: *mut c_void,
}

/// `FfxApiSwapchainFramePacingTuning`.
#[repr(C)]
#[derive(Clone, Copy)]
struct PacingTuning {
    safety_margin_ms: f32,
    variance_factor: f32,
    allow_hybrid_spin: bool,
    hybrid_spin_time: u32,
    allow_wait_for_single_object_on_fence: bool,
}

const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<CreateFrameGeneration>() == 40);
    assert!(offset_of!(CreateFrameGeneration, back_buffer_format) == 36);
    assert!(size_of::<CreateVersion>() == 24);
    assert!(size_of::<DispatchFrameGeneration>() == 312);
    assert!(offset_of!(DispatchFrameGeneration, generated_frames) == 264);
    assert!(offset_of!(DispatchFrameGeneration, generation_rect) == 284);
    assert!(offset_of!(DispatchFrameGeneration, frame_id) == 304);
    assert!(size_of::<ConfigureFrameGeneration>() == 144);
    assert!(offset_of!(ConfigureFrameGeneration, enabled) == 56);
    assert!(offset_of!(ConfigureFrameGeneration, hudless_color) == 64);
    assert!(offset_of!(ConfigureFrameGeneration, flags) == 112);
    assert!(offset_of!(ConfigureFrameGeneration, generation_rect) == 120);
    assert!(offset_of!(ConfigureFrameGeneration, frame_id) == 136);
    assert!(size_of::<PrepareV2>() == 232);
    assert!(offset_of!(PrepareV2, command_list) == 32);
    assert!(offset_of!(PrepareV2, frame_time_delta) == 64);
    assert!(offset_of!(PrepareV2, camera_near) == 72);
    assert!(offset_of!(PrepareV2, depth) == 88);
    assert!(offset_of!(PrepareV2, motion_vectors) == 136);
    assert!(offset_of!(PrepareV2, camera_position) == 184);
    assert!(size_of::<GlobalDebug1>() == 32);
    assert!(size_of::<CreateSwapChainForHwnd>() == 64);
    assert!(size_of::<RegisterUi>() == 72);
    assert!(size_of::<KeyValue>() == 40);
    assert!(size_of::<PacingTuning>() == 20);
    assert!(offset_of!(PacingTuning, hybrid_spin_time) == 12);
};

// The settings.

/// The `frame_generation` setting: frames shown for each the title
/// renders, 0 for none (`none`, `1x` to `4x`; the earlier `on` and `off`,
/// and the switch's `1` and `0`, still read as `2x` and `none`).
fn multiplier() -> u32 {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_FRAME_GENERATION", |v| match v.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1x") => 1,
        Some("2x" | "on" | "1") => 2,
        Some("3x") => 3,
        Some("4x") => 4,
        _ => 0,
    }) as u32
}

/// Whether the `frame_generation` setting asks for frame generation at
/// all (`1x` included: the swap chain and the context run, nothing made).
fn setting_on() -> bool {
    multiplier() > 0
}

/// The `frame_gen_mode` setting: `direct` dispatches frame generation
/// ourselves and presents both frames on the system's swap chain
/// ([`direct`]); `swapchain` (the default) hands presenting to AMD's
/// frame-generation swap chain. `3x` and `4x` are always dispatched by us
/// (more frames between than AMD's swap chain shows).
pub(crate) fn direct_mode() -> bool {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_FRAME_GEN_MODE", |v| u64::from(v.map(str::trim) == Some("direct"))) != 0 || multiplier() > MOST_SHOWN
}

/// Whether frame generation is asked for through AMD's swap chain.
fn swapchain_on() -> bool {
    setting_on() && !direct_mode()
}

/// Whether frame generation is asked for and dispatched by us.
pub(crate) fn direct_on() -> bool {
    setting_on() && direct_mode()
}

/// The most frames AMD's swap chain shows for each the title renders: its
/// own and one made one. The swap chain of SDK 2.3.0 (3.1.7) has one slot
/// for a made frame (`FrameType` is `Interpolated_1` and `Real`), asks the
/// library for `numGeneratedFrames = 1` and presents `outputs[0]` alone,
/// and FSR 3.1's provider writes `outputs[0]` alone; the API has no query
/// for more. `3x` and `4x` go by [`direct`] instead ([`direct_mode`]).
const MOST_SHOWN: u32 = 2;

/// The most frames shown for each the title renders with frame generation
/// dispatched by us: its own, AMD's made frame and two of ours about it
/// ([`warp`]).
const MOST_SHOWN_DIRECT: u32 = 4;

/// Set for a frame that is to be shown as rendered (`1x`): [`generate`]
/// then makes nothing and tells the swap chain so, and the swap chain
/// paces and presents the title's frame alone.
static MAKE_NONE: AtomicBool = AtomicBool::new(false);

/// The `frame_gen_async` setting: the interpolation on an async compute
/// queue of the library's.
fn async_on() -> bool {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_FRAME_GEN_ASYNC", |v| u64::from(v.map(str::trim) == Some("1"))) != 0
}

/// The `frame_gen_debug` setting: the library's marks on the frames it makes.
fn debug_flags() -> u32 {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    let on = SET.get("VICTORY_FRAME_GEN_DEBUG", |v| u64::from(v.map(str::trim) == Some("1"))) != 0;
    if on { DRAW_DEBUG_TEAR_LINES | DRAW_DEBUG_RESET_INDICATORS } else { 0 }
}

/// The `frame_gen_pacing` setting: 0 the library's own pacing, 1 power
/// (it sleeps in place of spinning where it can), 2 catch-up (a smaller
/// margin, more weight to how much frame times vary: it finds its way back
/// to a higher rate after a heavy stretch, AMD's "tuning set B").
fn pacing() -> u64 {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_FRAME_GEN_PACING", |v| match v.map(str::trim) {
        Some("power") => 1,
        Some("catchup") => 2,
        _ => 0,
    })
}

/// The `frame_gen_min_fps` setting: the title's frame rate below which
/// frame generation dispatched by us makes no frames (0: none such).
fn min_fps() -> u32 {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_FRAME_GEN_MIN_FPS", |v| v.and_then(|v| v.trim().parse::<f64>().ok()).map_or(0, |n| n.clamp(0.0, 240.0).round() as u64)) as u32
}

/// The `frame_gen_resolution` setting: the most lines frame generation
/// works at, 0 for the screen's own (`screen`).
fn resolution_lines() -> u32 {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_FRAME_GEN_RESOLUTION", |v| match v.map(str::trim) {
        Some("screen") => 0,
        Some("900") => 900,
        Some("720") => 720,
        _ => 1080,
    }) as u32
}

/// `screen` brought down to `lines` lines, its shape kept (an even width,
/// rounded); as it is if it has no more lines than that, or `lines` is 0.
fn reduced(screen: (u32, u32), lines: u32) -> (u32, u32) {
    if lines == 0 || screen.1 <= lines {
        return screen;
    }
    let width = (u64::from(screen.0) * u64::from(lines) + u64::from(screen.1) / 2) / u64::from(screen.1);
    (((width as u32 + 1) & !1).max(2), lines)
}

/// The size of the presenter's swap chain buffers for a window of
/// `screen`'s size, while AMD's frame-generation swap chain presents:
/// smaller than the window while frame generation is asked for and
/// `frame_gen_resolution` is below the window's height. Everything from
/// our scaler on then runs at that size (the frame scaled to it, the
/// interface's texture, frame generation's context and its made frames,
/// the swap chain's own buffers and copies), and the system stretches what
/// is presented to the window (`DXGI_SCALING_STRETCH`, the swap chain's
/// scaling; under Proton the presenting blit to the window's surface).
/// The window's size otherwise.
pub(crate) fn presented_size(screen: (u32, u32)) -> (u32, u32) {
    let size = if setting_on() { reduced(screen, resolution_lines()) } else { screen };
    static TOLD: AtomicU64 = AtomicU64::new(0);
    let told = u64::from(size.0) << 48 | u64::from(size.1) << 32 | u64::from(screen.0) << 16 | u64::from(screen.1);
    if TOLD.swap(told, Ordering::Relaxed) != told && size != screen {
        tracing::info!(
            size = ?size,
            window = ?screen,
            "frame generation: at the frame_gen_resolution setting's size; the swap chain's frames are stretched to the window"
        );
    }
    size
}

fn tuning(pacing: u64) -> PacingTuning {
    let mut tuning = PacingTuning {
        safety_margin_ms: 0.1,
        variance_factor: 0.1,
        allow_hybrid_spin: false,
        hybrid_spin_time: 2,
        allow_wait_for_single_object_on_fence: false,
    };
    match pacing {
        1 => (tuning.allow_hybrid_spin, tuning.allow_wait_for_single_object_on_fence) = (true, true),
        2 => (tuning.safety_margin_ms, tuning.variance_factor) = (0.01, 0.3),
        _ => {}
    }
    tuning
}

/// Why there is no frame-generation swap chain, for the line logged when
/// the setting is on all the same.
static WHY_NOT: Mutex<&str> = Mutex::new("the swap chain was not made yet");

/// The library, if the presenter's swap chain is to be the library's.
pub(crate) fn swap_chain_api() -> Option<&'static Api> {
    // Under Proton the library's swap chain showed nothing (a black window,
    // the title running behind it), so it is made at the start only when
    // frame generation is asked for then (or VICTORY_FRAME_GEN_SWAPCHAIN=1);
    // turning the setting on later makes it then ([`live_swap_chain_api`]).
    let asked = match swap_chain_env() {
        Some(forced) => forced,
        None => swapchain_on(),
    };
    if !asked {
        let why = "frame generation was not on when the game started (VICTORY_FRAME_GEN_SWAPCHAIN)";
        *WHY_NOT.lock().unwrap_or_else(|e| e.into_inner()) = why;
        tracing::info!("frame generation is not available: {why}");
        return None;
    }
    // (Not tried again by a live switch for the same setting, if it is not
    // made now.)
    if swapchain_on() {
        *DECIDED.lock().unwrap_or_else(|e| e.into_inner()) = Some((multiplier(), crate::upscale::upscaler()));
    }
    library()
}

/// `VICTORY_FRAME_GEN_SWAPCHAIN`: `1` the library's swap chain always,
/// `0` never (not even when the setting is turned on while running).
fn swap_chain_env() -> Option<bool> {
    static ENV: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| match std::env::var("VICTORY_FRAME_GEN_SWAPCHAIN").as_deref() {
        Ok("0") => Some(false),
        Ok("1") => Some(true),
        _ => None,
    })
}

/// The library, if its swap chain can be made: the upscaler is `fsr4` (or
/// `fsr3.1`) and
/// the frame-generation library is there. If not, why not is noted.
fn library() -> Option<&'static Api> {
    let why = if !crate::upscale::upscaler().amd() {
        "the upscaler setting is not fsr4 or fsr3.1"
    } else {
        match ffx::api() {
            None => "no FidelityFX libraries",
            Some(api) if !api.framegen => "no amd_fidelityfx_framegeneration_dx12.dll beside the loader",
            Some(api) => return Some(api),
        }
    };
    *WHY_NOT.lock().unwrap_or_else(|e| e.into_inner()) = why;
    tracing::info!("frame generation is not available: {why}");
    None
}

/// The setting and upscaler a live switch to the library's swap chain was
/// last decided for ([`live_swap_chain_api`]): not tried again, made or
/// not, until one of them changes or the setting is back to `none`.
static DECIDED: Mutex<Option<(u32, crate::upscale::Upscaler)>> = Mutex::new(None);

/// At each present while the presenter's swap chain is the system's: the
/// library, if the swap chain is to be made again as the library's now,
/// the setting having been turned on from `none` while running. Never
/// while the setting is `none` (the reason for the start's gate holds:
/// the library's swap chain only when frame generation is asked for), nor
/// with `VICTORY_FRAME_GEN_SWAPCHAIN=0`; tried once for each setting and
/// upscaler, so a swap chain that could not be made is not tried at every
/// frame.
pub(crate) fn live_swap_chain_api() -> Option<&'static Api> {
    // (`frame_gen_mode` `direct`: the system's swap chain stays, ours.)
    let asked = if direct_mode() { 0 } else { multiplier() };
    let mut decided = DECIDED.lock().unwrap_or_else(|e| e.into_inner());
    if asked == 0 {
        *decided = None;
        return None;
    }
    let key = (asked, crate::upscale::upscaler());
    if *decided == Some(key) {
        return None;
    }
    *decided = Some(key);
    drop(decided);
    if swap_chain_env() == Some(false) {
        let why = "VICTORY_FRAME_GEN_SWAPCHAIN=0";
        *WHY_NOT.lock().unwrap_or_else(|e| e.into_inner()) = why;
        tracing::info!("frame generation is not available: {why}");
        return None;
    }
    let api = library()?;
    tracing::info!(asked = format_args!("{asked}x"), "frame generation turned on while running: AMD's frame-generation swap chain replaces the system's");
    Some(api)
}

/// Presents in a row with the setting at `none` after which a library's
/// swap chain made by a live switch gives way to the system's again (a
/// menu passing over `none` does not make the swap chain twice).
const BACK_AFTER: u32 = 30;

/// At each present while the presenter's swap chain is the library's made
/// by a live switch: whether it is to be the system's again, the setting
/// having been `none` for [`BACK_AFTER`] presents (`none_for` counts them).
/// A swap chain of the library's made at the start stays, as before.
pub(crate) fn back_to_plain(none_for: &mut u32) -> bool {
    if swapchain_on() {
        *none_for = 0;
        return false;
    }
    *none_for = none_for.saturating_add(1);
    if *none_for < BACK_AFTER {
        return false;
    }
    if direct_mode() {
        tracing::info!("frame_gen_mode is direct: the system's swap chain replaces AMD's");
    } else {
        tracing::info!("frame generation turned off while running: the system's swap chain replaces AMD's");
    }
    true
}

/// The presenter has no frame-generation swap chain: once, if the setting
/// asks for frame generation, why it stays off.
pub(crate) fn unavailable() {
    static ONCE: Once = Once::new();
    if swapchain_on() {
        ONCE.call_once(|| {
            let why = *WHY_NOT.lock().unwrap_or_else(|e| e.into_inner());
            tracing::warn!("frame generation is on but stays off: {why}");
        });
    }
}

// What the title's upscaler is handed, taken for frame generation.

/// Whether frame generation wants the frames' depth and motion vectors
/// (set by the presenter each frame).
static WANTED: AtomicBool = AtomicBool::new(false);

/// Frames made by the library since the start ([`generate`]).
static MADE: AtomicU64 = AtomicU64::new(0);

/// One frame of the title's, as frame generation needs it.
struct Captured {
    /// The host list it was copied in, and whether that has been sent.
    list: usize,
    sent: bool,
    /// Our copies of its depth and motion vectors (read by a compute
    /// program at list boundaries).
    depth: ID3D12Resource,
    motion: ID3D12Resource,
    /// Their slot of the ring, held while this frame may be read.
    hold: Arc<RingSlot>,
    render: Size,
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    frame_ms: f32,
    near: f32,
    far: f32,
    fov: f32,
    meters: f32,
    reset: bool,
    /// The title's upscaler's largest render size and flags.
    max_render: Size,
    flags: u32,
}

// SAFETY: D3D12 objects are free-threaded; the rest is plain data.
unsafe impl Send for Captured {}

/// The frames taken, oldest first; at most [`KEPT`].
static CAPTURED: Mutex<Vec<Captured>> = Mutex::new(Vec::new());
/// How many of them are not sent yet (so that a submission without any
/// looks no further).
static UNSENT: AtomicUsize = AtomicUsize::new(0);
const KEPT: usize = 8;

fn captured() -> std::sync::MutexGuard<'static, Vec<Captured>> {
    CAPTURED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Our textures the depth and motion vectors are copied into, used in
/// turn: a frame's copies are read by the preparation recorded when it is
/// presented, and (with frame generation dispatched by us on its compute
/// queue) perhaps by the generation that follows it there.
///
/// **Fenced.** A slot is written again only once nothing can still read
/// it: no frame taken holds it (a [`Captured`] keeps its slot, and the
/// presenter keeps the frame it last took until the present list after it
/// is sent: on the same queue as the lists that copy into the ring, so
/// sent before any list recorded after it), and the generation on the
/// compute queue that last read it is done ([`RingSlot::read_on_compute`]).
/// With no slot free, one more is made (up to [`MOST_SLOTS`]); past that
/// the frame is not taken (logged once, and frame generation starts afresh
/// at the next frame taken). `VICTORY_FRAME_GEN_RING_FENCE=0` goes back to
/// three slots in plain turn.
struct Ring {
    slots: Vec<Arc<RingSlot>>,
    next: usize,
}

/// A pair of our textures of the ring.
struct RingSlot {
    depth: ID3D12Resource,
    motion: ID3D12Resource,
    /// The compute fence, and its value, the last generation that may read
    /// these is done at.
    compute: Mutex<Option<(ID3D12Fence, u64)>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for RingSlot {}
unsafe impl Sync for RingSlot {}

impl RingSlot {
    /// A generation that may read these was sent to a compute queue,
    /// done when `fence` reaches `value`.
    fn read_on_compute(&self, fence: &ID3D12Fence, value: u64) {
        let mut at = self.compute.lock().unwrap_or_else(|e| e.into_inner());
        if at.as_ref().is_none_or(|(_, v)| *v < value) {
            *at = Some((fence.clone(), value));
        }
    }

    /// Whether no generation on a compute queue may still read these.
    fn compute_done(&self) -> bool {
        let at = self.compute.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a fence of ours.
        at.as_ref().is_none_or(|(fence, value)| unsafe { fence.GetCompletedValue() } >= *value)
    }
}

// SAFETY: as above.
unsafe impl Send for Ring {}

static RING: Mutex<Ring> = Mutex::new(Ring { slots: Vec::new(), next: 0 });
const SLOTS: usize = 3;
/// The most slots the fenced ring grows to.
const MOST_SLOTS: usize = 6;

/// `VICTORY_FRAME_GEN_RING_FENCE`: `0` writes the ring's slots in plain
/// turn, whether they are still read or not (as before).
fn ring_fenced() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_FRAME_GEN_RING_FENCE").as_deref() != Ok("0");
        tracing::info!(
            fenced = on,
            "frame generation: the depth and motion copies are {} (VICTORY_FRAME_GEN_RING_FENCE)",
            if on { "written again only once nothing reads them" } else { "written in plain turn" }
        );
        on
    })
}

/// Frames not taken because every slot of the ring was still read.
static RING_FULL: AtomicU64 = AtomicU64::new(0);

/// Frames not taken since the last call, for want of a free slot.
pub(crate) fn ring_full_taken() -> u64 {
    RING_FULL.swap(0, Ordering::Relaxed)
}

/// Host states: read by a compute program (our copies' state between
/// lists); a copy's destination and source.
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const COPY_DEST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_DEST;
const COPY_SOURCE: u32 = 0x800;

/// Whether two textures can be copied into one another whole.
fn same_shape(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count)
        == (b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count)
}

/// A texture of ours of `like`'s shape and format, read by compute
/// programs, in [`READ`].
fn mirror(device: &ID3D12Device, like: &D3D12_RESOURCE_DESC) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Alignment: 0,
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: like.Flags & !D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE & !D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
        ..*like
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    let result = unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, READ, None, &mut made) };
    match result {
        Ok(()) => made,
        Err(e) => {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!(error = %e, format = like.Format.0, "frame generation: no texture to copy the frame's depth or motion into"));
            None
        }
    }
}

/// The next pair of our textures, for depth and motion vectors of these
/// shapes (made again if they changed): one nothing reads any more (the
/// ring fenced), else none.
fn ring_slot(device: &ID3D12Device, depth: &ID3D12Resource, motion: &ID3D12Resource) -> Option<Arc<RingSlot>> {
    // SAFETY: live resources.
    let (d, m) = unsafe { (depth.GetDesc(), motion.GetDesc()) };
    let fenced = ring_fenced();
    let mut ring = RING.lock().unwrap_or_else(|e| e.into_inner());
    let fits = |slot: &Arc<RingSlot>| {
        // SAFETY: as above.
        let (a, b) = unsafe { (slot.depth.GetDesc(), slot.motion.GetDesc()) };
        same_shape(&a, &d) && same_shape(&b, &m)
    };
    let new_slot = || -> Option<Arc<RingSlot>> {
        Some(Arc::new(RingSlot { depth: mirror(device, &d)?, motion: mirror(device, &m)?, compute: Mutex::new(None) }))
    };
    if ring.slots.len() < SLOTS || !ring.slots.iter().all(fits) {
        // (Lists in the air and frames taken that still name the old ones
        // keep them.)
        ring.slots.clear();
        for _ in 0..SLOTS {
            let slot = new_slot()?;
            ring.slots.push(slot);
        }
        tracing::info!(depth = d.Format.0, motion = m.Format.0, width = d.Width, height = d.Height, "frame generation: textures for the frames' depth and motion vectors");
    }
    let n = ring.slots.len();
    if !fenced {
        ring.next = (ring.next + 1) % n;
        return Some(ring.slots[ring.next].clone());
    }
    // The ring's own reference alone: no frame taken holds it.
    let free = |slot: &Arc<RingSlot>| Arc::strong_count(slot) == 1 && slot.compute_done();
    let mut found = (1..=n).map(|k| (ring.next + k) % n).find(|&i| free(&ring.slots[i]));
    if found.is_none() {
        // Frames sent before the newest sent one are never taken: let go of
        // theirs (the order of the locks, the ring's then the frames', is
        // only ever taken here).
        let mut all = captured();
        if let Some(newest) = all.iter().rposition(|c| c.sent) {
            let mut i = 0;
            all.retain(|c| {
                i += 1;
                !c.sent || i - 1 == newest
            });
        }
        drop(all);
        found = (1..=n).map(|k| (ring.next + k) % n).find(|&i| free(&ring.slots[i]));
    }
    if let Some(i) = found {
        ring.next = i;
        return Some(ring.slots[i].clone());
    }
    if n < MOST_SLOTS {
        let slot = new_slot()?;
        ring.slots.push(slot);
        ring.next = n;
        tracing::info!(slots = n + 1, "frame generation: every copy of depth and motion is still read; one more made");
        return Some(ring.slots[n].clone());
    }
    RING_FULL.fetch_add(1, Ordering::Relaxed);
    static ONCE: Once = Once::new();
    ONCE.call_once(|| tracing::warn!(slots = n, "frame generation: every copy of depth and motion is still read; a frame is not taken"));
    None
}

/// Takes what frame generation needs of a frame the title's upscaler is
/// handed (`frame`, the title's structure), recording copies of its depth
/// and motion vectors into `list` right after the upscaling: on the
/// thread that makes the list's calls (`crate::list::own_pass`). Nothing
/// while frame generation is not wanted.
pub(crate) fn capture(list: &HostList, frame: &DispatchUpscale, max_render: Size, flags: u32) {
    if !WANTED.load(Ordering::Relaxed) {
        return;
    }
    let (depth_this, motion_this) = (frame.depth.raw() as This, frame.motion_vectors.raw() as This);
    if depth_this.is_null() || motion_this.is_null() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::warn!("frame generation: the title's upscaler is not handed depth and motion vectors"));
        return;
    }
    let (Some(depth), Some(motion)) = (crate::resource::host_resource(depth_this), crate::resource::host_resource(motion_this)) else {
        return;
    };
    let Some(host) = crate::host::host() else { return };
    let Some(hold) = ring_slot(&host.device, depth, motion) else { return };
    let (d, m) = (hold.depth.clone(), hold.motion.clone());
    crate::list::ensure_state(list, depth_this, COPY_SOURCE);
    crate::list::ensure_state(list, motion_this, COPY_SOURCE);
    // SAFETY: an open list; the title's textures are copy sources in it
    // now and ours are in `READ`, of the same shapes.
    unsafe {
        list.list.ResourceBarrier(&[transition(&d, READ, COPY_DEST), transition(&m, READ, COPY_DEST)]);
        list.list.CopyResource(&d, depth);
        list.list.CopyResource(&m, motion);
        list.list.ResourceBarrier(&[transition(&d, COPY_DEST, READ), transition(&m, COPY_DEST, READ)]);
    }
    list.keep(&d);
    list.keep(&m);
    let render = if frame.render_size == Size::default() { max_render } else { frame.render_size };
    let mut all = captured();
    all.push(Captured {
        list: list.list.as_raw() as usize,
        sent: false,
        depth: d,
        motion: m,
        hold,
        render,
        jitter: frame.jitter_offset,
        motion_scale: frame.motion_vector_scale,
        frame_ms: frame.frame_time_delta,
        near: frame.camera_near,
        far: frame.camera_far,
        fov: frame.camera_fov_angle_vertical,
        meters: frame.view_space_to_meters_factor,
        reset: frame.reset,
        max_render,
        flags,
    });
    let excess = all.len().saturating_sub(KEPT);
    all.drain(..excess);
    UNSENT.store(all.iter().filter(|c| !c.sent).count(), Ordering::Release);
}

/// A frame of stand-ins for what the title hands its upscaler, as if
/// taken and sent ([`capture`], [`sent`]): `depth` and `motion` (read by
/// compute programs between lists, and kept alive by the caller while
/// frames may read them) of `render`'s size, the camera's `jitter`, a
/// plain camera, and `frame_ms` since the frame before. For
/// `crate::fsrcheck`, which has no title: the next present takes it.
pub(crate) fn stand_in_frame(depth: &ID3D12Resource, motion: &ID3D12Resource, render: Size, jitter: [f32; 2], frame_ms: f32, reset: bool) {
    let hold = Arc::new(RingSlot { depth: depth.clone(), motion: motion.clone(), compute: Mutex::new(None) });
    let mut all = captured();
    all.push(Captured {
        list: 0,
        sent: true,
        depth: depth.clone(),
        motion: motion.clone(),
        hold,
        render,
        jitter,
        motion_scale: [1.0, 1.0],
        frame_ms,
        near: 0.1,
        far: 10_000.0,
        fov: 0.9,
        meters: 1.0,
        reset,
        max_render: render,
        flags: 0,
    });
    let excess = all.len().saturating_sub(KEPT);
    all.drain(..excess);
}

/// Frames AMD's frame-generation swap chain had the library make since the
/// start, for `crate::fsrcheck`.
pub(crate) fn made_since_start() -> u64 {
    MADE.load(Ordering::Relaxed)
}

/// The host lists `runs` go to the card: the frames taken in them count
/// from now on ([`Presenting::begin`] takes the newest).
pub(crate) fn sent(runs: &[&HostList]) {
    // And the copies of the frame without the interface (Series X).
    hudless::sent(runs);
    if UNSENT.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut all = captured();
    for c in all.iter_mut().filter(|c| !c.sent) {
        if runs.iter().any(|r| r.list.as_raw() as usize == c.list) {
            c.sent = true;
        }
    }
    UNSENT.store(all.iter().filter(|c| !c.sent).count(), Ordering::Release);
}

/// The newest frame taken whose list was sent; the older sent ones go.
fn take_sent() -> Option<Captured> {
    let mut all = captured();
    let newest = all.iter().rposition(|c| c.sent)?;
    let taken = all.remove(newest);
    all.retain(|c| !c.sent);
    Some(taken)
}

/// The swap chain calls this inside its present for the frame it makes
/// (`frameGenerationCallback`): the frame-generation context runs on it.
/// `context` points at the context's handle ([`Generator::context`]).
extern "C" fn generate(desc: *mut DispatchFrameGeneration, context: *mut c_void) -> u32 {
    let Some(api) = ffx::api() else { return 1 };
    if desc.is_null() || context.is_null() {
        return 6;
    }
    // SAFETY: the library's structure; our context's handle, alive while
    // it is configured with this callback (under the presenter's lock,
    // which the present that calls this is made under).
    unsafe {
        if MAKE_NONE.load(Ordering::Relaxed) {
            // No frame asked for: the swap chain reads the count back from
            // this structure (its own, passed through by the library) and
            // then has only the title's frame to show; its list for the
            // interpolation runs empty.
            (*desc).generated_frames = 0;
            // (The title's frame alone reaches the screen.)
            crate::fgstat::note_shown_frames(1);
            return 0;
        }
        let code = (api.dispatch)(context.cast(), &(*desc).header);
        // For the performance overlay: the title's frame and the ones made
        // with it reach the screen.
        crate::fgstat::note_shown_frames(1 + if code == 0 { u64::from((*desc).generated_frames) } else { 0 });
        if code == 0 && (*desc).generated_frames > 0 {
            MADE.fetch_add(u64::from((*desc).generated_frames), Ordering::Relaxed);
        } else if code != 0 {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!(code, "frame generation: the library did not make a frame"));
        }
        code
    }
}

// The presenter's part.

/// What a frame-generation context is made for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Key {
    display: (u32, u32),
    format: DXGI_FORMAT,
    render: Size,
    flags: u32,
}

/// A frame-generation context.
struct Generator {
    /// Its handle, boxed: the swap chain is handed its address.
    context: Box<*mut c_void>,
    key: Key,
}

/// The interface's texture.
struct Ui {
    texture: ID3D12Resource,
    size: (u32, u32),
    format: DXGI_FORMAT,
}

/// The host state the interface's texture is in between lists, and the
/// library's name for it: read by pixel shaders (its composition's).
pub(crate) const UI_STATE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;

/// The format of the interface's own texture for a swap chain of `format`:
/// the swap chain's where a filter of ours writes that, else four 16-bit
/// floats holding the swap chain's values as they are (a 10-bit swap
/// chain's two bits of alpha would not do); `None` if no filter writes it.
fn ui_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    let ui_format = if format == DXGI_FORMAT_R8G8B8A8_UNORM { format } else { DXGI_FORMAT_R16G16B16A16_FLOAT };
    crate::upscale::ui_writable(ui_format).then_some(ui_format)
}

/// A texture for the interface of `size` in `format`, in [`UI_STATE`].
fn ui_texture(device: &ID3D12Device, size: (u32, u32), format: DXGI_FORMAT) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size.0),
        Height: size.1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    if let Err(e) = unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, UI_STATE, None, &mut made) } {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::warn!(error = %e, "frame generation: no texture for the interface; it is moved with the picture"));
        return None;
    }
    made
}

/// Frame generation on the presenter's swap chain (`Host::presenter`):
/// used under the presenter's lock.
pub(crate) struct Presenting {
    api: &'static Api,
    /// The swap chain's context, and the swap chain as the library takes it.
    swap: *mut c_void,
    chain: *mut c_void,
    generator: Option<Generator>,
    /// A key the context could not be made for: not tried again.
    failed: Option<Key>,
    ui: Option<Ui>,
    /// Earlier interface textures, which the library may still copy from.
    retired: Vec<ID3D12Resource>,
    ui_registered: bool,
    frame_id: u64,
    active: bool,
    /// Frames shown for each of the title's while active (1 or 2).
    shown: u32,
    /// The next preparation starts frame generation afresh.
    reset: bool,
    /// The frame last taken, and presents since without a new one.
    last: Option<Captured>,
    misses: u32,
    pacing: Option<u64>,
    /// For the line every five seconds: since when, presents, frames made.
    since: std::time::Instant,
    presents: u64,
    made: u64,
    stale: u64,
    told_no_frames: bool,
}

/// Presents in a row without a frame from the title's upscaler after which
/// frame generation stops (loading screens, films, menus the title draws
/// without its 3D frame).
const MISSES: u32 = 30;

impl Presenting {
    /// Configures `desc` on the frame-generation context, if there is one.
    fn configure_generator(&mut self, desc: &Header) -> u32 {
        match self.generator.as_mut() {
            // SAFETY: our context; the caller's structure.
            Some(g) => unsafe { (self.api.configure)(&mut *g.context, desc) },
            None => 0,
        }
    }

    /// `ffxConfigureDescFrameGeneration` for frame `frame_id` of a back
    /// buffer of `size`, frame generation on or off.
    fn configure(&mut self, on: bool, size: (u32, u32)) -> u32 {
        let context = self.generator.as_mut().map_or(std::ptr::null_mut(), |g| (&raw mut *g.context).cast::<c_void>());
        let desc = ConfigureFrameGeneration {
            header: Header { ty: CONFIGURE, next: std::ptr::null_mut() },
            swap_chain: self.chain,
            present_callback: None,
            present_callback_context: std::ptr::null_mut(),
            generation_callback: if on { Some(generate) } else { None },
            generation_callback_context: if on { context } else { std::ptr::null_mut() },
            enabled: on,
            allow_async_workloads: on && async_on(),
            // Series X: the frame without the interface (`hudless`).
            hudless_color: if on { hudless::configured() } else { Resource::NONE },
            flags: debug_flags(),
            only_present_generated: false,
            generation_rect: Rect { left: 0, top: 0, width: size.0 as i32, height: size.1 as i32 },
            frame_id: self.frame_id,
        };
        self.configure_generator(&desc.header)
    }

    /// Lets the frame-generation context go: frame generation off on the
    /// swap chain first (that waits for the work of its own that names the
    /// context's textures), as AMD's documentation says.
    fn drop_generator(&mut self) {
        let Some(key) = self.generator.as_ref().map(|g| g.key) else { return };
        self.frame_id += 1;
        let code = self.configure(false, key.display);
        if code != 0 {
            tracing::warn!(code, "frame generation: not turned off on the swap chain before its context goes");
        }
        if let Some(mut g) = self.generator.take() {
            // SAFETY: our context, configured off; not used after this.
            unsafe { (self.api.destroy)(&mut *g.context, std::ptr::null()) };
        }
    }

    /// Waits until the swap chain has shown everything given to it.
    fn wait_for_presents(&mut self) {
        let desc = Header { ty: SWAP_CHAIN_WAIT_FOR_PRESENTS, next: std::ptr::null_mut() };
        // SAFETY: our swap chain's context.
        unsafe { (self.api.dispatch)(&mut self.swap, &desc) };
    }

    /// The interface's texture registered with the swap chain (`None`: no
    /// texture of its own).
    fn register(&mut self, ui: Option<&ID3D12Resource>) {
        let mut flags = UI_DOUBLE_BUFFERED;
        if !crate::upscale::straight_alpha() {
            flags |= UI_PREMULTIPLIED;
        }
        let desc = RegisterUi {
            header: Header { ty: SWAP_CHAIN_REGISTER_UI, next: std::ptr::null_mut() },
            ui: ui.map_or(Resource::NONE, |t| Resource::of(t, ffx::STATE_PIXEL_READ)),
            flags,
        };
        // SAFETY: our swap chain's context and a live texture (or none).
        let code = unsafe { (self.api.configure)(&mut self.swap, &desc.header) };
        if code != 0 {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!(code, "frame generation: the interface's texture was not registered"));
        }
        self.ui_registered = ui.is_some();
    }

    /// Frame generation goes off (`why`), if it ran.
    fn deactivate(&mut self, why: &str, size: (u32, u32)) {
        if self.active {
            tracing::info!("frame generation: inactive ({why})");
            crate::fgstat::set_frame_generation(0);
            self.frame_id += 1;
            let code = self.configure(false, size);
            if code != 0 {
                tracing::warn!(code, "frame generation: not turned off");
            }
            self.active = false;
            crate::frame::GENERATING.store(1, Ordering::Relaxed);
        }
        if self.ui_registered {
            self.register(None);
        }
    }

    /// A frame-generation context for `key`, and the name of the version
    /// that runs.
    fn make_generator(&self, device: &ID3D12Device, key: Key) -> Result<(Generator, String), u32> {
        make_context(self.api, device, key)
    }

    /// Before the present of a frame whose back buffer is `size` in
    /// `format`, on the presenting thread: whether frame generation runs
    /// for it. If it does, it is configured for the frame already, and
    /// [`Self::prepare`] is to be recorded into the frame's list.
    pub(crate) fn begin(&mut self, device: &ID3D12Device, size: (u32, u32), format: DXGI_FORMAT) -> bool {
        self.presents += 1;
        self.report();
        let on = swapchain_on();
        // (Not while a context could not be made: until the setting is
        // turned off and on again, or the size changes.)
        WANTED.store(on && self.failed.is_none(), Ordering::Relaxed);
        let pacing = pacing();
        if self.pacing != Some(pacing) {
            let mut tuning = tuning(pacing);
            let desc = KeyValue {
                header: Header { ty: SWAP_CHAIN_KEY_VALUE, next: std::ptr::null_mut() },
                key: KEY_FRAME_PACING_TUNING,
                u64: 0,
                ptr: (&raw mut tuning).cast(),
            };
            // SAFETY: our swap chain's context; the tuning is copied.
            let code = unsafe { (self.api.configure)(&mut self.swap, &desc.header) };
            if code != 0 {
                tracing::warn!(code, "frame generation: the pacing was not set");
            }
            self.pacing = Some(pacing);
        }
        match take_sent() {
            Some(frame) => {
                self.last = Some(frame);
                self.misses = 0;
            }
            None => self.misses = self.misses.saturating_add(1),
        }
        if !on {
            self.deactivate("the setting is off", size);
            if self.generator.is_some() {
                self.drop_generator();
                tracing::info!("frame generation: its context was let go");
            }
            self.last = None;
            self.failed = None;
            return false;
        }
        let Some(last) = &self.last else {
            if self.misses > 4 * MISSES && !std::mem::replace(&mut self.told_no_frames, true) {
                tracing::warn!("frame generation is on but stays off: the title's frames do not go through AMD's upscaler (FSR 4)");
            }
            self.deactivate("no frames from the title's upscaler", size);
            return false;
        };
        if self.misses > MISSES {
            self.deactivate("the title's frames stopped going through its upscaler", size);
            self.last = None;
            return false;
        }
        let key = Key { display: size, format, render: last.max_render, flags: last.flags };
        if self.generator.as_ref().is_some_and(|g| g.key != key) {
            self.deactivate("the frame's size changed", size);
            self.drop_generator();
        }
        if self.generator.is_none() {
            if self.failed == Some(key) {
                return false;
            }
            self.failed = None;
            match self.make_generator(device, key) {
                Ok((generator, name)) => {
                    tracing::info!(
                        display = ?key.display,
                        format = key.format.0,
                        max_render = ?key.render,
                        flags = format_args!("{:#x}", key.flags & DEPTH_AND_MOTION),
                        "frame generation: a context of FSR frame generation {name}"
                    );
                    self.generator = Some(generator);
                    self.frame_id = 0;
                    self.failed = None;
                }
                Err(code) => {
                    tracing::warn!(code, ?key, "frame generation: its context was not made; it stays off");
                    self.failed = Some(key);
                    return false;
                }
            }
        }
        self.frame_id += 1;
        let code = self.configure(true, size);
        if code != 0 {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!(code, "frame generation: not configured for a frame"));
            self.deactivate("it could not be configured", size);
            return false;
        }
        let asked = multiplier();
        let shown = asked.min(MOST_SHOWN);
        if asked > MOST_SHOWN {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!("frame generation: {asked}x asked, but AMD's swap chain makes at most one frame between two of the title's ({MOST_SHOWN}x): {MOST_SHOWN}x"));
        }
        MAKE_NONE.store(shown < 2, Ordering::Relaxed);
        if !self.active || self.shown != shown {
            tracing::info!(async_compute = async_on(), pacing, asked = format_args!("{asked}x"), shown = format_args!("{shown}x"), "frame generation: active");
        crate::fgstat::set_frame_generation(shown);
            self.active = true;
            self.reset = true;
            self.shown = shown;
            crate::frame::GENERATING.store(shown, Ordering::Relaxed);
        }
        true
    }

    /// Records the frame's preparation into `list` (the present's list, its
    /// first work), for the frame [`Self::begin`] configured.
    pub(crate) fn prepare(&mut self, list: &HostList) {
        let (Some(last), Some(g)) = (self.last.as_ref(), self.generator.as_mut()) else { return };
        list.keep(&last.depth);
        list.keep(&last.motion);
        // A frame shown again without a new one from the title: started
        // afresh rather than moved by stale motion.
        let reset = std::mem::take(&mut self.reset) || last.reset || self.misses > 0;
        if self.misses > 0 {
            self.stale += 1;
        }
        let desc = PrepareV2 {
            header: Header { ty: DISPATCH_PREPARE_V2, next: std::ptr::null_mut() },
            frame_id: self.frame_id,
            flags: debug_flags(),
            command_list: list.list.as_raw(),
            render_size: last.render,
            jitter_offset: last.jitter,
            motion_vector_scale: last.motion_scale,
            frame_time_delta: last.frame_ms,
            reset,
            camera_near: last.near,
            camera_far: last.far,
            camera_fov_angle_vertical: last.fov,
            view_space_to_meters_factor: last.meters,
            depth: Resource::of(&last.depth, ffx::STATE_COMPUTE_READ),
            motion_vectors: Resource::of(&last.motion, ffx::STATE_COMPUTE_READ),
            // The title does not hand its upscaler the camera's place and
            // axes: a camera standing at the origin looking down z. FSR 3.1's
            // interpolation does not read them; FSR 4's would be misled.
            camera_position: [0.0; 3],
            camera_up: [0.0, 1.0, 0.0],
            camera_right: [1.0, 0.0, 0.0],
            camera_forward: [0.0, 0.0, 1.0],
        };
        // SAFETY: our context; the structure names live textures (kept by
        // the list) and the open list.
        let code = unsafe { (self.api.dispatch)(&mut *g.context, &desc.header) };
        if code != 0 {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!(code, "frame generation: the frame's preparation was not recorded"));
        }
    }

    /// The interface's own texture for a back buffer of `size` in `format`
    /// (made, or made again for another size), in [`UI_STATE`]; `None` if
    /// there can be none. Its format is the swap chain's where a filter of
    /// ours writes that, else four 16-bit floats holding the swap chain's
    /// values as they are (a 10-bit swap chain's two bits of alpha would
    /// not do).
    pub(crate) fn ui_target(&mut self, device: &ID3D12Device, size: (u32, u32), format: DXGI_FORMAT) -> Option<(ID3D12Resource, DXGI_FORMAT)> {
        let ui_format = ui_format(format)?;
        if self.ui.as_ref().is_none_or(|u| (u.size, u.format) != (size, ui_format)) {
            let texture = ui_texture(device, size, ui_format)?;
            if let Some(old) = self.ui.replace(Ui { texture, size, format: ui_format }) {
                self.retired.push(old.texture);
                let excess = self.retired.len().saturating_sub(4);
                self.retired.drain(..excess);
            }
        }
        self.ui.as_ref().map(|u| (u.texture.clone(), u.format))
    }

    /// After the frame's list is sent and right before its present: the
    /// interface's texture of this frame registered with the swap chain
    /// (the swap chain lets go of it at each present), or none.
    pub(crate) fn before_present(&mut self, ui: Option<&ID3D12Resource>) {
        if ui.is_some() || self.ui_registered {
            self.register(ui);
        }
    }

    /// Before the swap chain's buffers are made again: the context is for
    /// one size, and nothing of the swap chain's may still name the old
    /// buffers or the interface's texture.
    pub(crate) fn before_resize(&mut self, size: (u32, u32)) {
        self.deactivate("the swap chain is resized", size);
        self.drop_generator();
        self.failed = None;
        self.wait_for_presents();
        self.ui = None;
        self.retired.clear();
    }

    /// Every five seconds: the frames made and the title's frames shown.
    fn report(&mut self) {
        if self.since.elapsed() < std::time::Duration::from_secs(5) {
            return;
        }
        let made = MADE.load(Ordering::Relaxed);
        let new = made - self.made;
        if self.active || new > 0 {
            tracing::info!(
                made = new,
                presented = self.presents,
                stale = self.stale,
                seconds = format_args!("{:.1}", self.since.elapsed().as_secs_f32()),
                "frame generation: frames made by FSR frame generation, and the title's frames presented"
            );
        }
        (self.since, self.presents, self.made, self.stale) = (std::time::Instant::now(), 0, made, 0);
    }
}

/// A frame-generation context for `key`, and the name of the version that
/// runs.
fn make_context(api: &'static Api, device: &ID3D12Device, key: Key) -> Result<(Generator, String), u32> {
    let mut version = CreateVersion { header: Header { ty: CREATE_VERSION, next: std::ptr::null_mut() }, version: VERSION };
    let mut backend = CreateBackendDx12 {
        header: Header { ty: ffx::CREATE_BACKEND_DX12, next: &mut version.header },
        device: device.as_raw(),
    };
    // Async support is always asked for, so that the setting can turn
    // the async queue on and off while running.
    let mut create = CreateFrameGeneration {
        header: Header { ty: CREATE, next: &mut backend.header },
        flags: key.flags & DEPTH_AND_MOTION | ASYNC_WORKLOAD_SUPPORT,
        display_size: Size { width: key.display.0, height: key.display.1 },
        max_render_size: key.render,
        back_buffer_format: ffx::surface_format(key.format),
    };
    let mut generator = Generator { context: Box::new(std::ptr::null_mut()), key };
    // SAFETY: the chain of structures lives through the call.
    let code = unsafe { (api.create)(&mut *generator.context, &mut create.header, std::ptr::null()) };
    if code != 0 || generator.context.is_null() {
        return Err(code);
    }
    let debug = GlobalDebug1 { header: Header { ty: GLOBAL_DEBUG1, next: std::ptr::null_mut() }, message: Some(ffx::message), level: DEBUG_WARNINGS };
    let mut query = ffx::QueryGetProviderVersion {
        header: Header { ty: ffx::QUERY_GET_PROVIDER_VERSION, next: std::ptr::null_mut() },
        version_id: 0,
        version_name: std::ptr::null(),
    };
    // SAFETY: our new context and plain structures.
    let name = unsafe {
        (api.configure)(&mut *generator.context, &debug.header);
        if (api.query)(&mut *generator.context, &mut query.header) == 0 && !query.version_name.is_null() {
            CStr::from_ptr(query.version_name).to_string_lossy().into_owned()
        } else {
            String::new()
        }
    };
    Ok((generator, name))
}

/// Makes and lets go a frame-generation context for frames of `display`
/// in `format`, rendered at most at `render`: the name of the version that
/// runs, or the library's code. For `crate::fsrcheck`.
pub(crate) fn try_context(api: &'static Api, device: &ID3D12Device, display: (u32, u32), format: DXGI_FORMAT, render: Size) -> Result<String, u32> {
    let (mut generator, name) = make_context(api, device, Key { display, format, render, flags: 0 })?;
    // SAFETY: our context, used for nothing.
    unsafe { (api.destroy)(&mut *generator.context, std::ptr::null()) };
    Ok(name)
}

impl Drop for Presenting {
    fn drop(&mut self) {
        WANTED.store(false, Ordering::Relaxed);
        crate::frame::GENERATING.store(1, Ordering::Relaxed);
        self.drop_generator();
        if self.ui_registered {
            self.register(None);
        }
        self.wait_for_presents();
        // SAFETY: our swap chain's context, not used after this; the swap
        // chain itself goes with its last reference.
        unsafe { (self.api.destroy)(&mut self.swap, std::ptr::null()) };
    }
}

/// The library's swap chain for `hwnd` (`desc`, made by `factory`), which
/// presents behind `queue`, and frame generation on it. The swap chain is
/// one reference of the caller's; the context holds another.
pub(crate) fn make_swap_chain(
    api: &'static Api,
    factory: &IDXGIFactory2,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Result<(IDXGISwapChain4, Presenting), u32> {
    let mut desc = *desc;
    let mut chain: *mut c_void = std::ptr::null_mut();
    let mut version = CreateVersion { header: Header { ty: SWAP_CHAIN_VERSION, next: std::ptr::null_mut() }, version: SWAP_CHAIN_API };
    let mut create = CreateSwapChainForHwnd {
        header: Header { ty: SWAP_CHAIN_FOR_HWND, next: &mut version.header },
        swap_chain: &mut chain,
        hwnd: hwnd.0,
        desc: &mut desc,
        fullscreen_desc: std::ptr::null_mut(),
        factory: factory.as_raw(),
        game_queue: queue.as_raw(),
    };
    let mut swap = std::ptr::null_mut();
    // SAFETY: the chain of structures lives through the call; the swap
    // chain comes back with a reference for us.
    let code = unsafe { (api.create)(&mut swap, &mut create.header, std::ptr::null()) };
    if code != 0 || swap.is_null() || chain.is_null() {
        if !swap.is_null() {
            // SAFETY: the context just made, not used again.
            unsafe { (api.destroy)(&mut swap, std::ptr::null()) };
        }
        *WHY_NOT.lock().unwrap_or_else(|e| e.into_inner()) = "the library's swap chain was not made";
        return Err(code);
    }
    // SAFETY: an IDXGISwapChain4 with a reference that is ours.
    let swap_chain = unsafe { IDXGISwapChain4::from_raw(chain) };
    tracing::info!(asked = format_args!("{}x", multiplier()), "frame generation is available: AMD's frame-generation swap chain presents");
    let presenting = Presenting {
        api,
        swap,
        chain,
        generator: None,
        failed: None,
        ui: None,
        retired: Vec::new(),
        ui_registered: false,
        frame_id: 0,
        active: false,
        shown: 0,
        reset: true,
        last: None,
        misses: 0,
        pacing: None,
        since: std::time::Instant::now(),
        presents: 0,
        made: 0,
        stale: 0,
        told_no_frames: false,
    };
    Ok((swap_chain, presenting))
}

#[cfg(test)]
mod tests {
    use super::reduced;

    #[test]
    fn the_size_frame_generation_works_at_keeps_the_screens_shape() {
        assert_eq!(reduced((3072, 1920), 1080), (1728, 1080));
        assert_eq!(reduced((3072, 1920), 900), (1440, 900));
        assert_eq!(reduced((3072, 1920), 720), (1152, 720));
        assert_eq!(reduced((3840, 2160), 1080), (1920, 1080));
        assert_eq!(reduced((2560, 1080), 720), (1708, 720));
        assert_eq!(reduced((1920, 1080), 1080), (1920, 1080), "no more lines than asked: as it is");
        assert_eq!(reduced((1280, 720), 900), (1280, 720));
        assert_eq!(reduced((3072, 1920), 0), (3072, 1920), "screen");
    }
}
