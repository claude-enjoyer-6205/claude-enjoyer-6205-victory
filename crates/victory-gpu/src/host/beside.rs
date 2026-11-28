//! A piece of a submission's preparing done by a kept thread of ours
//! ("victory-beside") while the submitting thread goes on with the next
//! piece. From Project Neptune VI v1.0.2 (`host/beside.rs`), written again
//! for this tree.
//!
//! The submitting thread is what limits the frame here: some 30 ms a frame
//! of preparing, one stage after the other. Some of those stages have
//! nothing to do with the stage that follows them: the write watch is asked
//! while the card's steps are planned and flights are looked at
//! (`VICTORY_ASK_BESIDE`), and the snapshots of what shaders may write are
//! taken while the copies in the card's memory are seen to
//! (`VICTORY_SNAPSHOTS_BESIDE`). The first stage of each pair is given to
//! [`begin`] here, and it is done by the time [`Begun::end`] returns: by the
//! kept thread if that thread got to it in time, else there and then by the
//! caller, as before. A piece that is dropped without its end is either
//! never begun or waited for, so nothing it borrows is touched afterwards.
//! The callers say why their two stages do not meet.

use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a piece of work is.
enum State<B> {
    /// Nobody has begun it.
    Waiting(Box<dyn FnOnce() -> B + Send>),
    /// A thread is doing it.
    Running,
    /// Done: its result, or its panic.
    Done(std::thread::Result<B>),
    /// Its result was taken, or it was let go before anyone began it.
    Taken,
}

/// A piece of work and the word that it is done.
struct Cell<B> {
    state: Mutex<State<B>>,
    done: Condvar,
}

trait Run: Send + Sync {
    /// Does the work if nobody has begun it yet; whether this call did it.
    fn run(&self) -> bool;
}

impl<B: Send> Run for Cell<B> {
    fn run(&self) -> bool {
        let work = {
            let mut state = lock(&self.state);
            match std::mem::replace(&mut *state, State::Running) {
                State::Waiting(work) => work,
                other => {
                    *state = other;
                    return false;
                }
            }
        };
        // (However it ends, whoever waits for it goes on, and hears of it.)
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        *lock(&self.state) = State::Done(out);
        self.done.notify_all();
        true
    }
}

/// The kept thread's queue, and the word that there is something in it.
struct Kept {
    jobs: Mutex<VecDeque<Arc<dyn Run>>>,
    more: Condvar,
    /// How many are queued, for [`spin`] (read without the lock).
    there: AtomicUsize,
}

static KEPT: Kept = Kept {
    jobs: Mutex::new(VecDeque::new()),
    more: Condvar::new(),
    there: AtomicUsize::new(0),
};

