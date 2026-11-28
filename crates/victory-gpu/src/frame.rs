//! Frame pacing: the title sets a frame interval and waits for each frame
//! to begin. Ours is a clock started by the first interval set, ticking
//! once per interval; the token is the frame number. Each event kind
//! (origin, vblank, flip) happens once per tick, so two waits for the same
//! kind never end on the same tick: the title polls the origin
//! with "token on time-out" (starting its next frame at once) and is paced
//! by a blocking wait for the flip before each present.
//!
//! shortcut: event offsets are ignored (every event is at the tick); tie
//! the clock to presentation if a title paces by them.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::object::{HRESULT, S_FALSE, S_OK, This};

/// What a wait returns when its time is up first.
const TIMEOUT: HRESULT = S_FALSE;
/// The frame-origin event: the one that starts frames and makes tokens.
const ORIGIN: u32 = 0;
/// Make the frame's token even if the wait times out (the title starts the
/// frame early).
const TOKEN_ON_TIMEOUT: u32 = 2;
const SIXTIETH: Duration = Duration::from_micros(16_667);

/// The `fps_limit` setting (`VICTORY_FPS_LIMIT`), read again when it
/// changes: `None` leaves the title's own interval (`title`), zero is no
/// limit, else the interval of the limit. `display` (the default) is the
/// monitor's refresh rate, 60 where that is not known.
///
/// The title asks for 33.3 ms (the console's 30 frames a second) and waits
/// on this clock for each frame, so the limit is set here, in place of the
/// interval it asked for. That alone does not make a faster frame rate
/// right: the title's 30 is a setting of its own, and its timers step by
/// the time a frame took but never by less than 1/30 s, so frames shorter
/// than 33.3 ms ran the game fast (twice the wall clock at 60); and a
/// limiter of its own on `QueryPerformanceCounter`, up some 30 s in, held
/// it to 30 frames a second whatever this clock allowed. (The frame time it
/// hands its upscaler does follow the real one; its simulation's step does
/// not.) So the loader gives the title the limit's rate before it starts
/// (`victory_loader::frame_rate`; `VICTORY_TITLE_FPS=off` does not): its
/// timers' shortest step is then `1 / rate` and its limiter keeps to the
/// same rate, and game time keeps to the wall clock at any frame rate up to
/// it. That rate is set once: a limit raised in a running title is held to
/// the rate it started with by the title's limiter; one lowered is right at
/// once (longer frames are stepped by their real time). `title` leaves the
/// title its 30 and this clock its 33.3 ms.
///
/// While frame generation shows frames of its own between the title's
/// ([`GENERATING`]), `display` is the monitor's rate divided by the frames
/// shown for each one rendered (a half for 2x, a third for 3x, a quarter
/// for 4x): what AMD's frame pacing is made for.
fn limit() -> Option<Duration> {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    const TITLE: u64 = u64::MAX;
    const DISPLAY: u64 = u64::MAX - 1;
    // (Not set at all, as in a run without the settings: the title's.)
    let nanos = SET.get("VICTORY_FPS_LIMIT", |v| match v.map_or("title", str::trim) {
        "title" => TITLE,
        "off" | "0" => 0,
        "display" | "" => DISPLAY,
        n => n.parse::<u64>().ok().filter(|n| (1..=1000).contains(n)).map_or(DISPLAY, |n| 1_000_000_000 / n),
    });
    match nanos {
        TITLE => None,
        DISPLAY => Some(Duration::from_nanos(u64::from(GENERATING.load(Ordering::Relaxed).max(1)) * 1_000_000_000 / display_rate())),
        nanos => Some(Duration::from_nanos(nanos)),
    }
}

/// How many frames frame generation shows for each of the title's
/// (`crate::framegen`): 1 without it.
pub(crate) static GENERATING: AtomicU32 = AtomicU32::new(1);

