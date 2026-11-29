//! The host's WASAPI as the title's middleware reaches it (fmod, through
//! COM, on Wine's `mmdevapi`).
//!
//! fmod opens a shared, event-driven output asking for a 10 ms buffer and
//! writes one fixed block each time the event fires, without looking at how
//! much is queued. Under Wine the event fires once per 10 ms period; when
//! fmod's mixer thread is kept waiting past a period (4 busy cores: about
//! 18 times a second), that period is played as silence and is never made
//! up. Recorded at a fixed scene on 4 cores: ~1000 gaps of 10-20 ms a
//! minute in the game's own stream, with our XMA rings never empty.
//!
//! [`buffer_ms`] (`audio_buffer_ms`) keeps that much queued instead: the
//! buffer is made long enough to hold it, and after each block fmod writes
//! (`IAudioRenderClient::ReleaseBuffer`) its event is set again while less
//! than that is queued, so its mixer writes the next block at once and a
//! stall is caught up as soon as the thread runs. Latency grows by about
//! that much.
//!
//! The methods are wrapped in the method tables Wine shares between every
//! client of the process. The `IAudioClient` table is found by making a
//! client of our own once, on a thread of ours (so that no title thread's
//! COM apartment is touched), before the title sets its output up: on its
//! first `AcpHalCreate`, which fmod calls in `System_Create`, before
//! `System::init` opens the output. The render client's table is wrapped
//! when the title first asks for one (`GetService`).

use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::Threading::SetEvent;
use windows_sys::core::GUID;

type Hresult = i32;
type Initialize = unsafe extern "system" fn(
    *mut c_void,
    i32,
    u32,
    i64,
    i64,
    *const c_void,
    *const GUID,
) -> Hresult;
type GetU32 = unsafe extern "system" fn(*mut c_void, *mut u32) -> Hresult;
type SetHandle = unsafe extern "system" fn(*mut c_void, *mut c_void) -> Hresult;
type GetService = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> Hresult;
type Release = unsafe extern "system" fn(*mut c_void, u32, u32) -> Hresult;
type GetBuffer = unsafe extern "system" fn(*mut c_void, u32, *mut *mut u8) -> Hresult;

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
const IID_IAUDIO_CLIENT: GUID = GUID::from_u128(0x1cb9ad4c_dbfa_4c32_b178_c2f568a703b2);
const IID_IAUDIO_RENDER_CLIENT: GUID = GUID::from_u128(0xf294acfc_3146_4483_a7bf_addca7c260e2);

/// `IAudioClient` method slots (after `IUnknown`'s three).
const INITIALIZE: usize = 3;
const GET_BUFFER_SIZE: usize = 4;
const GET_CURRENT_PADDING: usize = 6;
const SET_EVENT_HANDLE: usize = 13;
const GET_SERVICE: usize = 14;
/// `IAudioRenderClient::GetBuffer` and `ReleaseBuffer`.
const GET_BUFFER: usize = 3;
const RELEASE_BUFFER: usize = 4;
/// `AUDCLNT_BUFFERFLAGS_SILENT`.
const SILENT: u32 = 2;
const SHARED: i32 = 0;
const LOOPBACK: u32 = 0x0002_0000;
/// Room for fmod's blocks above what is kept queued.
const HEADROOM_MS: u64 = 40;

static INITIALIZE_AS_IS: AtomicUsize = AtomicUsize::new(0);
static PADDING_AS_IS: AtomicUsize = AtomicUsize::new(0);
static SET_EVENT_AS_IS: AtomicUsize = AtomicUsize::new(0);
static SERVICE_AS_IS: AtomicUsize = AtomicUsize::new(0);
static RELEASE_AS_IS: AtomicUsize = AtomicUsize::new(0);
static GET_BUFFER_AS_IS: AtomicUsize = AtomicUsize::new(0);
/// The last buffer the output handed out, and its bytes per frame.
static HANDED: AtomicUsize = AtomicUsize::new(0);
static FRAME_BYTES: AtomicU32 = AtomicU32::new(0);
/// Blocks the title wrote that were all zeros (or marked silent).
static ZERO_BLOCKS: AtomicU64 = AtomicU64::new(0);
static RENDER_WRAPPED: AtomicBool = AtomicBool::new(false);

