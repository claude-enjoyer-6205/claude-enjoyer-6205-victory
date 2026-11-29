//! Slow frames, in every build (`VICTORY_SLOW_FRAMES`; on unless `0`): when
//! the time from one present to the next is more than one and a half times
//! the median of the last ones, and at least 40 ms, one line says so, with
//! where the submitting thread's time went since the present before: which
//! of its phases it was in ([`Phase`]), timed with [`enter`].
//!
//! A hitch of 115-140 ms every 10.2 s (sometimes 5.1 s) had the submitting
//! thread (`victory-submit`, `crate::queue`'s line) lose that time inside one
//! job with no more work than in the frames around it: these lines are to
//! say in which call.
//!
//! The time of a thread goes to one phase at a time: a phase entered inside
//! another takes the time from it until it is left (the outer one is told
//! its own time only). The sums are atomics, taken back to 0 at every
//! present; nothing is allocated for a frame that is not slow. The lines are
//! at most two a second, and are made and written by the logging thread
//! ([`later`]), as the frame-rate line and the five-second report are.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::{Duration, Instant, SystemTime};

/// Where the submitting thread's time goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Phase {
    /// Nothing in the line: waiting for the title to give us work.
    Idle,
    /// The line's own work: looking at it, taking jobs along.
    Line,
    /// A submission job, outside the parts below (splitting it, noting the
    /// flight).
    Run,
    /// Waiting for the submission lock.
    Lock,
    /// The steps given to the card (`card_steps`).
    CardSteps,
    /// Waiting for flights whose writes it reads.
    Flights,
    /// Refreshes done ahead of such a wait (`VICTORY_WARM_AHEAD`).
    Warm,
    /// The sweep of what is let go.
    Sweep,
    /// Gathering what to ask the write watch about.
    Gather,
    /// Asking the write watch.
    Watch,
    /// Title bytes under flights' writes (settling them).
    Stale,
    /// Refreshes ahead of the shaders' writes.
    Ahead,
    /// The lists' own steps (refreshes, uploads).
    Steps,
    /// The last refreshes.
    Refresh,
    /// Snapshots of what shaders may write.
    Snapshots,
    /// Copies in the card's memory.
    CardCopies,
    /// Waiting for the heaps' records (descriptors copied by the title).
    Heaps,
    /// Waiting for the write watch asked beside (`VICTORY_ASK_BESIDE`).
    WatchWait,
    /// Waiting for the snapshots taken beside (`VICTORY_SNAPSHOTS_BESIDE`).
    SnapshotsWait,
    /// Waiting for the slots of the card's steps made beside
    /// (`VICTORY_CARD_STEPS_BESIDE`).
    SlotsWait,
    /// `ExecuteCommandLists` and the signal behind it (the host's submit).
    Send,
    /// Noting what is in the air.
    Noting,
    /// A submission that is waited for: waiting for the card.
    CardWait,
    /// Copying back what shaders wrote.
    CopyBack,
    /// After a submission sent ahead: settling flights.
    Settle,
    /// Landed lists reset and given back.
    Land,
    /// A present job, outside the parts below (its copy, the scaler).
    Present,
    /// The swap chain's `Present`.
    SwapPresent,
    /// After the present: the overlay, the frame meter.
    Meter,
    /// A signal, or a wait that is met.
    Signal,
    /// Work in the line, but its head cannot go: it waits for a fence value
    /// the title has not reached, or for memory the CPU writes (the title).
    HeldTitle,
    /// Work in the line, but its head is a submission whose lists our
    /// translation threads have not finished (`crate::list::thin`).
    HeldLists,
}

const PHASES: usize = Phase::HeldLists as usize + 1;

/// The names in the line.
const NAMES: [&str; PHASES] = [
    "idle",
    "line",
    "run",
    "lock",
    "card-steps",
    "flights",
    "warm",
    "sweep",
    "gather",
    "watch",
    "stale",
    "ahead",
    "steps",
    "refresh",
    "snapshots",
    "card-copies",
    "heaps",
    "watch-wait",
    "snapshots-wait",
    "slots-wait",
    "send",
    "noting",
    "card-wait",
    "copy-back",
    "settle",
    "land",
    "present",
    "swap-present",
    "meter",
    "signal",
    "held-title",
    "held-lists",
];

/// Nanoseconds by phase since the last present.
static NANOS: [AtomicU64; PHASES] = [const { AtomicU64::new(0) }; PHASES];