/// The monitor's refresh rate in frames a second; 60 if the system does
/// not say.
pub(crate) fn display_rate() -> u64 {
    static RATE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *RATE.get_or_init(|| {
        #[cfg(windows)]
        let rate = {
            use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
            let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            // SAFETY: a plain query into our own structure.
            let found = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool();
            Some(u64::from(mode.dmDisplayFrequency)).filter(|hz| found && (24..=1000).contains(hz))
        };
        #[cfg(not(windows))]
        let rate = None;
        tracing::info!(hz = ?rate, "the display's refresh rate (60 if unknown)");
        rate.unwrap_or(60)
    })
}

/// Sleeps until `until`: the system's sleep for all but the last
/// millisecond and a half, then a short spin, since a sleep ends up to a
/// millisecond or two late.
fn sleep_until(until: Instant) {
    const SPIN: Duration = Duration::from_micros(1_500);
    let left = until.saturating_duration_since(Instant::now());
    if left > SPIN {
        std::thread::sleep(left - SPIN);
    }
    while Instant::now() < until {
        std::hint::spin_loop();
    }
}

struct Clock {
    start: Instant,
    /// The interval the clock ticks at: the limit's, or the title's.
    interval: Duration,
    /// The interval the title asked for.
    title: Duration,
    /// The tick number at `start` (ticks go on across interval changes).
    first: u64,
}

static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);
static FRAME: AtomicU64 = AtomicU64::new(0);

fn clock() -> std::sync::MutexGuard<'static, Option<Clock>> {
    CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Device method: a frame every `length` microseconds. The period is how
/// many intervals a frame may take to reach the display (pipeline depth),
/// not part of the rate.
pub(crate) extern "system" fn set_interval(
    _: This,
    _output: This,
    length: u32,
    _period: u32,
    _flags: u32,
) -> HRESULT {
    let interval = match length {
        0 => SIXTIETH,
        us => Duration::from_micros(u64::from(us)),
    };
    tracing::info!(?interval, "frame interval");
    // A new interval starts from now, after the last tick handed out.
    let first = LAST
        .iter()
        .map(|t| t.load(Ordering::Relaxed))
        .max()
        .unwrap_or(0);
    *clock() = Some(Clock {
        start: Instant::now(),
        interval: limit().unwrap_or(interval),
        title: interval,
        first,
    });
    S_OK
}

/// Device method: events are scheduled at every tick.
pub(crate) extern "system" fn schedule(
    _: This,
    _kind: u32,
    _offset: u32,
    _list: *const u8,
    _flags: u32,
) -> HRESULT {
    S_OK
}

/// Frames begun so far (frame waits that ended).
pub(crate) fn current() -> u64 {
    FRAME.load(Ordering::Relaxed)
}

/// For tests of what is done once a frame.
#[cfg(test)]
pub(crate) fn test_advance() {
    FRAME.fetch_add(1, Ordering::Relaxed);
}

/// Per event kind (origin, vblank, flip and later kinds): the last tick a
/// wait for it ended on.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn last(kind: u32) -> &'static AtomicU64 {
    &LAST[(kind as usize).min(LAST.len() - 1)]
}

/// The next tick after now and after the last one a wait for `kind` ended
/// on (an event happens once per tick: a wait woken a little early must not
/// let the next one end on the same tick), and how long until it.
fn next_tick(kind: u32) -> (u64, Duration) {
    let mut clock = clock();
    let c = clock.get_or_insert_with(|| Clock {
        start: Instant::now(),
        interval: limit().unwrap_or(SIXTIETH),
        title: SIXTIETH,
        first: 0,
    });
    // The limit was changed: ticks at the new interval from now on.
    let wanted = limit().unwrap_or(c.title);
    if wanted != c.interval {
        tracing::info!(interval = ?wanted, title = ?c.title, "frame interval set by the frame rate limit");
        let first = LAST.iter().map(|t| t.load(Ordering::Relaxed)).max().unwrap_or(0);
        (c.start, c.interval, c.first) = (Instant::now(), wanted, first);
    }
    // No limit: every wait ends at once, on a tick of its own.
    if c.interval.is_zero() {
        return (last(kind).load(Ordering::Relaxed) + 1, Duration::ZERO);
    }
    let elapsed = c.start.elapsed().as_nanos();
    let interval = c.interval.as_nanos().max(1);
    let tick =
        (c.first + (elapsed / interval + 1) as u64).max(last(kind).load(Ordering::Relaxed) + 1);
    let at = u128::from(tick - c.first) * interval;
    (
        tick,
        Duration::from_nanos(at.saturating_sub(elapsed) as u64),
    )
}

