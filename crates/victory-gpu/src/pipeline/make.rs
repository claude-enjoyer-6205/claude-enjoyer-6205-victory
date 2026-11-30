//! Host pipelines are made by workers, not by the title thread that first
//! records a draw with them. Translating a shader and the host driver's
//! compile take from milliseconds to seconds each (structurisation of the
//! biggest compute programs ~0.4 s, some driver compiles 3.4 s), and
//! the title's first world frame wants over 1,200 new pipelines: made
//! on its recording threads, that frame took more than 30 s and the
//! title's GPU watchdog ended the run (decision 0007, "Pipelines made off
//! the title's threads").
//!
//! A first use queues the pipeline and waits for it within a budget per
//! frame, so the cheap ones (menus, one-off passes such as a colour-grading
//! bake) are there at once as before; past the budget a draw or dispatch
//! whose pipeline is not ready is dropped, as an untranslated one is.
//!
//! The default budget is half a second per title frame. A pass the title
//! runs only once and whose pipeline takes longer is lost. Dispatches have
//! a budget of their own ([`dispatch_budget`], 5 s a frame): a compute pass
//! lost so can take a part of the picture away for the whole run. Passes over the
//! screen (no vertex input, no depth) have workers and a longer budget of
//! their own ([`screen_budget`]): the title fills its lighting tables with
//! such draws once, at the world's first frame, and behind a world's worth of
//! pipelines they were dropped; that run had no lamps and no diffuse light to
//! its end (run textures-d2, the first after a new translation; Belobug
//! 18e57db8 found the same).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    /// Taken by a worker from [`Queue::slow`].
    was_slow: AtomicBool,
    /// Its worker was lost to it ([`worker_lost`]): it will not be made.
    lost: AtomicBool,
    /// A thread makes it or has made it ([`Pending::make_with`]).
    claimed: AtomicBool,
    made: OnceLock<Option<HostPipeline>>,
    /// What identifies it across runs (shader containers and state), and
    /// whether a draw or dispatch has requested it yet.
    key: String,
    used: AtomicBool,
    /// A pass over the screen ([`GraphicsState::screen_pass`]) or a confirmed
    /// opening-scene / bake producer that must never sit behind cold RT shaders.
    screen: bool,
    /// Confirmed first-scene / bake producer prepared early even on a cold cache.
    scene_input: bool,
    /// Why this pipeline is intentionally skipped (e.g. RT resolve without BVH).
    left_out: Option<&'static str>,
    /// A compute pipeline (its uses are dispatches: [`dispatch_budget`]).
    compute: bool,
    /// Uses that came back without a host pipeline while it was being made
    /// (dropped draws or dispatches), and the frame and time of the first;
    /// said once it is made ([`Pending::say_dropped`]).
    dropped: AtomicU32,
    first_dropped: OnceLock<(u64, Instant)>,
}

fn named(shaders: &[Arc<Shader>], name: &[u8]) -> bool {
    shaders
        .iter()
        .any(|s| s.stage == "compute" && s.container.windows(name.len()).any(|w| w == name))
}

/// Compute programs left out on request. Without the structure builder the
/// title's rays hit nothing, and the programs that shade hits
/// (`CS_RaytracingResolve`, about 1,000 of them) and start rays
/// (`CS_ScreenProbes_ActivateRays`) look like work for nothing; but what
/// they write is read by later passes whether a ray hit or not, and left
/// out, skin was not drawn at all (heads without faces or necks) and some
/// surfaces came out purple. So they run unless switched off:
/// `VICTORY_RT_RESOLVE=0`, `VICTORY_ACTIVATE_RAYS=0`.
fn left_out(shaders: &[Arc<Shader>]) -> Option<&'static str> {
    static SKIP: OnceLock<[bool; 2]> = OnceLock::new();
    let [resolve, activate] =
        *SKIP.get_or_init(|| ["VICTORY_RT_RESOLVE", "VICTORY_ACTIVATE_RAYS"].map(|name| std::env::var_os(name).is_some_and(|v| v == "0")));
    if resolve && named(shaders, b"CS_RaytracingResolve") {
        return Some("shades ray-tracing hits, left out");
    }
    if activate && named(shaders, b"CS_ScreenProbes_ActivateRays") {
        return Some("starts rays, left out");
    }
    None
}