/// Nanoseconds by phase since the last frame-rate line: every frame's, slow
/// or not ([`phases_line`]).
static NANOS_ALL: [AtomicU64; PHASES] = [const { AtomicU64::new(0) }; PHASES];

/// Since the last frame-rate line: submissions that stood waiting for
/// flights, and the nanoseconds from the end of each such wait to its send.
static AFTER_WAIT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A submission that had waited for flights was sent `time` after the wait
/// ended: its preparing, with the card behind it idle unless other work was
/// queued meanwhile.
pub(crate) fn after_wait(time: Duration) {
    AFTER_WAIT[0].fetch_add(1, Relaxed);
    AFTER_WAIT[1].fetch_add(time.as_nanos() as u64, Relaxed);
}

/// With the frame-rate line: where the submitting thread's time went per
/// frame over `frames`, by phase, for all frames (the slow-frame line says
/// it for one slow frame only).
pub(crate) fn phases_line(frames: f64) {
    times_line();
    if frames <= 0.0 || !on() {
        return;
    }
    use std::fmt::Write;
    let mut text = String::new();
    let mut all = 0.0;
    for (name, nanos) in NAMES.iter().zip(&NANOS_ALL) {
        let ms = nanos.swap(0, Relaxed) as f64 / 1e6 / frames;
        all += ms;
        if ms >= 0.05 {
            let _ = write!(text, "{}{name} {ms:.1}", if text.is_empty() { "" } else { ", " });
        }
    }
    let [waited, nanos] = AFTER_WAIT.each_ref().map(|n| n.swap(0, Relaxed));
    tracing::info!(
        "the submitting thread's time per frame by phase, ms: {text} (timed {all:.1}); {:.2} submissions a frame stood for flights and were \
         sent {:.1} ms a frame after their waits ended (their preparing, behind the wait)",
        waited as f64 / frames,
        nanos as f64 / 1e6 / frames
    );
}

/// Since the last present: jobs of the line done, the longest in
/// microseconds, and its phase.
static JOBS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// What a thread was held up by, outside the phases above (any thread, not
/// only the submitting one): counted with [`blocked`].
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Blocked {
    /// The table of title buffers' copies (`crate::shadow`'s `BUFFERS`), held
    /// by another thread.
    Buffers,
    /// The table of windows outside buffers (`crate::shadow`'s `LOOSE`).
    Loose,
    /// Another thread making the same copy, window or placement
    /// (`VICTORY_CREATE_UNLOCKED=1`, `crate::making::InFlight`).
    Making,
    /// The wait for new memory to be mapped (`crate::host::mapped`), all of
    /// it, own or shared.
    Mapped,
}

const BLOCKS: usize = Blocked::Mapped as usize + 1;

const BLOCK_NAMES: [&str; BLOCKS] = ["buffers", "loose", "making", "mapped"];

/// By whom (0: our translation threads, 1: any other thread), what, then
/// times and nanoseconds: since the last present (for the slow-frame line)
/// and since the last frame-rate line ([`blocked_line`]).
static BLOCKED: [[[[AtomicU64; 2]; BLOCKS]; 2]; 2] =
    [const { [const { [const { [const { AtomicU64::new(0) }; 2] }; BLOCKS] }; 2] }; 2];

thread_local! {
    /// Whether this is one of our translation threads (`crate::list::thin`).
    static TRANSLATES: Cell<bool> = const { Cell::new(false) };
}

/// Whether this is one of our translation threads.
pub(crate) fn translates() -> bool {
    TRANSLATES.get()
}

/// This thread translates lists (said once, at its start).
pub(crate) fn translating_thread() {
    TRANSLATES.set(true);
}

/// This thread was held up by `what` for `time`.
pub(crate) fn blocked(what: Blocked, time: Duration) {
    let by = usize::from(!TRANSLATES.get());
    let nanos = time.as_nanos() as u64;
    for sums in &BLOCKED {
        sums[by][what as usize][0].fetch_add(1, Relaxed);
        sums[by][what as usize][1].fetch_add(nanos, Relaxed);
    }
}

/// Sums of [`blocked`]: by whom, what, then times and nanoseconds.
type BlockedSums = [[[u64; 2]; BLOCKS]; 2];

/// The sums of [`blocked`] of set `set`, taken back to 0.
fn blocked_take(set: usize) -> BlockedSums {
    BLOCKED[set].each_ref().map(|by| by.each_ref().map(|what| what.each_ref().map(|n| n.swap(0, Relaxed))))
}