/// Device method: blocks until the next tick (or the time-out); an origin
/// wait then hands out the new frame's token. Other events keep the token
/// the title passes. Ticks are absolute (start plus whole intervals), so
/// lateness never accumulates.
pub(crate) extern "system" fn wait(
    _: This,
    kind: u32,
    timeout_ms: u32,
    _list: *const u8,
    flags: u32,
    token: *mut u64,
) -> HRESULT {
    let origin = kind == ORIGIN;
    let (mut tick, mut wait) = next_tick(kind);
    let limit = Duration::from_millis(u64::from(timeout_ms));
    // A blocking wait for an event that has happened since the last wait
    // for it ended (a frame took longer than a tick) ends at once, on the
    // tick that passed: sleeping on to the next one cost 17 ms of every
    // 730 ms frame (run 58: "2.0 frame waits sleeping 16.8 ms"). Polls (a
    // time-out shorter than a tick) answer as before.
    if limit >= wait && tick > last(kind).load(Ordering::Relaxed) + 1 {
        tick -= 1;
        wait = Duration::ZERO;
    }
    let _called = crate::timeline::span("the title's frame wait");
    let hr = if wait > limit {
        std::thread::sleep(limit);
        TIMEOUT
    } else {
        sleep_until(Instant::now() + wait);
        last(kind).fetch_max(tick, Ordering::Relaxed);
        S_OK
    };
    #[cfg(windows)]
    crate::host::signals::frame_waited(wait.min(limit));
    #[cfg(all(windows, feature = "diagnostics"))]
    {
        use crate::copystat::{C, add};
        add(C::PaceWaits, 1);
        add(C::PaceUs, wait.min(limit).as_micros() as u64);
    }
    // Frames evened out: a flip not sooner than a part of the recent mean
    // after the last.
    if kind == FLIP && hr == S_OK {
        even::flip(limit.saturating_sub(wait));
    }
    // A frame begun on a time-out takes no tick: its flip still does.
    if origin && (hr == S_OK || flags & TOKEN_ON_TIMEOUT != 0) {
        // Tokens count frames (consecutive), not ticks.
        let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
        pace::begun();
        if !token.is_null() {
            // SAFETY: checked non-null; the title passes its token.
            unsafe { token.write(frame) };
        }
    }
    #[cfg(feature = "diagnostics")]
    tracing::debug!(
        kind,
        timeout_ms,
        flags,
        hr,
        tick,
        wait_us = wait.as_micros() as u64,
        frame = current(),
        "frame wait"
    );
    hr
}

/// The flip event (the title waits for it before each present).
const FLIP: u32 = 2;

/// Frames evened out (`VICTORY_PACE=<part>`, `1` for 0.9; off by default):
/// the title's wait for the flip before a present ends no sooner than
/// `part` of the recent mean time between flips after the last one.
///
/// Why: with no submission waiting for flights the frames came in pairs, a
/// short one (under 20 ms) and a long one (50 to 80 ms), 37.5 ms on
/// average. The title keeps two frames in the air and waits for the older
/// one's bottom-of-pipe value, so its even and odd frames are two chains,
/// each held by the way through our line, the card and the landing; nothing
/// keeps the two apart, and once they meet they stay together, each pair
/// contending for the same line. The mean is learned from the flips
/// themselves (so a faster pipeline lowers it): the limit never holds the
/// frame rate below what the pipeline gives, only how the frames fall.
mod even {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::time::{Duration, Instant};