/// Confirmed first-scene producers. Prepare these at creation even on a cold
/// launch so cutscene lighting, tiling, and bakes never miss their first frame.
fn scene_input(shaders: &[Arc<Shader>]) -> bool {
    shaders.iter().any(|s| {
        matches!(
            s.hash.as_str(),
            "970c4fbb3b017c0e"
                | "068c90badc86f1fd"
                | "e4a7e088c7780ce8"
                | "ebe4e53f031f5249"
                | "2cc4c197ee29e291"
                | "369cbe906ea72764"
        ) || crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str())
    })
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let mut key = blake3::Hasher::new();
        for s in &shaders {
            key.update(s.stage.as_bytes());
            key.update(s.hash.as_bytes());
        }
        key.update(graphics.as_ref().map(|g| g.describe()).unwrap_or_default().as_bytes());
        let scene_input = scene_input(&shaders);
        let screen = (graphics.as_ref().is_some_and(|g| g.screen_pass())
            && shaders.iter().all(|s| s.stage != "mesh"))
            || scene_input;
        let left_out = left_out(&shaders);
        let compute = graphics.is_none() && shaders.iter().any(|s| s.stage == "compute");
        Pending {
            screen,
            scene_input,
            left_out,
            compute,
            dropped: AtomicU32::new(0),
            first_dropped: OnceLock::new(),
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            was_slow: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            claimed: AtomicBool::new(false),
            made: OnceLock::new(),
            key: key.finalize().to_hex()[..32].to_owned(),
            used: AtomicBool::new(false),
        }
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn make(&self) {
        self.make_with(|| {
            // The host driver crashed on it before (`guard`): not again.
            if super::guard::known(&self.key) {
                tracing::warn!(
                    shaders = ?self.shaders,
                    "a pipeline the host driver crashed on is not made (driver-faults.txt beside the pipeline library): its draws or dispatches are dropped"
                );
                return None;
            }
            let began = Instant::now();
            let _ = super::guard::take();
            let made = HostPipeline::new(&self.shaders, self.graphics.as_deref());
            if let Some(fault) = super::guard::take() {
                super::guard::remember(&self.key, &self.shaders, &fault.to_string());
            }
            super::library::note_time(&self.key, began.elapsed().as_millis() as u64);
            made
        });
    }

    /// Makes it with `build`, once. A build that panics is a refused
    /// pipeline (made `None`): the worker goes on with the next job and
    /// whoever waits for this one is woken, rather than the worker dying
    /// with the job never done.
    ///
    /// A second thread that arrives while the first makes it waits for the
    /// first here, not inside `made`: a worker lost to the host driver's
    /// compiler ([`worker_lost`]) never leaves that, and whoever waited in
    /// it would wait for good.
    fn make_with(&self, build: impl FnOnce() -> Option<HostPipeline>) {
        if self.claimed.swap(true, Ordering::AcqRel) {
            let (lock, done) = &DONE;
            let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
            while self.made.get().is_none() && !self.lost.load(Ordering::Relaxed) {
                held = done.wait(held).unwrap_or_else(|e| e.into_inner());
            }
            return;
        }
        self.made.get_or_init(|| match catch_unwind(AssertUnwindSafe(build)) {
            Ok(made) => made,
            Err(_) => {
                tracing::warn!(key = self.key, shaders = ?self.shaders, "host pipeline build panicked");
                None
            }
        });
        let (lock, done) = &DONE;
        {
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
        }
        self.say_dropped();
    }

    /// A use that found no host pipeline yet in frame `frame` (dropped).
    fn note_dropped(&self, frame: u64) {
        self.first_dropped.get_or_init(|| (frame, Instant::now()));
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Once made: what was dropped while it was being made, in every build
    /// (the frame line only counts drops, and says "0 being made" whenever
    /// the queue is empty at the moment it is written). A dispatch dropped
    /// so is a warning: compute passes keep state from one frame to the
    /// next or run once (a clear of the culled meshlets' offsets, dropped
    /// in the first world frame of a run with an empty pipeline library,
    /// left that run's characters without skin), where a draw dropped for a
    /// frame is gone the next.
    fn say_dropped(&self) {
        let n = self.dropped.load(Ordering::Relaxed);
        let Some(&(frame, at)) = self.first_dropped.get() else {
            return;
        };
        if n == 0 {
            return;
        }
        let ms = at.elapsed().as_millis() as u64;
        let made = matches!(self.made.get(), Some(Some(_)));
        if self.compute {
            tracing::warn!(
                shaders = ?self.shaders,
                dispatches = n,
                frame,
                ms,
                made,
                empty_library_at_start = super::library::cold_start(),
                "dispatches dropped while their pipeline was being made"
            );
            return;
        }
        // Draws: a cold start drops hundreds of pipelines' worth for a frame.
        static SAID: AtomicU64 = AtomicU64::new(0);
        let said = SAID.fetch_add(1, Ordering::Relaxed);
        if said < 200 {
            tracing::info!(shaders = ?self.shaders, draws = n, frame, ms, made, "draws dropped while their pipeline was being made");
        } else if said == 200 {
            tracing::info!("draws dropped while their pipeline was being made: more pipelines than this, not said");
        }
    }
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    // Left out on request ([`left_out`]): never made, so not "being made".
    if let Some(reason) = p.left_out {
        return Some(reason.into());
    }
    match p.made.get() {
        Some(Some(_)) => None,
        None if p.lost.load(Ordering::Relaxed) => {
            Some(format!("lost to the driver's compiler {:?}", p.shaders))
        }
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// The hashes of the shaders `p` is made of.
pub(crate) fn hashes(p: &Pending) -> String {
    let hashes: Vec<&str> = p.shaders.iter().map(|s| s.hash.as_str()).collect();
    hashes.join("+")
}

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Waiting allowed per title frame, over all threads.
fn wait_budget() -> Duration {
    // (A setting: read again when it changes in a running title.)
    static BUDGET: victory_settings::Cached = victory_settings::Cached::new();
    Duration::from_millis(BUDGET.get("VICTORY_PIPELINE_WAIT_MS", |value| {
        let millis = value.and_then(|value| value.trim().parse::<u64>().ok()).unwrap_or(500);
        tracing::info!(millis, "host pipeline wait budget per frame");
        millis
    }))
}

/// As [`wait_budget`], for passes over the screen (`VICTORY_SCREEN_WAIT_MS`,
/// 10 s; 0: like the others). Below the title's 30 s watchdog.
fn screen_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_SCREEN_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000);
        Duration::from_millis(millis)
    })
}