/// `sums` per frame over `frames`, as text: "what times/ms" for our
/// translation threads, then for the others.
fn blocked_text(sums: &BlockedSums, frames: f64) -> String {
    let row = |by: usize| -> String {
        (0..BLOCKS)
            .map(|what| {
                let [n, ns] = sums[by][what];
                format!("{} {:.0}/{:.1}", BLOCK_NAMES[what], n as f64 / frames, ns as f64 / 1e6 / frames)
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("translation threads: {}; other threads: {}", row(0), row(1))
}

/// With the frame-rate line: threads held up by the copies' tables and the
/// waits for new memory, per frame over `frames` (times/ms).
pub(crate) fn blocked_line(frames: f64) {
    if frames <= 0.0 {
        return;
    }
    let text = blocked_text(&blocked_take(1), frames);
    tracing::info!(
        "threads held up per frame (times/ms): {text} (the copies' tables, another thread making the same object, waits for new memory to be mapped; VICTORY_CREATE_UNLOCKED=1 makes outside the tables' locks: now {})",
        if crate::making::unlocked() { "on" } else { "off" }
    );
}

/// Whether the lines are wanted (`VICTORY_SLOW_FRAMES`, on unless `0`).
pub(crate) fn on() -> bool {
    static ON: victory_settings::Cached = victory_settings::Cached::new();
    ON.get("VICTORY_SLOW_FRAMES", |v| u64::from(v.map(str::trim) != Some("0"))) != 0
}

thread_local! {
    /// This thread's phase now, and since when.
    static NOW: Cell<Option<(Phase, Instant)>> = const { Cell::new(None) };
}

fn add(phase: Phase, time: Duration) {
    NANOS[phase as usize].fetch_add(time.as_nanos() as u64, Relaxed);
}

/// A phase of this thread, until it is dropped ([`enter`]).
#[must_use]
pub(crate) struct In {
    /// The phase it was in before.
    was: Option<Phase>,
    live: bool,
}

/// From now until what comes back is dropped, this thread's time goes to
/// `phase`; then to the phase it was in before.
#[inline]
pub(crate) fn enter(phase: Phase) -> In {
    if !on() {
        return In { was: None, live: false };
    }
    let now = Instant::now();
    let was = NOW.replace(Some((phase, now)));
    if let Some((before, since)) = was {
        add(before, now - since);
    }
    In { was: was.map(|w| w.0), live: true }
}

impl In {
    /// The time goes to `phase` from now on (until it is dropped or this is
    /// called again).
    #[inline]
    pub(crate) fn next(&mut self, phase: Phase) {
        if !self.live {
            return;
        }
        let now = Instant::now();
        if let Some((before, since)) = NOW.replace(Some((phase, now))) {
            add(before, now - since);
        }
    }
}

impl Drop for In {
    #[inline]
    fn drop(&mut self) {
        if !self.live {
            return;
        }
        let now = Instant::now();
        if let Some((before, since)) = NOW.replace(self.was.map(|p| (p, now))) {
            add(before, now - since);
        }
    }
}

/// A job of the line took `time`, in `phase` (its kind).
pub(crate) fn job(time: Duration, phase: Phase) {
    if !on() {
        return;
    }
    let us = time.as_micros() as u64;
    JOBS[0].fetch_add(1, Relaxed);
    if JOBS[1].fetch_max(us, Relaxed) < us {
        JOBS[2].store(phase as u64, Relaxed);
    }
}

/// The parts of the refreshes of host copies, for the line: where the time
/// of the "ahead" phase (and of "steps" and "refresh" together) goes, summed
/// over every thread that works on them. The phase's own time is the
/// submitting thread's wall time; these say whether the copying, the checks,
/// the write-watch askings or lock waits fill it.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Part {
    /// `Shadow::nothing_new`: whether a refresh would copy nothing.
    Checks,
    /// Write-watch askings: `watch::writes` in a refresh, `watch::ask_ahead`
    /// for a group (with the watch's own locks).
    Asks,
    /// The walk over a copy's pages that finds what to take, after its lock.
    Notes,
    /// Bytes moved from title memory into copies.
    Copies,
    /// Waits for a copy's own locks (its notes of pages taken, the ranges
    /// shaders are writing); inside the parts above, not beside them.
    Locks,
    /// Copies refreshed for the first time (counted, not timed).
    Firsts,
    /// Bytes of pages never taken before (counted).
    FirstBytes,
    /// Of `Copies`, the time of those bytes.
    FirstNanos,
    /// The submitting thread gathering what to refresh (wall time).
    Plan,
    /// The submitting thread waiting for the threads that refresh, itself
    /// among them (wall time).
    Spread,
}

const PARTS: usize = Part::Spread as usize + 1;

/// Which row the parts go to now: 0 none, 1 the "ahead" phase, 2 "steps"
/// and "refresh".
static ROW: AtomicU8 = AtomicU8::new(0);

/// The parts' sums since the last present, by row.
static PART_SUMS: [[AtomicU64; PARTS]; 2] = [const { [const { AtomicU64::new(0) }; PARTS] }; 2];

/// The submitting thread enters the refreshes ahead of the steps (`1`), the
/// steps and last refreshes (`2`), or leaves them (`0`). Any thread's parts
/// count to that row meanwhile (the refreshes run under the submission's
/// lock; other threads' copies of host copies in that time would count too).
pub(crate) fn refreshing(row: u8) {
    if on() {
        ROW.store(row, Relaxed);
    }
}

/// The start of a part, if parts are being counted now.
#[inline]
pub(crate) fn part_start() -> Option<Instant> {
    (ROW.load(Relaxed) != 0 && on()).then(Instant::now)
}

/// A part that began at `since` ([`part_start`]) ends.
#[inline]
pub(crate) fn part_since(part: Part, since: Option<Instant>) {
    if let Some(since) = since {
        part_add(part, since.elapsed().as_nanos() as u64);
    }
}

/// `n` to `part` (nanoseconds, or a count), if parts are being counted now.
#[inline]
pub(crate) fn part_add(part: Part, n: u64) {
    let row = ROW.load(Relaxed);
    if row != 0 {
        PART_SUMS[usize::from(row - 1)][part as usize].fetch_add(n, Relaxed);
    }
}

/// The phases' sums and the jobs since the last present, taken back to 0.
fn take() -> ([u64; PHASES], [u64; 3], [[u64; PARTS]; 2]) {
    (
        NANOS.each_ref().map(|n| n.swap(0, Relaxed)),
        JOBS.each_ref().map(|n| n.swap(0, Relaxed)),
        PART_SUMS.each_ref().map(|row| row.each_ref().map(|n| n.swap(0, Relaxed))),
    )
}

/// Intervals the median is of.
const KEPT: usize = 63;
/// Intervals needed before one is called slow.
const LEAST: usize = 15;
/// No interval under this is slow (microseconds).
const FLOOR_US: u32 = 40_000;
/// Lines at most this often.
const EVERY: Duration = Duration::from_millis(500);

/// The presents' times, of a presenter's frame meter.
pub(super) struct Frames {
    last: Option<Instant>,
    /// The last intervals (microseconds), `len` of them, the next at `at`.
    kept: [u32; KEPT],
    len: usize,
    at: usize,
    /// The last line, and slow frames not told since.
    told: Option<Instant>,
    untold: u32,
}

impl Frames {
    pub(super) const fn new() -> Frames {
        Frames { last: None, kept: [0; KEPT], len: 0, at: 0, told: None, untold: 0 }
    }

    fn median(&self) -> u32 {
        let mut sorted = self.kept;
        let kept = &mut sorted[..self.len];
        let middle = kept.len() / 2;
        *kept.select_nth_unstable(middle).1
    }

    /// Frame `frame` was just presented (the swap chain's `Present` came
    /// back).
    pub(super) fn presented(&mut self, frame: u64) {
        if !on() {
            self.last = None;
            return;
        }
        let now = Instant::now();
        static START: OnceLock<Instant> = OnceLock::new();
        let start = *START.get_or_init(|| now);
        let (phases, jobs, parts) = take();
        for (all, &nanos) in NANOS_ALL.iter().zip(&phases) {
            all.fetch_add(nanos, Relaxed);
        }
        let blocked = blocked_take(0);
        let Some(last) = self.last.replace(now) else {
            return;
        };
        let us = (now - last).as_micros().min(u128::from(u32::MAX)) as u32;
        super::pacing::frame(us, &phases);
        let bucket = TIME_EDGES.iter().position(|&edge| us < edge * 1000).unwrap_or(TIME_EDGES.len());
        TIMES[bucket].fetch_add(1, Relaxed);
        if self.len >= LEAST {
            let median = self.median();
            let prev = self.kept[(self.at + KEPT - 1) % KEPT];
            let slow = |t: u32| u64::from(t) * 2 >= u64::from(median) * 3;
            if slow(us) && slow(prev) {
                SLOW_AFTER_SLOW.fetch_add(1, Relaxed);
            }
        }
        if us >= FLOOR_US && self.len >= LEAST {
            let median = self.median();
            if u64::from(us) * 2 >= u64::from(median) * 3 {
                if self.told.is_none_or(|t| now - t >= EVERY) {
                    self.told = Some(now);
                    let line = Slow {
                        blocked,
                        frame,
                        wall: SystemTime::now(),
                        run: now - start,
                        us,
                        median,
                        phases,
                        jobs,
                        parts,
                        untold: std::mem::take(&mut self.untold),
                    };
                    later(move || line.log());
                } else {
                    self.untold += 1;
                }
            }
        }
        self.kept[self.at] = us;
        self.at = (self.at + 1) % KEPT;
        self.len = (self.len + 1).min(KEPT);
    }
}

/// The times from one present to the next since the last frame line, by
/// bucket ([`TIME_EDGES`], ms), and how many of them came right after one
/// at least half as long again as the median ([`times_line`]).
static TIMES: [AtomicU64; TIME_EDGES.len() + 1] = [const { AtomicU64::new(0) }; TIME_EDGES.len() + 1];
const TIME_EDGES: [u32; 9] = [20, 25, 30, 35, 40, 45, 50, 60, 80];
static SLOW_AFTER_SLOW: AtomicU64 = AtomicU64::new(0);

/// The times from one present's copy run by the card (as the thread that
/// lands flights finds it) to the next, by bucket ([`TIME_EDGES`]): how
/// even the frames reach the screen, where the times between presents
/// above are the submitting thread's.
static RAN: [AtomicU64; TIME_EDGES.len() + 1] = [const { AtomicU64::new(0) }; TIME_EDGES.len() + 1];
static RAN_LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// A present's copy was found run by the card ([`RAN`]).
pub(crate) fn present_ran() {
    let now = Instant::now();
    let mut last = RAN_LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(before) = last.replace(now) {
        let us = (now - before).as_micros().min(u128::from(u32::MAX)) as u32;
        let bucket = TIME_EDGES.iter().position(|&edge| us < edge * 1000).unwrap_or(TIME_EDGES.len());
        RAN[bucket].fetch_add(1, Relaxed);
    }
}

/// How even the frames were since the last frame line: the times from one
/// present to the next by bucket, the worst 1 % (the frame time a hundredth
/// of the frames reach), and slow frames that came right after a slow one.
fn times_line() {
    let counts: Vec<u64> = TIMES.iter().map(|t| t.swap(0, Relaxed)).collect();
    let after = SLOW_AFTER_SLOW.swap(0, Relaxed);
    let all: u64 = counts.iter().sum();
    if all == 0 {
        return;
    }
    // The bucket the worst 1 % reaches (its lower edge).
    let mut left = all.div_ceil(100);
    let mut worst = 0;
    for (i, &n) in counts.iter().enumerate().rev() {
        if n >= left {
            worst = if i == 0 { 0 } else { TIME_EDGES[i - 1] };
            break;
        }
        left -= n;
    }
    let mut text = String::new();
    for (i, &n) in counts.iter().enumerate() {
        use std::fmt::Write;
        let _ = match i {
            0 => write!(text, "<{} {n}", TIME_EDGES[0]),
            i if i == TIME_EDGES.len() => write!(text, ", >={} {n}", TIME_EDGES[i - 1]),
            i => write!(text, ", {}-{} {n}", TIME_EDGES[i - 1], TIME_EDGES[i]),
        };
    }
    tracing::info!(
        "frames by the time from one present to the next, ms: {text}; of {all} the worst 1 % at {worst} ms or more; {after} slow frames right after a slow one"
    );
    let ran: Vec<u64> = RAN.iter().map(|t| t.swap(0, Relaxed)).collect();
    if ran.iter().sum::<u64>() > 0 {
        let mut text = String::new();
        for (i, &n) in ran.iter().enumerate() {
            use std::fmt::Write;
            let _ = match i {
                0 => write!(text, "<{} {n}", TIME_EDGES[0]),
                i if i == TIME_EDGES.len() => write!(text, ", >={} {n}", TIME_EDGES[i - 1]),
                i => write!(text, ", {}-{} {n}", TIME_EDGES[i - 1], TIME_EDGES[i]),
            };
        }
        tracing::info!("presents' copies run by the card, by the time from one to the next, ms: {text}");
    }
}

/// A slow frame, for its line.
struct Slow {
    frame: u64,
    wall: SystemTime,
    /// Since the first present.
    run: Duration,
    us: u32,
    median: u32,
    phases: [u64; PHASES],
    jobs: [u64; 3],
    /// [`Part`]s, by row.
    parts: [[u64; PARTS]; 2],
    untold: u32,
    /// Threads held up since the present before ([`blocked`]).
    blocked: BlockedSums,
}

impl Slow {
    fn log(self) {
        use std::fmt::Write;
        let ms = |us: u32| f64::from(us) / 1e3;
        // The time of day (UTC), to set beside other programs' logs.
        let day = self.wall.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let (secs, millis) = (day.as_secs() % 86_400, day.subsec_millis());
        let mut phases = String::new();
        let mut timed = 0.0;
        for (i, &nanos) in self.phases.iter().enumerate() {
            let ms = nanos as f64 / 1e6;
            timed += ms;
            if ms >= 0.1 {
                let _ = write!(phases, "{}{} {ms:.1}", if phases.is_empty() { "" } else { ", " }, NAMES[i]);
            }
        }
        if phases.is_empty() {
            phases.push_str("none timed");
        }
        // The refreshes' parts, "ahead | steps+refresh".
        let [a, b] = self.parts;
        let ms2 = |p: Part| format!("{:.1}|{:.1}", a[p as usize] as f64 / 1e6, b[p as usize] as f64 / 1e6);
        let parts = format!(
            "plan {}, spread {}; threads' sum: checks {}, asks {}, notes {}, copies {}, locks {}; first fills {}|{}, {:.1}|{:.1} MB, {} ms",
            ms2(Part::Plan),
            ms2(Part::Spread),
            ms2(Part::Checks),
            ms2(Part::Asks),
            ms2(Part::Notes),
            ms2(Part::Copies),
            ms2(Part::Locks),
            a[Part::Firsts as usize],
            b[Part::Firsts as usize],
            a[Part::FirstBytes as usize] as f64 / 1e6,
            b[Part::FirstBytes as usize] as f64 / 1e6,
            ms2(Part::FirstNanos),
        );
        let longest_kind = NAMES.get(self.jobs[2] as usize).copied().unwrap_or("?");
        tracing::info!(
            "slow frame {}: {:.1} ms between presents, {:.1}x the median {:.1} ms; at {:02}:{:02}:{:02}.{:03} UTC, {:.1} s after \
             the first present; the submitting thread's time since the present before, ms: {phases} (timed {timed:.1}); \
             refreshes of host copies, ms, ahead|steps+refresh: {parts}; threads held up (times/ms): {}; {} jobs of the line, the longest {:.1} ms ({longest_kind}); {} slow frames not told since the line before \
             (VICTORY_SLOW_FRAMES=0: no lines)",
            self.frame,
            ms(self.us),
            f64::from(self.us) / f64::from(self.median.max(1)),
            ms(self.median),
            secs / 3600,
            secs / 60 % 60,
            secs % 60,
            millis,
            self.run.as_secs_f64(),
            blocked_text(&self.blocked, 1.0),
            self.jobs[0],
            self.jobs[1] as f64 / 1e3,
            self.untold
        );
    }
}

/// What the logging thread is given.
type Note = Box<dyn FnOnce() + Send>;

/// Has `what` (making and writing log lines) done by the logging thread
/// (`victory-log`), so that the thread that asks does not wait for it; done
/// here if there is no such thread. If the thread is behind by 16, it is
/// left out (and counted, told with the next one that goes).
pub(crate) fn later(what: impl FnOnce() + Send + 'static) {
    static LOGGER: OnceLock<Option<SyncSender<Note>>> = OnceLock::new();
    static LEFT_OUT: AtomicU64 = AtomicU64::new(0);
    let sender = LOGGER.get_or_init(|| {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<Note>(16);
        let spawned = std::thread::Builder::new().name("victory-log".into()).spawn(move || {
            while let Ok(what) = receiver.recv() {
                let left_out = LEFT_OUT.swap(0, Relaxed);
                if left_out > 0 {
                    tracing::info!("{left_out} reports were left out: the logging thread was behind");
                }
                // A line that panics does not end the thread.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(what));
            }
        });
        match spawned {
            Ok(_) => Some(sender),
            Err(e) => {
                tracing::warn!(error = %e, "no logging thread: the presenting thread writes the frame-rate lines");
                None
            }
        }
    });
    let Some(sender) = sender else {
        what();
        return;
    };
    match sender.try_send(Box::new(what)) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            LEFT_OUT.fetch_add(1, Relaxed);
        }
        Err(TrySendError::Disconnected(what)) => what(),
    }
}
