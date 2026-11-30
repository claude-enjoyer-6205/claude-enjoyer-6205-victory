//! Frame generation dispatched by us (`frame_gen_mode` `direct`): AMD's
//! frame-generation context alone, without its swap chain. We feed it,
//! dispatch it for the frame between two of the title's, and present both
//! frames on the system's swap chain from a presenting thread of ours.
//!
//! **Why.** With AMD's swap chain the title's rate fell from about 20 to
//! about 12.5 frames a second at any size (1728x1080 and 3072x1920 alike):
//! not the pixels but its present, which waits on our queue for its own
//! composition and pacing and holds each frame of ours.
//!
//! **A frame.** On the presenting thread of the title (`Host::present_planes`)
//! the title's frame is scaled, without its interface (hudless), into a
//! texture of ours of the swap chain's size (`real`), and its interface
//! plane, the settings menu and the graph go on a texture of their own
//! (`ui`), as with AMD's swap chain. Into the same list go the frame's
//! preparation (`ffxDispatchDescFrameGenerationPrepareV2`, from the depth,
//! motion vectors and camera taken where the title's upscaler runs,
//! [`super::capture`]) and, without async compute, the generation itself
//! (`ffxDispatchDescFrameGeneration`: the colour presented `real`, the made
//! frame into `made`, one frame). The library keeps the frame before (its
//! own copy of the last colour presented, its "previous interpolation
//! source"), so it is handed the current one alone. With async compute
//! (`frame_gen_async`, and a compute queue made) the generation is recorded
//! into a list of a compute queue of ours, which waits on our queue for the
//! frame's list (a fence) and runs beside the title's next frame; our queue
//! waits for it in turn before the next frame's preparation (the library
//! flips between two sets of its own textures at each preparation). Nothing
//! is presented on the title's thread: the frame goes to the presenting
//! thread ([`Job`]), and the title's thread goes on.
//!
//! **Presenting and pacing.** The presenting thread lays the interface over
//! the made frame and presents it, then lays it over the title's frame and
//! presents that ([`present_thread`]). Times are the performance counter's
//! (`QueryPerformanceCounter`). The made frame is aimed at the midpoint
//! between the title's last present and the predicted next one (half the
//! measured interval after the last, its spread taken off as the pacing
//! weighs it), the title's frame half the interval after the made one.
//! `frame_gen_pacing` says how ([`Pace`]): `default` sleeps and spins the
//! last millisecond, `power` only sleeps, `catchup` spins with a smaller
//! margin, follows the title's rate faster and holds the title's frame less
//! when behind. With `vsync` each present is aimed at a refresh of its own
//! ([`Vblank`]: DXGI's frame statistics where the swap chain gives them,
//! else a timer at the display's rate). The waits are on a condition
//! variable that a newer frame cuts short (its made frame dropped, the
//! title's presented at once); the title's thread never waits for them.
//! The made frame is dropped too when async compute has not made it within
//! half the interval. `VICTORY_FRAME_GEN_DIRECT_PACE=legacy` paces as at
//! first (the made frame at once, dropped when the title's frame comes
//! early); `VICTORY_FRAME_GEN_VSYNC_ALIGN=0` leaves the refreshes out.
//! `frame_gen_min_fps` stops making frames while the title's rate is below
//! it (resumed a tenth above it). The presenting thread is the only one that
//! presents while this runs; it is stopped (after the frame waiting, if any)
//! before anything else uses the swap chain: when frame generation goes off,
//! before a resize, and when the swap chain is made again.
//!
//! **More than one frame between** (`frame_generation` `3x`, `4x`). AMD's
//! frame generation makes the middle frame alone; the frames at the other
//! thirds or quarters are ours ([`super::warp`]), made by the presenting
//! thread right before each is shown, from the two pictures nearest in
//! time of the title's frame before (the slot of the job before, kept:
//! [`Job::before`]), AMD's frame and the title's frame now, along the
//! frame's motion (a texture of its own in each slot, written in the
//! frame's list after its preparation). The steady clock ticks a third or
//! a quarter of the interval, behind the times the card has the frames
//! ready, and a newer frame waiting cuts no tick short.
//!
//! **The depth and motion copies** the preparation reads (and perhaps the
//! generation on the compute queue) are not written again while a frame
//! that may still read them is held or its generation runs
//! ([`super::capture`]'s fenced ring).
//!
//! **HDR.** The made frame is told sRGB for 8- and 10-bit swap chains and
//! scRGB for 16-bit float ones; a swap chain in HDR10 (PQ) colours is not
//! told apart (the runtime does not set one).
//!
//! **Failures.** Any call of the library that fails is logged once and
//! turns frame generation off (frames are presented the plain way) until
//! the setting is turned to `none` and back, or the mode changes.
//!
//! The descriptor types are FidelityFX SDK 2.3.0's (`ffx_framegeneration.h`
//! of frame generation API 4.0.1): `FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION`
//! is the effect's sub-id `0x03`, and `FFX_FRAMEGENERATION_FLAG_NO_SWAPCHAIN_CONTEXT_NOTIFY`
//! (`1 << 3`) keeps the configure from looking for a swap chain (the SDK's
//! `ffx_provider_fsr3framegeneration.cpp` then only stores it). The
//! structures are those of [`super`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use super::{
    Api, CONFIGURE, Captured, ConfigureFrameGeneration, DEPTH_AND_MOTION, DISPATCH, DISPATCH_PREPARE_V2, DispatchFrameGeneration, Generator,
    Header, Key, MISSES, MOST_SHOWN_DIRECT, NO_SWAPCHAIN_CONTEXT_NOTIFY, PrepareV2, Rect, Resource, UI_STATE, WANTED, async_on, debug_flags, ffx,
    make_context, multiplier, take_sent, ui_format, ui_texture,
};
use super::warp::{self, Between, Picture};
use crate::host::{HostList, transition};

/// Host states of our textures between lists: `real` read by compute
/// programs, `made` written by them.
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

/// Sets of textures (`real`, `made`, `ui`, `flow`), used in turn: one
/// presented, one waiting to be, one written, and the ones of the frames
/// before the presented and the waiting ones (frames of ours between, at
/// `3x` and `4x`, read the title's frame before: [`warp`]). The frame
/// before the waiting one is the presented one unless a frame between
/// them was superseded: five at most.
const SLOTS: usize = 5;

/// The most lists the compute queue's generations go in (3 at first).
const MOST_COMPUTE_LISTS: usize = 6;

/// `FfxApiBackbufferTransferFunction`.
const TRANSFER_SRGB: u32 = 0;
const TRANSFER_SCRGB: u32 = 2;

// The counters of the line beside the frame-rate line ([`line`]).

/// The title's frames and made frames presented.
static REAL: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);
/// Made frames handed to the presenting thread and not shown: async
/// compute had not made it in time; the title's frame came early (the
/// earlier pacing alone); a newer frame of the title's was waiting.
static DROPPED_LATE: AtomicU64 = AtomicU64::new(0);
static DROPPED_EARLY: AtomicU64 = AtomicU64::new(0);
static DROPPED_NEWER: AtomicU64 = AtomicU64::new(0);
/// The title's frames replaced by a newer one before they were presented
/// (their made frames, if any, with them).
static SUPERSEDED: AtomicU64 = AtomicU64::new(0);
/// The title's frames presented without a made frame for `frame_gen_min_fps`.
static PAUSED: AtomicU64 = AtomicU64::new(0);
/// Frames of ours presented ([`warp`]; counted in [`MADE`] too), and
/// those made from the title's two frames alone, AMD's frame not being
/// made in time.
static OURS: AtomicU64 = AtomicU64::new(0);
static OURS_WITHOUT_MIDDLE: AtomicU64 = AtomicU64::new(0);
/// Ticks AMD's frame was shown at in place of a frame of ours (no frame
/// before: the first frame, or the library started afresh).
static MIDDLE_FOR_OURS: AtomicU64 = AtomicU64::new(0);
/// The gaps between presents: how many, their microseconds, the squares
/// of those (for the spread) and the longest.
static GAPS: AtomicU64 = AtomicU64::new(0);
static GAP_US: AtomicU64 = AtomicU64::new(0);
static GAP_US2: AtomicU64 = AtomicU64::new(0);
static GAP_MAX_US: AtomicU64 = AtomicU64::new(0);
/// Frames of `3x` and `4x` the card was waited for, and the microseconds
/// from their hand-over until it had them ready.
static READY: AtomicU64 = AtomicU64::new(0);
static READY_US: AtomicU64 = AtomicU64::new(0);
/// The presenting thread's waits (pacing, and for async compute), and
/// their microseconds.
static WAITS: AtomicU64 = AtomicU64::new(0);
static WAIT_US: AtomicU64 = AtomicU64::new(0);
/// Made frames presented, and their microseconds off the time they were
/// paced for (late or early).
static PACED: AtomicU64 = AtomicU64::new(0);
static PACE_OFF_US: AtomicU64 = AtomicU64::new(0);
/// Generations timed on the card, and their microseconds.
static TIMED: AtomicU64 = AtomicU64::new(0);
static TIMED_US: AtomicU64 = AtomicU64::new(0);
/// The title's thread at the hand-off (the slot taken, the frame handed
/// over, the compute queue's list): its passes, the microseconds in them,
/// and how many took more than [`HANDOFF_SLOW_US`]. It never waits for the
/// presenting thread or a present; these say whether that holds.
static HANDOFF: AtomicU64 = AtomicU64::new(0);
static HANDOFF_US: AtomicU64 = AtomicU64::new(0);
static HANDOFF_SLOW: AtomicU64 = AtomicU64::new(0);
const HANDOFF_SLOW_US: u64 = 200;
/// Made frames not generated because the compute queue's lists were all
/// still running (rather than the title's thread waiting for one).
static NO_COMPUTE_LIST: AtomicU64 = AtomicU64::new(0);
/// The presenting thread's presents: how many, the microseconds inside
/// `Present` (and the longest), and the microseconds it waited for a list
/// of its own to finish on our queue (behind the title's work there).
static PRESENTS: AtomicU64 = AtomicU64::new(0);
static PRESENT_US: AtomicU64 = AtomicU64::new(0);
static PRESENT_MAX_US: AtomicU64 = AtomicU64::new(0);
static LIST_WAIT_US: AtomicU64 = AtomicU64::new(0);
/// Frames whose list had our queue wait for the compute queue's last
/// generation on the card (not yet done when the list was sent), and
/// frames that needed no wait (done already: no cross-queue wait sent).
static QUEUE_WAITS: AtomicU64 = AtomicU64::new(0);
static QUEUE_WAITS_SKIPPED: AtomicU64 = AtomicU64::new(0);

/// Adds a pass of the title's thread at the hand-off, begun at `began`.
fn handoff_took(began: Instant) {
    let us = began.elapsed().as_micros() as u64;
    HANDOFF.fetch_add(1, Ordering::Relaxed);
    HANDOFF_US.fetch_add(us, Ordering::Relaxed);
    if us > HANDOFF_SLOW_US {
        HANDOFF_SLOW.fetch_add(1, Ordering::Relaxed);
    }
}

/// What [`line`] took of the counters since the start: the title's frames
/// and made frames presented, made frames dropped, generations timed on the
/// card and their microseconds.
static TOTAL: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The counters since the start, for `crate::fsrcheck`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Totals {
    pub(crate) real: u64,
    pub(crate) made: u64,
    pub(crate) dropped: u64,
    pub(crate) timed: u64,
    pub(crate) timed_us: u64,
}

/// [`Totals`] now: what [`line`] took, and what it has not taken yet.
pub(crate) fn totals() -> Totals {
    let now = |i: usize, counters: &[&AtomicU64]| TOTAL[i].load(Ordering::Relaxed) + counters.iter().map(|c| c.load(Ordering::Relaxed)).sum::<u64>();
    Totals {
        real: now(0, &[&REAL]),
        made: now(1, &[&MADE]),
        dropped: now(2, &[&DROPPED_LATE, &DROPPED_EARLY, &DROPPED_NEWER]),
        timed: now(3, &[&TIMED]),
        timed_us: now(4, &[&TIMED_US]),
    }
}

