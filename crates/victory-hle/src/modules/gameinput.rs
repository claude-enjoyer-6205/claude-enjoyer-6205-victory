//! `gameinput.dll`: input devices from the host. Gamepads come from XInput
//! (host slots 0-3); while none is connected, the keyboard drives one
//! stand-in gamepad (`FALLBACK_BUTTONS`, or with `VICTORY_KBM_GTA=1` or
//! `VICTORY_MNK=1` the mouse and keyboard bindings of [`bindings`] and mouse
//! look; with `VICTORY_MNK=1` beside any host pad too). The
//! keyboard is a device of its own too. A poll thread turns host state
//! into readings (a new one per change) and runs device callbacks on
//! connect and disconnect.
#![allow(non_snake_case)]
// Title code calls these through the objects, passing pointers the real API
// would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::xasync::{E_INVALIDARG, E_NOTIMPL};
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleExport, HleModule};

/// The documented errors.
pub const DEVICE_DISCONNECTED: HRESULT = 0x838A_0001_u32 as i32;
pub const DEVICE_NOT_FOUND: HRESULT = 0x838A_0002_u32 as i32;
pub const READING_NOT_FOUND: HRESULT = 0x838A_0003_u32 as i32;
pub const REFERENCE_TOO_OLD: HRESULT = 0x838A_0004_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;

/// Input kinds (bits) our devices have.
const KEYBOARD_KIND: u32 = 0x10;
const GAMEPAD_KIND: u32 = 0x4_0000;
/// Device status of a connected device: connected, input enabled.
const STATUS_CONNECTED: u32 = 0x3;
/// `GameInputDeviceOutputEnabled`: the device takes output (rumble).
const STATUS_OUTPUT: u32 = 0x4;
const ASYNC_ENUMERATION: u32 = 1;

/// Gamepad buttons; the title maps each bit to one of its pad buttons.
const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

/// Devices: host pad slots, the keyboard's stand-in pad, the keyboard.
const PADS: usize = 4;
const FALLBACK: usize = PADS;
const KEYBOARD: usize = PADS + 1;
const DEVICES: usize = PADS + 2;

/// Readings kept per device for next/previous lookups.
const HISTORY: usize = 256;
const POLL: Duration = Duration::from_millis(8);

/// The keyboard's stand-in gamepad (virtual key, button); README lists it.
/// Sticks: W/A/S/D left, I/J/K/L right; triggers Z and C.
const FALLBACK_BUTTONS: [(u8, u32); 14] = [
    (0x1B, MENU), // Esc
    (0x09, VIEW), // Tab
    (0x0D, A),    // Enter
    (0x08, B),    // Backspace
    (b'X', X),
    (b'Y', Y),
    (0x26, UP), // arrows
    (0x28, DOWN),
    (0x25, LEFT),
    (0x27, RIGHT),
    (b'Q', LEFT_SHOULDER),
    (b'E', RIGHT_SHOULDER),
    (b'F', LEFT_STICK),
    (b'H', RIGHT_STICK),
];

/// Mouse look is on (captured, or F2 / `~`): `lifecycle` hides the cursor over the
/// title's window on `WM_SETCURSOR` while it is.
#[cfg(windows)]
static CURSOR_LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether mouse look is on and the cursor hidden over the window.
#[cfg(windows)]
pub(crate) fn cursor_locked() -> bool {
    CURSOR_LOCKED.load(Ordering::Relaxed)
}

/// An on/off switch: `1`, `true`, `yes`, `on` (any case, spaces around).
fn parse_env_flag(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// The mouse and keyboard bindings ([`bindings`]) on the stand-in pad, and
/// mouse look: `VICTORY_KBM_GTA` (look after F2 / `~`) or [`mnk`] (live).
/// Both off: the stand-in pad's own table.
fn pc_kbm() -> bool {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    mnk() || SET.get("VICTORY_KBM_GTA", |v| u64::from(v.is_some_and(parse_env_flag))) != 0
}

/// Mouse and keyboard play (`VICTORY_MNK`, the `mouse_keyboard` setting;
/// live): the bindings, the mouse captured while the title has the focus and
/// the settings menu is closed, and all of it merged with any host pad, in
/// either pad mode. Ported from the vibr fork and ItsMK1/VIctory-MnK-patches
/// (bindings) and VIctory-NVIDIA's (trustno1) menu toggle and mouse release.
fn mnk() -> bool {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_MNK", |v| u64::from(v.is_some_and(parse_env_flag))) != 0
}

/// Mouse-look speed (`VICTORY_MOUSE_SENS`, live; default 1). The setting is
/// scaled by [`MOUSE_SENS_SCALE`]: 1.0 was too slow for the title's camera.
#[cfg(windows)]
const MOUSE_SENS_SCALE: f32 = 5.0;

#[cfg(windows)]
fn mouse_sens() -> f32 {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    let bits = SET.get("VICTORY_MOUSE_SENS", |v| {
        let sens = v
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        u64::from((sens * MOUSE_SENS_SCALE).to_bits())
    });
    f32::from_bits(bits as u32)
}

/// Mouse up looks down (`VICTORY_MOUSE_INVERT_Y`, live).
#[cfg(windows)]
fn mouse_invert_y() -> bool {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    SET.get("VICTORY_MOUSE_INVERT_Y", |v| u64::from(v.is_some_and(parse_env_flag))) != 0
}

/// Mouse movement to right-stick deflection, smoothed: the poll runs every
/// 8 ms while the title may render far slower, so a flick decays with a
/// 45 ms half-life and lasts until a frame samples it, then settles to 0.
/// Any movement is lifted past the title's stick dead zone (`LIFT`, keeping
/// its direction; from the vibr fork), else slow aiming did nothing, and
/// 40 ms without movement stops the turn at once (no drift from the tail).
#[cfg(any(windows, test))]
#[derive(Default)]
struct MouseLook {
    vx: f32,
    vy: f32,
    /// Time since the mouse last moved.
    still: Duration,
}

#[cfg(any(windows, test))]
impl MouseLook {
    const BASE_SENS: f32 = 0.022;
    const HALF_LIFE_SECS: f32 = 0.045;
    const DEADZONE: f32 = 0.015;
    /// Where the smallest movement lands on the stick: just past a pad's
    /// usual dead zone (about 0.24, as the vibr fork measured).
    const LIFT: f32 = 0.24;
    const STOP_AFTER: Duration = Duration::from_millis(40);

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn step(&mut self, dx: i32, dy: i32, dt: Duration, sens: f32, invert_y: bool) -> (f32, f32) {
        let dt_secs = dt.as_secs_f32().clamp(0.001, 0.25);
        let decay = 0.5_f32.powf(dt_secs / Self::HALF_LIFE_SECS);
        let scale = Self::BASE_SENS * sens;
        let y_sign = if invert_y { 1.0 } else { -1.0 };
        self.vx = self.vx * decay + dx as f32 * scale;
        self.vy = self.vy * decay + dy as f32 * scale * y_sign;
        // At most a full deflection, its direction kept: clamping each axis
        // turned a held diagonal towards the axis that had not filled yet.
        let full = self.vx.hypot(self.vy);
        if full > 1.0 {
            self.vx /= full;
            self.vy /= full;
        }
        // Only what is left of a decay snaps to 0, at rest: a slow
        // one-pixel movement is never dropped.
        if dx == 0 && self.vx.abs() < Self::DEADZONE {
            self.vx = 0.0;
        }
        if dy == 0 && self.vy.abs() < Self::DEADZONE {
            self.vy = 0.0;
        }
        if dx == 0 && dy == 0 {
            self.still += dt;
            if self.still >= Self::STOP_AFTER {
                self.vx = 0.0;
                self.vy = 0.0;
            }
        } else {
            self.still = Duration::ZERO;
        }
        let length = self.vx.hypot(self.vy);
        if length <= 0.0 {
            return (0.0, 0.0);
        }
        let gain = (Self::LIFT + (1.0 - Self::LIFT) * length.min(1.0)) / length;
        ((self.vx * gain).clamp(-1.0, 1.0), (self.vy * gain).clamp(-1.0, 1.0))
    }
}

/// The mouse buttons (left, right, middle, back, forward), each counted from a press that
/// starts while it may (over the client area, or in mouse look): one held
/// on the window's frame or in another program and dragged in fires
/// nothing.
#[cfg(any(windows, test))]
#[derive(Default)]
struct MouseButtons {
    seeded: bool,
    prev: [bool; bindings::MOUSE_BUTTONS],
    captured: [bool; bindings::MOUSE_BUTTONS],
}

#[cfg(any(windows, test))]
impl MouseButtons {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn update(
        &mut self,
        down: [bool; bindings::MOUSE_BUTTONS],
        eligible: bool,
    ) -> [bool; bindings::MOUSE_BUTTONS] {
        if !self.seeded {
            self.seeded = true;
            self.prev = down;
            self.captured = [false; bindings::MOUSE_BUTTONS];
            return self.captured;
        }
        let each = down.iter().zip(&mut self.prev).zip(&mut self.captured);
        for ((&is_down, prev), captured) in each {
            if !is_down {
                *captured = false;
            } else if !*prev && eligible {
                *captured = true;
            }
            *prev = is_down;
        }
        self.captured
    }
}

/// A gamepad reading: triggers 0 to 1, sticks -1 to 1 (up positive).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PadState {
    buttons: u32,
    left_trigger: f32,
    right_trigger: f32,
    left_x: f32,
    left_y: f32,
    right_x: f32,
    right_y: f32,
}

/// One key held down: scan code (0xE0xx when extended), character, key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeyState {
    scan_code: u32,
    code_point: u32,
    virtual_key: u8,
    dead_key: bool,
}

const _: () = assert!(size_of::<KeyState>() == 12 && size_of::<PadState>() == 28);

mod bindings;
mod menu;

/// Host input, or a fake in tests.
trait Source: Send {
    /// The pad in host slot `slot`, `None` when the slot is empty.
    fn pad(&mut self, slot: usize) -> Option<PadState>;
    /// Keys held down; none while the title's window lacks focus.
    fn keys(&mut self) -> Vec<KeyState>;
    /// Motor speeds: low frequency (left), high frequency (right).
    fn rumble(&mut self, slot: usize, low: u16, high: u16);
    /// The stand-in pad's part from the mouse ([`pc_kbm`]). Not `active` (a
    /// host pad has the stand-in's place without [`mnk`], or the settings
    /// menu is open): mouse look ends and the cursor is free where it is.
    fn mouse_pad(&mut self, _active: bool) -> PadState {
        PadState::default()
    }
}

/// `VICTORY_AUTO_ENGAGE=1`: the title's "press A" screen (its initial interactive screen) passed
/// without a person at the controls. From 20 s after input starts, A is held 0.4 s every 3 s
/// until the title goes on, a person presses something, 3D rendering has clearly started, 20
/// presses or 300 s.
///
/// The title going on is the Store API asked for (`note_engaged`) *after* a press, ours or a
/// person's: the order of the two, not the ask alone. In the logs of every run the ask came
/// 0.7-0.9 s after the press the title took, just after it opened its world's packs; one before
/// any press of ours came where something else had pressed already, and is not taken.
///
/// A person's press is a button going down after it was seen up for a while: a button held from
/// the first poll (a key Wine believes held from the launch, the Enter that started it) is not
/// one, nor is a key Wine flaps. Such a held button is also hidden from the title until it is
/// let go: with it down the title would see neither our A nor a person's going down. Mouse
/// clicks (triggers with `kbm_controls`) are not buttons and never count. A person's press
/// before our presses began only marks the order; after, it ends the presses.
pub mod engage {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// When the title first asked for the Store API.
    static ASKED: OnceLock<Instant> = OnceLock::new();