/// Whether passes over the screen go before the others.
fn screens_first() -> bool {
    !screen_budget().is_zero()
}

/// As [`wait_budget`], for dispatches (`VICTORY_DISPATCH_WAIT_MS`, 5 s a wait, three times that a
/// frame; 0: like draws, as before). A dispatch dropped is not
/// like a draw dropped for a frame: compute passes clear, build and carry
/// state from one frame to the next, and some run once. In the first world
/// frame of a run whose pipeline library was empty (a new cache folder,
/// freshly warmed: run tc-verify, 2026-11-27) some 600 pipelines were made
/// on first use, up to half a second each after it; the half second the
/// frame may wait was gone at once, and a dispatch of
/// `CS_ClearCulledMeshletOffsets` (`compute 91b10a73e48b2192`) went without
/// its pipeline, made 5 ms later. The characters there had no skin (face,
/// neck) to the end of the run: floating eyes, teeth and hair. No later run
/// with the library filled dropped a dispatch, nor lost skin. Below the
/// title's 30 s watchdog together with the other budgets.
fn dispatch_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_DISPATCH_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(5_000);
        Duration::from_millis(millis)
    })
}

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if p.left_out.is_some() {
        return None;
    }
    // A still-pending pipeline was requested by the title too. Prewarm it
    // on the next launch, even if this run never got to use it.
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    if p.made.get().is_none() && !p.lost.load(Ordering::Relaxed) {
        start(p, REQUESTED);
        let frame = crate::frame::current();
        wait(p, frame);
        if p.made.get().is_none() {
            p.note_dropped(frame);
            return None;
        }
    }
    p.made.get()?.as_ref()
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker
/// that is making it); whether it has a host pipeline.
pub(crate) fn now(p: &Arc<Pending>) -> bool {
    if p.left_out.is_some() || p.lost.load(Ordering::Relaxed) {
        return false;
    }
    p.make();
    p.made.get().is_some_and(|made| made.is_some())
}