/// Beside the frame-rate line (`frames` the line is over): what frame
/// generation dispatched by us presented, dropped and waited, if it ran.
pub(crate) fn line(frames: f64) {
    let real = REAL.swap(0, Ordering::Relaxed);
    let made = MADE.swap(0, Ordering::Relaxed);
    let late = DROPPED_LATE.swap(0, Ordering::Relaxed);
    let early = DROPPED_EARLY.swap(0, Ordering::Relaxed);
    let newer = DROPPED_NEWER.swap(0, Ordering::Relaxed);
    let superseded = SUPERSEDED.swap(0, Ordering::Relaxed);
    let paused = PAUSED.swap(0, Ordering::Relaxed);
    let waits = WAITS.swap(0, Ordering::Relaxed);
    let wait_us = WAIT_US.swap(0, Ordering::Relaxed);
    let paced = PACED.swap(0, Ordering::Relaxed);
    let pace_off_us = PACE_OFF_US.swap(0, Ordering::Relaxed);
    let steady_set = STEADY_SET.swap(0, Ordering::Relaxed);
    let capture_new = CAPTURE_NEW.swap(0, Ordering::Relaxed);
    let capture_old = CAPTURE_OLD.swap(0, Ordering::Relaxed);
    let resets = RESETS.swap(0, Ordering::Relaxed);
    let timed = TIMED.swap(0, Ordering::Relaxed);
    let timed_us = TIMED_US.swap(0, Ordering::Relaxed);
    let not_taken = super::ring_full_taken();
    let handoff = HANDOFF.swap(0, Ordering::Relaxed);
    let handoff_us = HANDOFF_US.swap(0, Ordering::Relaxed);
    let handoff_slow = HANDOFF_SLOW.swap(0, Ordering::Relaxed);
    let no_list = NO_COMPUTE_LIST.swap(0, Ordering::Relaxed);
    let presents = PRESENTS.swap(0, Ordering::Relaxed);
    let present_us = PRESENT_US.swap(0, Ordering::Relaxed);
    let present_max_us = PRESENT_MAX_US.swap(0, Ordering::Relaxed);
    let list_wait_us = LIST_WAIT_US.swap(0, Ordering::Relaxed);
    let queue_waits = QUEUE_WAITS.swap(0, Ordering::Relaxed);
    let queue_skipped = QUEUE_WAITS_SKIPPED.swap(0, Ordering::Relaxed);
    let ours = OURS.swap(0, Ordering::Relaxed);
    let ours_without = OURS_WITHOUT_MIDDLE.swap(0, Ordering::Relaxed);
    let middle_for_ours = MIDDLE_FOR_OURS.swap(0, Ordering::Relaxed);
    let gaps = GAPS.swap(0, Ordering::Relaxed);
    let gap_us = GAP_US.swap(0, Ordering::Relaxed);
    let gap_us2 = GAP_US2.swap(0, Ordering::Relaxed);
    let gap_max_us = GAP_MAX_US.swap(0, Ordering::Relaxed);
    let ready = READY.swap(0, Ordering::Relaxed);
    let ready_us = READY_US.swap(0, Ordering::Relaxed);
    let dropped = late + early + newer;
    for (total, n) in TOTAL.iter().zip([real, made, dropped, timed, timed_us]) {
        total.fetch_add(n, Ordering::Relaxed);
    }
    if real + made + dropped + superseded == 0 {
        return;
    }
    let card = if timed > 0 {
        format!("{:.2} ms on the card per generation ({timed} timed)", timed_us as f64 / 1e3 / timed as f64)
    } else {
        "the generation not timed".to_owned()
    };
    let off = if paced > 0 { format!("{:.2} ms", pace_off_us as f64 / 1e3 / paced as f64) } else { "-".to_owned() };
    tracing::info!(
        "frame generation (direct): {real} of the title's frames and {made} made frames presented over {frames:.0} frames; \
         made frames dropped: {dropped} ({late} not made in time, {early} early, {newer} a newer frame waiting); \
         {superseded} of the title's frames superseded by newer ones; {paused} without a made frame (frame_gen_min_fps); \
         {not_taken} frames not taken (depth and motion copies all in use); made frames {off} off their time on average; \
         the steady clock set again {steady_set} times; \
         depth and motion: {capture_new} frames with their own, {capture_old} with a frame before's, {resets} preparations reset; \
         {card}; the presenting thread waited {waits} times, {:.1} ms",
        wait_us as f64 / 1e3
    );
    if gaps > 0 {
        let mean = gap_us as f64 / gaps as f64;
        let spread = (gap_us2 as f64 / gaps as f64 - mean * mean).max(0.0).sqrt();
        tracing::info!(
            "frame generation (direct), frames shown: {:.1} a second ({} presents, {:.2} ms apart on average, spread {:.2} ms, the longest gap {:.1} ms); \
             of the made frames {ours} were ours between AMD's and the title's ({ours_without} of them from the title's two alone, AMD's not made in time), \
             AMD's stood in for ours {middle_for_ours} times; the card had a frame ready {:.1} ms after its hand-over on average ({ready} waited for)",
            1e6 / mean.max(1.0),
            gaps + 1,
            mean / 1e3,
            spread / 1e3,
            gap_max_us as f64 / 1e3,
            ready_us as f64 / 1e3 / ready.max(1) as f64
        );
    }
    tracing::info!(
        "frame generation (direct), who waits: the title's thread at the hand-off {handoff} times, {:.2} ms in all, \
         {handoff_slow} of them over {HANDOFF_SLOW_US} us (it never waits for the presenting thread or a present); \
         {no_list} made frames left out for want of a free list of the compute queue; \
         the presenting thread inside Present {presents} times, {:.1} ms in all, the longest {:.2} ms; \
         it waited {:.1} ms for its own lists to run on our queue (behind the title's work); \
         our queue waited on the card for the compute queue's last generation before {queue_waits} frames' lists \
         ({queue_skipped} needed no wait)",
        handoff_us as f64 / 1e3,
        present_us as f64 / 1e3,
        present_max_us as f64 / 1e3,
        list_wait_us as f64 / 1e3
    );
}

/// `VICTORY_FRAME_GEN_TEARING`: `0` presents with sync interval 0 without
/// `DXGI_PRESENT_ALLOW_TEARING`; else, with `vsync` off and a swap chain
/// made to allow it, the presenting thread's presents may tear. Under
/// vkd3d-proton a present with sync interval 0 goes out in
/// `VK_PRESENT_MODE_IMMEDIATE_KHR` when it asks to tear, else in
/// `VK_PRESENT_MODE_MAILBOX_KHR` (each falling back to the other where the
/// surface lacks it); sync interval 1 or more is `VK_PRESENT_MODE_FIFO_KHR`.
/// Neither of the first two waits for the display.
fn tearing_wanted() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_FRAME_GEN_TEARING").as_deref() != Ok("0"))
}

/// Says (once, and again when it changes) how the presenting thread
/// presents: the swap chain's buffers and flags, the sync interval and
/// whether it asks to tear, and the present mode that gives.
fn tell_presents(swap: &IDXGISwapChain3, sync: u32, tear: bool) {
    static TOLD: AtomicU64 = AtomicU64::new(u64::MAX);
    let told = u64::from(sync) << 1 | u64::from(tear);
    if TOLD.swap(told, Ordering::Relaxed) == told {
        return;
    }
    // SAFETY: a plain query of our swap chain.
    let desc = unsafe { swap.GetDesc1() }.unwrap_or_default();
    let mode = if sync > 0 {
        "FIFO (each present waits for a refresh)"
    } else if tear {
        "IMMEDIATE (tears, never waits for the display)"
    } else {
        "MAILBOX (no tearing, never waits for the display)"
    };
    tracing::info!(
        buffers = desc.BufferCount,
        swap_effect = desc.SwapEffect.0,
        allow_tearing = desc.Flags & DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32 != 0,
        flags = format_args!("{:#x}", desc.Flags),
        sync_interval = sync,
        present_tearing = tear,
        "frame generation (direct): the presenting thread's presents; under vkd3d-proton {mode} (VICTORY_SWAP_BUFFERS, VICTORY_SWAP_TEARING, VICTORY_FRAME_GEN_TEARING)"
    );
}

/// The performance counter now (`QueryPerformanceCounter`), and its ticks
/// a second: the clock of the presenting thread's pacing and of DXGI's
/// frame statistics.
fn qpc() -> i64 {
    let mut t = 0;
    // SAFETY: a plain query into a local.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut t) };
    t
}

fn qpc_hz() -> i64 {
    static HZ: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *HZ.get_or_init(|| {
        let mut f = 0;
        // SAFETY: as above.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut f) };
        f.max(1)
    })
}

fn ticks_of_ms(ms: f64) -> i64 {
    (ms * qpc_hz() as f64 / 1e3) as i64
}

fn duration_of_ticks(ticks: i64) -> Duration {
    Duration::from_nanos((ticks.max(0) as u128 * 1_000_000_000 / qpc_hz() as u128) as u64)
}

/// `VICTORY_FRAME_GEN_DIRECT_PACE`: `legacy` paces as at first (the made
/// frame at once, the title's half the interval after it, the made frame
/// dropped when the title's comes early); `midpoint` the made frame at the
/// midpoint between the title's last present and the predicted next one,
/// each title's frame half an interval after its made one; unset or
/// `steady`, a clock of our own ([`Steady`]).
fn midpoint_pacing() -> bool {
    pace_kind() != 0
}

/// Whether the presents follow a clock of our own ([`Steady`]).
fn steady_pacing() -> bool {
    pace_kind() == 2
}

/// 0 `legacy`, 1 `midpoint`, 2 `steady` (the default).
fn pace_kind() -> u8 {
    static KIND: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *KIND.get_or_init(|| {
        let kind = match std::env::var("VICTORY_FRAME_GEN_DIRECT_PACE").as_deref() {
            Ok("legacy") => 0,
            Ok("midpoint") => 1,
            _ => 2,
        };
        tracing::info!(
            "frame generation (direct): {} (VICTORY_FRAME_GEN_DIRECT_PACE)",
            [
                "the earlier pacing",
                "the made frame at the midpoint between the title's presents",
                "a steady clock of our own, a cushion behind the title's frames"
            ][usize::from(kind)]
        );
        kind
    })
}

/// The steady pacing's cushion, as a share of the title's interval
/// (`VICTORY_FRAME_GEN_CUSHION`, in percent, 0 to 75): how far behind the
/// title's frames our clock runs. A frame of the title's up to that late
/// costs no uneven gap; each percent is that much more delay to the eye.
/// Unset: 30 (15 with `catchup`), whatever `shown` (frames for each of the
/// title's). With more than one frame between (`3x`, `4x`) it is behind
/// the times the card has the frames ready, and 15 was tried first, the
/// title's frame being the last of its ticks already: at 24 frames a
/// second rendered the gaps between presents were then 3.4 ms off their
/// 13.6 ms on average at `3x` (a gap of two ticks most seconds) and
/// 1.2 ms off 10.3 ms at `4x`; with 30, 0.6 ms at both (45: no better).
fn cushion(catchup: bool, shown: u32) -> f64 {
    static SET: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    let set = *SET.get_or_init(|| {
        std::env::var("VICTORY_FRAME_GEN_CUSHION")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 75.0) / 100.0)
    });
    let _ = shown;
    set.unwrap_or(if catchup { 0.15 } else { 0.3 })
}

/// The steady pacing (`VICTORY_FRAME_GEN_DIRECT_PACE` unset or `steady`):
/// presents follow a clock of our own, not the times the title's frames
/// came. With a made frame between two of the title's, the clock ticks at
/// half the title's running interval: the made frame at a tick, the
/// title's frame at the next. The clock runs a cushion ([`cushion`])
/// behind the title's frames and is pulled toward each frame's own time by
/// a share of how far off it is ([`Steady::place`]), so a frame that comes
/// a little late or early moves the presents by that share, spread over
/// the frames after it, and not all of it into one gap (the midpoint
/// pacing aimed the made frame at the title's last present plus half an
/// interval, so a late frame made one long gap and moved every present
/// after it). A frame more than an interval off the clock (a load, a
/// hitch) sets it again from that frame.
#[derive(Default)]
struct Steady {
    /// When the next made frame is due (performance counter); none before
    /// the first or after the clock was set again.
    next: Option<i64>,
}

impl Steady {
    /// Where the made frame of a title's frame that came at `arrived` goes,
    /// and whether the clock was set again: the clock's tick `next`, pulled
    /// toward `arrived + cushion` by `gain`; that time itself with no tick,
    /// or one more than `mean` off it. Pure, for testing.
    ///
    /// The tick is kept between the frame's own time and one and a half
    /// cushions after it: no earlier than the frame is there, and late
    /// enough behind it at most that the title's frame, a tick (half an
    /// interval) after the made one, is shown before the next title's frame
    /// comes (else the made frame were dropped for it).
    fn place(next: Option<i64>, arrived: i64, mean: i64, cushion: i64, gain: f64) -> (i64, bool) {
        let wanted = arrived + cushion;
        let (at, set) = match next {
            Some(tick) if (wanted - tick).abs() <= mean => (tick + ((wanted - tick) as f64 * gain) as i64, false),
            _ => (wanted, true),
        };
        (at.clamp(arrived, arrived + cushion + cushion / 2), set)
    }
}

/// Times the steady pacing set its clock again (a load, a hitch, a
/// frame more than an interval off it).
static STEADY_SET: AtomicU64 = AtomicU64::new(0);