    pub(super) fn part() -> Option<f64> {
        static PART: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
        *PART.get_or_init(|| {
            let v = std::env::var("VICTORY_PACE").ok()?;
            let part = match v.trim() {
                "" | "0" | "off" => return None,
                "1" | "on" => 0.9,
                n => n.parse::<f64>().ok().filter(|p| (0.3..1.0).contains(p))?,
            };
            tracing::info!(part, "frames evened out: a flip no sooner than this part of the recent mean after the last (VICTORY_PACE)");
            Some(part)
        })
    }

    /// The last flip's end, and the mean time between flips (ms).
    static LAST: Mutex<(Option<Instant>, f64)> = Mutex::new((None, 0.0));

    /// Since the last report: flips held, and the microseconds they were.
    pub(super) static HELD: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

    /// A flip wait ends (`room`: what is left of its time-out): held until
    /// its time, if it comes sooner.
    pub(super) fn flip(room: Duration) {
        let Some(part) = part() else {
            return;
        };
        let (last, mean) = *LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = last
            && mean > 0.0
        {
            let due = last + Duration::from_secs_f64(mean * part / 1e3);
            let left = due.saturating_duration_since(Instant::now()).min(room);
            if !left.is_zero() {
                super::sleep_until(Instant::now() + left);
                HELD[0].fetch_add(1, Relaxed);
                HELD[1].fetch_add(left.as_micros() as u64, Relaxed);
            }
        }
        let now = Instant::now();
        let mut kept = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = kept.0 {
            // (A pause, a loading screen: not a frame.)
            let ms = ((now - last).as_secs_f64() * 1e3).min(250.0);
            kept.1 = if kept.1 == 0.0 { ms } else { kept.1 + (ms - kept.1) * 0.05 };
        }
        kept.0 = Some(now);
    }

    /// For the frame line: the mean, and the flips held since the last call.
    pub(crate) fn line(frames: f64) {
        if part().is_none() || frames <= 0.0 {
            return;
        }
        let mean = LAST.lock().unwrap_or_else(|e| e.into_inner()).1;
        let [n, us] = HELD.each_ref().map(|h| h.swap(0, Relaxed));
        tracing::info!(
            "frames evened out (VICTORY_PACE): the mean time between flips {mean:.1} ms; per frame {:.2} flips held, {:.2} ms each",
            n as f64 / frames,
            us as f64 / 1e3 / (n.max(1) as f64)
        );
    }
}

/// For the frame line ([`even`]).
pub(crate) fn even_line(frames: f64) {
    even::line(frames);
}

/// How even the frames are (`VICTORY_TIMER_LOG=1`): the times between frame
/// beginnings, logged every 5 s by bands, with the pairs of a short frame
/// next to a long one (a 16/33 alternation shows as many of them). After
/// readmet3xt-lab/foxhound bacb402.
mod pace {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Upper edges of the bands, in milliseconds (the last band is open).
    const BANDS: [f64; 6] = [12.0, 20.0, 28.0, 38.0, 55.0, 70.0];

    struct Stats {
        since: Instant,
        last: Option<Instant>,
        last_ms: f64,
        bands: [u32; 7],
        sum_ms: f64,
        max_ms: f64,
        n: u32,
        alternations: u32,
    }

