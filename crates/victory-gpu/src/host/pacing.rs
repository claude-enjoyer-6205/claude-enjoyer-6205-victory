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

/// Which mean the hold goes by (`VICTORY_LINE_PACE_MEAN`):
///
/// - `bounded` (the default): the mean time between presents, holds and all
///   (as `held`), but at most [`BOUND`] times the mean of the un-held times
///   (from the last present to the line coming to the next one, before any
///   hold). In play the un-held mean is about 33 ms to the 40 of the other,
///   so the bound does not bite and the holds are as before; on a loading
///   screen (a frame of 1 ms or so) it falls in a few frames and the holds
///   with it.
/// - `held`: the mean of the times between presents, holds and all, times
///   of 250 ms or more taken as 250 (before 2026-11-30). The hold fed the
///   mean it was held to: from boot (250 ms frames) the mean fell by only
///   0.5 % a frame on a loading screen, the screen ran at 4 to 10 frames a
///   second for 35 s and the title's thread (and its fences, behind the held
///   present on the line) with it; launch to world 38 to 47 s against 32 to
///   34 s before the pacer.
/// - `unheld`: the un-held mean alone (holds less in play: 0.9 of 33 ms).
///
/// In `bounded` and `unheld`, a time over [`Mean::OUTLIER`] times its mean (a
/// hitch, a loading frame) or under its mean over that is left out of it,
/// unless [`Mean::RESEED`] come in a row (the rate changed, a loading screen
/// after boot's long frames: the mean starts again from the last).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MeanKind {
    Bounded,
    Held,
    Unheld,
}

fn mean_kind() -> MeanKind {
    static KIND: std::sync::OnceLock<MeanKind> = std::sync::OnceLock::new();
    *KIND.get_or_init(|| match std::env::var("VICTORY_LINE_PACE_MEAN").ok().as_deref().map(str::trim) {
        Some("held") => MeanKind::Held,
        Some("unheld") => MeanKind::Unheld,
        _ => MeanKind::Bounded,
    })
}

/// The bound on the mean held to, in un-held means (`bounded`).
const BOUND: f64 = 1.5;

/// A running mean of the times between presents (ms), times far over it left
/// out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Mean {
    pub(crate) ms: f64,
    /// Times in a row left out (over the mean: +, under: -).
    skipped: i32,
}

impl Mean {
    const RATE: f64 = 0.05;
    pub(crate) const OUTLIER: f64 = 3.0;
    pub(crate) const RESEED: i32 = 4;

    pub(crate) const fn new() -> Self {
        Mean { ms: 0.0, skipped: 0 }
    }

    pub(crate) fn learn(&mut self, ms: f64) {
        if self.ms <= 0.0 {
            self.ms = ms;
            return;
        }
        let side = if ms > Self::OUTLIER * self.ms {
            1
        } else if ms * Self::OUTLIER < self.ms {
            -1
        } else {
            0
        };
        if side != 0 {
            self.skipped = if self.skipped.signum() == side { self.skipped + side } else { side };
            if self.skipped.abs() >= Self::RESEED {
                self.ms = ms;
                self.skipped = 0;
            }
            return;
        }
        self.skipped = 0;
        self.ms += (ms - self.ms) * Self::RATE;
    }
}

/// What the line learned of its presents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Learned {
    /// The last present.
    last: Option<Instant>,
    /// `held`: the old mean, holds and all, times capped at 250 ms.
    capped: f64,
    /// The times between presents, holds and all.
    full: Mean,
    /// The times from a present to the line coming to the next one.
    unheld: Mean,
    /// Since the last frame line: presents where the bound bit.
    bound: u32,
}

impl Learned {
    pub(crate) const fn new() -> Self {
        Learned { last: None, capped: 0.0, full: Mean::new(), unheld: Mean::new(), bound: 0 }
    }

    /// The mean a present is held to a part of (ms; 0: none).
    pub(crate) fn mean(&self, kind: MeanKind) -> f64 {
        match kind {
            MeanKind::Held => self.capped,
            MeanKind::Unheld => self.unheld.ms,
            MeanKind::Bounded => self.full.ms.min(BOUND * self.unheld.ms),
        }
    }

    /// A present: the line came to it `unheld` ms after the one before and
    /// sent it `full` ms after (both 0 for the first).
    pub(crate) fn learn(&mut self, kind: MeanKind, unheld: f64, full: f64) {
        if kind == MeanKind::Bounded && self.full.ms > BOUND * self.unheld.ms && self.unheld.ms > 0.0 {
            self.bound += 1;
        }
        let ms = full.min(250.0);
        self.capped = if self.capped == 0.0 { ms } else { self.capped + (ms - self.capped) * 0.05 };
        self.full.learn(full);
        self.unheld.learn(unheld);
    }
}