/// Since the last frame-rate line: pieces of work begun, and of those the
/// ones the kept thread did (the caller did the others itself, at their end).
pub(super) static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The kept thread waits awake for work, at most `VICTORY_BESIDE_SPIN`
/// microseconds (0, not at all, unless set), before it sleeps. A thread
/// asleep takes 50 microseconds and more to wake, and each piece is over in
/// a few hundred; Neptune left it at 0 (one piece a submission there, and
/// a processor already busy), and so does this tree.
fn spin(there: impl Fn() -> bool) {
    static MOST: OnceLock<u64> = OnceLock::new();
    let most = *MOST.get_or_init(|| std::env::var("VICTORY_BESIDE_SPIN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0));
    if most == 0 {
        return;
    }
    let began = std::time::Instant::now();
    while !there() && (began.elapsed().as_micros() as u64) < most {
        for _ in 0..16 {
            std::hint::spin_loop();
        }
    }
}

/// The kept thread: takes the queue's pieces in order and does each one
/// that nobody has begun.
fn serve() {
    crate::cores::keep_on_fast_cores("victory-beside");
    loop {
        let job = {
            spin(|| KEPT.there.load(Ordering::Acquire) > 0);
            let mut jobs = lock(&KEPT.jobs);
            loop {
                if let Some(job) = jobs.pop_front() {
                    KEPT.there.fetch_sub(1, Ordering::AcqRel);
                    break job;
                }
                jobs = KEPT.more.wait(jobs).unwrap_or_else(|e| e.into_inner());
            }
        };
        let _working = crate::timeline::span("beside the submitting thread");
        if job.run() {
            COUNTS[1].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Whether the kept thread is there (started at the first call). Without
/// it every piece is done by its caller at its end.
fn started() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| std::thread::Builder::new().name("victory-beside".into()).spawn(serve).is_ok())
}

/// What is lent to the kept thread for as long as a piece of work lasts.
struct Lent<F>(F);

// SAFETY: [`begin`]'s callers answer for what the work touches.
unsafe impl<F> Send for Lent<F> {}

impl<F> Lent<F> {
    fn call<B>(self) -> B
    where
        F: FnOnce() -> B,
    {
        (self.0)()
    }
}

/// Work given to [`begin`]: done when [`Begun::end`] returns; not running
/// any more once this is dropped without that.
pub(super) struct Begun<'a, B: Send + 'static> {
    cell: Arc<Cell<B>>,
    /// What the work borrows.
    _lent: PhantomData<&'a mut ()>,
}

/// `work` begins on the kept thread as soon as that thread is free; the
/// caller goes on, and takes the result with [`Begun::end`].
///
/// # Safety
/// `work` may run on another thread at any time until what comes back is
/// ended or dropped (it must never be forgotten): what it touches must be
/// safe to touch from there meanwhile, and must live that long.
pub(super) unsafe fn begin<'a, B: Send + 'static>(work: impl FnOnce() -> B + 'a) -> Begun<'a, B> {
    let lent = Lent(work);
    let work: Box<dyn FnOnce() -> B + Send + 'a> = Box::new(move || lent.call());
    // SAFETY: the caller's: the work is done, or let go unbegun, before `'a`
    // ends (`Begun` borrows for `'a`, and its end and drop both wait).
    let work = unsafe { std::mem::transmute::<Box<dyn FnOnce() -> B + Send + 'a>, Box<dyn FnOnce() -> B + Send + 'static>>(work) };
    let cell = Arc::new(Cell {
        state: Mutex::new(State::Waiting(work)),
        done: Condvar::new(),
    });
    COUNTS[0].fetch_add(1, Ordering::Relaxed);
    if started() {
        lock(&KEPT.jobs).push_back(cell.clone());
        KEPT.there.fetch_add(1, Ordering::AcqRel);
        KEPT.more.notify_one();
    }
    Begun { cell, _lent: PhantomData }
}

impl<B: Send + 'static> Begun<'_, B> {
    /// What the work gave: done here and now if the kept thread has not
    /// begun it, waited for if that thread is at it. A panic of the work
    /// goes on here.
    pub(super) fn end(self) -> B {
        self.cell.run();
        let mut state = lock(&self.cell.state);
        loop {
            match std::mem::replace(&mut *state, State::Taken) {
                State::Done(out) => {
                    drop(state);
                    return out.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                }
                other => {
                    *state = other;
                    state = self.cell.done.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

impl<B: Send + 'static> Drop for Begun<'_, B> {
    fn drop(&mut self) {
        let mut state = lock(&self.cell.state);
        loop {
            match &*state {
                State::Running => state = self.cell.done.wait(state).unwrap_or_else(|e| e.into_inner()),
                // Not begun: now it never is (what it borrows goes with it).
                State::Waiting(_) => {
                    *state = State::Taken;
                    return;
                }
                State::Done(_) | State::Taken => return,
            }
        }
    }
}

/// For the frame-rate line: pieces begun per frame since the last one, and
/// the share the kept thread did.
pub(super) fn log(frames: f64) {
    let [begun, kept] = COUNTS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    if begun == 0 || frames <= 0.0 {
        return;
    }
    tracing::info!(
        "work beside the submitting thread per frame (VICTORY_ASK_BESIDE, VICTORY_SNAPSHOTS_BESIDE): {:.1} pieces begun, {:.1} done by \
         victory-beside (the rest by the submitting thread itself, at their end)",
        begun as f64 / frames,
        kept as f64 / frames
    );
}
