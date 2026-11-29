//! Frame-to-frame pacing, per frame (`VICTORY_PACING_LOG=1`; off by default,
//! every build): the overlay's strip alternated short, long, short, long with
//! a still camera at 22 frames a second. The per-second lines say only the
//! mean; these say each frame: one line per [`BATCH`] presents, written by the
//! logging thread, with for each present of the submitting thread (the time
//! the overlay draws):
//!
//! `ms/held-lists/held-title/heaps/flights+card-wait/idle/swap/rest/title-wait/title-ms/bits`
//!
//! - `ms`: since the present before (the overlay's frame time);
//! - the submitting thread's phases since then ([`super::slow::Phase`]):
//!   `held-lists` (standing for lists our threads still translate),
//!   `held-title` (for the title's fences or memory), `heaps` (the heaps'
//!   records), `flights` and `card-wait` together (the card), `idle`
//!   (nothing given), `swap-present`, and the rest of its timed work;
//! - `title-wait`: how long the title's thread stood at its presents for the
//!   line ([`super::super::queue`]'s `present`, `VICTORY_SUBMIT_FRAMES`)
//!   since the present before; `title-ms`: the time between the title's
//!   last two present calls;
//! - `bits`: the `VICTORY_AB` switches on (`crate::ab`).
//!
//! The critical path of a frame shows in which of those is not 0: the title
//! stood at its present (the line is behind), the line stood for lists (the
//! translating threads are behind), for the title (the title is behind), or
//! for the card.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use super::slow::Phase;

/// Presents per line.
const BATCH: usize = 32;

/// Whether the lines are on.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PACING_LOG"))
}

/// Nanoseconds the title stood at its presents since the line's present
/// before; the time between its last two present calls (microseconds).
static TITLE_WAIT: AtomicU64 = AtomicU64::new(0);
static TITLE_US: AtomicU64 = AtomicU64::new(0);

/// The title's present call began at `began` and returned after standing
/// `waited` nanoseconds for the line.
pub(crate) fn title_present(began: Instant, waited: u64) {
    if !on() {
        return;
    }
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if let Some(before) = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(began) {
        TITLE_US.store((began - before).as_micros() as u64, Relaxed);
    }
    TITLE_WAIT.fetch_add(waited, Relaxed);
}

static KEPT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The submitting thread presented, `us` after the present before, with
/// `phases` its time by phase since then (nanoseconds, by [`Phase`]).
pub(crate) fn frame(us: u32, phases: &[u64]) {
    if !on() {
        return;
    }
    let ms = |n: u64| n as f64 / 1e6;
    let at = |p: Phase| phases.get(p as usize).copied().unwrap_or(0);
    let named = [Phase::HeldLists, Phase::HeldTitle, Phase::Heaps, Phase::Flights, Phase::CardWait, Phase::Idle, Phase::SwapPresent];
    let all: u64 = phases.iter().sum();
    let rest = all.saturating_sub(named.iter().map(|&p| at(p)).sum());
    let one = format!(
        "{:.1}/{:.1}/{:.1}/{:.1}/{:.1}/{:.1}/{:.1}/{:.1}/{:.1}/{:.1}/{}",
        f64::from(us) / 1e3,
        ms(at(Phase::HeldLists)),
        ms(at(Phase::HeldTitle)),
        ms(at(Phase::Heaps)),
        ms(at(Phase::Flights) + at(Phase::CardWait)),
        ms(at(Phase::Idle)),
        ms(at(Phase::SwapPresent)),
        ms(rest),
        ms(TITLE_WAIT.swap(0, Relaxed)),
        TITLE_US.load(Relaxed) as f64 / 1e3,
        crate::ab::bits(),
    );
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    kept.push(one);
    if kept.len() >= BATCH {
        let line = std::mem::take(&mut *kept).join(" ");
        drop(kept);
        super::slow::later(move || tracing::info!("pacing frames: {line}"));
    }
}