/// At the title's creation of a pipeline: starts it at once if an earlier
/// run drew with it (during loading, so the world's first frames find it),
/// or if it is a confirmed opening-scene / bake producer.
pub(crate) fn early(p: &Arc<Pending>) {
    if p.left_out.is_some() {
        return;
    }
    if !p.shaders.is_empty() && (p.scene_input || super::library::wanted_early(&p.key)) {
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        start(p, if p.scene_input { REQUESTED } else { EARLY });
    }
}

/// Whether the frame's budget is one for all threads together: a thread
/// that waits takes what is left of it and gives back what it did not
/// use. Counted only when a wait had ended, the budget was one per thread:
/// each of the title's five recording threads began its first wait of a
/// frame with nothing counted yet and waited the whole half second, 2.5 s
/// of waiting in every frame in which pipelines were being made (runs
/// 34-49: "2504 ms waiting for pipelines" in each such frame).
/// On by default; `VICTORY_PIPELINE_WAIT_SHARED=0` counts as before.
fn shared_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_SHARED").is_none_or(|v| v != "0"))
}

/// Which budget a wait for `p` takes: 0 draws' ([`wait_budget`]), 1 passes
/// over the screen ([`screen_budget`]), 2 dispatches ([`dispatch_budget`]).
fn budget_kind(p: &Pending) -> usize {
    if p.screen && screens_first() {
        1
    } else if p.compute && !dispatch_budget().is_zero() {
        2
    } else {
        0
    }
}

/// Waits for `p` until it is made, for the dispatch budget at most, and not
/// past the frame's deadline, which the frame's first such wait sets at three
/// budgets (15 s; with the other budgets below the title's 30 s watchdog): not a
/// share of a budget, as the others have it (theirs is taken
/// whole by a thread that waits, `shared_budget`, so a dispatch recorded on
/// another thread meanwhile found none left and was dropped); waits that
/// overlap cost no more time.
///
/// (The deadline was one budget after the frame's first wait. The frame in
/// which the world loads lasts longer than that: 5 s after its first wait
/// every dispatch whose pipeline was still to be made went without it, 20
/// pipelines and some 120 dispatches in one run, each made 60 ms to 1.6 s
/// later. Now each wait has the budget for itself, so only a pipeline that
/// takes longer than it to make is given up, and the frame's deadline bounds
/// what all of them together may hold up.)
fn wait_dispatch(p: &Pending, frame: u64, budget: Duration) {
    static DEADLINE: Mutex<(u64, Option<Instant>)> = Mutex::new((u64::MAX, None));
    let started = Instant::now();
    let until = {
        let mut d = DEADLINE.lock().unwrap_or_else(|e| e.into_inner());
        if d.0 != frame || d.1.is_none() {
            *d = (frame, Some(started + 3 * budget));
        }
        d.1.unwrap_or(started).min(started + budget)
    };
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() && !p.lost.load(Ordering::Relaxed) {
        let rest = until.saturating_duration_since(Instant::now());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    let waited = started.elapsed();
    if waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a dispatch was waited for (VICTORY_DISPATCH_WAIT_MS=0: dropped past the draws' budget)"
        );
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::PipelineWaitUs, waited.as_micros() as u64);
}