    /// The first press this long after input starts.
    const FIRST: Duration = Duration::from_secs(20);
    /// A held this long each press.
    const HOLD: Duration = Duration::from_millis(400);
    /// Then let go this long before the next.
    const EVERY: Duration = Duration::from_secs(3);
    const MAX_PRESSES: u32 = 20;
    const MAX_TIME: Duration = Duration::from_secs(300);
    /// A button going down is a person's press only after it was up this long.
    const SETTLED: Duration = Duration::from_millis(150);
    /// 3D rendering: at least this many draws a frame (the press-A screen draws about 11, the
    /// world thousands) ...
    const DRAWS_3D: u64 = 1000;
    /// ... in this many one-second samples in a row.
    const SAMPLES_3D: u32 = 3;
    const SAMPLE: Duration = Duration::from_secs(1);

    /// What the poll does with the pads the title reads.
    #[derive(Clone, Copy, Default)]
    pub(super) struct Out {
        /// A held now.
        pub(super) press: bool,
        /// Buttons held since the first poll and not let go since: hidden from the title.
        pub(super) hide: u32,
    }

    struct Script {
        start: Instant,
        presses: u32,
        pressing: Option<Instant>,
        released: Option<Instant>,
        /// The first press, ours or a person's: the Store API asked for after it is the title
        /// going on.
        first_press: Option<Instant>,
        done: bool,
        /// A person's buttons at the poll before.
        held: u32,
        /// Per button bit, since when it is up; `None` while down (and from the first poll on
        /// for one down then).
        up_since: [Option<Instant>; 32],
        /// Held since the first poll, not let go since.
        stale: u32,
        /// The Store API ask was looked at (logged once).
        asked_seen: bool,
        /// The last 3D sample (when, frames, draws) and the samples in a row with 3D rendering.
        sample: (Instant, u64, u64),
        busy: u32,
    }

    impl Script {
        fn new(now: Instant, real: u32) -> Self {
            let mut up_since = [None; 32];
            for (i, up) in up_since.iter_mut().enumerate() {
                if real & (1u32 << i) == 0 {
                    *up = Some(now);
                }
            }
            Script {
                start: now,
                presses: 0,
                pressing: None,
                released: None,
                first_press: None,
                done: false,
                held: real,
                up_since,
                stale: real,
                asked_seen: false,
                sample: (
                    now,
                    victory_gpu::queue::frames_presented(),
                    victory_gpu::list::draws_so_far(),
                ),
                busy: 0,
            }
        }

        /// Whether 3D rendering has clearly started (sampled once a second).
        fn rendering_3d(&mut self, now: Instant) -> bool {
            let (at, frames_then, draws_then) = self.sample;
            if now.saturating_duration_since(at) >= SAMPLE {
                let frames = victory_gpu::queue::frames_presented();
                let draws = victory_gpu::list::draws_so_far();
                let (frames_new, draws_new) = (
                    frames.saturating_sub(frames_then),
                    draws.saturating_sub(draws_then),
                );
                self.sample = (now, frames, draws);
                // no frame in the second (a load): neither way
                if frames_new > 0 {
                    if draws_new / frames_new >= DRAWS_3D {
                        self.busy += 1;
                    } else {
                        self.busy = 0;
                    }
                }
            }
            self.busy >= SAMPLES_3D
        }
    }

    static SCRIPT: Mutex<Option<Script>> = Mutex::new(None);

    fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var("VICTORY_AUTO_ENGAGE").is_ok_and(|v| v.trim() == "1"))
    }

    /// The title asked for the Store API: past its "press A" screen when that came after a press.
    pub fn note_engaged() {
        if ASKED.set(Instant::now()).is_ok() && on() {
            tracing::info!("auto-engage: the title asked for the Store API");
        }
    }

    /// The pads' part this poll. `real`: a person's buttons (all pads and the stand-in's keys
    /// and mouse).
    pub(super) fn step(real: u32) -> Out {
        if !on() {
            return Out::default();
        }
        let now = Instant::now();
        let mut g = SCRIPT.lock().unwrap_or_else(|e| e.into_inner());
        let s = g.get_or_insert_with(|| {
            tracing::info!(
                held = format_args!("{real:#x}"),
                "auto-engage: on: A every 3 s from 20 s after input started until the title asks \
                 for the Store API after a press; buttons held now are hidden from the title until \
                 let go"
            );
            Script::new(now, real)
        });

        let went_down = real & !s.held;
        let went_up = s.held & !real;
        s.held = real;
        // a person's press: a button going down that was up a while
        let mut person = 0u32;
        for (i, up) in s.up_since.iter_mut().enumerate() {
            let bit = 1u32 << i;
            if went_up & bit != 0 {
                *up = Some(now);
            } else if went_down & bit != 0 {
                if up.is_some_and(|t| now.saturating_duration_since(t) >= SETTLED) {
                    person |= bit;
                }
                *up = None;
            }
        }
        let stale_before = s.stale;
        s.stale &= real;
        if s.stale != stale_before {
            tracing::info!(
                let_go = format_args!("{:#x}", stale_before & !s.stale),
                still = format_args!("{:#x}", s.stale),
                "auto-engage: a button held since input started was let go: the title sees it again"
            );
        }
        let hide = s.stale;
        if s.done {
            return Out { press: false, hide };
        }

        if person != 0 && s.first_press.is_none() {
            s.first_press = Some(now);
            tracing::info!(
                buttons = format_args!("{person:#x}"),
                secs = format_args!("{:.1}", s.start.elapsed().as_secs_f32()),
                "auto-engage: a person pressed before our presses: a Store API ask after it is the \
                 title going on"
            );
        }

        let asked = ASKED.get().copied();
        let went_on = asked.is_some_and(|t| s.first_press.is_some_and(|p| t >= p));
        if let Some(t) = asked
            && !s.asked_seen
        {
            s.asked_seen = true;
            let secs = t.saturating_duration_since(s.start).as_secs_f32();
            if went_on {
                tracing::info!(
                    presses = s.presses,
                    secs = format_args!("{secs:.1}"),
                    "auto-engage: the Store API asked for after a press"
                );
            } else {
                tracing::info!(
                    presses = s.presses,
                    secs = format_args!("{secs:.1}"),
                    "auto-engage: the Store API asked for before any press: not taken as the \
                     title going on; pressing on until 3D rendering starts or a cap"
                );
            }
        }

        let why = if went_on {
            Some("the title went on (asked for the Store API after a press)")
        } else if person != 0 && s.presses > 0 && s.pressing.is_none() {
            Some("input from a person")
        } else if s.rendering_3d(now) {
            Some("3D rendering started")
        } else if s.presses >= MAX_PRESSES && s.pressing.is_none() {
            Some("20 presses")
        } else if s.start.elapsed() > MAX_TIME {
            Some("300 s")
        } else {
            None
        };
        if let Some(why) = why {
            s.done = true;
            let since_first_ms = match (asked, s.first_press) {
                (Some(t), Some(p)) if went_on => {
                    u64::try_from(t.saturating_duration_since(p).as_millis()).unwrap_or(u64::MAX)
                }
                _ => 0,
            };
            tracing::info!(
                why,
                presses = s.presses,
                buttons = format_args!("{real:#x}"),
                person = format_args!("{person:#x}"),
                secs = format_args!("{:.1}", s.start.elapsed().as_secs_f32()),
                ask_after_first_press_ms = since_first_ms,
                "auto-engage stopped"
            );
            return Out { press: false, hide };
        }

        if let Some(p) = s.pressing {
            if now.saturating_duration_since(p) >= HOLD {
                s.pressing = None;
                s.released = Some(now);
                return Out { press: false, hide };
            }
            return Out { press: true, hide };
        }
        if s.start.elapsed() >= FIRST
            && s.released
                .is_none_or(|r| now.saturating_duration_since(r) >= EVERY)
        {
            s.presses += 1;
            s.pressing = Some(now);
            if s.first_press.is_none() {
                s.first_press = Some(now);
            }
            let why = if s.presses == 1 {
                "20 s after input started"
            } else if asked.is_some() {
                "the Store API was asked for before any press, and 3D rendering has not started"
            } else {
                "the title has not asked for the Store API since the first press"
            };
            tracing::info!(
                press = s.presses,
                why,
                held = format_args!("{real:#x}"),
                hidden = format_args!("{hide:#x}"),
                a_held_by_a_person = (real & !hide & super::A) != 0,
                secs = format_args!("{:.1}", s.start.elapsed().as_secs_f32()),
                "auto-engage: pressing A"
            );
            return Out { press: true, hide };
        }
        Out { press: false, hide }
    }
}

/// `VICTORY_BENCH_STILL=1`: keeps the title's idle camera from starting in
/// benchmarks nobody touches the pad in. Left idle, the title cycles its
/// cinematic camera through angles (about a 60 s loop), and draws per frame
/// swing 5k-13k with it. Every [`still::EVERY`] the pad gets a short
/// right-stick nudge, right then left for the same time, so the idle timer
/// resets and the view comes back where it was. Merged with real input, so
/// a pad or the keyboard still works. `VICTORY_BENCH_STILL_AMP` sets the
/// deflection (default 0.3, 0-1).
mod still {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use super::PadState;

    pub(super) const EVERY: Duration = Duration::from_secs(5);
    /// How long each half of a nudge lasts: two or three title frames.
    const HALF: Duration = Duration::from_millis(50);

    struct Still {
        start: Instant,
        amp: f32,
    }

    fn get() -> Option<&'static Still> {
        static ON: OnceLock<Option<Still>> = OnceLock::new();
        ON.get_or_init(|| {
            let on = std::env::var("VICTORY_BENCH_STILL").is_ok_and(|v| super::parse_env_flag(&v));
            on.then(|| {
                let amp = std::env::var("VICTORY_BENCH_STILL_AMP")
                    .ok()
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .filter(|a| (0.0..=1.0).contains(a))
                    .unwrap_or(0.3);
                tracing::info!(amp, every_s = EVERY.as_secs(), "bench still: idle camera kept off");
                Still {
                    start: Instant::now(),
                    amp,
                }
            })
        })
        .as_ref()
    }

    /// The nudge due now (a still pad between nudges), or `None` when off.
    pub(super) fn pad() -> Option<PadState> {
        let s = get()?;
        let t = s.start.elapsed().as_micros() % EVERY.as_micros();
        let half = HALF.as_micros();
        let right_x = if t < half {
            s.amp
        } else if t < 2 * half {
            -s.amp
        } else {
            0.0
        };
        Some(PadState {
            right_x,
            ..PadState::default()
        })
    }
}

fn fallback(keys: &[KeyState]) -> PadState {
    fallback_for(keys, pc_kbm())
}

/// The stand-in pad from `keys`, by the bindings (`pc`) or our own table.
fn fallback_for(keys: &[KeyState], pc: bool) -> PadState {
    if pc {
        let keys: Vec<u8> = keys.iter().map(|k| k.virtual_key).collect();
        let none = [false; bindings::MOUSE_BUTTONS];
        // (the mouse buttons come with `Source::mouse_pad`)
        return bindings::current().pad(bindings::Held { keys: &keys, mouse: none });
    }
    let on = |vk: u8| {
        if keys.iter().any(|k| k.virtual_key == vk) {
            1.0
        } else {
            0.0
        }
    };
    PadState {
        buttons: FALLBACK_BUTTONS
            .iter()
            .filter(|(vk, _)| on(*vk) != 0.0)
            .fold(0, |all, (_, bit)| all | bit),
        left_trigger: on(b'Z'),
        right_trigger: on(b'C'),
        left_x: on(b'D') - on(b'A'),
        left_y: on(b'W') - on(b'S'),
        right_x: on(b'L') - on(b'J'),
        right_y: on(b'I') - on(b'K'),
    }
}

/// Two pads as one: buttons of both, and of each axis and trigger the one
/// pushed further.
fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

/// Whether the title sees one pad that is always there, fed by the keyboard
/// and by every host pad (on by default; `VICTORY_ONE_PAD=0` shows each host
/// pad as a device of its own, and the stand-in only while there is none).
/// The title keeps to the pad it started with: with the stand-in taken away
/// when a pad was switched on, it showed its controller-disconnected screen
/// until the pad was off again. It also keeps a pad the host lists twice (its
/// own slot and a remapper's) from being two players.
fn one_pad() -> bool {
    std::env::var_os("VICTORY_ONE_PAD").is_none_or(|v| v != "0")
}