/// What the line learned of its presents.
static LINE: Mutex<Learned> = Mutex::new(Learned::new());
/// Since the last frame line: presents held, and the microseconds.
static HELD: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The line is about to do a present: held until its time if it is early
/// ([`line_pace`]); the mean is learned either way.
pub(crate) fn line_present() {
    let kind = mean_kind();
    let arrived = Instant::now();
    let (last, mean) = {
        let kept = LINE.lock().unwrap_or_else(|e| e.into_inner());
        (kept.last, kept.mean(kind))
    };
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
    if let Some(last) = kept.last {
        let ms = |t: Instant| t.saturating_duration_since(last).as_secs_f64() * 1e3;
        kept.learn(kind, ms(arrived), ms(now));
    }
    kept.last = Some(now);
}

/// For the frame line: presents held since the last call.
pub(crate) fn line(frames: f64) {
    let [n, us] = HELD.each_ref().map(|h| h.swap(0, Relaxed));
    if n == 0 || frames <= 0.0 {
        return;
    }
    let kind = mean_kind();
    let (mean, full, unheld, bound) = {
        let mut kept = LINE.lock().unwrap_or_else(|e| e.into_inner());
        let bound = std::mem::take(&mut kept.bound);
        (kept.mean(kind), kept.full.ms, kept.unheld.ms, bound)
    };
    tracing::info!(
        "presents evened out on the line (VICTORY_LINE_PACE): mean {mean:.1} ms between presents; per frame {:.2} held, {:.2} ms each; the means (VICTORY_LINE_PACE_MEAN={kind:?}): holds and all {full:.1}, un-held {unheld:.1} ms, {:.2} of the frames held to the bound",
        n as f64 / frames,
        us as f64 / 1e3 / n as f64,
        f64::from(bound) / frames
    );
}

#[cfg(test)]
mod tests {
    use super::{Learned, Mean, MeanKind};

    /// A run of presents: each comes `work` ms after the one before is sent,
    /// held as `line_present` holds; the times between presents.
    fn run(learned: &mut Learned, kind: MeanKind, work: &[f64]) -> Vec<f64> {
        work.iter()
            .map(|&w| {
                let mean = learned.mean(kind);
                let full = if mean > 0.0 { w.max(mean * 0.9) } else { w };
                learned.learn(kind, w, full);
                full
            })
            .collect()
    }

    #[test]
    fn outliers_left_out_then_reseeded() {
        let mut m = Mean::new();
        m.learn(40.0);
        m.learn(300.0);
        assert_eq!(m.ms, 40.0);
        for _ in 0..Mean::RESEED - 2 {
            m.learn(300.0);
        }
        assert_eq!(m.ms, 40.0);
        m.learn(300.0);
        assert_eq!(m.ms, 300.0);
        // under it too, and a time in the band breaks the row
        m.learn(1.0);
        m.learn(200.0);
        for _ in 0..Mean::RESEED - 1 {
            m.learn(1.0);
        }
        assert!(m.ms > 100.0);
        m.learn(1.0);
        assert_eq!(m.ms, 1.0);
    }

    /// Boot's 250 ms frames, then a loading screen of 1 ms frames: the old
    /// mean holds it near 200 ms for hundreds of frames; the bounded one
    /// lets it go within a few dozen.
    #[test]
    fn loading_screen_not_held() {
        let boot = [250.0; 5];
        let loading = [1.0; 300];
        let mut old = Learned::new();
        run(&mut old, MeanKind::Held, &boot);
        let old_frames = run(&mut old, MeanKind::Held, &loading);
        assert!(old_frames[100] > 100.0, "{}", old_frames[100]);
        let mut new = Learned::new();
        run(&mut new, MeanKind::Bounded, &boot);
        let new_frames = run(&mut new, MeanKind::Bounded, &loading);
        assert!(new_frames[12] < 2.0, "{:?}", &new_frames[..16]);
        assert!(new_frames[299] < 2.0);
        assert!(new_frames.iter().sum::<f64>() < 3000.0);
    }

    /// Play: short and long frames in turn. The bounded mean holds them as
    /// the old one did.
    #[test]
    fn play_paced_as_before() {
        let work: Vec<f64> = (0..400).map(|i| if i % 2 == 0 { 20.0 } else { 60.0 }).collect();
        let mut old = Learned::new();
        let a = run(&mut old, MeanKind::Held, &work);
        let mut new = Learned::new();
        let b = run(&mut new, MeanKind::Bounded, &work);
        for (x, y) in a[200..].iter().zip(&b[200..]) {
            assert!((x - y).abs() < 1.0, "{x} {y}");
        }
        // (the short ones held up to 0.9 of the mean)
        assert!(b[398] > 30.0);
    }

    /// A hitch in play leaves the mean as it was.
    #[test]
    fn hitch_left_out() {
        let mut work = vec![40.0; 100];
        work.push(400.0);
        work.extend([40.0; 5]);
        let mut new = Learned::new();
        run(&mut new, MeanKind::Bounded, &work);
        assert!((new.mean(MeanKind::Bounded) - 40.0).abs() < 1.0);
        let mut old = Learned::new();
        run(&mut old, MeanKind::Held, &work);
        assert!(old.mean(MeanKind::Held) > 45.0);
    }
}