/// Waits for `p` while frame `frame` has budget left.
fn wait(p: &Pending, frame: u64) {
    let kind = budget_kind(p);
    if kind == 2 {
        wait_dispatch(p, frame, dispatch_budget());
        return;
    }
    let screen = kind == 1;
    let budget = if screen { screen_budget() } else { wait_budget() };
    if budget.is_zero() {
        return;
    }
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now); of the passes over the screen too.
    static SPENT: [Mutex<(u64, Duration)>; 2] = [const { Mutex::new((u64::MAX, Duration::ZERO)) }; 2];
    let spent_of = &SPENT[usize::from(screen)];
    let shared = shared_budget();
    let left = {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = budget.saturating_sub(spent.1);
        if shared {
            spent.1 += left;
        }
        left
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() && !p.lost.load(Ordering::Relaxed) {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    let waited = started.elapsed().min(left);
    if screen && waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a pass over the screen was waited for (VICTORY_SCREEN_WAIT_MS=0: dropped past half a second a frame)"
        );
    }
    {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            if shared {
                spent.1 = spent.1.saturating_sub(left - waited);
            } else {
                spent.1 += waited;
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        started.elapsed().as_micros() as u64,
    );
}

const NOT_QUEUED: u8 = 0;
const EARLY: u8 = 1;
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

/// How many workers may make pipelines at once that are known to take long
/// and that no draw has asked for: a quarter of them. On a fresh cache (a
/// change of the translator or the driver) the early list begins with
/// programs that take tens of seconds each: all 16 workers were in them
/// through the whole of the title's loading, 97 pipelines made in 20 s, and
/// the first minute and a half of the world ran at 0.5 to 1.6 s a frame,
/// dropping up to 2,900 draws a frame (run shaders-1).
/// `VICTORY_PIPELINE_SLOW=0`: in the order the title creates them, as before.
fn slow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if std::env::var_os("VICTORY_PIPELINE_SLOW").is_some_and(|v| v == "0") {
            usize::MAX
        } else {
            (worker_count(None, std::thread::available_parallelism().map_or(2, |n| n.get())) / 4).max(1)
        }
    })
}