/// Frames presented with a new capture of the title's depth and motion
/// (taken at the frame's upscale, its list sent), with the capture of a
/// frame before (none new sent by the present), and preparations that
/// started the library afresh (a reset: the made frame is then little more
/// than a copy of the frame before, which shows as a judder).
static CAPTURE_NEW: AtomicU64 = AtomicU64::new(0);
static CAPTURE_OLD: AtomicU64 = AtomicU64::new(0);
static RESETS: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_FRAME_GEN_VSYNC_ALIGN`: `0` leaves the presents where the
/// pacing puts them with `vsync` on; else each is aimed at a refresh of
/// its own.
fn vsync_align() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_FRAME_GEN_VSYNC_ALIGN").as_deref() != Ok("0");
        tracing::info!(aligned = on, "frame generation (direct): with vsync, presents aimed at refreshes of their own (VICTORY_FRAME_GEN_VSYNC_ALIGN)");
        on
    })
}

/// The `vsync` setting.
fn vsync() -> bool {
    static VSYNC: victory_settings::Cached = victory_settings::Cached::new();
    VSYNC.get("VICTORY_VSYNC", |v| u64::from(v == Some("1"))) != 0
}

/// How the presenting thread paces, from `frame_gen_pacing` (read at each
/// frame): `default` sleeps and spins the last millisecond; `power` only
/// sleeps (aiming a little earlier, as a sleep ends late); `catchup` spins
/// with a smaller margin, follows the title's rate faster, weighs how much
/// it varies more and holds the title's frame less when behind.
#[derive(Clone, Copy, Debug)]
struct Pace {
    spin: bool,
    /// Ticks each present is aimed ahead of its time.
    margin: i64,
    /// How much of the interval's spread is taken off it.
    variance: f64,
    /// The weight of a new interval in the running one.
    weight: f32,
    catchup: bool,
    midpoint: bool,
    /// A clock of our own ([`Steady`]).
    steady: bool,
    /// The share of a frame's distance from the steady clock it is pulled
    /// by ([`Steady::place`]).
    gain: f64,
    /// Presents aimed at refreshes (`vsync` on, and the switch).
    align: bool,
}

impl Pace {
    fn now() -> Pace {
        let mode = super::pacing();
        let (spin, margin_ms, variance, weight, gain) = match mode {
            1 => (false, 1.0, 0.1, 0.2, 0.1),
            2 => (true, 0.05, 0.3, 0.3, 0.25),
            _ => (true, 0.2, 0.1, 0.2, 0.1),
        };
        let pace = Pace {
            spin,
            margin: ticks_of_ms(margin_ms),
            variance,
            weight,
            catchup: mode == 2,
            midpoint: midpoint_pacing(),
            steady: steady_pacing(),
            gain,
            align: vsync() && vsync_align(),
        };
        static TOLD: AtomicU64 = AtomicU64::new(u64::MAX);
        let told = mode << 2 | u64::from(pace.midpoint) << 1 | u64::from(pace.align);
        if TOLD.swap(told, Ordering::Relaxed) != told {
            tracing::info!(
                pacing = ["default", "power", "catchup"][mode.min(2) as usize],
                spin = pace.spin,
                margin_ms,
                variance,
                midpoint = pace.midpoint,
                vsync_aligned = pace.align,
                "frame generation (direct): the presenting thread's pacing"
            );
        }
        pace
    }
}

/// Waits until the performance counter reaches `target`, or a newer frame
/// is waiting (or the thread is to stop): whether the time came. Sleeps,
/// and spins the last millisecond if `spin`.
fn wait_until(shared: &Shared, target: i64, spin: bool) -> bool {
    wait_for_tick(shared, target, spin, true)
}

/// As [`wait_until`]; with `newer_cuts` false a newer frame waiting does
/// not cut the wait short (the ticks of `3x` and `4x`, whose last, the
/// title's frame, comes about when the next frame does: that one waits
/// its turn).
fn wait_for_tick(shared: &Shared, target: i64, spin: bool, newer_cuts: bool) -> bool {
    let window = if spin { ticks_of_ms(1.0) } else { 0 };
    let started = qpc();
    let mut waited = false;
    let mut state = lock(&shared.state);
    let reached = loop {
        if newer_cuts && state.pending.is_some() || state.quit {
            break false;
        }
        let now = qpc();
        if now >= target {
            break true;
        }
        waited = true;
        let left = target - now;
        if left > window {
            state = shared.moved.wait_timeout(state, duration_of_ticks(left - window)).unwrap_or_else(|e| e.into_inner()).0;
        } else {
            drop(state);
            std::thread::yield_now();
            state = lock(&shared.state);
        }
    };
    drop(state);
    if waited {
        WAITS.fetch_add(1, Ordering::Relaxed);
        WAIT_US.fetch_add((qpc() - started).max(0) as u64 * 1_000_000 / qpc_hz() as u64, Ordering::Relaxed);
    }
    reached
}

/// The display's refreshes, for presents aimed at them with vsync: their
/// period, and the time of one of them, from DXGI's frame statistics where
/// the swap chain gives them (`SyncQPCTime`), else from a present that
/// waited for the display (returned at a refresh), else the first present
/// (any phase: the presents are still a refresh apart).
struct Vblank {
    period: i64,
    anchor: Option<i64>,
    /// Frame statistics given (`None`: not asked yet), and the last.
    stats: Option<bool>,
    last_stats: Option<(u32, i64)>,
}

impl Vblank {
    fn new() -> Vblank {
        Vblank { period: qpc_hz() / crate::frame::display_rate().max(1) as i64, anchor: None, stats: None, last_stats: None }
    }

    /// Where a present aimed at a refresh goes before it: half a period, so
    /// that the copy and the present are done by then.
    fn lead(&self) -> i64 {
        self.period / 2
    }

    /// After a present with `sync` (called at `before`, returned at
    /// `after`).
    fn note(&mut self, swap: &IDXGISwapChain3, before: i64, after: i64, sync: bool) {
        if !sync {
            return;
        }
        if self.stats != Some(false) {
            let mut stats = DXGI_FRAME_STATISTICS::default();
            // SAFETY: our swap chain (used by this thread alone) and a local.
            let given = unsafe { swap.GetFrameStatistics(&mut stats) }.is_ok() && stats.SyncQPCTime > 0;
            if given {
                if let Some((count, at)) = self.last_stats
                    && stats.SyncRefreshCount > count
                    && stats.SyncQPCTime > at
                {
                    let period = (stats.SyncQPCTime - at) / i64::from(stats.SyncRefreshCount - count);
                    // (Within a quarter of the display's rate.)
                    if (period - self.period).abs() < self.period / 4 {
                        self.period = period;
                    }
                }
                self.last_stats = Some((stats.SyncRefreshCount, stats.SyncQPCTime));
                self.anchor = Some(stats.SyncQPCTime);
            }
            if self.stats.is_none() || self.stats == Some(true) && !given {
                tracing::info!(
                    given,
                    period_ms = self.period as f64 * 1e3 / qpc_hz() as f64,
                    "frame generation (direct): the display's refreshes from {}",
                    if given { "DXGI's frame statistics" } else { "a timer at the display's rate (no frame statistics)" }
                );
            }
            self.stats = Some(given);
            if given {
                return;
            }
        }
        if after - before > self.period / 3 || self.anchor.is_none() {
            self.anchor = Some(after);
        }
    }

    /// The refresh nearest `t`, at least half a period after `after`; none
    /// before any present.
    fn snap(&self, t: i64, after: Option<i64>) -> Option<i64> {
        let (anchor, p) = (self.anchor?, self.period.max(1));
        let k = ((t - anchor) as f64 / p as f64).round() as i64;
        let mut v = anchor + k * p;
        if let Some(a) = after
            && v < a + p / 2
        {
            v += (a + p / 2 - v + p - 1) / p * p;
        }
        Some(v)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A frame for the presenting thread.
struct Job {
    slot: usize,
    /// A made frame to show before it.
    made: bool,
    /// The interface's texture to lay over both.
    ui: bool,
    /// The value of the compute fence the made frame is done at; 0: made
    /// on our queue, before the frame's list ends.
    compute: u64,
    /// The interval between the title's frames to pace by (measured, its
    /// spread taken off as the pacing says), in performance-counter ticks.
    interval: i64,
    /// The running interval itself, nothing taken off (the steady
    /// pacing's clock ticks at half of it).
    mean: i64,
    /// When the frame was handed over (performance counter).
    arrived: i64,
    /// Frames shown for each of the title's (2 to 4).
    shown: u32,
    /// AMD's frame was asked for (not with `VICTORY_FRAME_GEN_OURS_ALONE`
    /// at `3x` and `4x`).
    middle: bool,
    /// The slot of the title's frame before, where this slot's flow says
    /// how the picture moved from it (frames of ours between: [`warp`]).
    before: Option<usize>,
    /// The picture's part of the flow texture.
    render: (u32, u32),
    /// The value of our queue's fence the frame's list is done at.
    frame: u64,
}

#[derive(Default)]
struct State {
    pending: Option<Job>,
    /// The slot being presented, and the slot of the frame before it, if
    /// its frames between read that.
    current: Option<usize>,
    current_before: Option<usize>,
    /// Stop once nothing is pending.
    quit: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    moved: Condvar,
}

/// A set of our textures.
struct Slot {
    /// The title's frame scaled, without the interface; in [`READ`].
    real: ID3D12Resource,
    /// The made frame; in [`WRITE`].
    made: ID3D12Resource,
    /// The interface; in [`UI_STATE`].
    ui: ID3D12Resource,
    /// How the picture moved to this frame ([`warp::record_flow`]); in
    /// [`READ`].
    flow: ID3D12Resource,
    /// Its last generation's timestamps, until read: on the compute queue
    /// or ours, the fence value they are done at, and the ticks a second.
    stamp: Option<(bool, u64, u64)>,
}

/// A command list of ours and the fence value it was last done at.
struct OwnList {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    done_at: u64,
}

fn own_list(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) -> windows::core::Result<OwnList> {
    // SAFETY: plain object creation.
    unsafe {
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None)?;
        list.Close()?;
        Ok(OwnList { allocator, list, done_at: 0 })
    }
}

/// Whether a wake of [`wait_fence`] is believed only once the fence itself
/// has reached the value (on by default; `VICTORY_FRAME_GEN_FENCE_RECHECK=0`:
/// any wake counts, as before).
///
/// Why: the presenting thread waits for the compute queue's generation with
/// a limit ([`Rig::wait_compute`]: half an interval). When that runs out,
/// its ask stays with the fence, and the event is set later, when nobody
/// waits: the next wait on the same event that has to wait at all returns
/// at once, whatever it waits for. Where that is the rig's last wait
/// ([`Rig`]'s drop, when frame generation goes inactive), the texture the
/// interface is laid over frames in and the thread's lists are let go
/// while its last list is still to run on the card: a program of ours
/// storing into memory that is gone. The device losses of 2026-11-27 21:10
/// and 2026-11-28 05:10, 05:21 and 05:30 were GPU write faults from the
/// texture pipe at the first megabyte of a 2 MiB-aligned block, the one
/// with a log (lk-mi3) within 30 ms of "inactive (the title's frames
/// stopped going through its upscaler)" and with a made frame "not made in
/// time" in the half second before; all in runs with frame generation on
/// (15 of 394 kept runs; none in the others).
fn fence_recheck() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FRAME_GEN_FENCE_RECHECK").is_none_or(|v| v != "0"))
}

/// Wakes of [`wait_fence`] with the fence short of the value (an earlier
/// wait's ask that outlived it), and waits that ran out, since the start.
static STALE_WAKES: AtomicU64 = AtomicU64::new(0);
static WAITS_RUN_OUT: AtomicU64 = AtomicU64::new(0);

/// The wait of [`wait_fence`], over what it asks of the system: `reached`
/// (the fence is at the value), `arm` (the event is set when it gets
/// there; whether that was taken), `wait` (waits for the event at most so
/// long; whether it was set). With `recheck` a wake short of the value is
/// waited over again, within `limit` in all.
fn wait_reached(
    mut reached: impl FnMut() -> bool,
    mut arm: impl FnMut() -> bool,
    mut wait: impl FnMut(Duration) -> bool,
    limit: Duration,
    recheck: bool,
) -> bool {
    if reached() {
        return true;
    }
    let started = Instant::now();
    // Asked once: the ask stands until the fence is there, and a second one
    // for the same value would set the event twice, the second time for
    // the next wait (run loss-fg1: a wake short of its value every frame
    // from the first one on).
    if !arm() {
        return reached();
    }
    loop {
        let woke = wait(limit.saturating_sub(started.elapsed()));
        if reached() {
            return true;
        }
        if !woke {
            WAITS_RUN_OUT.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        // Set by an ask this wait did not make.
        let n = STALE_WAKES.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(
                since_start = n,
                recheck,
                "frame generation (direct): a fence wait was woken short of its value (an earlier wait's ask that outlived it); VICTORY_FRAME_GEN_FENCE_RECHECK=0 takes such a wake for the fence, as before"
            );
            crate::host::trail_own(|| format!("frame generation (direct): a fence wait woken short of its value, {n} since the start (recheck {recheck})"));
        }
        if !recheck {
            return true;
        }
    }
}

/// Waits (at most `limit`) until `fence` reaches `value`; whether it did
/// ([`fence_recheck`]).
fn wait_fence(fence: &ID3D12Fence, event: HANDLE, value: u64, limit: Duration) -> bool {
    // SAFETY: our fence and event.
    unsafe {
        wait_reached(
            || fence.GetCompletedValue() >= value,
            || fence.SetEventOnCompletion(value, event).is_ok(),
            |left| WaitForSingleObject(event, left.as_millis().min(u128::from(u32::MAX - 1)) as u32) == WAIT_OBJECT_0,
            limit,
            fence_recheck(),
        )
    }
}

/// The compute queue the generation runs on with async compute.
struct Compute {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    value: u64,
    lists: Vec<OwnList>,
    next: usize,
    ticks: u64,
}

/// The timestamps around each generation.
struct Stamps {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
}

/// What the presenting thread works with: moved to it.
struct Rig {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    swap: IDXGISwapChain3,
    /// Each slot's `real`, `made`, `ui` and `flow`.
    slots: Vec<[ID3D12Resource; 4]>,
    size: (u32, u32),
    /// The texture the interface is laid over a frame in ([`WRITE`]).
    lay: ID3D12Resource,
    /// The texture a frame of ours is made in ([`WRITE`]; [`warp`]).
    ours: ID3D12Resource,
    /// When the last frame was presented (performance counter).
    shown_at: Option<i64>,
    lists: Vec<OwnList>,
    next: usize,
    fence: ID3D12Fence,
    value: u64,
    event: HANDLE,
    compute: Option<ID3D12Fence>,
    /// Our queue's fence of the frames' lists ([`Job::frame`]).
    frames: ID3D12Fence,
    vblank: Vblank,
    /// The swap chain was made to allow tearing, and the switch lets the
    /// presents ask for it (with `vsync` off).
    tearing: bool,
}

// SAFETY: D3D12 and DXGI objects are free-threaded; the swap chain is
// used by the presenting thread alone while it runs; the event is the
// rig's own.
unsafe impl Send for Rig {}

impl Rig {
    /// Presents slot `slot`'s title's frame (`what` none), AMD's made
    /// frame or a frame of ours made here from two pictures (`frame_before`: the
    /// slot of the title's frame before; `render`: the picture's part of
    /// the slot's flow), with the interface laid over it if `ui`. When it
    /// was presented (the performance counter right before the present),
    /// if it was.
    fn show(&mut self, slot: usize, what: Option<Between>, frame_before: Option<usize>, render: (u32, u32), ui: bool) -> Option<i64> {
        let sync = u32::from(vsync());
        let tear = sync == 0 && self.tearing;
        tell_presents(&self.swap, sync, tear);
        let [real, made_frame, ui_texture, flow] = &self.slots[slot];
        let (source, state) = match what {
            None => (real, READ),
            Some(Between::Middle) => (made_frame, WRITE),
            Some(Between::Ours { .. }) => (&self.ours, WRITE),
        };
        let n = self.lists.len();
        let i = self.next;
        self.next = (self.next + 1) % n;
        let list_wait = Instant::now();
        let finished = wait_fence(&self.fence, self.event, self.lists[i].done_at, Duration::from_secs(2));
        LIST_WAIT_US.fetch_add(list_wait.elapsed().as_micros() as u64, Ordering::Relaxed);
        if !finished {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!("frame generation (direct): a list of the presenting thread did not finish"));
            return None;
        }
        const SOURCE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_SOURCE;
        const DEST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_DEST;
        const PRESENT: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PRESENT;
        // SAFETY: our swap chain (no other thread presents while this one
        // runs), our list (its last run finished) and live textures in the
        // states named.
        unsafe {
            let index = self.swap.GetCurrentBackBufferIndex();
            let Ok(back) = self.swap.GetBuffer::<ID3D12Resource>(index) else { return None };
            let own = &self.lists[i];
            if own.allocator.Reset().is_err() || own.list.Reset(&own.allocator, None).is_err() {
                return None;
            }
            let list = &own.list;
            if let Some(Between::Ours { from, to, t }) = what {
                // The frame of ours, from its two pictures (AMD's frame
                // read by the program for it, then as it rests).
                let picture = |p: Picture| match p {
                    Picture::Before => frame_before.map(|b| &self.slots[b][0]),
                    Picture::Middle => Some(made_frame),
                    Picture::Now => Some(real),
                };
                let (Some(first), Some(second)) = (picture(from), picture(to)) else { return None };
                let middle = [from, to].contains(&Picture::Middle);
                if middle {
                    list.ResourceBarrier(&[transition(made_frame, WRITE, READ)]);
                }
                let made = warp::record_warp(&self.device, list, (first, from), (second, to), t, (flow, render), &self.ours, self.size);
                if middle {
                    list.ResourceBarrier(&[transition(made_frame, READ, WRITE)]);
                }
                if !made {
                    let _ = list.Close();
                    return None;
                }
            }
            let mut pre = vec![transition(&back, PRESENT, DEST)];
            if state != READ {
                pre.push(transition(source, state, READ));
            }
            let mut laid = false;
            if ui {
                pre.push(transition(ui_texture, UI_STATE, READ));
                list.ResourceBarrier(&pre);
                let over = crate::upscale::Overlay { texture: ui_texture.clone(), state: READ.0 as u32, source: None };
                laid = crate::upscale::lay_over(&self.device, list, source, &over, &self.lay, self.size);
                list.ResourceBarrier(&[transition(ui_texture, READ, UI_STATE)]);
            } else {
                list.ResourceBarrier(&pre);
            }
            if laid {
                list.ResourceBarrier(&[transition(&self.lay, WRITE, SOURCE)]);
                list.CopyResource(&back, &self.lay);
                list.ResourceBarrier(&[transition(&self.lay, SOURCE, WRITE)]);
            } else {
                list.ResourceBarrier(&[transition(source, READ, SOURCE)]);
                list.CopyResource(&back, source);
                list.ResourceBarrier(&[transition(source, SOURCE, READ)]);
            }
            let mut post = vec![transition(&back, DEST, PRESENT)];
            if state != READ {
                post.push(transition(source, READ, state));
            }
            list.ResourceBarrier(&post);
            if list.Close().is_err() {
                return None;
            }
            let Ok(run) = list.cast::<ID3D12CommandList>() else { return None };
            // With the GPU pass timing, a stamp before and after.
            match crate::host::passes::around("frame generation: the frame shown, composed and copied") {
                Some([before, after]) => self.queue.ExecuteCommandLists(&[Some(before), Some(run), Some(after)]),
                None => self.queue.ExecuteCommandLists(&[Some(run)]),
            }
            self.value += 1;
            let _ = self.queue.Signal(&self.fence, self.value);
            self.lists[i].done_at = self.value;
            let before = qpc();
            let presented = self.swap.Present(sync, if tear { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) });
            let inside = (qpc() - before).max(0) as u64 * 1_000_000 / qpc_hz() as u64;
            PRESENTS.fetch_add(1, Ordering::Relaxed);
            PRESENT_US.fetch_add(inside, Ordering::Relaxed);
            PRESENT_MAX_US.fetch_max(inside, Ordering::Relaxed);
            if presented.is_err() {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| tracing::warn!(error = %presented, "frame generation (direct): a present failed"));
                return None;
            }
            let swap = self.swap.clone();
            self.vblank.note(&swap, before, qpc(), sync != 0);
            // The gap since the frame shown before (not over a second: a
            // load or the title held).
            if let Some(last) = self.shown_at.replace(before) {
                let us = (before - last).max(0) as u64 * 1_000_000 / qpc_hz() as u64;
                if us < 1_000_000 {
                    GAPS.fetch_add(1, Ordering::Relaxed);
                    GAP_US.fetch_add(us, Ordering::Relaxed);
                    GAP_US2.fetch_add(us * us, Ordering::Relaxed);
                    GAP_MAX_US.fetch_max(us, Ordering::Relaxed);
                }
            }
            Some(before)
        }
    }

    /// Waits (at most `limit`) until the card has run the list of the
    /// title's frame done at `value` of our queue's fence.
    fn wait_frame(&self, value: u64, limit: Duration) -> bool {
        // SAFETY: a fence of ours.
        if unsafe { self.frames.GetCompletedValue() } >= value {
            return true;
        }
        let started = Instant::now();
        let done = wait_fence(&self.frames, self.event, value, limit);
        WAITS.fetch_add(1, Ordering::Relaxed);
        WAIT_US.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        done
    }

    /// Waits (at most `limit`) for the compute fence to reach `value`.
    fn wait_compute(&self, value: u64, limit: Duration) -> bool {
        let Some(fence) = &self.compute else { return true };
        // SAFETY: a fence of ours.
        if unsafe { fence.GetCompletedValue() } >= value {
            return true;
        }
        let started = Instant::now();
        let done = wait_fence(fence, self.event, value, limit);
        WAITS.fetch_add(1, Ordering::Relaxed);
        WAIT_US.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        done
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // Its lists finished before the event, the lists and the texture
        // they store into go.
        let done = wait_fence(&self.fence, self.event, self.value, Duration::from_secs(2));
        crate::host::trail_own(|| {
            format!(
                "frame generation (direct): the presenting thread's lists and its texture let go; its last list (fence value {}) had {}",
                self.value,
                if done { "run" } else { "NOT run after 2 s: they are kept instead" }
            )
        });
        if !done && fence_recheck() {
            // Still to run, for all we know: what it names is never let go
            // (a reference each, kept).
            std::mem::forget(self.lay.clone());
            for own in &self.lists {
                std::mem::forget((own.allocator.clone(), own.list.clone()));
            }
        }
        // SAFETY: the rig's own event, not used after this.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

/// The presenting thread: presents each frame given, the made one first,
/// paced; until told to quit and nothing is pending.
///
/// **Pacing** (`midpoint`, the default): the made frame between the
/// title's frames N-1 and N is aimed at the midpoint between the present of
/// N-1 and the predicted present of N (half the interval after N-1's
/// present, but no more than half an interval after N came), the title's
/// frame N half the interval after the made one (with `catchup`, when
/// behind, as early as a quarter of it, so as to get back to the title's
/// own times). With vsync each is aimed at a refresh of its own. A newer
/// frame waiting cuts a wait short: its made frame dropped, the title's
/// frame presented at once.
fn present_thread(mut rig: Rig, shared: Arc<Shared>) {
    crate::cores::keep_on_fast_cores("victory-framegen-present");
    // The title's last frame presented (performance counter), and the
    // refresh it was aimed at with vsync.
    let mut last_real: Option<i64> = None;
    let mut last_vblank: Option<i64> = None;
    let mut steady = Steady::default();
    loop {
        let job = {
            let mut state = lock(&shared.state);
            loop {
                if let Some(job) = state.pending.take() {
                    state.current = Some(job.slot);
                    state.current_before = job.before;
                    break job;
                }
                if state.quit {
                    return;
                }
                state = shared.moved.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let pace = Pace::now();
        let half = job.interval / 2;
        let mut made_at = None;
        let mut made_vblank = None;
        if job.made && (job.shown > 2 || ready_clock()) && pace.steady {
            // More than one frame between (`3x`, `4x`): the clock ticks a
            // third or a quarter of the interval; AMD's frame at the
            // middle tick (`4x`), frames of ours at the others
            // ([`warp::between`]), the title's frame at the last. A newer
            // frame waiting cuts no wait short here: the title's frame is
            // shown two thirds or three quarters of an interval and the
            // cushion after it came, about when the next one comes, which
            // waits its turn (its first tick is one after this frame's
            // last).
            //
            // The clock follows the times the card has the frames ready
            // (the title's frame run, AMD's frame made behind it), not
            // the times they were handed over: nothing of a frame can be
            // shown before, and with the first tick a fifth of an interval
            // after the hand-over the card was often not done (at 25
            // frames a second rendered, AMD's frame not made in time for
            // 21 to 36 of 60 frames of ours, and the gaps between presents
            // 4 to 5 ms off their 10 ms).
            let interval = duration_of_ticks(job.mean);
            let middle_ready = (job.middle && job.compute != 0).then(|| rig.wait_compute(job.compute, interval));
            let frame_ready = rig.wait_frame(job.frame, if middle_ready == Some(true) { Duration::ZERO } else { interval });
            let ready = qpc();
            READY.fetch_add(1, Ordering::Relaxed);
            READY_US.fetch_add((ready - job.arrived).max(0) as u64 * 1_000_000 / qpc_hz() as u64, Ordering::Relaxed);
            let _ = frame_ready;
            let k = i64::from(job.shown);
            let mut tick = (job.mean / k).max(1);
            if pace.align {
                let period = rig.vblank.period.max(1);
                tick = ((tick as f64 / period as f64).round().max(1.0) as i64) * period;
            }
            let room = (cushion(pace.catchup, job.shown) * job.mean as f64) as i64;
            let (at, set) = Steady::place(steady.next, ready, job.mean, room, pace.gain);
            if set {
                STEADY_SET.fetch_add(1, Ordering::Relaxed);
            }
            let mut shown_last: Option<i64> = None;
            let mut vblank_last = last_vblank;
            for i in 1..job.shown {
                let mut aim = at + i64::from(i - 1) * tick;
                if let Some(shown) = shown_last {
                    aim = aim.max(shown + tick / 2);
                }
                let mut vblank = None;
                if pace.align
                    && let Some(v) = rig.vblank.snap(aim, vblank_last)
                {
                    vblank = Some(v);
                    aim = v - rig.vblank.lead();
                }
                if !wait_for_tick(&shared, aim - pace.margin, pace.spin, false) {
                    // (Told to stop.)
                    break;
                }
                let have_middle = job.middle && middle_ready.unwrap_or(true);
                let Some(what) = warp::between(i, job.shown, job.before.is_some(), have_middle, !job.middle) else {
                    DROPPED_LATE.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                if ![0, if matches!(what, Between::Middle) { 2 } else { 1 }].contains(&only()) {
                    continue;
                }
                if let Some(shown) = rig.show(job.slot, Some(what), job.before, job.render, job.ui) {
                    MADE.fetch_add(1, Ordering::Relaxed);
                    crate::fgstat::note_shown_frames(1);
                    PACED.fetch_add(1, Ordering::Relaxed);
                    PACE_OFF_US.fetch_add((shown - aim).unsigned_abs() * 1_000_000 / qpc_hz() as u64, Ordering::Relaxed);
                    match what {
                        Between::Ours { from, to, .. } => {
                            OURS.fetch_add(1, Ordering::Relaxed);
                            if job.middle && (from, to) == (Picture::Before, Picture::Now) {
                                OURS_WITHOUT_MIDDLE.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        Between::Middle if 2 * i != job.shown => {
                            MIDDLE_FOR_OURS.fetch_add(1, Ordering::Relaxed);
                        }
                        Between::Middle => {}
                    }
                    shown_last = Some(shown);
                    if vblank.is_some() {
                        vblank_last = vblank;
                    }
                }
            }
            let mut aim = at + (k - 1) * tick;
            if let Some(shown) = shown_last {
                aim = aim.max(shown + tick / 2);
            }
            let mut real_vblank = None;
            if pace.align
                && let Some(v) = rig.vblank.snap(aim, vblank_last)
            {
                real_vblank = Some(v);
                aim = v - rig.vblank.lead();
            }
            wait_for_tick(&shared, aim - pace.margin, pace.spin, false);
            if ![0, 3].contains(&only()) {
                // (Looking at the made frames alone.)
            } else if let Some(shown) = rig.show(job.slot, None, None, job.render, job.ui) {
                REAL.fetch_add(1, Ordering::Relaxed);
                crate::fgstat::note_shown_frames(1);
                last_real = Some(shown);
                last_vblank = if pace.align { real_vblank.or_else(|| rig.vblank.snap(shown + rig.vblank.lead(), last_vblank)) } else { None };
            }
            steady.next = Some(at + k * tick);
            done(&shared);
            continue;
        }
        if job.made && pace.steady {
            // The clock's tick for the made frame, the title's frame a tick
            // after it, the next made frame a tick after that.
            // With the presents aimed at refreshes (vsync), a tick is a
            // whole number of them: at half an interval that is not, the
            // made and the title's frames would stand 3 and 4 refreshes
            // apart in turn (a judder at 144 Hz and 20 frames a second
            // rendered). With the title held to a rate whose half
            // interval is whole refreshes (fps_limit 18 or 24 at 144 Hz),
            // every frame stands the same number of them apart.
            let mut tick = (job.mean / 2).max(1);
            if pace.align {
                let period = rig.vblank.period.max(1);
                tick = ((tick as f64 / period as f64).round().max(1.0) as i64) * period;
            }
            let room = (cushion(pace.catchup, 2) * job.mean as f64) as i64;
            let (at, set) = Steady::place(steady.next, job.arrived, job.mean, room, pace.gain);
            if set {
                STEADY_SET.fetch_add(1, Ordering::Relaxed);
            }
            let mut aim = at;
            if pace.align
                && let Some(v) = rig.vblank.snap(aim, last_vblank)
            {
                made_vblank = Some(v);
                aim = v - rig.vblank.lead();
            }
            let reached = wait_until(&shared, aim - pace.margin, pace.spin);
            let ready = reached && (job.compute == 0 || rig.wait_compute(job.compute, duration_of_ticks(tick)));
            let newer = lock(&shared.state).pending.is_some();
            if !reached || newer {
                DROPPED_NEWER.fetch_add(1, Ordering::Relaxed);
            } else if !ready {
                DROPPED_LATE.fetch_add(1, Ordering::Relaxed);
            } else if let Some(shown) = rig.show(job.slot, Some(Between::Middle), None, job.render, job.ui) {
                MADE.fetch_add(1, Ordering::Relaxed);
                crate::fgstat::note_shown_frames(1);
                PACED.fetch_add(1, Ordering::Relaxed);
                PACE_OFF_US.fetch_add((shown - aim).unsigned_abs() * 1_000_000 / qpc_hz() as u64, Ordering::Relaxed);
                made_at = Some(shown);
            }
            // The title's frame at the next tick (and not within half a
            // tick of a made frame shown late), at once if a newer frame
            // waits.
            let mut aim = made_at.map_or(at + tick, |shown| (at + tick).max(shown + tick / 2));
            let mut real_vblank = None;
            if pace.align
                && let Some(v) = rig.vblank.snap(aim, made_vblank.or(last_vblank))
            {
                real_vblank = Some(v);
                aim = v - rig.vblank.lead();
            }
            wait_until(&shared, aim - pace.margin, pace.spin);
            if let Some(shown) = rig.show(job.slot, None, None, job.render, job.ui) {
                REAL.fetch_add(1, Ordering::Relaxed);
                crate::fgstat::note_shown_frames(1);
                last_real = Some(shown);
                last_vblank = if pace.align { real_vblank.or_else(|| rig.vblank.snap(shown + rig.vblank.lead(), last_vblank)) } else { None };
            }
            steady.next = Some(at + 2 * tick);
            done(&shared);
            continue;
        }
        // (Not the steady clock's frame: its tick is set again from the
        // next one that is.)
        steady.next = None;
        if job.made && pace.midpoint {
            let mut aim = last_real.map_or(job.arrived, |p| p + half).min(job.arrived + half);
            if pace.align
                && let Some(v) = rig.vblank.snap(aim, last_vblank)
            {
                made_vblank = Some(v);
                aim = v - rig.vblank.lead();
            }
            let reached = wait_until(&shared, aim - pace.margin, pace.spin);
            let ready = reached && (job.compute == 0 || rig.wait_compute(job.compute, duration_of_ticks(half)));
            let newer = lock(&shared.state).pending.is_some();
            if !reached || newer {
                DROPPED_NEWER.fetch_add(1, Ordering::Relaxed);
            } else if !ready {
                DROPPED_LATE.fetch_add(1, Ordering::Relaxed);
            } else if let Some(at) = rig.show(job.slot, Some(Between::Middle), None, job.render, job.ui) {
                MADE.fetch_add(1, Ordering::Relaxed);
                crate::fgstat::note_shown_frames(1);
                PACED.fetch_add(1, Ordering::Relaxed);
                PACE_OFF_US.fetch_add((at - aim).unsigned_abs() * 1_000_000 / qpc_hz() as u64, Ordering::Relaxed);
                made_at = Some(at);
            }
        } else if job.made {
            // The earlier pacing: at once, unless the title's frame came
            // early (less than a quarter of its interval since the last
            // present).
            let ready = job.compute == 0 || rig.wait_compute(job.compute, duration_of_ticks(half));
            let early = last_real.is_some_and(|t| qpc() - t < half / 2);
            let newer = lock(&shared.state).pending.is_some();
            if newer {
                DROPPED_NEWER.fetch_add(1, Ordering::Relaxed);
            } else if !ready {
                DROPPED_LATE.fetch_add(1, Ordering::Relaxed);
            } else if early {
                DROPPED_EARLY.fetch_add(1, Ordering::Relaxed);
            } else if let Some(at) = rig.show(job.slot, Some(Between::Middle), None, job.render, job.ui) {
                MADE.fetch_add(1, Ordering::Relaxed);
                crate::fgstat::note_shown_frames(1);
                made_at = Some(at);
            }
        }
        let mut real_vblank = None;
        if let Some(at) = made_at {
            // The title's frame half its interval after the made one (with
            // `catchup` and behind, back toward its own time), or at once
            // when a newer frame waits.
            let mut aim = match last_real {
                Some(p) if pace.catchup && pace.midpoint => (p + 2 * half).max(at + half / 2).min(at + half),
                _ => at + half,
            };
            if pace.align
                && let Some(v) = rig.vblank.snap(aim, made_vblank.or(last_vblank))
            {
                real_vblank = Some(v);
                aim = v - rig.vblank.lead();
            }
            wait_until(&shared, aim - pace.margin, pace.spin);
        }
        if let Some(at) = rig.show(job.slot, None, None, job.render, job.ui) {
            REAL.fetch_add(1, Ordering::Relaxed);
            crate::fgstat::note_shown_frames(1);
            last_real = Some(at);
            last_vblank = if pace.align { real_vblank.or_else(|| rig.vblank.snap(at + rig.vblank.lead(), last_vblank)) } else { None };
        }
        done(&shared);
    }
}

/// The presenting thread has shown its frame: its slots are free again.
fn done(shared: &Shared) {
    let mut state = lock(&shared.state);
    (state.current, state.current_before) = (None, None);
    drop(state);
    shared.moved.notify_all();
}

/// `VICTORY_FRAME_GEN_ONLY` (`3x` and `4x`, for looking at the frames):
/// `ours` presents the frames of ours alone, `amd` AMD's made frames
/// alone, `title` the title's alone; the others are made and paced but
/// not presented, so that a shot of the window is of that kind.
fn only() -> u8 {
    static SET: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *SET.get_or_init(|| match std::env::var("VICTORY_FRAME_GEN_ONLY").as_deref() {
        Ok("ours") => 1,
        Ok("amd") => 2,
        Ok("title") => 3,
        _ => 0,
    })
}

/// `2x` dispatched by us is paced as `3x` and `4x` are, by a clock behind
/// the times the card has the frames ready (the made frame at a tick, the
/// title's at the next, no wait cut short by a newer frame): at home and
/// on a discrete card alike its presents are 0.9 ms off their interval
/// where the pacing before was 2 to 4 ms off, and no fewer are shown.
/// `VICTORY_FRAME_GEN_READY_CLOCK=0`: `2x` paced as before.
fn ready_clock() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_FRAME_GEN_READY_CLOCK").as_deref() != Ok("0");
        if !on {
            tracing::info!("frame generation (direct): 2x paced as before, not behind the times the card has the frames ready (VICTORY_FRAME_GEN_READY_CLOCK=0)");
        }
        on
    })
}

/// `VICTORY_FRAME_GEN_OURS_ALONE=1`: at `3x` and `4x` AMD's frame is not
/// made at all, and every frame between is ours, from the title's two
/// frames (for comparing: the cost of AMD's generation against what its
/// frame adds to the picture).
fn ours_alone() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_FRAME_GEN_OURS_ALONE").as_deref() == Ok("1");
        if on {
            tracing::info!("frame generation (direct): at 3x and 4x every frame between is ours, AMD's not made (VICTORY_FRAME_GEN_OURS_ALONE=1)");
        }
        on
    })
}

/// The setting and upscaler frame generation dispatched by us was last
/// tried for ([`Direct::new`]): not tried again until one changes.
static TRIED: Mutex<Option<(u32, crate::upscale::Upscaler)>> = Mutex::new(None);

/// Whether frame generation dispatched by us is asked for (the
/// presenter makes a [`Direct`] then); when not, a later ask tries again.
pub(crate) fn wanted() -> bool {
    let on = super::direct_on();
    if !on {
        *lock(&TRIED) = None;
    }
    on
}

/// Frame generation dispatched by us, on the presenter's swap chain (the
/// system's): used under the presenter's lock.
pub(crate) struct Direct {
    api: &'static Api,
    device: ID3D12Device,
    /// Our queue, the title's frames' and the presents'.
    queue: ID3D12CommandQueue,
    swap: IDXGISwapChain3,
    generator: Option<Generator>,
    /// A key the context could not be made for: not tried again.
    failed: Option<Key>,
    /// A call of the library failed: off until the setting is `none`.
    broken: bool,
    frame_id: u64,
    reset: bool,
    /// The frame's reset, from its preparation to its generation.
    frame_reset: bool,
    last: Option<Captured>,
    misses: u32,
    active: bool,
    told_no_frames: bool,
    /// The textures, of `size` and `format`.
    slots: Vec<Slot>,
    size: (u32, u32),
    format: DXGI_FORMAT,
    ui_format: DXGI_FORMAT,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Signalled on our queue after each frame's list.
    fence: ID3D12Fence,
    fenced: u64,
    event: HANDLE,
    /// The async compute queue, if made (`None` after it could not be).
    compute: Option<Compute>,
    compute_tried: bool,
    stamps: Option<Stamps>,
    ticks: u64,
    /// This frame: a made frame asked for, on the compute queue.
    making: bool,
    on_compute: bool,
    /// When the title's last frame came (performance counter), the
    /// running interval between its frames and its running spread.
    last_real: Option<i64>,
    interval_ms: f32,
    spread_ms: f32,
    /// No frames made for `frame_gen_min_fps`, and frames since that last
    /// changed.
    paused: bool,
    since_pause_change: u32,
    /// Frames shown for each of the title's while active.
    shown: u32,
    /// The size of the slots' flow textures (the depth copies').
    flow_size: (u32, u32),
    /// The slot of the title's frame before this one, while its picture
    /// is whole (none after frame generation went inactive).
    before_slot: Option<usize>,
    /// This frame: its flow was recorded ([`warp::record_flow`]); AMD's
    /// frame is not asked for ([`ours_alone`]).
    flowed: bool,
    no_middle: bool,
}

// SAFETY: D3D12 objects are free-threaded; the rest is plain data, used
// under the presenter's lock.
unsafe impl Send for Direct {}

impl Direct {
    /// Frame generation dispatched by us for the presenter's swap chain
    /// `swap`, presenting behind `queue`, if the library is there; tried
    /// once for each value of the setting and upscaler.
    pub(crate) fn new(device: &ID3D12Device, queue: &ID3D12CommandQueue, swap: &IDXGISwapChain3) -> Option<Direct> {
        let key = (multiplier(), crate::upscale::upscaler());
        {
            let mut tried = lock(&TRIED);
            if *tried == Some(key) {
                return None;
            }
            *tried = Some(key);
        }
        let api = super::library()?;
        // SAFETY: plain object creation.
        let made = unsafe {
            (|| -> windows::core::Result<(ID3D12Fence, HANDLE)> {
                let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
                let event = CreateEventW(None, false, false, None)?;
                Ok((fence, event))
            })()
        };
        let (fence, event) = match made {
            Ok(made) => made,
            Err(e) => {
                tracing::warn!(error = %e, "frame generation (direct): no fence; it stays off");
                return None;
            }
        };
        // SAFETY: a plain query.
        let ticks = unsafe { queue.GetTimestampFrequency() }.unwrap_or(0);
        tracing::info!("frame generation (direct): AMD's frame-generation context alone; the system's swap chain presents both frames");
        Some(Direct {
            api,
            device: device.clone(),
            queue: queue.clone(),
            swap: swap.clone(),
            generator: None,
            failed: None,
            broken: false,
            frame_id: 0,
            reset: true,
            frame_reset: true,
            last: None,
            misses: 0,
            active: false,
            told_no_frames: false,
            slots: Vec::new(),
            size: (0, 0),
            format: DXGI_FORMAT_UNKNOWN,
            ui_format: DXGI_FORMAT_UNKNOWN,
            shared: Arc::default(),
            thread: None,
            fence,
            fenced: 0,
            event,
            compute: None,
            compute_tried: false,
            stamps: None,
            ticks,
            making: false,
            on_compute: false,
            last_real: None,
            interval_ms: 50.0,
            spread_ms: 0.0,
            paused: false,
            since_pause_change: 0,
            shown: 0,
            flow_size: (0, 0),
            before_slot: None,
            flowed: false,
            no_middle: false,
        })
    }

    /// A library call failed (`what`, `code`): logged once, and frame
    /// generation off until the setting is `none`.
    fn fail(&mut self, what: &str, code: u32) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            tracing::warn!(code, "frame generation (direct): {what} failed; it stays off until the setting is turned to none and back")
        });
        self.broken = true;
    }

    /// Stops the presenting thread once it has presented what is pending,
    /// and waits until the card has run everything of ours.
    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            lock(&self.shared.state).quit = true;
            self.shared.moved.notify_all();
            let _ = thread.join();
            *lock(&self.shared.state) = State::default();
        }
        let ours = wait_fence(&self.fence, self.event, self.fenced, Duration::from_secs(2));
        let compute = self.compute.as_ref().is_none_or(|c| wait_fence(&c.fence, self.event, c.value, Duration::from_secs(2)));
        if !(ours && compute) {
            crate::host::trail_own(|| format!("frame generation (direct): stopped with work still on the card after 2 s (our queue done: {ours}, the compute queue: {compute})"));
        }
    }

    /// Frame generation goes off (`why`), if it ran: the presenting thread
    /// stopped, so that the swap chain is the caller's again.
    fn deactivate(&mut self, why: &str) {
        if self.active {
            tracing::info!("frame generation (direct): inactive ({why})");
            crate::host::trail_own(|| format!("frame generation (direct): inactive ({why})"));
            crate::fgstat::set_frame_generation(0);
            crate::frame::GENERATING.store(1, Ordering::Relaxed);
            self.active = false;
        }
        self.stop();
        self.last_real = None;
        self.before_slot = None;
    }

    /// Lets the context go (after [`Self::stop`]).
    fn drop_generator(&mut self) {
        if let Some(mut g) = self.generator.take() {
            self.stop();
            // SAFETY: our context; nothing of ours that names its textures
            // is in the air.
            unsafe { (self.api.destroy)(&mut *g.context, std::ptr::null()) };
            tracing::info!("frame generation (direct): its context was let go");
            crate::host::trail_own(|| "frame generation (direct): its context was let go".to_owned());
        }
    }

    /// Frames are not presented through this for a while (they cannot be
    /// scaled, or AMD's swap chain presents): off.
    pub(crate) fn idle(&mut self, why: &str) {
        self.deactivate(why);
    }

    /// Before the swap chain's buffers are made again.
    pub(crate) fn before_resize(&mut self) {
        self.deactivate("the swap chain is resized");
        self.drop_generator();
        self.slots.clear();
        self.failed = None;
    }

    /// The textures for frames of `size` in `format`, made (again) if
    /// needed, and the presenting thread started for them. Whether there
    /// are.
    fn ready(&mut self, size: (u32, u32), format: DXGI_FORMAT, flow_size: (u32, u32)) -> bool {
        let same = (self.size, self.format, self.flow_size) == (size, format, flow_size);
        if self.slots.len() == SLOTS && same && self.thread.is_some() {
            return true;
        }
        self.stop();
        if self.slots.len() != SLOTS || !same {
            self.slots.clear();
            self.before_slot = None;
            let Some(ui_format) = ui_format(format).filter(|_| crate::upscale::scalable(format)) else {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| tracing::warn!(format = format.0, "frame generation (direct): no filter writes this format; it stays off"));
                return false;
            };
            for _ in 0..SLOTS {
                let (Some(real), Some(made), Some(ui), Some(flow)) = (
                    texture(&self.device, size, format, READ),
                    texture(&self.device, size, format, WRITE),
                    ui_texture(&self.device, size, ui_format),
                    texture(&self.device, flow_size, warp::FLOW_FORMAT, READ),
                ) else {
                    self.slots.clear();
                    return false;
                };
                self.slots.push(Slot { real, made, ui, flow, stamp: None });
            }
            (self.size, self.format, self.ui_format, self.flow_size) = (size, format, ui_format, flow_size);
            tracing::info!(size = ?size, format = format.0, "frame generation (direct): textures for the title's frames, the made frames and the interface");
        }
        let Some(lay) = texture(&self.device, size, format, WRITE) else { return false };
        let Some(ours) = texture(&self.device, size, format, WRITE) else { return false };
        let lists: windows::core::Result<Vec<OwnList>> = (0..4).map(|_| own_list(&self.device, D3D12_COMMAND_LIST_TYPE_DIRECT)).collect();
        // SAFETY: plain object creation.
        let made = unsafe {
            (|| -> windows::core::Result<(ID3D12Fence, HANDLE)> {
                Ok((self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?, CreateEventW(None, false, false, None)?))
            })()
        };
        let (lists, (fence, event)) = match (lists, made) {
            (Ok(lists), Ok(made)) => (lists, made),
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!(error = %e, "frame generation (direct): no lists for the presenting thread");
                return false;
            }
        };
        let rig = Rig {
            device: self.device.clone(),
            queue: self.queue.clone(),
            swap: self.swap.clone(),
            slots: self.slots.iter().map(|s| [s.real.clone(), s.made.clone(), s.ui.clone(), s.flow.clone()]).collect(),
            size,
            lay,
            ours,
            shown_at: None,
            lists,
            next: 0,
            fence,
            value: 0,
            event,
            compute: self.compute.as_ref().map(|c| c.fence.clone()),
            frames: self.fence.clone(),
            vblank: Vblank::new(),
            // SAFETY: a plain query of the swap chain.
            tearing: tearing_wanted()
                && unsafe { self.swap.GetDesc1() }.is_ok_and(|d| d.Flags & DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32 != 0),
        };
        let shared = self.shared.clone();
        match std::thread::Builder::new().name("victory-framegen-present".into()).spawn(move || present_thread(rig, shared)) {
            Ok(thread) => {
                self.thread = Some(thread);
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "frame generation (direct): no presenting thread");
                false
            }
        }
    }

    /// The compute queue for async compute, made at the first ask.
    fn compute_queue(&mut self) -> bool {
        if !self.compute_tried {
            self.compute_tried = true;
            let device = &self.device;
            // SAFETY: plain object creation.
            let made = unsafe {
                (|| -> windows::core::Result<Compute> {
                    let queue: ID3D12CommandQueue =
                        device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() })?;
                    let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
                    let lists = (0..3).map(|_| own_list(device, D3D12_COMMAND_LIST_TYPE_COMPUTE)).collect::<windows::core::Result<Vec<_>>>()?;
                    let ticks = queue.GetTimestampFrequency().unwrap_or(0);
                    Ok(Compute { queue, fence, value: 0, lists, next: 0, ticks })
                })()
            };
            match made {
                Ok(compute) => {
                    tracing::info!("frame generation (direct): the generation runs on a compute queue of its own");
                    self.compute = Some(compute);
                    // The presenting thread is started again with its fence.
                    self.stop();
                }
                Err(e) => tracing::warn!(error = %e, "frame generation (direct): no compute queue; the generation runs on our queue"),
            }
        }
        self.compute.is_some()
    }

    /// The timestamps' heap and buffer, made at the first ask.
    fn stamps(&mut self) -> Option<&Stamps> {
        if self.stamps.is_none() {
            let heap_desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2 * SLOTS as u32, NodeMask: 0 };
            let buffer = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: 16 * SLOTS as u64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let heap_props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let mut heap: Option<ID3D12QueryHeap> = None;
            let mut back: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            let made = unsafe {
                self.device.CreateQueryHeap(&heap_desc, &mut heap).and_then(|()| {
                    self.device.CreateCommittedResource(&heap_props, D3D12_HEAP_FLAG_NONE, &buffer, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
                })
            };
            match (made, heap, back) {
                (Ok(()), Some(heap), Some(back)) => self.stamps = Some(Stamps { heap, back }),
                _ => {
                    static ONCE: Once = Once::new();
                    ONCE.call_once(|| tracing::info!("frame generation (direct): no timestamps; the generation is not timed"));
                    return None;
                }
            }
        }
        self.stamps.as_ref()
    }

    /// Reads slot `slot`'s last timestamps, if the card has written them.
    fn read_stamp(&mut self, slot: usize) {
        let Some((on_compute, value, ticks)) = self.slots[slot].stamp else { return };
        let fence = if on_compute { self.compute.as_ref().map(|c| &c.fence) } else { Some(&self.fence) };
        // SAFETY: a fence of ours.
        let done = fence.is_some_and(|f| unsafe { f.GetCompletedValue() } >= value);
        if !done {
            return;
        }
        self.slots[slot].stamp = None;
        let Some(stamps) = &self.stamps else { return };
        if ticks == 0 {
            return;
        }
        let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 16 * slot, End: 16 * slot + 16 };
        // SAFETY: our read-back buffer, written by a resolve the card has
        // run; two timestamps at the slot's place.
        unsafe {
            if stamps.back.Map(0, Some(&range), Some(&mut data)).is_err() || data.is_null() {
                return;
            }
            let at = data.cast::<u8>().add(16 * slot).cast::<u64>();
            let (a, b) = (at.read_unaligned(), at.add(1).read_unaligned());
            stamps.back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            if b > a {
                TIMED.fetch_add(1, Ordering::Relaxed);
                TIMED_US.fetch_add((b - a) * 1_000_000 / ticks, Ordering::Relaxed);
            }
        }
    }

    /// Before the present of a frame whose swap chain is `size` in
    /// `format`, on the presenting thread of the title: the slot the frame
    /// goes into if frame generation dispatched by us runs for it (the
    /// context configured for it then); `None`: the frame is presented the
    /// plain way, and nothing of ours presents.
    pub(crate) fn begin(&mut self, size: (u32, u32), format: DXGI_FORMAT) -> Option<usize> {
        let on = super::direct_on();
        WANTED.store(on && !self.broken && self.failed.is_none(), Ordering::Relaxed);
        match take_sent() {
            Some(frame) => {
                self.last = Some(frame);
                self.misses = 0;
                CAPTURE_NEW.fetch_add(1, Ordering::Relaxed);
            }
            None => {
                self.misses = self.misses.saturating_add(1);
                if self.last.is_some() {
                    CAPTURE_OLD.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if !on {
            self.deactivate("the setting is off");
            self.drop_generator();
            (self.last, self.failed, self.broken) = (None, None, false);
            *lock(&TRIED) = None;
            return None;
        }
        if self.broken {
            self.deactivate("a call of the library failed");
            self.drop_generator();
            return None;
        }
        let Some(last) = &self.last else {
            if self.misses > 4 * MISSES && !std::mem::replace(&mut self.told_no_frames, true) {
                tracing::warn!("frame generation (direct) is on but stays off: the title's frames do not go through AMD's upscaler (FSR 4)");
            }
            self.deactivate("no frames from the title's upscaler");
            return None;
        };
        if self.misses > MISSES {
            self.deactivate("the title's frames stopped going through its upscaler");
            self.last = None;
            return None;
        }
        let key = Key { display: size, format, render: last.max_render, flags: last.flags };
        if self.generator.as_ref().is_some_and(|g| g.key != key) {
            self.deactivate("the frame's size changed");
            self.drop_generator();
        }
        if self.generator.is_none() {
            if self.failed == Some(key) {
                return None;
            }
            match make_context(self.api, &self.device, key) {
                Ok((generator, name)) => {
                    tracing::info!(
                        display = ?key.display,
                        format = key.format.0,
                        max_render = ?key.render,
                        flags = format_args!("{:#x}", key.flags & DEPTH_AND_MOTION),
                        "frame generation (direct): a context of FSR frame generation {name}"
                    );
                    self.generator = Some(generator);
                    self.frame_id = 0;
                    self.reset = true;
                    self.failed = None;
                }
                Err(code) => {
                    tracing::warn!(code, ?key, "frame generation (direct): its context was not made; it stays off");
                    self.failed = Some(key);
                    return None;
                }
            }
        }
        self.on_compute = async_on() && self.compute_queue();
        // (The flow textures are of the depth copies' size.)
        let flow_size = self.last.as_ref().map_or((1, 1), |last| {
            // SAFETY: a live texture.
            let depth = unsafe { last.depth.GetDesc() };
            ((depth.Width as u32).max(1), depth.Height.max(1))
        });
        if !self.ready(size, format, flow_size) {
            self.deactivate("no textures or presenting thread");
            self.broken = true;
            return None;
        }
        // A slot neither presented nor waiting to be, nor the one of the
        // frame before either of those or before this one (read by frames
        // of ours between).
        // (There is always one: [`SLOTS`]. Else the waiting one is given
        // up.)
        let handoff = Instant::now();
        let slot = {
            let mut state = lock(&self.shared.state);
            let busy = [
                state.current,
                state.current_before,
                state.pending.as_ref().map(|j| j.slot),
                state.pending.as_ref().and_then(|j| j.before),
                self.before_slot,
            ];
            match (0..SLOTS).find(|s| !busy.contains(&Some(*s))) {
                Some(slot) => slot,
                None => {
                    let given_up = state.pending.take().map_or(0, |j| j.slot);
                    SUPERSEDED.fetch_add(1, Ordering::Relaxed);
                    given_up
                }
            }
        };
        handoff_took(handoff);
        if self.before_slot == Some(slot) {
            self.before_slot = None;
        }
        self.read_stamp(slot);
        self.frame_id += 1;
        let desc = ConfigureFrameGeneration {
            header: Header { ty: CONFIGURE, next: std::ptr::null_mut() },
            swap_chain: std::ptr::null_mut(),
            present_callback: None,
            present_callback_context: std::ptr::null_mut(),
            generation_callback: None,
            generation_callback_context: std::ptr::null_mut(),
            enabled: true,
            allow_async_workloads: false,
            // Series X: the frame without the interface (`super::hudless`).
            hudless_color: super::hudless::configured(),
            flags: debug_flags() | NO_SWAPCHAIN_CONTEXT_NOTIFY,
            only_present_generated: false,
            generation_rect: Rect { left: 0, top: 0, width: size.0 as i32, height: size.1 as i32 },
            frame_id: self.frame_id,
        };
        let generator = self.generator.as_mut()?;
        // SAFETY: our context and a plain structure.
        let code = unsafe { (self.api.configure)(&mut *generator.context, &desc.header) };
        if code != 0 {
            self.fail("the configure", code);
            self.deactivate("it could not be configured");
            return None;
        }
        let asked = multiplier();
        // More than one frame between: frames of ours about AMD's
        // ([`warp`]), on the steady clock's ticks; without our programs
        // or with another pacing, AMD's frame alone.
        let most = if asked > 2 && steady_pacing() && warp::available(&self.device) { MOST_SHOWN_DIRECT } else { 2 };
        let shown = asked.min(most);
        if asked > shown {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!("frame generation (direct): {asked}x asked; one frame is made between two of the title's ({shown}x: no program for frames of ours, or not the steady pacing)"));
        }
        if !self.active {
            tracing::info!(async_compute = self.on_compute, asked = format_args!("{asked}x"), shown = format_args!("{shown}x"), "frame generation (direct): active");
            crate::fgstat::set_frame_generation(if self.paused { 1 } else { shown });
            crate::frame::GENERATING.store(shown, Ordering::Relaxed);
            self.active = true;
            self.reset = true;
        } else if self.shown != shown {
            // (The setting changed while it runs.)
            tracing::info!(shown = format_args!("{shown}x"), "frame generation (direct): frames shown for each of the title's");
            crate::fgstat::set_frame_generation(if self.paused { 1 } else { shown });
            crate::frame::GENERATING.store(shown, Ordering::Relaxed);
        }
        self.shown = shown;
        let now = qpc();
        if let Some(before) = self.last_real.replace(now) {
            let ms = ((now - before) as f64 * 1e3 / qpc_hz() as f64) as f32;
            let weight = Pace::now().weight;
            // (A frame far off the running interval, as after a load,
            // moves it by the clamp's bounds at most.)
            let ms = ms.clamp(4.0, 250.0);
            self.spread_ms = (1.0 - weight) * self.spread_ms + weight * (ms - self.interval_ms).abs();
            self.interval_ms = ((1.0 - weight) * self.interval_ms + weight * ms).clamp(4.0, 250.0);
        }
        self.auto_pause();
        self.making = shown >= 2 && !self.paused;
        self.no_middle = shown > 2 && ours_alone();
        if shown >= 2 && self.paused {
            PAUSED.fetch_add(1, Ordering::Relaxed);
        }
        Some(slot)
    }

    /// The `frame_gen_min_fps` setting: no frames made while the title's
    /// running rate is below it (a made frame holds the title's back by
    /// half an interval, which at a low rate is felt), made again once it
    /// is a tenth above it (and half a frame a second), each change at
    /// least 8 frames after the last.
    fn auto_pause(&mut self) {
        let min = super::min_fps() as f32;
        self.since_pause_change = self.since_pause_change.saturating_add(1);
        let fps = 1e3 / self.interval_ms;
        let paused = if min <= 0.0 {
            false
        } else if self.since_pause_change < 8 {
            self.paused
        } else if self.paused {
            fps <= min * 1.1 + 0.5
        } else {
            fps < min
        };
        if paused != self.paused {
            self.paused = paused;
            self.since_pause_change = 0;
            if paused {
                tracing::info!(fps = format_args!("{fps:.1}"), min, "frame generation (direct): paused, the title's rate below frame_gen_min_fps");
                crate::fgstat::set_frame_generation(1);
            } else {
                tracing::info!(fps = format_args!("{fps:.1}"), min, "frame generation (direct): resumed, the title's rate above frame_gen_min_fps");
                crate::fgstat::set_frame_generation(self.shown);
                // (The library's frame before is stale.)
                self.reset = true;
            }
        }
    }

    /// Slot `slot`'s texture the title's frame is scaled into (in
    /// [`READ`] between lists).
    pub(crate) fn real(&self, slot: usize) -> ID3D12Resource {
        self.slots[slot].real.clone()
    }

    /// Slot `slot`'s texture for the interface, and its format.
    pub(crate) fn ui(&self, slot: usize) -> (ID3D12Resource, DXGI_FORMAT) {
        (self.slots[slot].ui.clone(), self.ui_format)
    }

    /// Records the frame's preparation into `list` (the present's list, its
    /// first work), for the frame [`Self::begin`] configured.
    pub(crate) fn prepare(&mut self, list: &HostList, slot: usize) {
        let s = &self.slots[slot];
        list.keep(&s.real);
        list.keep(&s.made);
        list.keep(&s.ui);
        let (Some(last), Some(g)) = (self.last.as_ref(), self.generator.as_mut()) else { return };
        list.keep(&last.depth);
        list.keep(&last.motion);
        // A frame shown again without a new one from the title: started
        // afresh rather than moved by stale motion.
        self.frame_reset = std::mem::take(&mut self.reset) || last.reset || self.misses > 0;
        if self.frame_reset {
            RESETS.fetch_add(1, Ordering::Relaxed);
        }
        let camera = Camera::of(last);
        let desc = PrepareV2 {
            header: Header { ty: DISPATCH_PREPARE_V2, next: std::ptr::null_mut() },
            frame_id: self.frame_id,
            flags: debug_flags(),
            command_list: list.list.as_raw(),
            render_size: last.render,
            jitter_offset: last.jitter,
            motion_vector_scale: last.motion_scale,
            frame_time_delta: last.frame_ms,
            reset: self.frame_reset,
            camera_near: camera.near,
            camera_far: camera.far,
            camera_fov_angle_vertical: camera.fov,
            view_space_to_meters_factor: camera.meters,
            depth: Resource::of(&last.depth, ffx::STATE_COMPUTE_READ),
            motion_vectors: Resource::of(&last.motion, ffx::STATE_COMPUTE_READ),
            // As with AMD's swap chain: the title does not hand its
            // upscaler the camera's place and axes (FSR's upscale dispatch
            // has no field for them, and nothing else we read has the view
            // matrix), so a camera at the origin looking down z.
            camera_position: [0.0; 3],
            camera_up: [0.0, 1.0, 0.0],
            camera_right: [1.0, 0.0, 0.0],
            camera_forward: [0.0, 0.0, 1.0],
        };
        // SAFETY: our context; the structure names live textures (kept by
        // the list) and the open list.
        let code = unsafe { (self.api.dispatch)(&mut *g.context, &desc.header) };
        if code != 0 {
            self.making = false;
            self.fail("the frame's preparation", code);
        }
        // How the picture moved to this frame, for frames of ours between
        // (`3x`, `4x`).
        self.flowed = false;
        if self.making
            && self.shown > 2
            && let Some(last) = self.last.as_ref()
        {
            let flow = &self.slots[slot].flow;
            list.keep(flow);
            let motion = warp::Motion {
                render: (last.render.width, last.render.height),
                scale: last.motion_scale,
                display_size: last.flags & 1 << 1 != 0,
                inverted: last.flags & 1 << 3 != 0,
            };
            // SAFETY: an open list; our texture, in `READ` between lists.
            unsafe {
                list.list.ResourceBarrier(&[transition(flow, READ, WRITE)]);
                self.flowed = warp::record_flow(&self.device, &list.list, &last.depth, &last.motion, flow, motion);
                list.list.ResourceBarrier(&[transition(flow, WRITE, READ)]);
            }
        }
    }

    /// Records the generation of slot `slot`'s made frame into `list` (ours
    /// or the compute queue's), timestamps around it. Whether it was.
    fn record_generation(&mut self, list: &ID3D12GraphicsCommandList, slot: usize, on_compute: bool, ticks: u64) -> bool {
        let stamps = self.stamps().map(|s| (s.heap.clone(), s.back.clone()));
        let (real, made) = (self.slots[slot].real.clone(), self.slots[slot].made.clone());
        let Some(g) = self.generator.as_mut() else { return false };
        let at = 2 * slot as u32;
        if let Some((heap, _)) = &stamps {
            // SAFETY: an open list and our query heap.
            unsafe { list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
        }
        let transfer = if self.format == DXGI_FORMAT_R16G16B16A16_FLOAT { TRANSFER_SCRGB } else { TRANSFER_SRGB };
        let desc = DispatchFrameGeneration {
            header: Header { ty: DISPATCH, next: std::ptr::null_mut() },
            command_list: list.as_raw(),
            present_color: Resource::of(&real, ffx::STATE_COMPUTE_READ),
            outputs: [Resource::of(&made, ffx::STATE_UNORDERED_ACCESS), Resource::NONE, Resource::NONE, Resource::NONE],
            generated_frames: 1,
            reset: self.frame_reset,
            back_buffer_transfer_function: transfer,
            min_max_luminance: [0.00001, 1000.0],
            generation_rect: Rect { left: 0, top: 0, width: self.size.0 as i32, height: self.size.1 as i32 },
            frame_id: self.frame_id,
        };
        // SAFETY: our context; live textures in the states named, and the
        // open list.
        let code = unsafe { (self.api.dispatch)(&mut *g.context, &desc.header) };
        if code != 0 {
            self.fail("the generation", code);
            return false;
        }
        if let Some((heap, back)) = &stamps {
            // SAFETY: as above; the read-back buffer stays a copy
            // destination.
            unsafe {
                list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, at + 1);
                list.ResolveQueryData(heap, D3D12_QUERY_TYPE_TIMESTAMP, at, 2, back, 16 * u64::from(slot as u32));
            }
            // (The fence value is set once the list is sent.)
            self.slots[slot].stamp = Some((on_compute, 0, ticks));
        }
        true
    }

    /// The frame's list is about to close (its last barriers recorded, our
    /// texture back in [`READ`]): the generation recorded into it, unless
    /// it runs on the compute queue.
    pub(crate) fn record(&mut self, list: &ID3D12GraphicsCommandList, slot: usize) {
        if self.making && !self.no_middle && !self.on_compute && !self.record_generation(list, slot, false, self.ticks) {
            self.making = false;
        }
    }

    /// Right before the frame's list is sent: our queue waits for the
    /// compute queue's last generation (the library's textures it read are
    /// written again by this frame's preparation), on the card, and only if
    /// it is not done already. That is the one wait of our queue on the
    /// compute queue, and it is a frame old: the generation waited for went
    /// out behind the frame before's list, and takes a few milliseconds.
    /// (The compute queue waits on ours for each frame's list: the other
    /// direction, which the generation needs.)
    pub(crate) fn before_submit(&self) {
        if let Some(c) = &self.compute
            && c.value > 0
        {
            // SAFETY: our fence.
            if unsafe { c.fence.GetCompletedValue() } >= c.value {
                QUEUE_WAITS_SKIPPED.fetch_add(1, Ordering::Relaxed);
                return;
            }
            QUEUE_WAITS.fetch_add(1, Ordering::Relaxed);
            // SAFETY: our queue and fence.
            let _ = unsafe { self.queue.Wait(&c.fence, c.value) };
        }
    }

    /// The frame's list was sent: the generation on the compute queue
    /// behind it, if it goes there, and the frame to the presenting thread.
    /// `ui`: the interface's texture was drawn.
    pub(crate) fn after_submit(&mut self, slot: usize, ui: bool) {
        self.fenced += 1;
        // SAFETY: our queue and fence.
        let _ = unsafe { self.queue.Signal(&self.fence, self.fenced) };
        let stamp = &mut self.slots[slot].stamp;
        if let Some((false, 0, ticks)) = *stamp {
            *stamp = Some((false, self.fenced, ticks));
        }
        let mut compute_at = 0;
        if self.making && !self.no_middle && self.on_compute {
            compute_at = self.generate_on_compute(slot);
            if compute_at == 0 {
                self.making = false;
            }
        }
        // The frame before, for frames of ours between: only with this
        // frame's flow, and not across a fresh start (the motion is not
        // from that frame then).
        let before = self.before_slot.filter(|_| self.flowed && !self.frame_reset);
        self.before_slot = Some(slot);
        let render = self.last.as_ref().map_or((0, 0), |last| (last.render.width, last.render.height));
        // The interval to pace by: the running one, less its spread as the
        // pacing weighs it (at most half of it off).
        let mean = f64::from(self.interval_ms);
        let paced = (mean - Pace::now().variance * f64::from(self.spread_ms)).clamp(mean / 2.0, mean);
        let job = Job {
            slot,
            made: self.making,
            ui,
            compute: compute_at,
            interval: ticks_of_ms(paced),
            mean: ticks_of_ms(mean),
            arrived: qpc(),
            shown: self.shown,
            middle: !self.no_middle,
            before,
            render,
            frame: self.fenced,
        };
        // (A queue of one, the newest frame: a frame waiting is replaced,
        // never waited for. With the slot presented, the one waiting and
        // this one, the three sets of textures are all there is to hold.)
        let handoff = Instant::now();
        let replaced = lock(&self.shared.state).pending.replace(job);
        handoff_took(handoff);
        if replaced.is_some() {
            // The title's frame before was never presented (its made one
            // with it).
            SUPERSEDED.fetch_add(1, Ordering::Relaxed);
        }
        self.shared.moved.notify_all();
    }

    /// The generation of slot `slot`'s made frame on the compute queue,
    /// behind the frame's list; the compute fence's value it is done at
    /// (0: not sent).
    fn generate_on_compute(&mut self, slot: usize) -> u64 {
        let Some(mut c) = self.compute.take() else { return 0 };
        // A list of the compute queue's that has finished, without waiting:
        // the next in turn, else any, else one more (up to
        // [`MOST_COMPUTE_LISTS`]); else no made frame this time, rather than
        // the title's thread waiting for the card.
        let handoff = Instant::now();
        // SAFETY: a fence of ours.
        let done = unsafe { c.fence.GetCompletedValue() };
        let n = c.lists.len();
        let free = (0..n).map(|k| (c.next + k) % n).find(|&i| c.lists[i].done_at <= done);
        let free = free.or_else(|| {
            (n < MOST_COMPUTE_LISTS).then(|| own_list(&self.device, D3D12_COMMAND_LIST_TYPE_COMPUTE).ok()).flatten().map(|list| {
                c.lists.push(list);
                n
            })
        });
        handoff_took(handoff);
        let Some(i) = free else {
            NO_COMPUTE_LIST.fetch_add(1, Ordering::Relaxed);
            self.compute = Some(c);
            return 0;
        };
        c.next = (i + 1) % c.lists.len();
        let mut sent = 0;
        {
            let (allocator, list) = (c.lists[i].allocator.clone(), c.lists[i].list.clone());
            // SAFETY: our list (its last run finished).
            let open = unsafe { allocator.Reset().is_ok() && list.Reset(&allocator, None).is_ok() };
            if open {
                let recorded = self.record_generation(&list, slot, true, c.ticks);
                // SAFETY: our queues, fences and list.
                unsafe {
                    if list.Close().is_ok()
                        && recorded
                        && let Ok(run) = list.cast::<ID3D12CommandList>()
                    {
                        let _ = c.queue.Wait(&self.fence, self.fenced);
                        c.queue.ExecuteCommandLists(&[Some(run)]);
                        c.value += 1;
                        let _ = c.queue.Signal(&c.fence, c.value);
                        c.lists[i].done_at = c.value;
                        sent = c.value;
                        // The frame's depth and motion copies are not
                        // written again before this is done.
                        if let Some(last) = &self.last {
                            last.hold.read_on_compute(&c.fence, sent);
                        }
                    }
                }
            }
        }
        let stamp = &mut self.slots[slot].stamp;
        if let Some((true, 0, ticks)) = *stamp {
            *stamp = (sent != 0).then_some((true, sent, ticks));
        }
        self.compute = Some(c);
        sent
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        WANTED.store(false, Ordering::Relaxed);
        self.deactivate("the swap chain goes");
        self.drop_generator();
        // SAFETY: our event, not used after this (everything of ours was
        // waited for in `deactivate`).
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

/// The camera's depth range, vertical field of view and scale handed to
/// the preparation: the title's own, as it hands them its upscaler (taken
/// with the frame, [`super::capture`]); a value no camera has (not finite,
/// a field of view outside 0 to pi, a near plane at or below 0, the planes
/// equal) replaced by a plain one, logged once. An infinite far plane is
/// kept (the context's flags say so).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Camera {
    near: f32,
    far: f32,
    fov: f32,
    meters: f32,
}

impl Camera {
    fn of(frame: &Captured) -> Camera {
        let given = Camera { near: frame.near, far: frame.far, fov: frame.fov, meters: frame.meters };
        let camera = given.sane();
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            tracing::info!(?given, replaced = camera != given, "frame generation (direct): the title's camera, handed to the preparation")
        });
        if camera != given {
            static BAD: Once = Once::new();
            BAD.call_once(|| tracing::warn!(?given, ?camera, "frame generation (direct): the title's camera values are not a camera's; plain ones in their place"));
        }
        camera
    }

    fn sane(self) -> Camera {
        // (Above 0, infinity included; not NaN.)
        let plane = |v: f32| v > 0.0;
        let (mut near, mut far) = (self.near, self.far);
        if !plane(near) || !plane(far) || near == far {
            (near, far) = (0.1, 10_000.0);
        }
        let fov = if self.fov.is_finite() && self.fov > 0.0 && self.fov < std::f32::consts::PI { self.fov } else { 1.0 };
        let meters = if self.meters.is_finite() && self.meters > 0.0 { self.meters } else { 1.0 };
        Camera { near, far, fov, meters }
    }
}

/// A texture of ours of `size` in `format`, written and read by compute
/// programs, in `state`.
fn texture(device: &ID3D12Device, size: (u32, u32), format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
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
    match unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) } {
        Ok(()) => made,
        Err(e) => {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| tracing::warn!(error = %e, format = format.0, "frame generation (direct): a texture was not made"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Camera, Steady, Vblank, wait_reached};
    use std::cell::Cell;
    use std::time::Duration;

    /// The event is set by an ask an earlier wait left behind (it ran out):
    /// the wait goes on until the fence is there, and says so only then.
    #[test]
    fn a_fence_wait_woken_by_an_older_ask_waits_on() {
        let (wakes, armed) = (Cell::new(0), Cell::new(0));
        // The fence gets there with the second wake.
        let done = wait_reached(
            || wakes.get() >= 2,
            || {
                armed.set(armed.get() + 1);
                true
            },
            |_| {
                wakes.set(wakes.get() + 1);
                true
            },
            Duration::from_secs(2),
            true,
        );
        assert!(done);
        assert_eq!((wakes.get(), armed.get()), (2, 1), "asked once");
        // As before: the first wake is taken for the fence.
        let wakes = Cell::new(0);
        let done = wait_reached(
            || wakes.get() >= 2,
            || true,
            |_| {
                wakes.set(wakes.get() + 1);
                true
            },
            Duration::from_secs(2),
            false,
        );
        assert!(done, "the old wait says done");
        assert_eq!(wakes.get(), 1, "although the fence is not there");
    }

    /// A wait that runs out says so; one whose fence is there asks nothing.
    #[test]
    fn a_fence_wait_runs_out_or_needs_no_wait() {
        assert!(!wait_reached(|| false, || true, |_| false, Duration::from_millis(1), true));
        assert!(wait_reached(|| true, || panic!("not asked"), |_| panic!("not waited"), Duration::from_secs(2), true));
        // Woken again and again short of the value: over when the limit is.
        let waits = Cell::new(0);
        let done = wait_reached(
            || false,
            || true,
            |left| {
                waits.set(waits.get() + 1);
                std::thread::sleep(Duration::from_millis(2));
                !left.is_zero()
            },
            Duration::from_millis(20),
            true,
        );
        assert!(!done);
        assert!(waits.get() > 1);
    }

    #[test]
    fn presents_aimed_at_refreshes_are_a_refresh_apart() {
        let vb = Vblank { period: 100, anchor: Some(1_000), stats: Some(false), last_stats: None };
        assert_eq!(vb.snap(1_240, None), Some(1_200), "the nearest refresh");
        assert_eq!(vb.snap(1_260, None), Some(1_300));
        assert_eq!(vb.snap(1_210, Some(1_200)), Some(1_300), "not the refresh of the present before");
        assert_eq!(vb.snap(1_000, Some(5_000)), Some(5_100), "far behind: the first refresh after");
        let none = Vblank { anchor: None, ..vb };
        assert_eq!(none.snap(1_000, None), None);
    }

    #[test]
    fn a_camera_no_camera_has_is_replaced() {
        let good = Camera { near: 0.05, far: f32::INFINITY, fov: 0.9, meters: 1.0 };
        assert_eq!(good.sane(), good);
        let bad = Camera { near: 0.0, far: f32::NAN, fov: 0.0, meters: -1.0 }.sane();
        assert_eq!(bad, Camera { near: 0.1, far: 10_000.0, fov: 1.0, meters: 1.0 });
    }

    #[test]
    fn the_steady_clock_moves_by_a_share_of_a_frames_lateness() {
        // An interval of 1,000 ticks, a cushion of 250, half the distance taken.
        let (mean, room) = (1_000, 250);
        // No tick yet: the frame's time and the cushion, the clock set.
        assert_eq!(Steady::place(None, 5_000, mean, room, 0.5), (5_250, true));
        // On time: the tick itself.
        assert_eq!(Steady::place(Some(5_250), 5_000, mean, room, 0.5), (5_250, false));
        // 200 late: the tick moves by 100, not 200.
        assert_eq!(Steady::place(Some(5_250), 5_200, mean, room, 0.5), (5_350, false));
        // 200 early: 100 earlier.
        assert_eq!(Steady::place(Some(5_250), 4_800, mean, room, 0.5), (5_150, false));
        // More than an interval off (a hitch): set again from the frame.
        assert_eq!(Steady::place(Some(5_250), 7_000, mean, room, 0.5), (7_250, true));
        // The clock far behind a frame that came early: held to one and a
        // half cushions after it (the title's frame then before the next).
        assert_eq!(Steady::place(Some(5_900), 5_000, mean, room, 0.1), (5_375, false));
        // Ahead of a late frame: not before the frame is there.
        assert_eq!(Steady::place(Some(5_250), 5_600, mean, room, 0.1), (5_600, false));
    }

    #[test]
    fn steady_frames_late_within_the_cushion_keep_even_ticks() {
        // Title frames 1,000 ticks apart, every third 200 late: the made
        // frames' ticks stay 1,000 apart (the cushion takes the lateness).
        let (mean, room, gain) = (1_000, 250, 0.1);
        let mut next = None;
        let mut ticks = Vec::new();
        for n in 0..12_i64 {
            let late = if n % 3 == 2 { 200 } else { 0 };
            let (at, _) = Steady::place(next, n * mean + late, mean, room, gain);
            ticks.push(at);
            next = Some(at + mean);
        }
        for pair in ticks.windows(2) {
            let gap = pair[1] - pair[0];
            assert!((980..=1_020).contains(&gap), "uneven ticks: {ticks:?}");
        }
    }
}