/// The title's output client (the first shared, non-loopback one made
/// after the wrap), its event, its buffer in frames and its rate.
static OUTPUT: AtomicUsize = AtomicUsize::new(0);
static EVENT: AtomicUsize = AtomicUsize::new(0);
static BUFFER_FRAMES: AtomicU32 = AtomicU32::new(0);
static RATE: AtomicU32 = AtomicU32::new(0);
/// Since the last report: blocks written to the output, blocks written
/// into an empty buffer (it had run dry: a gap), events set again, and the
/// least queued just before a write (frames, `u32::MAX`: none).
static WRITES: AtomicU64 = AtomicU64::new(0);
static DRY: AtomicU64 = AtomicU64::new(0);
static TOPUPS: AtomicU64 = AtomicU64::new(0);
static LEAST: AtomicU32 = AtomicU32::new(u32::MAX);
static LOGGED_WRITES: AtomicU32 = AtomicU32::new(0);

/// `VICTORY_AUDIO_BUFFER_MS` (setting `audio_buffer_ms`): how much output
/// the title is kept queued ahead, in ms; 0: as it does it (one block per
/// period). Read when the title opens its output (at start).
pub fn buffer_ms() -> u64 {
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        victory_settings::var("VICTORY_AUDIO_BUFFER_MS")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .map_or(DEFAULT_MS, |ms| ms.clamp(0.0, 500.0) as u64)
    })
}

/// [`buffer_ms`] unset.
pub const DEFAULT_MS: u64 = 0;

/// Wraps the methods, once.
pub fn wrap() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // With output to keep queued, or `VICTORY_AUDIO_HOST_WRAP=1` for
        // the counters alone.
        let asked = std::env::var_os("VICTORY_AUDIO_HOST_WRAP").map(|v| v == "1");
        if !asked.unwrap_or(buffer_ms() > 0) {
            return;
        }
        let made = std::thread::Builder::new()
            .name("victory audio wrap".into())
            .spawn(|| {
                // SAFETY: COM calls through the documented method tables;
                // each object is released once.
                unsafe { wrap_methods() }
            })
            .ok()
            .and_then(|h| h.join().ok());
        match made {
            Some(Ok(())) => tracing::info!(buffer_ms = buffer_ms(), "audio: WASAPI output wrapped"),
            Some(Err(hr)) => tracing::warn!("audio: WASAPI output not wrapped ({hr:#x})"),
            None => tracing::warn!("audio: WASAPI output not wrapped"),
        }
    });
}

/// Method `slot` of COM object `this`.
unsafe fn method(this: *mut c_void, slot: usize) -> usize {
    // SAFETY: a COM object starts with its method table.
    unsafe { *(*(this as *const *const usize)).add(slot) }
}

unsafe fn release(this: *mut c_void) {
    // SAFETY: IUnknown::Release.
    unsafe {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(method(this, 2));
        f(this);
    }
}

/// Puts `with` in method table slots `slot` (keeping each one's method in
/// its `keep`); false if the table could not be written.
unsafe fn patch(table: *mut usize, slots: &[(usize, usize, &AtomicUsize)]) -> bool {
    let last = slots.iter().map(|s| s.0).max().unwrap_or(0);
    let span = (last + 1) * size_of::<usize>();
    let mut old = 0;
    // SAFETY: the table holds at least `last + 1` slots.
    unsafe {
        if VirtualProtect(table.cast(), span, PAGE_READWRITE, &mut old) == 0 {
            return false;
        }
        for &(slot, with, keep) in slots {
            keep.store(*table.add(slot), Relaxed);
            table.add(slot).write(with);
        }
        VirtualProtect(table.cast(), span, old, &mut old);
    }
    true
}