/// Whether devices answer output queries as the API does
/// (`VICTORY_GAMEINPUT_OUTPUT=0`: as before, see [`Device::status`] and
/// [`DEVICE`]): a pad whose rumble reaches the host says it takes output,
/// and the output methods we do not drive answer "none" instead of
/// `E_NOTIMPL`, which is no answer for the ones that return a `bool` (its
/// low byte reads as true: a powered force-feedback motor, exclusive raw
/// access granted) or nothing (an unwritten battery state). On unless `0`.
fn output_status() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GAMEINPUT_OUTPUT").is_none_or(|v| v != "0"))
}

#[repr(C)]
struct Table<const N: usize>([*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

/// The input object; one per hub.
#[repr(C)]
pub struct Object {
    vtable: &'static Table<22>,
    hub: *const Hub,
}

#[repr(C)]
pub struct Device {
    vtable: &'static Table<22>,
    hub: *const Hub,
    index: usize,
    info: DeviceInfo,
}

/// What a device says about itself. The title reads `id` (+0x20); the rest
/// follows the public layout and is zero where we have nothing to say.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)] // read by title code
struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    /// Counts and optional detail pointers.
    rest: [u64; 26],
}

const _: () = assert!(std::mem::offset_of!(DeviceInfo, id) == 0x20);

fn kind(index: usize) -> u32 {
    if index == KEYBOARD {
        KEYBOARD_KIND
    } else {
        GAMEPAD_KIND
    }
}

impl Device {
    fn new(index: usize) -> Device {
        let mut id = [0; 32];
        id[..7].copy_from_slice(b"victory");
        id[31] = index as u8 + 1;
        let info = DeviceInfo {
            size: size_of::<DeviceInfo>() as u32,
            id,
            root_id: id,
            supported_input: kind(index),
            // Low and high frequency.
            rumble_motors: if index <= FALLBACK { 0x3 } else { 0 },
            ..Default::default()
        };
        Device {
            vtable: if output_status() { &DEVICE } else { &DEVICE_BEFORE },
            hub: std::ptr::null(),
            index,
            info,
        }
    }

    /// Whether [`set_rumble`] passes this device's rumble on to a host pad.
    fn drives_motors(&self) -> bool {
        self.index < PADS || (self.hub().one_pad && self.index == FALLBACK)
    }

    /// The device's `GameInputDeviceStatus`, for `GetDeviceStatus` and the
    /// device callbacks alike: nothing while disconnected; connected and
    /// taking input, and taking output too where its rumble reaches a host
    /// pad. A title that checks the output bit before it rumbles saw none
    /// when only connected and input were said.
    fn status(&self, connected: bool) -> u32 {
        match connected {
            false => 0,
            true if output_status() && self.drives_motors() => STATUS_CONNECTED | STATUS_OUTPUT,
            true => STATUS_CONNECTED,
        }
    }

    fn hub(&self) -> &'static Hub {
        // SAFETY: set by `Hub::new`; hubs are never freed.
        unsafe { &*self.hub }
    }
}

#[derive(PartialEq)]
enum Value {
    Pad(PadState),
    Keys(Vec<KeyState>),
}

#[repr(C)]
pub struct Reading {
    vtable: &'static Table<25>,
    refs: AtomicU32,
    device: *const Device,
    sequence: u64,
    timestamp: u64,
    value: Value,
}

impl Reading {
    fn kind(&self) -> u32 {
        match self.value {
            Value::Pad(_) => GAMEPAD_KIND,
            Value::Keys(_) => KEYBOARD_KIND,
        }
    }
}

/// A counted reference to a reading.
struct Ref(NonNull<Reading>);

impl Ref {
    fn new(reading: Reading) -> Ref {
        Ref(NonNull::from(Box::leak(Box::new(reading))))
    }

    /// Another reference, for the title.
    fn share(&self) -> *const Reading {
        reading_add_ref(self.0.as_ptr());
        self.0.as_ptr()
    }
}

impl Deref for Ref {
    type Target = Reading;
    fn deref(&self) -> &Reading {
        // SAFETY: we hold a reference, so it is alive.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        reading_release(self.0.as_ptr());
    }
}

type DeviceCallback = extern "system" fn(u64, *mut c_void, *const Device, u64, u32, u32);

#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    /// One device's address, or 0 for any.
    device: usize,
    kind: u32,
    status: u32,
    context: usize,
    callback: DeviceCallback,
}

impl Registration {
    fn matches(&self, devices: &[Device; DEVICES], index: usize) -> bool {
        kind(index) & self.kind != 0
            && (self.device == 0 || self.device == &devices[index] as *const Device as usize)
    }

    fn event(&self, device: usize, timestamp: u64, current: u32, previous: u32) -> Event {
        Event {
            registration: *self,
            device,
            timestamp,
            current,
            previous,
        }
    }
}

struct Event {
    registration: Registration,
    device: usize,
    timestamp: u64,
    current: u32,
    previous: u32,
}

#[derive(Default)]
struct Slot {
    connected: bool,
    sequence: u64,
    history: VecDeque<Ref>,
}

struct State {
    slots: [Slot; DEVICES],
    callbacks: Vec<Registration>,
    /// Asynchronous enumerations, delivered by the next poll.
    pending: Vec<Event>,
    /// Device callbacks running now: token and thread.
    running: Vec<(u64, ThreadId)>,
}

pub struct Hub {
    object: Object,
    devices: [Device; DEVICES],
    /// Apart from the state: XInput can be slow, and the title reads
    /// readings every frame.
    source: Mutex<Box<dyn Source>>,
    /// The title sees one pad ([`one_pad`]).
    one_pad: bool,
    state: Mutex<State>,
    /// A device callback returned.
    returned: Condvar,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// SAFETY: the back pointers are set before the hub is shared and never
// change; what changes sits behind the mutex or is atomic.
unsafe impl Send for Hub {}
// SAFETY: as above.
unsafe impl Sync for Hub {}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Microseconds, the clock of every timestamp we hand out.
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}

impl Hub {
    fn new(source: Box<dyn Source>, one_pad: bool) -> &'static Hub {
        let hub = Box::into_raw(Box::new(Hub {
            object: Object {
                vtable: &INPUT,
                hub: std::ptr::null(),
            },
            devices: std::array::from_fn(Device::new),
            source: Mutex::new(source),
            one_pad,
            state: Mutex::new(State {
                slots: Default::default(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                running: Vec::new(),
            }),
            returned: Condvar::new(),
        }));
        // SAFETY: just allocated and never freed; nothing else sees it yet.
        unsafe {
            (*hub).object.hub = hub;
            for device in &mut (*hub).devices {
                device.hub = hub;
            }
            &*hub
        }
    }

    /// A hub over the host's input, polled from now on.
    fn start(source: Box<dyn Source>) -> &'static Hub {
        let hub = Hub::new(source, one_pad());
        hub.poll();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(POLL);
                hub.poll();
            }
        });
        hub
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Reads the host once; device callbacks run on the calling thread.
    fn poll(&self) {
        let (pads, keys, mouse) = {
            let mut source = lock(&self.source);
            let pads: [_; PADS] = std::array::from_fn(|slot| source.pad(slot));
            let keys = source.keys();
            // The mouse feeds the stand-in pad only while the title sees
            // it (or a host pad it merges with: mouse and keyboard on), and
            // not while the settings menu is open.
            let stand_in = self.one_pad || pads.iter().all(Option::is_none) || mnk();
            let mouse = source.mouse_pad(stand_in && !victory_settings::menu::is_open());
            (pads, keys, mouse)
        };
        // The settings menu takes its buttons; while it is open the title
        // gets none.
        let (pads, keys) = menu::filter(pads, keys);
        #[cfg(windows)]
        super::lifecycle::follow_settings();
        let events = self.state().poll(&self.devices, self.one_pad, pads, keys, mouse, mnk());
        self.deliver(events);
    }

    /// Runs callbacks, never under our lock: they call back into us. One
    /// unregistered since the event was taken does not run, and
    /// `UnregisterCallback` waits for one that runs.
    fn deliver(&self, events: Vec<Event>) {
        let me = std::thread::current().id();
        for e in events {
            let r = e.registration;
            {
                let mut state = self.state();
                if !state.callbacks.iter().any(|c| c.token == r.token) {
                    continue;
                }
                state.running.push((r.token, me));
            }
            (r.callback)(
                r.token,
                r.context as *mut c_void,
                &self.devices[e.device],
                e.timestamp,
                e.current,
                e.previous,
            );
            let mut state = self.state();
            if let Some(i) = state.running.iter().position(|&x| x == (r.token, me)) {
                state.running.swap_remove(i);
            }
            self.returned.notify_all();
        }
    }

    fn index(&self, device: *const Device) -> Option<usize> {
        self.devices.iter().position(|d| std::ptr::eq(d, device))
    }
}

impl State {
    fn poll(
        &mut self,
        devices: &[Device; DEVICES],
        one_pad: bool,
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        mouse: PadState,
        merge_stand_in: bool,
    ) -> Vec<Event> {
        let now = now();
        let mut events = std::mem::take(&mut self.pending);
        let mut pads = pads;
        // the keyboard's stand-in pad, and the mouse's part of it
        let mut stand_in = merged(fallback(&keys), mouse);
        // the bench nudge (`still`), under whatever a person does
        if let Some(nudge) = still::pad() {
            stand_in = merged(stand_in, nudge);
        }
        if one_pad {
            let mut pad = pads.into_iter().flatten().fold(stand_in, merged);
            // the auto-engage (`engage`): A for the title's "press A" screen, and buttons
            // held since input started hidden until let go
            let e = engage::step(pad.buttons);
            pad.buttons &= !e.hide;
            if e.press {
                pad.buttons |= A;
            }
            bindings::trace(&pad);
            self.update(devices, FALLBACK, Some(Value::Pad(pad)), now, &mut events);
            self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
            return events;
        }
        let any_pad = pads.iter().any(Option::is_some);
        // mouse and keyboard (`mnk`) beside a host pad: merged into the first
        // one, as the nudge below, so both drive the title at once
        if merge_stand_in && let Some(p) = pads.iter_mut().flatten().next() {
            *p = merged(*p, stand_in);
        }
        // without the stand-in, the nudge goes to the first host pad
        if let Some(nudge) = still::pad()
            && let Some(p) = pads.iter_mut().flatten().next()
        {
            *p = merged(*p, nudge);
        }
        // the auto-engage (`engage`): A for the title's "press A" screen, on the first pad or
        // the keyboard's stand-in
        let real = pads.iter().flatten().fold(stand_in.buttons, |all, p| all | p.buttons);
        let e = engage::step(real);
        if e.hide != 0 {
            for p in pads.iter_mut().flatten() {
                p.buttons &= !e.hide;
            }
            stand_in.buttons &= !e.hide;
        }
        if e.press {
            match pads.iter_mut().flatten().next() {
                Some(p) => p.buttons |= A,
                None => stand_in.buttons |= A,
            }
        }
        bindings::trace(pads.iter().flatten().next().unwrap_or(&stand_in));
        for (slot, pad) in pads.into_iter().enumerate() {
            self.update(devices, slot, pad.map(Value::Pad), now, &mut events);
        }
        let fallback = (!any_pad).then(|| Value::Pad(stand_in));
        self.update(devices, FALLBACK, fallback, now, &mut events);
        self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
        events
    }