    static STATS: Mutex<Option<Stats>> = Mutex::new(None);

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("VICTORY_TIMER_LOG").is_ok_and(|v| v.trim() == "1"))
    }

    pub(super) fn begun() {
        if !on() {
            return;
        }
        let now = Instant::now();
        let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
        let s = stats.get_or_insert_with(|| Stats {
            since: now,
            last: None,
            last_ms: 0.0,
            bands: [0; 7],
            sum_ms: 0.0,
            max_ms: 0.0,
            n: 0,
            alternations: 0,
        });
        if let Some(last) = s.last.replace(now) {
            let ms = (now - last).as_secs_f64() * 1e3;
            let band = BANDS.iter().position(|&edge| ms < edge).unwrap_or(BANDS.len());
            s.bands[band] += 1;
            s.sum_ms += ms;
            s.max_ms = s.max_ms.max(ms);
            if s.n > 0 && (ms < 20.0 && s.last_ms > 28.0 || ms > 28.0 && s.last_ms < 20.0) {
                s.alternations += 1;
            }
            s.last_ms = ms;
            s.n += 1;
        }
        if now - s.since >= Duration::from_secs(5) && s.n > 0 {
            tracing::info!(
                frames = s.n,
                mean_ms = format_args!("{:.2}", s.sum_ms / f64::from(s.n)),
                max_ms = format_args!("{:.1}", s.max_ms),
                bands = ?s.bands,
                alternations = s.alternations,
                "frame pacing: times between frame beginnings (bands <12, <20, <28, <38, <55, <70, more ms)"
            );
            s.since = now;
            s.bands = [0; 7];
            s.sum_ms = 0.0;
            s.max_ms = 0.0;
            s.n = 0;
            s.alternations = 0;
        }
    }
}

/// Device method: no statistics are kept, so none are returned.
pub(crate) extern "system" fn statistics(
    _: This,
    _token: u64,
    _kinds: u32,
    count: *mut u32,
    _out: *mut u8,
) -> HRESULT {
    if !count.is_null() {
        // SAFETY: checked non-null.
        unsafe { count.write(0) };
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_end_on_ticks_and_count_frames() {
        let null = std::ptr::null();
        assert_eq!(set_interval(null, null, 2_000, 1, 0), S_OK);
        let mut first = 0;
        assert_eq!(wait(null, 0, 1_000, std::ptr::null(), 0, &mut first), S_OK);
        let before = Instant::now();
        let mut second = 0;
        assert_eq!(wait(null, 0, 1_000, std::ptr::null(), 0, &mut second), S_OK);
        assert!(second > first);
        // At the tick, not at the time-out (a busy PC may wake it late).
        assert!(before.elapsed() <= Duration::from_millis(500));
        assert_eq!(wait(null, 0, 0, std::ptr::null(), 0, &mut second), TIMEOUT);
        // Tokens count frames, a frame started early on a time-out too.
        let mut early = 0;
        let flags = TOKEN_ON_TIMEOUT;
        assert_eq!(
            wait(null, 0, 0, std::ptr::null(), flags, &mut early),
            TIMEOUT
        );
        let mut next = 0;
        assert_eq!(wait(null, 0, 1_000, std::ptr::null(), 0, &mut next), S_OK);
        assert!(early == second + 1 && next == early + 1);
        assert!(LAST[0].load(Ordering::Relaxed) >= 2);

        // The title's loop (the clock is global, so in the same test): an
        // origin poll that times out (and starts the frame), then a
        // blocking flip wait. Each flip takes its own tick.
        const FLIP: u32 = 2;
        // (The ticks are far apart, and it may take a few tries: a busy PC
        // wakes a wait tens of milliseconds late at times.)
        assert_eq!(set_interval(null, null, 60_000, 3, 0), S_OK);
        let mut token = 0;
        let mut four = || -> Vec<u64> {
            (0..4)
                .map(|_| {
                    let _ = wait(null, 0, 0, std::ptr::null(), TOKEN_ON_TIMEOUT, &mut token);
                    assert_eq!(
                        wait(null, FLIP, u32::MAX, std::ptr::null(), 0, &mut token),
                        S_OK
                    );
                    LAST[2].load(Ordering::Relaxed)
                })
                .collect()
        };
        let mut flips = four();
        for _ in 0..10 {
            if flips.windows(2).all(|w| w[1] == w[0] + 1) {
                break;
            }
            flips = four();
        }
        assert!(flips.windows(2).all(|w| w[1] == w[0] + 1), "{flips:?}");
        // Even when a flip wait begins on the tick another just ended on.
        let (tick, _) = next_tick(FLIP);
        assert!(tick > flips[3]);
    }
}