unsafe fn wrap_methods() -> Result<(), Hresult> {
    let check = |hr: Hresult| if hr < 0 { Err(hr) } else { Ok(()) };
    // SAFETY: see the caller.
    unsafe {
        let inited = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) >= 0;
        let result = (|| {
            let mut enumerator = std::ptr::null_mut();
            check(CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enumerator,
            ))?;
            // IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eConsole).
            let default: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> Hresult =
                std::mem::transmute(method(enumerator, 4));
            let mut device = std::ptr::null_mut();
            let hr = default(enumerator, 0, 0, &mut device);
            release(enumerator);
            check(hr)?;
            // IMMDevice::Activate.
            let activate: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                u32,
                *const c_void,
                *mut *mut c_void,
            ) -> Hresult = std::mem::transmute(method(device, 3));
            let mut client = std::ptr::null_mut();
            let hr = activate(device, &IID_IAUDIO_CLIENT, CLSCTX_ALL, std::ptr::null(), &mut client);
            release(device);
            check(hr)?;
            let table = *(client as *const *mut usize);
            let done = patch(
                table,
                &[
                    (INITIALIZE, initialize as *const () as usize, &INITIALIZE_AS_IS),
                    (GET_CURRENT_PADDING, padding as *const () as usize, &PADDING_AS_IS),
                    (SET_EVENT_HANDLE, set_event_handle as *const () as usize, &SET_EVENT_AS_IS),
                    (GET_SERVICE, get_service as *const () as usize, &SERVICE_AS_IS),
                ],
            );
            release(client);
            if done { Ok(()) } else { Err(-1) }
        })();
        if inited {
            CoUninitialize();
        }
        result
    }
}

unsafe extern "system" fn initialize(
    this: *mut c_void,
    share: i32,
    flags: u32,
    duration: i64,
    period: i64,
    format: *const c_void,
    session: *const GUID,
) -> Hresult {
    // SAFETY: the method this one stands in for, with the title's arguments.
    unsafe {
        let as_is: Initialize = std::mem::transmute(INITIALIZE_AS_IS.load(Relaxed));
        let output = share == SHARED && flags & LOOPBACK == 0;
        let keep = buffer_ms();
        let least = if keep > 0 { (keep + HEADROOM_MS) as i64 * 10_000 } else { 0 };
        let used = if output { duration.max(least) } else { duration };
        let hr = as_is(this, share, flags, used, period, format, session);
        let rate = if format.is_null() { 0 } else { format.cast::<u32>().add(1).read_unaligned() };
        let mut frames = 0;
        if hr >= 0 {
            let size: GetU32 = std::mem::transmute(method(this, GET_BUFFER_SIZE));
            size(this, &mut frames);
            if output && OUTPUT.compare_exchange(0, this as usize, Relaxed, Relaxed).is_ok() {
                BUFFER_FRAMES.store(frames, Relaxed);
                RATE.store(rate, Relaxed);
                if !format.is_null() {
                    FRAME_BYTES.store(u32::from(format.cast::<u8>().add(12).cast::<u16>().read_unaligned()), Relaxed);
                }
            }
        }
        tracing::info!(
            share,
            flags = format_args!("{flags:#x}"),
            asked_ms = duration as f64 / 10_000.0,
            used_ms = used as f64 / 10_000.0,
            period_ms = period as f64 / 10_000.0,
            rate,
            buffer_frames = frames,
            hr = format_args!("{hr:#x}"),
            "audio: IAudioClient::Initialize"
        );
        hr
    }
}

unsafe extern "system" fn padding(this: *mut c_void, out: *mut u32) -> Hresult {
    // SAFETY: as above.
    unsafe {
        let as_is: GetU32 = std::mem::transmute(PADDING_AS_IS.load(Relaxed));
        as_is(this, out)
    }
}

unsafe extern "system" fn set_event_handle(this: *mut c_void, event: *mut c_void) -> Hresult {
    // SAFETY: as above.
    unsafe {
        let as_is: SetHandle = std::mem::transmute(SET_EVENT_AS_IS.load(Relaxed));
        let hr = as_is(this, event);
        if hr >= 0 && this as usize == OUTPUT.load(Relaxed) {
            EVENT.store(event as usize, Relaxed);
        }
        hr
    }
}