    /// Records a device's state: a reading when it changed, callbacks when
    /// the device came or went.
    fn update(
        &mut self,
        devices: &[Device; DEVICES],
        index: usize,
        value: Option<Value>,
        now: u64,
        events: &mut Vec<Event>,
    ) {
        let slot = &mut self.slots[index];
        let was = slot.connected;
        slot.connected = value.is_some();
        if let Some(value) = value
            && (!was || slot.history.back().is_none_or(|r| r.value != value))
        {
            slot.sequence += 1;
            if slot.history.len() == HISTORY {
                slot.history.pop_front();
            }
            slot.history.push_back(Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: &devices[index],
                sequence: slot.sequence,
                timestamp: now,
                value,
            }));
        }
        if was != slot.connected {
            tracing::info!(device = index, connected = !was, "input device");
            let status = devices[index].status(true);
            let (current, previous) = if was { (0, status) } else { (status, 0) };
            events.extend(
                self.callbacks
                    .iter()
                    .filter(|r| r.matches(devices, index) && r.status & STATUS_CONNECTED != 0)
                    .map(|r| r.event(index, now, current, previous)),
            );
        }
    }
}

#[cfg(windows)]
fn host() -> Box<dyn Source> {
    Box::new(host::Host::default())
}

#[cfg(not(windows))]
fn host() -> Box<dyn Source> {
    struct Nothing;
    impl Source for Nothing {
        fn pad(&mut self, _: usize) -> Option<PadState> {
            None
        }
        fn keys(&mut self) -> Vec<KeyState> {
            Vec::new()
        }
        fn rumble(&mut self, _: usize, _: u16, _: u16) {}
    }
    Box::new(Nothing)
}

static HUB: LazyLock<&'static Hub> = LazyLock::new(|| Hub::start(host()));

type This = *const Object;
type Out = *mut *const c_void;

/// The DLL's only export (ordinal 1): the input object, static and shared.
pub extern "system" fn GameInputCreate(out: *mut This) -> HRESULT {
    tracing::info!("GameInputCreate");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes room for a pointer.
    unsafe { out.write(&HUB.object) };
    S_OK
}

fn hub(this: This) -> &'static Hub {
    // SAFETY: `this` is a hub's object; hubs are never freed.
    unsafe { &*(*this).hub }
}

/// Clears a COM out pointer and returns `hr`.
fn fail(out: Out, hr: HRESULT) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    hr
}

/// Gives the title a reference to `reading`, or fails as with none.
fn hand(out: Out, reading: Option<&Ref>) -> HRESULT {
    match reading {
        _ if out.is_null() => E_INVALIDARG,
        Some(reading) => {
            // SAFETY: checked non-null; the title passes room for a pointer.
            unsafe { out.write(reading.share().cast()) };
            S_OK
        }
        None => fail(out, READING_NOT_FOUND),
    }
}

extern "system" fn no_interface(_: *const c_void, _iid: *const c_void, out: Out) -> HRESULT {
    tracing::warn!("input QueryInterface not implemented");
    fail(out, E_NOINTERFACE)
}
/// The input object and devices live as long as the process.
extern "system" fn add_ref(_: *const c_void) -> u32 {
    1
}

extern "system" fn timestamp(_: This) -> u64 {
    now()
}

extern "system" fn current_reading(
    this: This,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let state = hub.state();
    let newest = |i: usize| {
        state.slots[i]
            .history
            .back()
            .filter(|r| r.kind() & kind != 0)
    };
    let found = if device.is_null() {
        (0..DEVICES)
            .filter(|&i| state.slots[i].connected)
            .filter_map(newest)
            .max_by_key(|r| r.timestamp)
    } else {
        match hub.index(device) {
            None => return fail(out, E_INVALIDARG),
            Some(i) if !state.slots[i].connected => return fail(out, DEVICE_DISCONNECTED),
            Some(i) => newest(i),
        }
    };
    tracing::trace!(
        kind = format_args!("{kind:#x}"),
        device = ?hub.index(device),
        sequence = found.map(|r| r.sequence),
        "current reading"
    );
    hand(out, found)
}

/// The reading after (`forward`) or before `reference` on its device.
fn relative(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
    forward: bool,
) -> HRESULT {
    if reference.is_null() {
        return fail(out, E_INVALIDARG);
    }
    let hub = hub(this);
    // SAFETY: a reading we handed out and the title still holds.
    let reference = unsafe { &*reference };
    // shortcut: with no device given only the reference's device is walked,
    // not every device's readings in time order; the title walks
    // only keyboard readings (one device) and the current pad's previous one.
    let Some(index) = hub.index(reference.device) else {
        return fail(out, E_INVALIDARG);
    };
    if !device.is_null() && !std::ptr::eq(device, reference.device) {
        return fail(out, E_INVALIDARG);
    }
    let state = hub.state();
    let history = &state.slots[index].history;
    if history
        .front()
        .is_none_or(|oldest| reference.sequence < oldest.sequence)
    {
        return fail(out, REFERENCE_TOO_OLD);
    }
    let wanted = |r: &&Ref| r.kind() & kind != 0;
    let found = if forward {
        history
            .iter()
            .filter(|r| r.sequence > reference.sequence)
            .find(wanted)
    } else {
        history
            .iter()
            .rev()
            .filter(|r| r.sequence < reference.sequence)
            .find(wanted)
    };
    hand(out, found)
}
extern "system" fn next_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, true)
}
extern "system" fn previous_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, false)
}
/// The device's reading at `time`, among those still kept.
extern "system" fn temporal_reading(
    this: This,
    time: u64,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let Some(index) = hub.index(device) else {
        return fail(out, E_INVALIDARG);
    };
    let state = hub.state();
    let history = &state.slots[index].history;
    hand(out, history.iter().rev().find(|r| r.timestamp <= time))
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn token(out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
    }
    S_OK
}

// shortcut: reading callbacks never run; the title registers none
// (it polls).
extern "system" fn register_reading(
    _: This,
    _device: *const c_void,
    _kind: u32,
    _threshold: f32,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    tracing::warn!("input reading callbacks are never called");
    token(out)
}

/// Device callbacks run on our poll thread when a device comes or goes.
/// Enumeration reports the devices already there: blocking on the caller's
/// thread before we return (the title registers holding a lock its callback
/// takes again), asynchronous on the next poll.
extern "system" fn register_device(
    this: This,
    device: *const Device,
    kind: u32,
    status: u32,
    enumeration: u32,
    context: *mut c_void,
    callback: Option<DeviceCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let hub = hub(this);
    let registration = Registration {
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        device: device as usize,
        kind,
        status,
        context: context as usize,
        callback,
    };
    let mut found = Vec::new();
    {
        let mut state = hub.state();
        if enumeration != 0 && status & STATUS_CONNECTED != 0 {
            let now = now();
            found = (0..DEVICES)
                .filter(|&i| state.slots[i].connected && registration.matches(&hub.devices, i))
                .map(|i| registration.event(i, now, hub.devices[i].status(true), 0))
                .collect();
        }
        tracing::info!(
            kind = format_args!("{kind:#x}"),
            enumeration,
            devices = found.len(),
            "input device callback"
        );
        state.callbacks.push(registration);
        if enumeration == ASYNC_ENUMERATION {
            state.pending.append(&mut found);
        }
    }
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(registration.token) };
    }
    hub.deliver(found);
    S_OK
}
/// Guide button and keyboard layout callbacks: neither ever changes here.
extern "system" fn register_other(
    _: This,
    _device: *const c_void,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    token(out)
}