struct Queue {
    /// Requested passes over the screen: before all others, and the only ones
    /// [`SCREEN_WORKERS`] take.
    screen: VecDeque<Arc<Pending>>,
    early: VecDeque<Arc<Pending>>,
    /// Those of the early ones known to take long, and how many of them are
    /// being made ([`slow_limit`]).
    slow: VecDeque<Arc<Pending>>,
    slow_now: usize,
    requested: VecDeque<Arc<Pending>>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            screen: VecDeque::new(),
            early: VecDeque::new(),
            slow: VecDeque::new(),
            slow_now: 0,
            requested: VecDeque::new(),
        }
    }

    /// Queues an unrequested pipeline or promotes one queued at creation.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_as(p, priority, slow_limit() != usize::MAX && super::library::slow(&p.key))
    }

    fn push_as(&mut self, p: &Arc<Pending>, priority: u8, slow: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED && p.screen && screens_first() {
            self.screen.push_back(p.clone());
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if slow {
            self.slow.push_back(p.clone());
        } else {
            self.early.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    fn pop(&mut self, screens_only: bool, slow_limit: usize) -> Option<Arc<Pending>> {
        // An early entry can have been promoted and claimed already.
        let unclaimed = |list: &mut VecDeque<Arc<Pending>>| {
            std::iter::from_fn(|| list.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == EARLY)
        };
        let mut p = self.screen.pop_front();
        if p.is_none() && !screens_only {
            p = self.requested.pop_front().or_else(|| unclaimed(&mut self.early));
            if p.is_none() && self.slow_now < slow_limit {
                p = unclaimed(&mut self.slow);
                if let Some(p) = &p {
                    p.was_slow.store(true, Ordering::Relaxed);
                    self.slow_now += 1;
                }
            }
        }
        let p = p?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Start or promote work for a draw without waiting behind the entire early
/// list. Queue changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    if p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        // (One woken could be a worker that takes passes over the screen
        // alone: it would leave the pipeline to nobody.)
        AVAILABLE.notify_all();
    }
}

/// Workers that make passes over the screen alone, besides the others.
const SCREEN_WORKERS: usize = 2;

fn next(screens_only: bool) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(p) = queue.pop(screens_only, slow_limit()) {
            return p;
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: `asked` (`VICTORY_PIPELINE_WORKERS`, 1 to
/// 64), else two thirds of the logical processors, 2 to 16. They run below the
/// title's own threads, and a cold cache queues hundreds at once.
fn worker_count(asked: Option<usize>, processors: usize) -> usize {
    worker_count_for(asked, processors, false)
}

fn worker_count_for(asked: Option<usize>, processors: usize, limited_ram: bool) -> usize {
    match asked {
        Some(n) => n.clamp(1, 64),
        None if limited_ram => (processors * 3 / 4).clamp(2, 8),
        None => (processors * 2 / 3).clamp(2, 16),
    }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let workers = worker_count_for(
            std::env::var("VICTORY_PIPELINE_WORKERS")
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            std::thread::available_parallelism().map_or(2, |n| n.get()),
            crate::residency::limited_host_ram(),
        );
        tracing::info!(workers, "pipeline workers");
        let screens = if screens_first() { SCREEN_WORKERS } else { 0 };
        for i in 0..workers + screens {
            let screens_only = i >= workers;
            let spawned = std::thread::Builder::new()
                .name(format!("victory-pipelines-{i}"))
                .stack_size(victory_shader::emit::PIPELINE_STACK)
                .spawn(move || work(screens_only));
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "no pipeline worker");
            } else {
                running = true;
            }
        }
        running
    })
}

/// A pipeline worker: makes what is queued, until the run ends
/// (`screens_only`: passes over the screen alone).
fn work(screens_only: bool) {
    crate::cores::stay_off_submit_core();
    // Below the title's own threads (loading, recording),
    // and the streaming one, which is below normal itself
    // (`VICTORY_PIPELINE_LOWEST=0`: level with it, as before).
    let lowest = !screens_only && std::env::var_os("VICTORY_PIPELINE_LOWEST").is_none_or(|v| v != "0");
    // SAFETY: a plain call on our own thread.
    unsafe {
        use windows::Win32::System::Threading::*;
        let priority = if lowest { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_BELOW_NORMAL };
        let _ = SetThreadPriority(GetCurrentThread(), priority);
    }
    super::wine::hook();
    loop {
        let p = next(screens_only);
        MAKING_NOW.set(Some((p.clone(), screens_only)));
        p.make();
        MAKING_NOW.set(None);
        if p.was_slow.load(Ordering::Relaxed) {
            let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            queue.slow_now -= 1;
            AVAILABLE.notify_all();
        }
        if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
            drained();
        } else {
            super::library::save(false);
        }
    }
}

thread_local! {
    /// The pipeline this worker is making, and whether the worker makes
    /// passes over the screen alone.
    static MAKING_NOW: std::cell::Cell<Option<(Arc<Pending>, bool)>> = const { std::cell::Cell::new(None) };
}