unsafe extern "system" fn get_service(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> Hresult {
    // SAFETY: as above; the render client's method table is wrapped once,
    // before the title has the object.
    unsafe {
        let as_is: GetService = std::mem::transmute(SERVICE_AS_IS.load(Relaxed));
        let hr = as_is(this, iid, out);
        let render = !iid.is_null() && {
            let iid = &*iid;
            let want = &IID_IAUDIO_RENDER_CLIENT;
            (iid.data1, iid.data2, iid.data3, iid.data4) == (want.data1, want.data2, want.data3, want.data4)
        };
        if hr >= 0
            && render
            && !out.is_null()
            && !(*out).is_null()
            && !RENDER_WRAPPED.swap(true, Relaxed)
        {
            let table = *(*out as *const *mut usize);
            let done = patch(
                table,
                &[
                    (GET_BUFFER, get_buffer as *const () as usize, &GET_BUFFER_AS_IS),
                    (RELEASE_BUFFER, release_buffer as *const () as usize, &RELEASE_AS_IS),
                ],
            );
            tracing::info!(done, keep_ms = buffer_ms(), "audio: render client wrapped");
            if !done {
                RENDER_WRAPPED.store(false, Relaxed);
            }
        }
        hr
    }
}

/// Notes the buffer handed out, to look at what the title wrote in it.
unsafe extern "system" fn get_buffer(this: *mut c_void, frames: u32, data: *mut *mut u8) -> Hresult {
    // SAFETY: as above.
    unsafe {
        let as_is: GetBuffer = std::mem::transmute(GET_BUFFER_AS_IS.load(Relaxed));
        let hr = as_is(this, frames, data);
        HANDED.store(if hr >= 0 && !data.is_null() { *data as usize } else { 0 }, Relaxed);
        hr
    }
}

/// After the title's block is queued: counted, and its event set again
/// while less than [`buffer_ms`] is queued.
unsafe extern "system" fn release_buffer(this: *mut c_void, frames: u32, flags: u32) -> Hresult {
    // SAFETY: as above; the output client lives while the title writes to
    // its render client.
    unsafe {
        let as_is: Release = std::mem::transmute(RELEASE_AS_IS.load(Relaxed));
        // What the title wrote, before it is handed on (all zeros: its mix
        // had nothing for this block).
        let handed = HANDED.swap(0, Relaxed);
        let bytes = frames as usize * FRAME_BYTES.load(Relaxed) as usize;
        if flags & SILENT != 0
            || (handed != 0
                && bytes > 0
                && std::slice::from_raw_parts(handed as *const u8, bytes).iter().all(|&b| b == 0))
        {
            ZERO_BLOCKS.fetch_add(1, Relaxed);
        }
        let hr = as_is(this, frames, flags);
        let output = OUTPUT.load(Relaxed);
        if hr < 0 || output == 0 || frames == 0 {
            return hr;
        }
        let mut queued = 0;
        let padding: GetU32 = std::mem::transmute(PADDING_AS_IS.load(Relaxed));
        if padding(output as *mut c_void, &mut queued) < 0 {
            return hr;
        }
        // (Our padding may belong to another client's write; at worst a
        // count is off or an event is set once more than needed.)
        WRITES.fetch_add(1, Relaxed);
        let before = queued.saturating_sub(frames);
        if before == 0 {
            DRY.fetch_add(1, Relaxed);
        }
        LEAST.fetch_min(before, Relaxed);
        if LOGGED_WRITES.fetch_add(1, Relaxed) < 4 {
            tracing::info!(frames, flags, queued, "audio: first output blocks");
        }
        let keep = buffer_ms() * u64::from(RATE.load(Relaxed)) / 1000;
        let event = EVENT.load(Relaxed);
        if keep > 0 && event != 0 && u64::from(queued) + u64::from(frames) <= keep {
            TOPUPS.fetch_add(1, Relaxed);
            SetEvent(event as *mut c_void);
        }
        hr
    }
}

/// For the `audio:` line, since the last call: blocks written, written
/// into an empty buffer, events set again; the least queued and the
/// buffer, in ms (`None` before the output exists).
pub fn take_report() -> Option<(u64, u64, u64, u64, f64, f64)> {
    let rate = RATE.load(Relaxed);
    if OUTPUT.load(Relaxed) == 0 || rate == 0 {
        return None;
    }
    let ms = |frames: u32| frames as f64 * 1000.0 / rate as f64;
    let least = LEAST.swap(u32::MAX, Relaxed);
    Some((
        WRITES.swap(0, Relaxed),
        DRY.swap(0, Relaxed),
        TOPUPS.swap(0, Relaxed),
        ZERO_BLOCKS.swap(0, Relaxed),
        if least == u32::MAX { 0.0 } else { ms(least) },
        ms(BUFFER_FRAMES.load(Relaxed)),
    ))
}