fn forget(this: This, token: u64) {
    let mut state = hub(this).state();
    state.callbacks.retain(|r| r.token != token);
    state.pending.retain(|e| e.registration.token != token);
}
extern "system" fn stop_callback(this: This, token: u64) {
    forget(this, token);
}
/// Stops the callback, then waits up to `timeout` µs for a call of it that
/// is running; false on time-out, or from inside that callback (it cannot
/// wait for itself), as documented. Either way it is never called again.
extern "system" fn unregister_callback(this: This, token: u64, timeout: u64) -> bool {
    forget(this, token);
    let hub = hub(this);
    let me = std::thread::current().id();
    let deadline = Instant::now().checked_add(Duration::from_micros(timeout));
    let mut state = hub.state();
    loop {
        let running = state.running.iter().filter(|r| r.0 == token);
        if running.clone().any(|r| r.1 == me) {
            return false;
        }
        if running.count() == 0 {
            return true;
        }
        state = match deadline {
            None => hub.returned.wait(state).unwrap_or_else(PoisonError::into_inner),
            Some(deadline) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let waited = hub.returned.wait_timeout(state, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
    }
}

/// Dispatcher and aggregate device: no title of ours asks for them.
extern "system" fn create_dispatcher(_: This, out: Out) -> HRESULT {
    tracing::warn!("input dispatcher not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn create_aggregate(_: This, _kind: u32, out: Out) -> HRESULT {
    tracing::warn!("aggregate input device not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn find_by_id(this: This, id: *const [u8; 32], out: Out) -> HRESULT {
    if id.is_null() || out.is_null() {
        return fail(out, E_INVALIDARG);
    }
    // SAFETY: checked non-null; the title passes a device id.
    let id = unsafe { &*id };
    match hub(this).devices.iter().find(|d| d.info.id == *id) {
        Some(device) => {
            // SAFETY: checked non-null.
            unsafe { out.write((device as *const Device).cast()) };
            S_OK
        }
        None => fail(out, DEVICE_NOT_FOUND),
    }
}
/// Lookup by object, platform handle or platform string: our devices have
/// none of these.
extern "system" fn find_device(_: This, _value: *const c_void, out: Out) -> HRESULT {
    fail(out, DEVICE_NOT_FOUND)
}
extern "system" fn enable_oem_device(
    _: This,
    _vendor: u16,
    _product: u16,
    _interface: u8,
    _collection: u8,
) -> HRESULT {
    S_OK
}
extern "system" fn set_focus_policy(_: This, _policy: u32) {}

static INPUT: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    timestamp as *const (),           // 0x18
    current_reading as *const (),     // 0x20
    next_reading as *const (),        // 0x28
    previous_reading as *const (),    // 0x30
    temporal_reading as *const (),    // 0x38
    register_reading as *const (),    // 0x40
    register_device as *const (),     // 0x48
    register_other as *const (),      // 0x50 guide button
    register_other as *const (),      // 0x58 keyboard layout
    stop_callback as *const (),       // 0x60
    unregister_callback as *const (), // 0x68
    create_dispatcher as *const (),   // 0x70
    create_aggregate as *const (),    // 0x78
    find_by_id as *const (),          // 0x80
    find_device as *const (),         // 0x88 by object
    find_device as *const (),         // 0x90 by platform handle
    find_device as *const (),         // 0x98 by platform string
    enable_oem_device as *const (),   // 0xa0
    set_focus_policy as *const (),    // 0xa8
]);

extern "system" fn device_info(this: *const Device) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { &(*this).info }
}
extern "system" fn device_status(this: *const Device) -> u32 {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    device.status(device.hub().state().slots[device.index].connected)
}
// shortcut: trigger motors are dropped (XInput has none). The host API that
// drives them without a redistributable is Windows.Gaming.Input (WinRT
// `Gamepad.Vibration`), which needs WinRT bindings this crate lacks outside
// diagnostics builds; the title sends trigger levels in slot 0x50.
extern "system" fn set_rumble(this: *const Device, params: *const [f32; 4]) {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    let one_pad = device.hub().one_pad;
    if device.index >= PADS && !(one_pad && device.index == FALLBACK) {
        return;
    }
    let [low, high, ..] = if params.is_null() {
        [0.0; 4]
    } else {
        // SAFETY: checked non-null; four motor levels.
        unsafe { *params }
    };
    let speed = |level: f32| (level.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let mut source = lock(&device.hub().source);
    if one_pad {
        // The one pad is every host pad.
        for slot in 0..PADS {
            if source.pad(slot).is_some() {
                source.rumble(slot, speed(low), speed(high));
            }
        }
    } else {
        source.rumble(device.index, speed(low), speed(high));
    }
}
extern "system" fn unsupported<const SLOT: usize>(_: *const c_void) -> HRESULT {
    tracing::warn!(
        slot = format_args!("{SLOT:#x}"),
        "input device method not implemented"
    );
    E_NOTIMPL
}

// Output and raw access we do not drive, answered as by a device that has
// none of it: our devices list no force-feedback or haptic motors and no
// raw reports, so the title has nothing to make, power or gain.

/// `GetBatteryState(state)`: a battery that is not there (all zero:
/// no charge rates or capacities, `GameInputBatteryNotPresent`), never
/// left unwritten.
extern "system" fn battery_state(_: *const Device, state: *mut [u32; 5]) {
    if !state.is_null() {
        // SAFETY: checked non-null; the title passes room for the state.
        unsafe { state.write([0; 5]) };
    }
}
/// `CreateForceFeedbackEffect(motor, params, effect)`: there is no motor
/// `motor`; no effect.
extern "system" fn force_feedback_effect(_: *const Device, _motor: u32, _params: *const c_void, out: Out) -> HRESULT {
    fail(out, E_INVALIDARG)
}
/// `IsForceFeedbackMotorPoweredOn(motor)`: no motor is.
extern "system" fn motor_powered(_: *const Device, _motor: u32) -> bool {
    false
}
/// `SetForceFeedbackMotorGain`, `SetInputSynchronizationState`,
/// `SendInputSynchronizationHint`, `PowerOff` and
/// `ReleaseExclusiveRawDeviceAccess`: nothing to do, nothing returned.
extern "system" fn ignored(_: *const Device) {}
/// `SetHapticMotorState(motor, params)`: there is no motor `motor`.
extern "system" fn haptic_state(_: *const Device, _motor: u32, _params: *const c_void) -> HRESULT {
    E_INVALIDARG
}
/// `CreateRawDeviceReport(id, kind, report)`: no raw reports.
extern "system" fn raw_report(_: *const Device, _id: u32, _kind: u32, out: Out) -> HRESULT {
    fail(out, E_NOTIMPL)
}
/// `GetRawDeviceFeature(id, report)`: as [`raw_report`].
extern "system" fn raw_feature(_: *const Device, _id: u32, out: Out) -> HRESULT {
    fail(out, E_NOTIMPL)
}
/// `SetRawDeviceFeature(report)` and `SendRawDeviceOutput(report)`.
extern "system" fn raw_send(_: *const Device, _report: *const c_void) -> HRESULT {
    E_NOTIMPL
}
/// `SendRawDeviceOutputWithResponse(report, response)`: no response.
extern "system" fn raw_send_answered(_: *const Device, _report: *const c_void, out: Out) -> HRESULT {
    fail(out, E_NOTIMPL)
}
/// `ExecuteRawDeviceIoControl(code, in size, in, out size, out, written)`:
/// nothing written.
extern "system" fn raw_control(
    _: *const Device,
    _code: u32,
    _in_size: usize,
    _input: *const c_void,
    _out_size: usize,
    _output: *mut c_void,
    written: *mut usize,
) -> HRESULT {
    if !written.is_null() {
        // SAFETY: checked non-null; the title passes room for a size.
        unsafe { written.write(0) };
    }
    E_NOTIMPL
}
/// `AcquireExclusiveRawDeviceAccess(timeout)`: not granted.
extern "system" fn raw_exclusive(_: *const Device, _timeout: u64) -> bool {
    false
}

/// The `IGameInputDevice` methods, in the order of the API's header.
static DEVICE: Table<22> = Table([
    no_interface as *const (),          // 0x00
    add_ref as *const (),               // 0x08 AddRef
    add_ref as *const (),               // 0x10 Release
    device_info as *const (),           // 0x18 GetDeviceInfo
    device_status as *const (),         // 0x20 GetDeviceStatus
    battery_state as *const (),         // 0x28 GetBatteryState
    force_feedback_effect as *const (), // 0x30 CreateForceFeedbackEffect
    motor_powered as *const (),         // 0x38 IsForceFeedbackMotorPoweredOn
    ignored as *const (),               // 0x40 SetForceFeedbackMotorGain
    haptic_state as *const (),          // 0x48 SetHapticMotorState
    set_rumble as *const (),            // 0x50 SetRumbleState
    ignored as *const (),               // 0x58 SetInputSynchronizationState
    ignored as *const (),               // 0x60 SendInputSynchronizationHint
    ignored as *const (),               // 0x68 PowerOff
    raw_report as *const (),            // 0x70 CreateRawDeviceReport
    raw_feature as *const (),           // 0x78 GetRawDeviceFeature
    raw_send as *const (),              // 0x80 SetRawDeviceFeature
    raw_send as *const (),              // 0x88 SendRawDeviceOutput
    raw_send_answered as *const (),     // 0x90 SendRawDeviceOutputWithResponse
    raw_control as *const (),           // 0x98 ExecuteRawDeviceIoControl
    raw_exclusive as *const (),         // 0xa0 AcquireExclusiveRawDeviceAccess
    ignored as *const (),               // 0xa8 ReleaseExclusiveRawDeviceAccess
]);

/// The device methods before output queries were answered
/// (`VICTORY_GAMEINPUT_OUTPUT=0`).
static DEVICE_BEFORE: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    device_info as *const (),         // 0x18
    device_status as *const (),       // 0x20
    unsupported::<0x28> as *const (), // battery
    unsupported::<0x30> as *const (), // force feedback
    unsupported::<0x38> as *const (), //
    unsupported::<0x40> as *const (), //
    unsupported::<0x48> as *const (), // haptics
    set_rumble as *const (),          // 0x50
    unsupported::<0x58> as *const (), // input synchronization
    unsupported::<0x60> as *const (), //
    unsupported::<0x68> as *const (), // power off
    unsupported::<0x70> as *const (), // raw device access
    unsupported::<0x78> as *const (), //
    unsupported::<0x80> as *const (), //
    unsupported::<0x88> as *const (), //
    unsupported::<0x90> as *const (), //
    unsupported::<0x98> as *const (), //
    unsupported::<0xa0> as *const (), //
    unsupported::<0xa8> as *const (), //
]);

fn reading<'a>(this: *const Reading) -> &'a Reading {
    // SAFETY: a reading we handed out and the title still holds.
    unsafe { &*this }
}
extern "system" fn reading_add_ref(this: *const Reading) -> u32 {
    reading(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
extern "system" fn reading_release(this: *const Reading) -> u32 {
    let left = reading(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference is gone; `Ref::new` boxed it.
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}
extern "system" fn input_kind(this: *const Reading) -> u32 {
    reading(this).kind()
}
extern "system" fn sequence_number(this: *const Reading, kind: u32) -> u64 {
    let reading = reading(this);
    if reading.kind() & kind != 0 {
        reading.sequence
    } else {
        0
    }
}
extern "system" fn reading_timestamp(this: *const Reading) -> u64 {
    reading(this).timestamp
}
extern "system" fn reading_device(this: *const Reading, out: *mut *const Device) {
    if !out.is_null() {
        // SAFETY: checked non-null; devices need no reference.
        unsafe { out.write(reading(this).device) };
    }
}
extern "system" fn key_count(this: *const Reading) -> u32 {
    match &reading(this).value {
        Value::Keys(keys) => keys.len() as u32,
        Value::Pad(_) => 0,
    }
}
extern "system" fn key_state(this: *const Reading, count: u32, out: *mut KeyState) -> u32 {
    let Value::Keys(keys) = &reading(this).value else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let n = keys.len().min(count as usize);
    // SAFETY: the title passes room for `count` keys.
    unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), out, n) };
    n as u32
}
extern "system" fn gamepad_state(this: *const Reading, out: *mut PadState) -> bool {
    match &reading(this).value {
        Value::Pad(state) if !out.is_null() => {
            // SAFETY: checked non-null.
            unsafe { out.write(*state) };
            true
        }
        _ => false,
    }
}
/// Kinds our devices do not have: no count, no state.
extern "system" fn nothing(_: *const c_void) -> usize {
    0
}

static READING: Table<25> = Table([
    no_interface as *const (),      // 0x00
    reading_add_ref as *const (),   // 0x08
    reading_release as *const (),   // 0x10
    input_kind as *const (),        // 0x18
    sequence_number as *const (),   // 0x20
    reading_timestamp as *const (), // 0x28
    reading_device as *const (),    // 0x30
    nothing as *const (),           // 0x38 raw report
    nothing as *const (),           // 0x40 controller axes, buttons, switches
    nothing as *const (),           // 0x48
    nothing as *const (),           // 0x50
    nothing as *const (),           // 0x58
    nothing as *const (),           // 0x60
    nothing as *const (),           // 0x68
    key_count as *const (),         // 0x70
    key_state as *const (),         // 0x78
    nothing as *const (),           // 0x80 mouse
    nothing as *const (),           // 0x88 touch
    nothing as *const (),           // 0x90
    nothing as *const (),           // 0x98 motion
    nothing as *const (),           // 0xa0 arcade stick
    nothing as *const (),           // 0xa8 flight stick
    gamepad_state as *const (),     // 0xb0
    nothing as *const (),           // 0xb8 racing wheel
    nothing as *const (),           // 0xc0 UI navigation
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "gameinput",
        dlls: &["gameinput.dll"],
        // Titles import it by ordinal only.
        exports: vec![HleExport {
            name: "#1",
            address: GameInputCreate as *const () as usize,
        }],
    }
}