/// The host driver's compiler crashed under this thread (Wine, see
/// [`super::wine`]), which will not run again. If it is a worker making a
/// pipeline: the pipeline counts as lost from now on (nothing waits for
/// it, its draws are dropped), the name it holds in the library is let
/// go, and another worker takes this one's place. False for any other
/// thread.
pub(super) fn worker_lost() -> bool {
    let Ok(Some((p, screens_only))) = MAKING_NOW.try_with(std::cell::Cell::take) else {
        return false;
    };
    p.lost.store(true, Ordering::Relaxed);
    tracing::error!(
        shaders = ?p.shaders,
        "the host driver's compiler crashed making a pipeline: its draws are dropped, the run goes on",
    );
    super::guard::remember(&p.key, &p.shaders, "ended the process inside the driver (Wine)");
    super::library::abandon();
    {
        let (lock, done) = &DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
    if p.was_slow.load(Ordering::Relaxed) {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        queue.slow_now -= 1;
        AVAILABLE.notify_all();
    }
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        drained();
    }
    let again = std::thread::Builder::new()
        .name("victory-pipelines-again".into())
        .stack_size(victory_shader::emit::PIPELINE_STACK)
        .spawn(move || work(screens_only));
    if let Err(e) = again {
        tracing::warn!(error = %e, "no pipeline worker in place of the lost one");
    }
    true
}

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: logged after a batch of 10 or more, and
/// the cache saved (at most every 20 s).
fn drained() {
    use super::library::{EARLY, LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::info!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipelines all made"
        );
    }
    super::library::save(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_pipeline_is_refused_and_the_worker_continues() {
        let failed = Arc::new(Pending::new(Vec::new(), None));
        let next = Arc::new(Pending::new(Vec::new(), None));
        let failed_job = failed.clone();
        let next_job = next.clone();

        std::thread::spawn(move || {
            failed_job.make_with(|| panic!("synthetic pipeline build panic"));
            next_job.make_with(|| None);
        })
        .join()
        .expect("the pipeline worker should survive");

        assert!(matches!(failed.made.get(), Some(None)));
        assert!(matches!(next.made.get(), Some(None)));
        failed.make_with(|| panic!("a completed pipeline should not be rebuilt"));
    }

    #[test]
    fn worker_count_follows_the_processors_and_the_switch() {
        assert_eq!(worker_count(None, 1), 2);
        assert_eq!(worker_count(None, 24), 16);
        assert_eq!(worker_count(None, 64), 16);
        assert_eq!(worker_count(Some(0), 24), 1);
        assert_eq!(worker_count(Some(20), 24), 20);
        assert_eq!(worker_count_for(None, 8, true), 6);
        assert_eq!(worker_count_for(None, 16, true), 8);
        assert_eq!(worker_count_for(None, 24, true), 8);
        assert_eq!(worker_count_for(Some(12), 8, true), 12);
    }

    /// A first use queues the pipeline and, within the budget, gets the
    /// worker's answer (here: no host pipeline for no shaders).
    #[test]
    fn first_use_is_made_by_a_worker() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        assert!(ready(&p).is_none());
        assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        let started = Instant::now();
        while p.made.get().is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        assert!(matches!(p.made.get(), Some(None)));
    }

    /// A pipeline whose worker was lost to the driver's compiler is not
    /// waited for (nor started again): its draws are dropped.
    #[test]
    fn a_lost_pipeline_is_not_waited_for() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        p.lost.store(true, Ordering::Relaxed);
        let started = Instant::now();
        assert!(ready(&p).is_none());
        assert!(started.elapsed() < Duration::from_secs(1), "a lost pipeline was waited for");
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED, "a lost pipeline was queued");
    }

    /// A thread that asks for a pipeline a lost worker was making comes
    /// back without it (it waited inside the `OnceLock` before, for good).
    #[test]
    fn a_pipeline_being_made_by_a_lost_worker_is_not_waited_for() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        // (a worker claimed it and never came back)
        p.claimed.store(true, Ordering::Relaxed);
        let asked = {
            let p = p.clone();
            std::thread::spawn(move || now(&p))
        };
        std::thread::sleep(Duration::from_millis(50));
        p.lost.store(true, Ordering::Relaxed);
        {
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap();
            done.notify_all();
        }
        assert!(!asked.join().unwrap());
        assert!(!now(&p));
    }

    #[test]
    fn pending_pipeline_is_recorded_for_the_next_launch() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "pending-pipeline-test".to_owned();
        // Simulate a worker that has taken the job but cannot finish it yet.
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);

        assert!(!super::super::library::wanted_early(&p.key));
        assert!(ready(&p).is_none());
        assert!(p.made.get().is_none());
        assert!(super::super::library::wanted_early(&p.key));
    }

    #[test]
    fn draws_promote_early_pipelines_without_claiming_them_twice() {
        let earlier = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();

        assert_eq!(queue.push(&earlier, EARLY), Some(true));
        assert_eq!(queue.push(&promoted, EARLY), Some(true));
        assert_eq!(queue.push(&requested, REQUESTED), Some(true));
        assert_eq!(queue.push(&promoted, REQUESTED), Some(false));
        assert_eq!(queue.push(&promoted, REQUESTED), None);

        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &requested));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &promoted));
        assert_eq!(queue.push(&promoted, REQUESTED), None);
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &earlier));
        assert!(queue.pop(false, 1).is_none());
    }

    #[test]
    fn pipelines_known_to_take_long_leave_workers_for_the_others() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, longer, asked, quick) = (new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&long, &longer, &asked] {
            assert_eq!(queue.push_as(p, EARLY, true), Some(true));
        }
        assert_eq!(queue.push_as(&quick, EARLY, false), Some(true));
        // The quick one first, then one long one at a time; one a draw asks
        // for waits for nobody.
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &quick));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &long));
        assert!(queue.pop(false, 1).is_none());
        assert_eq!(queue.push_as(&asked, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &asked));
        assert!(!asked.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(false, 1).is_none());
        queue.slow_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &longer));
        assert!(queue.pop(false, 1).is_none());
    }

    /// Passes over the screen go before all others, and workers of their own
    /// take nothing else.
    #[test]
    fn passes_over_the_screen_go_first() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (world, screen) = (of(false), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&world, REQUESTED), Some(true));
        assert_eq!(queue.push(&screen, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &screen));
        assert!(queue.pop(true, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &world));
    }

    /// Dispatches recorded on two threads at once both wait for their
    /// pipelines within the frame's deadline: one waiting does not take the
    /// other's time (with the draws' budget, taken whole by the first
    /// waiter, the second found none and was dropped).
    #[test]
    fn overlapping_dispatch_waits_share_the_deadline() {
        let of = || {
            let mut p = Pending::new(Vec::new(), None);
            p.compute = true;
            Arc::new(p)
        };
        let (a, b) = (of(), of());
        assert_eq!(budget_kind(&a), 2);
        let frame = u64::MAX - 7;
        let makers: Vec<_> = [(a.clone(), 60), (b.clone(), 120)]
            .into_iter()
            .map(|(p, ms)| {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(ms));
                    p.make_with(|| None);
                })
            })
            .collect();
        let waiters: Vec<_> = [a.clone(), b.clone()]
            .into_iter()
            .map(|p| std::thread::spawn(move || wait_dispatch(&p, frame, Duration::from_secs(5))))
            .collect();
        for t in waiters.into_iter().chain(makers) {
            t.join().unwrap();
        }
        // Both waits ended with their pipeline made, not at the deadline.
        assert!(a.made.get().is_some() && b.made.get().is_some());
    }

    /// A use that finds no host pipeline while it is being made is counted,
    /// and the count is said once it is made.
    #[test]
    fn uses_dropped_while_being_made_are_counted() {
        let p = Pending::new(Vec::new(), None);
        p.note_dropped(3);
        p.note_dropped(4);
        assert_eq!(p.dropped.load(Ordering::Relaxed), 2);
        assert_eq!(p.first_dropped.get().map(|f| f.0), Some(3));
        p.make_with(|| None);
        assert!(matches!(p.made.get(), Some(None)));
    }
}