/// Presents evened out on the submitting thread (`VICTORY_LINE_PACE=1`, live
/// in `VICTORY_AB`; off by default): a present the line comes to sooner than
/// [`part`] of the recent mean time between its presents after the last one
/// is held until then. The frames alternated short and long on the line's
/// own clock (what the overlay draws and the display gets), while the
/// title's own frames came evenly (rank 45 of the optimizations doc): the
/// line stands for a long list's translation in one frame and catches up in
/// the next. Holding the early present costs the line nothing where it would
/// stand for the next frame's lists anyway.
///
/// What makes the pairs: a present the line comes to with every list of its
/// frame translated goes out at once (15 to 28 ms after the one before),
/// and only then lets the title's thread go, which had stood 13 to 27 ms at
/// its present (one present at most in the line); the next frame's lists
/// are submitted late, and the line stands 12 to 34 ms for them and for the
/// heaps (47 to 68 ms). Measured (`VICTORY_PACING_LOG`, two A/B runs, still
/// camera): lag-1 autocorrelation of the frame times -0.87/-0.89 off,
/// -0.39/-0.33 on; the mean frame-to-frame change 29/31 ms off, 6.3/6.0 on;
/// the mean frame 40.3/38.7 ms off, 40.4/37.8 on. On by default;
/// `VICTORY_LINE_PACE=0` turns it off.
pub(crate) fn line_pace() -> bool {
    crate::toggled_live!("VICTORY_LINE_PACE")
}

/// The part of the mean a present is held to (`VICTORY_LINE_PACE_PART`,
/// 0.3 to 1.0; 0.9). (0.97 measured: even frames, but the mean crept up
/// from 38 to 42 ms: a held present is a later start for the title.)
fn part() -> f64 {
    static PART: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *PART.get_or_init(|| {
        std::env::var("VICTORY_LINE_PACE_PART").ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|p| (0.3..=1.0).contains(p)).unwrap_or(0.9)
    })
}

/// The line's last present and the mean time between its presents (ms).
static LINE: Mutex<(Option<Instant>, f64)> = Mutex::new((None, 0.0));
/// Since the last frame line: presents held, and the microseconds.
static HELD: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The line is about to do a present: held until its time if it is early
/// ([`line_pace`]); the mean is learned either way.
pub(crate) fn line_present() {
    let (last, mean) = *LINE.lock().unwrap_or_else(|e| e.into_inner());
    if line_pace()
        && let Some(last) = last
        && mean > 0.0
    {
        let due = last + std::time::Duration::from_secs_f64(mean * part() / 1e3);
        let now = Instant::now();
        if due > now {
            let _held = super::slow::enter(Phase::Meter);
            let _span = crate::timeline::span("a present held for even frames (VICTORY_LINE_PACE)");
            std::thread::sleep(due - now);
            HELD[0].fetch_add(1, Relaxed);
            HELD[1].fetch_add((due - now).as_micros() as u64, Relaxed);
        }
    }
    let now = Instant::now();
    let mut kept = LINE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(last) = kept.0 {
        // (A pause, a loading screen: not a frame.)
        let ms = ((now - last).as_secs_f64() * 1e3).min(250.0);
        kept.1 = if kept.1 == 0.0 { ms } else { kept.1 + (ms - kept.1) * 0.05 };
    }
    kept.0 = Some(now);
}

/// For the frame line: presents held since the last call.
pub(crate) fn line(frames: f64) {
    let [n, us] = HELD.each_ref().map(|h| h.swap(0, Relaxed));
    if n == 0 || frames <= 0.0 {
        return;
    }
    let mean = LINE.lock().unwrap_or_else(|e| e.into_inner()).1;
    tracing::info!(
        "presents evened out on the line (VICTORY_LINE_PACE): mean {mean:.1} ms between presents; per frame {:.2} held, {:.2} ms each",
        n as f64 / frames,
        us as f64 / 1e3 / n as f64
    );
}