/// Host input: XInput pads, the keyboard while our process has focus.
#[cfg(windows)]
mod host {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW,
    };
    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
        XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
        XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_LEFT_THUMB,
        XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START,
        XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE, XINPUT_VIBRATION, XInputGetState,
        XInputSetState,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetForegroundWindow, GetWindowInfo, GetWindowThreadProcessId, HTCLIENT,
        PostMessageW, SetCursorPos, WINDOWINFO, WM_MOUSEMOVE, WM_SETCURSOR,
    };

    use super::*;

    /// Asking XInput about an empty slot is slow; look again this often.
    const EMPTY_SLOT_RECHECK: Duration = Duration::from_secs(1);

    const BUTTONS: [(u16, u32); 14] = [
        (XINPUT_GAMEPAD_START, MENU),
        (XINPUT_GAMEPAD_BACK, VIEW),
        (XINPUT_GAMEPAD_A, A),
        (XINPUT_GAMEPAD_B, B),
        (XINPUT_GAMEPAD_X, X),
        (XINPUT_GAMEPAD_Y, Y),
        (XINPUT_GAMEPAD_DPAD_UP, UP),
        (XINPUT_GAMEPAD_DPAD_DOWN, DOWN),
        (XINPUT_GAMEPAD_DPAD_LEFT, LEFT),
        (XINPUT_GAMEPAD_DPAD_RIGHT, RIGHT),
        (XINPUT_GAMEPAD_LEFT_SHOULDER, LEFT_SHOULDER),
        (XINPUT_GAMEPAD_RIGHT_SHOULDER, RIGHT_SHOULDER),
        (XINPUT_GAMEPAD_LEFT_THUMB, LEFT_STICK),
        (XINPUT_GAMEPAD_RIGHT_THUMB, RIGHT_STICK),
    ];

    /// Raw values, no dead zone: titles apply their own.
    pub(super) fn convert(pad: &XINPUT_GAMEPAD) -> PadState {
        let stick = |v: i16| (f32::from(v) / 32767.0).max(-1.0);
        PadState {
            buttons: BUTTONS
                .iter()
                .filter(|(host, _)| pad.wButtons & host != 0)
                .fold(0, |all, (_, bit)| all | bit),
            left_trigger: f32::from(pad.bLeftTrigger) / 255.0,
            right_trigger: f32::from(pad.bRightTrigger) / 255.0,
            left_x: stick(pad.sThumbLX),
            left_y: stick(pad.sThumbLY),
            right_x: stick(pad.sThumbRX),
            right_y: stick(pad.sThumbRY),
        }
    }

    #[derive(Default)]
    pub(super) struct Host {
        empty_until: [Option<Instant>; PADS],
        /// Mouse look: on (the cursor hidden and put back at the centre),
        /// just turned on (the cursor not yet centred).
        mouse_locked: bool,
        just_locked: bool,
        /// The player wants the mouse captured: from `mnk` turning on, the
        /// toggle key, a click on the window while freed (`mnk`); not after
        /// a release key or the toggle. Losing the focus and the settings
        /// menu free the mouse without changing it, so it comes back after.
        want_locked: bool,
        /// [`mnk`] at the poll before.
        mnk_was: bool,
        /// The toggle and release keys and the left button down at the poll before.
        toggle_was_down: bool,
        release_was_down: bool,
        left_was_down: bool,
        /// Where the cursor was put, as read back.
        anchor: (i32, i32),
        mouse_last_poll: Option<Instant>,
        mouse_look: MouseLook,
        mouse_buttons: MouseButtons,
    }

    /// The virtual keys of the mouse buttons (left, right, middle, back, forward).
    const MOUSE_VKS: [i32; bindings::MOUSE_BUTTONS] = [0x01, 0x02, 0x04, 0x05, 0x06];

    impl Host {
        fn set_mouse_locked(&mut self, locked: bool, hwnd: Option<HWND>) {
            if self.mouse_locked == locked {
                return;
            }
            self.mouse_locked = locked;
            CURSOR_LOCKED.store(locked, Ordering::Release);
            if let Some(hwnd) = hwnd {
                // The window's thread runs WM_SETCURSOR now, so the cursor
                // hides or shows at the key, before the mouse moves.
                let lparam = (HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16);
                // SAFETY: a posted message to our own process's window.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_SETCURSOR, hwnd as usize, lparam);
                }
            }
        }

        /// Frees the mouse for now (the focus lost, the settings menu, the
        /// stand-in pad away); what the player wants stays.
        fn disarm_mouse(&mut self, hwnd: Option<HWND>, reason: &'static str) {
            if self.mouse_locked {
                self.set_mouse_locked(false, hwnd);
                tracing::info!(reason, "mouse look off");
            }
            self.just_locked = false;
            self.mouse_look.reset();
            self.mouse_last_poll = None;
            self.toggle_was_down = false;
            self.release_was_down = false;
            self.left_was_down = false;
            self.mouse_buttons.reset();
        }

        /// Time since the poll before.
        fn poll_dt(&mut self) -> Duration {
            let now = Instant::now();
            self.mouse_last_poll.replace(now).map_or(POLL, |prev| now.saturating_duration_since(prev))
        }
    }

    impl Source for Host {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            if self.empty_until[slot].is_some_and(|until| Instant::now() < until) {
                return None;
            }
            let mut state = XINPUT_STATE::default();
            // SAFETY: room for the state.
            if unsafe { XInputGetState(slot as u32, &mut state) } != 0 {
                self.empty_until[slot] = Some(Instant::now() + EMPTY_SLOT_RECHECK);
                return None;
            }
            self.empty_until[slot] = None;
            #[allow(unused_mut)]
            let mut pad = convert(&state.Gamepad);
            // The scripted keys (`VICTORY_KEYS`) also press the first
            // pad's buttons, by the stand-in pad's table: with a real pad
            // connected the stand-in is not there, and a title that listens
            // to the pad (the title's start screen) saw nothing.
            if slot == 0 {
                for vk in scripted() {
                    if let Some(&(_, button)) = super::FALLBACK_BUTTONS.iter().find(|(key, _)| *key == vk) {
                        pad.buttons |= button;
                    }
                }
            }
            Some(pad)
        }

        fn keys(&mut self) -> Vec<KeyState> {
            let mut down = scripted();
            // the test hook's keys (`VICTORY_MNK_TEST`), with or without focus
            for vk in bindings::injected().keys {
                if !down.contains(&vk) {
                    down.push(vk);
                }
            }
            if focused() {
                // Left/right modifier keys only, as devices report them; no
                // mouse buttons (below 0x08).
                let held: Vec<u8> = (0x08..=0xFE_u8)
                    .filter(|vk| !(0x10..=0x12).contains(vk) && !down.contains(vk))
                    // SAFETY: plain queries.
                    .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0)
                    .collect();
                down.extend(held);
            }
            down.into_iter()
                .map(|vk| KeyState {
                    // SAFETY: plain query.
                    scan_code: unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) },
                    virtual_key: vk,
                    // shortcut: no characters (code point 0);
                    // the title reads scan codes and virtual keys only.
                    ..Default::default()
                })
                .collect()
        }

        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            let speeds = XINPUT_VIBRATION {
                wLeftMotorSpeed: low,
                wRightMotorSpeed: high,
            };
            // SAFETY: a valid vibration; an empty slot just fails.
            unsafe { XInputSetState(slot as u32, &speeds) };
        }

        /// Mouse look by warping: while on, the cursor (hidden) is put back
        /// at the client area's centre each poll and how far it moved is the
        /// right stick. No raw input, no `ClipCursor`. The mouse buttons by
        /// the bindings.
        fn mouse_pad(&mut self, active: bool) -> PadState {
            let b = bindings::current();
            // The test hook (`VICTORY_MNK_TEST`) is the mouse: no cursor,
            // with or without the focus.
            if let Some((start, script)) = bindings::script() {
                if !pc_kbm() || !active {
                    self.mouse_look.reset();
                    self.mouse_last_poll = None;
                    return PadState::default();
                }
                let held = script.at(start.elapsed());
                let dt = self.poll_dt();
                let (dx, dy) = held.look;
                let look = self.mouse_look.step(dx, dy, dt, mouse_sens(), mouse_invert_y());
                let pad = b.pad(bindings::Held { keys: &[], mouse: held.mouse });
                return PadState { right_x: look.0, right_y: look.1, ..pad };
            }
            if !pc_kbm() || !active {
                self.disarm_mouse(foreground_window(), "stand-in inactive or settings menu");
                return PadState::default();
            }
            // Mouse and keyboard turned on: captured; off: freed.
            let auto = mnk();
            if auto != self.mnk_was {
                self.mnk_was = auto;
                self.want_locked = auto;
            }
            let Some(hwnd) = foreground_window() else {
                self.disarm_mouse(None, "focus lost");
                return PadState::default();
            };
            let key_down = |vk: i32| {
                // SAFETY: a plain query.
                unsafe { GetAsyncKeyState(vk) < 0 }
            };
            let held = |inputs: &[bindings::Input]| {
                inputs.iter().any(|i| match *i {
                    bindings::Input::Key(vk) => key_down(i32::from(vk)),
                    bindings::Input::Mouse(n) => key_down(MOUSE_VKS[usize::from(n)]),
                })
            };

            // The toggle (F2 or `~`) captures the mouse or frees it.
            let toggle_down = held(&b.toggle);
            if toggle_down && !self.toggle_was_down {
                self.want_locked = !self.mouse_locked;
                tracing::info!(on = self.want_locked, "mouse look (toggle key)");
            }
            self.toggle_was_down = toggle_down;
            // Esc or P (the title's pause menu, its map) frees it: never trapped.
            let release_down = held(&b.release);
            if release_down && !self.release_was_down && self.want_locked {
                self.want_locked = false;
                tracing::info!("mouse look off (menu key)");
            }
            self.release_was_down = release_down;

            let Some((c_left, c_top, c_right, c_bottom)) = client_rect_screen(hwnd) else {
                self.disarm_mouse(Some(hwnd), "client unavailable");
                return PadState::default();
            };
            let mut pos = POINT::default();
            // SAFETY: room for the answer.
            if unsafe { GetCursorPos(&mut pos) } == 0 {
                self.disarm_mouse(Some(hwnd), "cursor query failed");
                return PadState::default();
            }
            let in_client =
                (c_left..c_right).contains(&pos.x) && (c_top..c_bottom).contains(&pos.y);
            let down = MOUSE_VKS.map(key_down);
            // Mouse and keyboard on, the mouse freed: a left click on the
            // window captures it again, and is no trigger pull.
            let mut eligible = self.mouse_locked || in_client;
            if auto && !self.want_locked && in_client && down[0] && !self.left_was_down {
                self.want_locked = true;
                eligible = false;
                tracing::info!("mouse look on (click)");
            }
            self.left_was_down = down[0];
            if self.want_locked != self.mouse_locked {
                self.set_mouse_locked(self.want_locked, Some(hwnd));
                self.just_locked = self.want_locked;
                self.mouse_look.reset();
            }
            let dt = self.poll_dt();

            let (right_x, right_y) = if self.mouse_locked {
                let cx = c_left + (c_right - c_left) / 2;
                let cy = c_top + (c_bottom - c_top) / 2;
                let moved = if self.just_locked {
                    self.just_locked = false;
                    recenter_cursor(cx, cy).map(|anchor| {
                        self.anchor = anchor;
                        (0, 0)
                    })
                } else {
                    let (dx, dy) = (pos.x - self.anchor.0, pos.y - self.anchor.1);
                    if dx != 0 || dy != 0 {
                        recenter_cursor(cx, cy).map(|anchor| {
                            self.anchor = anchor;
                            (dx, dy)
                        })
                    } else {
                        Some((0, 0))
                    }
                };
                match moved {
                    Some((dx, dy)) => {
                        self.mouse_look.step(dx, dy, dt, mouse_sens(), mouse_invert_y())
                    }
                    None => {
                        self.want_locked = false;
                        self.set_mouse_locked(false, Some(hwnd));
                        self.mouse_look.reset();
                        tracing::warn!("mouse look off (the cursor could not be moved)");
                        (0.0, 0.0)
                    }
                }
            } else {
                self.mouse_look.reset();
                (0.0, 0.0)
            };

            let pressed = self.mouse_buttons.update(down, eligible);
            let pad = b.pad(bindings::Held { keys: &[], mouse: pressed });
            PadState { right_x, right_y, ..pad }
        }
    }

    /// Debugging aid: `VICTORY_KEYS=<seconds>:<key>,...` holds each key for
    /// 0.2 s that long after input starts (`<from>-<to>:<key>`: all that
    /// time), with or without focus. A key is a
    /// letter, a digit, or `Enter`, `Esc`, `Tab`, `Back`, `Up`, `Down`,
    /// `Left`, `Right` (the stand-in pad's table maps them to buttons).
    fn scripted() -> Vec<u8> {
        static SCRIPT: LazyLock<(Instant, Vec<(Duration, Duration, u8)>)> = LazyLock::new(|| {
            let list = std::env::var("VICTORY_KEYS").unwrap_or_default();
            let keys = list.split(',').filter_map(|entry| {
                let (at, key) = entry.split_once(':')?;
                let vk = match key.trim() {
                    "Enter" => 0x0D,
                    "Esc" => 0x1B,
                    "Tab" => 0x09,
                    "Back" => 0x08,
                    "Up" => 0x26,
                    "Down" => 0x28,
                    "Left" => 0x25,
                    "Right" => 0x27,
                    k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                        k.as_bytes()[0].to_ascii_uppercase()
                    }
                    _ => return None,
                };
                let time = |t: &str| Duration::try_from_secs_f64(t.trim().parse().ok()?).ok();
                let (from, to) = match at.split_once('-') {
                    Some((from, to)) => (time(from)?, time(to)?),
                    None => (time(at)?, time(at)? + Duration::from_millis(200)),
                };
                Some((from, to, vk))
            });
            (Instant::now(), keys.collect())
        });
        let (start, keys) = &*SCRIPT;
        let now = start.elapsed();
        keys.iter()
            .filter(|&&(from, to, _)| (from..to).contains(&now))
            .map(|&(_, _, vk)| vk)
            .collect()
    }

    /// The foreground window, if it is one of ours.
    fn foreground_window() -> Option<HWND> {
        let mut process = 0;
        // SAFETY: plain queries; a null window gives process 0.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, &mut process);
            (process == GetCurrentProcessId()).then_some(hwnd)
        }
    }

    /// The foreground window is one of ours (the title's or our fallback).
    fn focused() -> bool {
        foreground_window().is_some()
    }

    /// Puts the cursor at `(cx, cy)` and reads back where it is (scaling
    /// may round it), `None` if either call fails.
    fn recenter_cursor(cx: i32, cy: i32) -> Option<(i32, i32)> {
        // SAFETY: plain call; the point is inside our own window.
        if unsafe { SetCursorPos(cx, cy) } == 0 {
            return None;
        }
        let mut settled = POINT::default();
        // SAFETY: room for the answer.
        if unsafe { GetCursorPos(&mut settled) } == 0 {
            return None;
        }
        Some((settled.x, settled.y))
    }

    /// The window's client area in screen coordinates (left, top, right,
    /// bottom), `None` when it is smaller than 64 by 64.
    fn client_rect_screen(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
        let mut info = WINDOWINFO { cbSize: size_of::<WINDOWINFO>() as u32, ..Default::default() };
        // SAFETY: room for the answer, its size set.
        if unsafe { GetWindowInfo(hwnd, &mut info) } == 0 {
            return None;
        }
        let rc = info.rcClient;
        if rc.right - rc.left < 64 || rc.bottom - rc.top < 64 {
            return None;
        }
        Some((rc.left, rc.top, rc.right, rc.bottom))
    }

    #[test]
    fn host_pads_convert_to_console_pads() {
        let pad = XINPUT_GAMEPAD {
            wButtons: XINPUT_GAMEPAD_A | XINPUT_GAMEPAD_START | XINPUT_GAMEPAD_DPAD_LEFT,
            bLeftTrigger: 255,
            sThumbLX: -32768,
            sThumbLY: 32767,
            ..Default::default()
        };
        let state = convert(&pad);
        assert_eq!(state.buttons, A | MENU | LEFT);
        assert_eq!(
            (
                state.left_trigger,
                state.left_x,
                state.left_y,
                state.right_x
            ),
            (1.0, -1.0, 1.0, 0.0)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::HleResolver;
    use crate::HostPolicy;
    use victory_loader::Provenance;
    use victory_pe::ImportSymbol;

    #[derive(Default)]
    struct FakeHost {
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        mouse: PadState,
        mouse_active_log: Vec<bool>,
        rumble: Vec<(usize, u16, u16)>,
    }

    struct Fake(Arc<Mutex<FakeHost>>);

    impl Source for Fake {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            self.0.lock().unwrap().pads[slot]
        }
        fn keys(&mut self) -> Vec<KeyState> {
            self.0.lock().unwrap().keys.clone()
        }
        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            self.0.lock().unwrap().rumble.push((slot, low, high));
        }
        fn mouse_pad(&mut self, active: bool) -> PadState {
            let mut host = self.0.lock().unwrap();
            host.mouse_active_log.push(active);
            if active { host.mouse } else { PadState::default() }
        }
    }

    fn fake() -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        fake_with(false)
    }

    fn fake_with(one_pad: bool) -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        let host = Arc::new(Mutex::new(FakeHost::default()));
        let hub = Hub::new(Box::new(Fake(Arc::clone(&host))), one_pad);
        hub.poll();
        (hub, host)
    }

    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            scan_code: u32::from(virtual_key) + 0x100,
            virtual_key,
            ..Default::default()
        }
    }

    fn slot<F: Copy, T>(object: *const T, offset: usize) -> F {
        // SAFETY: our objects start with their table, which has the slot.
        let f = unsafe { *(*(object as *const *const *const ())).add(offset / 8) };
        // SAFETY: the caller names the slot's signature.
        unsafe { std::mem::transmute_copy(&f) }
    }

    /// Device callbacks seen: device index, current and previous status.
    type Log = Mutex<Vec<(usize, u32, u32)>>;

    extern "system" fn record(
        _token: u64,
        context: *mut c_void,
        device: *const Device,
        _timestamp: u64,
        current: u32,
        previous: u32,
    ) {
        // SAFETY: the test passes its log and one of the hub's devices.
        let (log, index) = unsafe { (&*(context as *const Log), (*device).index) };
        log.lock().unwrap().push((index, current, previous));
    }

    fn register(hub: &Hub, kind: u32, enumeration: u32, log: &Log) -> u64 {
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let mut token = 0;
        let context = log as *const Log as *mut c_void;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let hr = register(
            &hub.object,
            std::ptr::null(),
            kind,
            1,
            enumeration,
            context,
            Some(record),
            &mut token,
        );
        assert_eq!(hr, S_OK);
        assert_ne!(token, 0);
        token
    }

    fn result(hr: HRESULT, out: *const c_void) -> Result<*const Reading, HRESULT> {
        if hr == S_OK {
            Ok(out.cast())
        } else {
            assert!(out.is_null());
            Err(hr)
        }
    }

    fn current(hub: &Hub, kind: u32, device: usize) -> Result<*const Reading, HRESULT> {
        type Current = extern "system" fn(This, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let hr = slot::<Current, _>(&hub.object, 0x20)(
            &hub.object,
            kind,
            &hub.devices[device],
            &mut out,
        );
        result(hr, out)
    }

    fn walk(hub: &Hub, offset: usize, from: *const Reading) -> Result<*const Reading, HRESULT> {
        type Walk = extern "system" fn(This, *const Reading, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let device = reading(from).device;
        let hr =
            slot::<Walk, _>(&hub.object, offset)(&hub.object, from, GAMEPAD_KIND, device, &mut out);
        result(hr, out)
    }

    fn pad(reading: *const Reading) -> PadState {
        let mut state = PadState::default();
        let get =
            slot::<extern "system" fn(*const Reading, *mut PadState) -> bool, _>(reading, 0xb0);
        assert!(get(reading, &mut state));
        state
    }

    fn stamp(reading: *const Reading) -> (u64, u64) {
        let time = slot::<extern "system" fn(*const Reading) -> u64, _>(reading, 0x28);
        let sequence = slot::<extern "system" fn(*const Reading, u32) -> u64, _>(reading, 0x20);
        (time(reading), sequence(reading, GAMEPAD_KIND))
    }

    fn release(reading: *const Reading) {
        slot::<extern "system" fn(*const Reading) -> u32, _>(reading, 0x10)(reading);
    }

    #[test]
    fn ordinal_one_resolves_to_create() {
        let r = HleResolver::new(HostPolicy::none());
        assert_eq!(
            r.classify("GameInput.dll", &ImportSymbol::Ordinal(1)),
            Some(Provenance::Hle)
        );
        assert_eq!(r.classify("GameInput.dll", &ImportSymbol::Ordinal(2)), None);
    }

    #[test]
    fn pads_connect_report_and_disconnect() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        // Blocking enumeration ran before registration returned: with no
        // host pad the keyboard's stand-in is the only one.
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        host.lock().unwrap().pads[1] = Some(PadState {
            buttons: A,
            left_x: 0.5,
            ..Default::default()
        });
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[1..],
            [(1, STATUS_CONNECTED | STATUS_OUTPUT, 0), (FALLBACK, 0, STATUS_CONNECTED)]
        );

        let first = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(first).buttons, A);
        assert_eq!(pad(first).left_x, 0.5);
        // No change, no new reading.
        hub.poll();
        let again = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(again, first);
        release(again);

        std::thread::sleep(Duration::from_millis(2));
        host.lock().unwrap().pads[1].as_mut().unwrap().buttons = B;
        hub.poll();
        let second = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(second).buttons, B);
        let (t1, s1) = stamp(first);
        let (t2, s2) = stamp(second);
        assert!(t2 > t1 && s2 == s1 + 1);
        assert!(t2 <= now());

        // The title's edge check: previous of current, and back again.
        assert_eq!(walk(hub, 0x30, second), Ok(first));
        assert_eq!(walk(hub, 0x28, first), Ok(second));
        assert_eq!(walk(hub, 0x28, second), Err(READING_NOT_FOUND));
        assert_eq!(walk(hub, 0x30, first), Err(READING_NOT_FOUND));
        for r in [first, first, second, second] {
            release(r);
        }

        host.lock().unwrap().pads[1] = None;
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[3..],
            [(1, 0, STATUS_CONNECTED | STATUS_OUTPUT), (FALLBACK, STATUS_CONNECTED, 0)]
        );
        assert_eq!(current(hub, GAMEPAD_KIND, 1), Err(DEVICE_DISCONNECTED));
        // The stand-in is back, at rest.
        let rest = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(rest), PadState::default());
        release(rest);
    }

    #[test]
    fn keys_feed_the_keyboard_and_the_stand_in_pad() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, KEYBOARD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(KEYBOARD, STATUS_CONNECTED, 0)]);

        let keys = vec![key(b'W'), key(0x0D), key(b'L'), key(b'C')];
        host.lock().unwrap().keys = keys.clone();
        hub.poll();
        let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let count = slot::<extern "system" fn(*const Reading) -> u32, _>(r, 0x70);
        let state =
            slot::<extern "system" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
        assert_eq!(count(r), 4);
        let mut got = [KeyState::default(); 8];
        assert_eq!(state(r, 8, got.as_mut_ptr()), 4);
        assert_eq!(got[..4], keys[..]);
        release(r);

        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(
            pad(r),
            PadState {
                buttons: A,
                left_y: 1.0,
                right_x: 1.0,
                right_trigger: 1.0,
                ..Default::default()
            }
        );
        release(r);
        // A keyboard reading is no gamepad reading.
        assert_eq!(current(hub, GAMEPAD_KIND, KEYBOARD), Err(READING_NOT_FOUND));
    }

    #[test]
    fn a_host_pad_feeds_the_one_pad_which_never_goes() {
        let (hub, host) = fake_with(true);
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        // Its rumble reaches every host pad: it takes output.
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED | STATUS_OUTPUT, 0)]);
        let pad = |hub: &Hub| match &hub.state().slots[FALLBACK].history.back().unwrap().value {
            Value::Pad(p) => *p,
            Value::Keys(_) => unreachable!(),
        };
        host.lock().unwrap().keys = vec![key(b'D')];
        hub.poll();
        assert_eq!(pad(hub).left_x, 1.0);
        // A pad is switched on, in any slot: its input arrives, beside the
        // keyboard's, and no device comes or goes.
        host.lock().unwrap().pads[2] = Some(PadState { buttons: A, left_y: -0.5, ..Default::default() });
        hub.poll();
        let p = pad(hub);
        assert_eq!((p.buttons, p.left_x, p.left_y), (A, 1.0, -0.5));
        let device: *const Device = &hub.devices[FALLBACK];
        set_rumble(device, &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(host.lock().unwrap().rumble, [(2, u16::MAX, 0)]);
        // And off again.
        host.lock().unwrap().pads[2] = None;
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(!hub.state().slots[2].connected);
    }

    #[test]
    fn async_enumeration_waits_for_the_poll_and_unregistering_stops_callbacks() {
        let (hub, host) = fake();
        let log = Log::default();
        let token = register(hub, GAMEPAD_KIND, ASYNC_ENUMERATION, &log);
        assert!(log.lock().unwrap().is_empty());
        hub.poll();
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(unregister(&hub.object, token, 5000));
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn unregistering_waits_for_a_running_callback() {
        use std::sync::atomic::AtomicBool;
        static INSIDE: AtomicBool = AtomicBool::new(false);
        static LEAVE: AtomicBool = AtomicBool::new(false);
        static FROM_INSIDE: AtomicU32 = AtomicU32::new(0);
        extern "system" fn slow(
            token: u64,
            context: *mut c_void,
            _: *const Device,
            _: u64,
            _: u32,
            _: u32,
        ) {
            // From inside its own callback, unregistering fails at once.
            let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(context, 0x68);
            if !unregister(context.cast(), token, 0) {
                FROM_INSIDE.fetch_add(1, Ordering::SeqCst);
            }
            INSIDE.store(true, Ordering::SeqCst);
            while !LEAVE.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let (hub, host) = fake();
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let mut token = 0;
        let context = (&raw const hub.object).cast_mut().cast();
        assert_eq!(
            register(&hub.object, std::ptr::null(), GAMEPAD_KIND, 1, 0, context, Some(slow), &mut token),
            S_OK
        );
        host.lock().unwrap().pads[1] = Some(PadState::default());
        let poller = std::thread::spawn(|| hub.poll());
        while !INSIDE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(!unregister(&hub.object, token, 5000), "times out while it runs");
        let leave = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            LEAVE.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        assert!(unregister(&hub.object, token, u64::MAX), "waits for it");
        assert!(start.elapsed() >= Duration::from_millis(40));
        assert_eq!(FROM_INSIDE.load(Ordering::SeqCst), 1);
        poller.join().unwrap();
        leave.join().unwrap();
    }

    #[test]
    fn devices_are_found_by_id_and_rumble_reaches_the_host() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let device = &hub.devices[2] as *const Device;
        let info = slot::<extern "system" fn(*const Device) -> *const u8, _>(device, 0x18);
        // SAFETY: the info has the id at +0x20.
        let id = unsafe { *(info(device).add(0x20) as *const [u8; 32]) };
        assert_ne!(id, [0; 32]);

        type Find = extern "system" fn(This, *const [u8; 32], Out) -> HRESULT;
        let find = slot::<Find, _>(&hub.object, 0x80);
        let mut out = std::ptr::null();
        assert_eq!(find(&hub.object, &id, &mut out), S_OK);
        assert_eq!(out, device.cast());
        assert_eq!(find(&hub.object, &[1; 32], &mut out), DEVICE_NOT_FOUND);
        assert!(out.is_null());

        type Rumble = extern "system" fn(*const Device, *const [f32; 4]);
        let rumble = slot::<Rumble, _>(device, 0x50);
        rumble(device, &[0.5, 1.0, 1.0, 1.0]);
        rumble(&hub.devices[FALLBACK], &[1.0; 4]);
        rumble(device, std::ptr::null());
        assert_eq!(host.lock().unwrap().rumble, [(2, 32767, 65535), (2, 0, 0)]);
    }

    /// A pad whose rumble reaches the host says it takes output, the
    /// keyboard does not; the output methods we do not drive answer "none"
    /// (false, a cleared out pointer, an absent battery), not `E_NOTIMPL`.
    #[test]
    fn output_queries_answer_as_a_device_without_motors() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let pad = &hub.devices[2] as *const Device;
        let status = slot::<extern "system" fn(*const Device) -> u32, _>(pad, 0x20);
        assert_eq!(status(pad), STATUS_CONNECTED | STATUS_OUTPUT);
        assert_eq!(status(&hub.devices[KEYBOARD]), STATUS_CONNECTED);
        // Without one pad the stand-in's rumble goes nowhere; it is gone
        // anyway while a host pad is there.
        assert_eq!(hub.devices[FALLBACK].status(true), STATUS_CONNECTED);
        assert_eq!(status(&hub.devices[1]), 0);

        let mut battery = [u32::MAX; 5];
        slot::<extern "system" fn(*const Device, *mut [u32; 5]), _>(pad, 0x28)(pad, &mut battery);
        assert_eq!(battery, [0; 5], "no battery, all written");
        let mut out: *const c_void = pad.cast();
        let effect = slot::<extern "system" fn(*const Device, u32, *const c_void, Out) -> HRESULT, _>(pad, 0x30);
        assert_eq!(effect(pad, 0, std::ptr::null(), &mut out), E_INVALIDARG);
        assert!(out.is_null());
        assert!(!slot::<extern "system" fn(*const Device, u32) -> bool, _>(pad, 0x38)(pad, 0));
        let haptic = slot::<extern "system" fn(*const Device, u32, *const c_void) -> HRESULT, _>(pad, 0x48);
        assert_eq!(haptic(pad, 0, std::ptr::null()), E_INVALIDARG);
        out = pad.cast();
        let report = slot::<extern "system" fn(*const Device, u32, u32, Out) -> HRESULT, _>(pad, 0x70);
        assert_eq!(report(pad, 0, 0, &mut out), E_NOTIMPL);
        assert!(out.is_null());
        assert!(!slot::<extern "system" fn(*const Device, u64) -> bool, _>(pad, 0xa0)(pad, 0));
        slot::<extern "system" fn(*const Device), _>(pad, 0xa8)(pad);
    }

    #[test]
    fn pc_style_keys_map_and_mouse_look_is_smoothed() {
        let keys = [
            key(b'W'),
            key(0xA0), // left Shift: A
            key(0x20), // Space: X
            key(b'R'), // B
            key(b'F'), // Y
            key(0x09), // Tab: LB
            key(b'Q'), // RB
            key(0xA2), // left Ctrl: L3
            key(b'C'), // R3, not RT
            key(b'E'), // d-pad right
            key(b'Z'), // d-pad down, not LT
            key(b'V'), // View
            key(0x1B), // Esc: Menu
        ];
        let mapped = fallback_for(&keys, true);
        assert_eq!(
            mapped.buttons,
            A | X | B | Y | LEFT_SHOULDER | RIGHT_SHOULDER | LEFT_STICK | RIGHT_STICK
                | RIGHT | DOWN | VIEW | MENU
        );
        assert_eq!((mapped.left_y, mapped.left_trigger, mapped.right_trigger), (1.0, 0.0, 0.0));
        // (the runtime's own keys are bound to nothing: `bindings` tests)

        // the mouse's part joins the stand-in pad
        let (hub, host) = fake_with(true);
        {
            let mut h = host.lock().unwrap();
            h.keys = vec![key(b'W')];
            h.mouse = PadState {
                buttons: RIGHT_STICK,
                left_trigger: 1.0,
                right_trigger: 1.0,
                right_x: 0.75,
                right_y: -0.25,
                ..Default::default()
            };
        }
        hub.poll();
        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        let got = pad(r);
        assert_eq!(got.buttons, RIGHT_STICK);
        assert_eq!(
            (got.left_y, got.left_trigger, got.right_trigger, got.right_x, got.right_y),
            (1.0, 1.0, 1.0, 0.75, -0.25)
        );
        release(r);

        let mut look = MouseLook::default();
        let (rx, ry) = look.step(20, -10, POLL, 1.0, false);
        assert!((0.3..=1.0).contains(&rx), "right: +x, got {rx}");
        assert!((0.15..=1.0).contains(&ry), "up (-dy): +y, got {ry}");
        look.reset();
        let (_, ry_inv) = look.step(0, -10, POLL, 1.0, true);
        assert!(ry_inv < -0.15, "inverted: {ry_inv}");
        for _ in 0..40 {
            look.step(0, 0, POLL, 1.0, false);
        }
        assert_eq!(look.step(0, 0, POLL, 1.0, false), (0.0, 0.0), "settles to rest");
        // a slow pixel lands past a pad's dead zone, in its direction
        let (fine_x, fine_y) = look.step(1, 0, POLL, 0.3, false);
        assert!((0.24..0.26).contains(&fine_x) && fine_y == 0.0, "a slow pixel counts: {fine_x}");
        // a turn holds over a poll or two without movement, then stops at once
        look.reset();
        look.step(30, 0, POLL, 1.0, false);
        assert!(look.step(0, 0, POLL, 1.0, false).0 > 0.5);
        for _ in 0..3 {
            look.step(0, 0, POLL, 1.0, false);
        }
        assert_eq!(look.step(0, 0, POLL, 1.0, false), (0.0, 0.0), "40 ms still: stopped");
        // the deflection never leaves -1..1, and a held diagonal keeps its direction
        let (big_x, big_y) = look.step(500, 500, POLL, 5.0, false);
        assert!(big_x <= 1.0 && big_y >= -1.0);
        look.reset();
        let mut last = (0.0, 0.0);
        for _ in 0..30 {
            last = look.step(15, -5, POLL, 1.0, false);
        }
        assert!((last.0.hypot(last.1) - 1.0).abs() < 1e-3, "full: {last:?}");
        assert!((last.1 / last.0 - 1.0 / 3.0).abs() < 1e-3, "15 right, 5 up: {last:?}");

        assert!(parse_env_flag("1") && parse_env_flag(" true ") && parse_env_flag("YES"));
        for off in ["0", " 0 ", "false", ""] {
            assert!(!parse_env_flag(off), "{off:?}");
        }

        // a button held from outside and dragged in fires nothing until
        // pressed afresh
        let mut buttons = MouseButtons::default();
        let m = |l: bool, r: bool, mid: bool| [l, r, mid, false, false];
        let none = [false; bindings::MOUSE_BUTTONS];
        assert_eq!(buttons.update(m(true, false, false), true), none);
        assert_eq!(buttons.update(m(true, false, false), true), none);
        assert_eq!(buttons.update(m(false, false, false), true), none);
        assert_eq!(buttons.update(m(true, false, false), false), none);
        assert_eq!(buttons.update(m(true, false, false), true), none);
        assert_eq!(buttons.update(m(false, false, false), true), none);
        assert_eq!(buttons.update(m(true, false, true), true), m(true, false, true));
        assert_eq!(buttons.update(m(true, false, true), false), m(true, false, true));
        assert_eq!(buttons.update(m(false, false, false), false), none);
    }

    /// The pad a device's latest reading has.
    fn last_pad(hub: &Hub, index: usize) -> PadState {
        match &hub.state().slots[index].history.back().unwrap().value {
            Value::Pad(p) => *p,
            Value::Keys(_) => unreachable!(),
        }
    }

    #[test]
    fn mouse_and_keyboard_merge_with_a_host_pad_in_either_pad_mode() {
        // a real pad: half left stick, a little right stick, aiming (LT), A;
        // the keyboard: W (the stand-in's table in a test: no settings);
        // the mouse: looking right, shooting (RT), R3
        let pad = PadState {
            buttons: A,
            left_trigger: 1.0,
            left_x: -0.5,
            right_x: 0.2,
            right_y: -0.3,
            ..Default::default()
        };
        let mouse = PadState {
            buttons: RIGHT_STICK,
            right_x: 0.6,
            right_trigger: 1.0,
            ..Default::default()
        };
        let mut pads = [None; PADS];
        pads[1] = Some(pad);
        let want = PadState {
            buttons: A | RIGHT_STICK,
            left_trigger: 1.0,
            right_trigger: 1.0,
            left_x: -0.5,
            left_y: 1.0,
            right_x: 0.6,
            right_y: -0.3,
        };
        let poll = |one_pad: bool, merge: bool| {
            let (hub, _) = fake_with(one_pad);
            let events = hub.state().poll(&hub.devices, one_pad, pads, vec![key(b'W')], mouse, merge);
            drop(events);
            hub
        };
        // one pad (the default): always merged
        assert_eq!(last_pad(poll(true, false), FALLBACK), want);
        // each host pad a device, mouse and keyboard on: the first host pad
        // carries both (the further push of each axis), no stand-in beside it
        let hub = poll(false, true);
        assert_eq!(last_pad(hub, 1), want);
        assert!(!hub.state().slots[FALLBACK].connected);
        // off: the host pad alone, as before
        assert_eq!(last_pad(poll(false, false), 1), pad);
        // and without a host pad the stand-in carries the keyboard and mouse
        let (hub, _) = fake_with(false);
        let _ = hub.state().poll(&hub.devices, false, [None; PADS], vec![key(b'W')], mouse, true);
        assert_eq!(last_pad(hub, FALLBACK), PadState { left_y: 1.0, ..mouse });
    }

    #[test]
    fn a_host_pad_takes_the_mouse_from_the_stand_in() {
        let (hub, host) = fake_with(false);
        host.lock().unwrap().pads[0] = Some(PadState { buttons: A, ..Default::default() });
        hub.poll();
        assert_eq!(host.lock().unwrap().mouse_active_log.last(), Some(&false));
        host.lock().unwrap().pads[0] = None;
        hub.poll();
        assert_eq!(host.lock().unwrap().mouse_active_log.last(), Some(&true));
    }
}
