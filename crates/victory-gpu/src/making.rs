//! Making first-use objects without holding a global lock
//! (`VICTORY_CREATE_UNLOCKED=1`): the pieces that need no Direct3D, so that
//! they can be tested on their own.
//!
//! In the first minute in the world, and after the camera turns to new
//! content, the threads that translate lists ask `crate::shadow` for copies
//! and windows nobody made yet. Made under the `BUFFERS` or `LOOSE` write
//! lock, one that opens a unified-memory range (6.6 ms or more) or waits for
//! new memory to be mapped (up to 200 ms) held up every translation thread,
//! because every view a draw names takes those locks. With the switch on,
//! `crate::shadow` looks under the lock, makes outside it, and puts what it
//! made in only if the slot is still empty:
//!
//! - [`InFlight`]: one maker per key. A second thread that wants the same
//!   object waits on that key alone (not on the global lock) and then looks
//!   again.
//! - [`Freed`]: title memory let go while something was being made outside
//!   the lock (`crate::inplace::title_memory_freeing`). A placement made
//!   over memory let go since the maker began is not put in: it may show the
//!   pages the title had there before.
//! - [`Batcher`]: one wait covers every caller that asked by the time it
//!   began (`crate::host::mapped`): the wait for new memory to be mapped is
//!   for everything made before the signal, not just one caller's.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Whether first-use copies, windows and placements are made outside the
/// global locks, and waits for new memory to be mapped are shared
/// (`VICTORY_CREATE_UNLOCKED=1`; off by default until measured).
pub(crate) fn unlocked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_CREATE_UNLOCKED");
        if on {
            tracing::info!(
                "first-use host copies, windows and placements are made outside the global locks, and waits for new memory are shared (VICTORY_CREATE_UNLOCKED=1)"
            );
        }
        on
    })
}

/// One thread's making of an object, which others wait for.
struct Flight {
    done: Mutex<bool>,
    ended: Condvar,
}

/// Objects being made now, by key: one maker for each.
pub(crate) struct InFlight<K> {
    making: Mutex<BTreeMap<K, Arc<Flight>>>,
}

/// The one thread making the object of `key`: when it is dropped (after the
/// object went into its table, or nothing was made, or the maker panicked),
/// the key is free and those waiting look again.
#[must_use]
pub(crate) struct Maker<'a, K: Ord + Copy> {
    of: &'a InFlight<K>,
    key: K,
    flight: Arc<Flight>,
}

impl<K: Ord + Copy> InFlight<K> {
    pub(crate) const fn new() -> InFlight<K> {
        InFlight { making: Mutex::new(BTreeMap::new()) }
    }

    /// The turn to make the object of `key`; or, if another thread is making
    /// it, `Err` with how long this one waited for that to end. The caller
    /// then looks again: the other thread put it in, or failed.
    pub(crate) fn begin(&self, key: K) -> Result<Maker<'_, K>, Duration> {
        let mut making = self.making.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flight) = making.get(&key).cloned() {
            drop(making);
            let started = Instant::now();
            let mut done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
            while !*done {
                done = flight.ended.wait(done).unwrap_or_else(|e| e.into_inner());
            }
            return Err(started.elapsed());
        }
        let flight = Arc::new(Flight { done: Mutex::new(false), ended: Condvar::new() });
        making.insert(key, flight.clone());
        Ok(Maker { of: self, key, flight })
    }

    /// How many are being made now.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn len(&self) -> usize {
        self.making.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl<K: Ord + Copy> Drop for Maker<'_, K> {
    fn drop(&mut self) {
        {
            let mut making = self.of.making.lock().unwrap_or_else(|e| e.into_inner());
            if making.get(&self.key).is_some_and(|f| Arc::ptr_eq(f, &self.flight)) {
                making.remove(&self.key);
            }
        }
        *self.flight.done.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.flight.ended.notify_all();
    }
}

/// What a maker does with what it made, once it holds the table's lock
/// again: the slot it was made for, as it is now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Slot<T> {
    /// Still there and empty, and nothing let go under it: put ours in.
    Put,
    /// Another thread put one in meanwhile: take theirs, drop ours.
    Theirs(T),
    /// The slot went, or became another, or the memory was let go: drop
    /// ours and look again.
    Again,
}

/// [`Slot`] for a slot that is `there` (and is the one it was made for, as
/// `same` says) with `held` in it; `stale`: what was made may show memory
/// let go since it was begun.
pub(crate) fn settle<T: Clone>(there: bool, same: bool, held: Option<&T>, stale: bool) -> Slot<T> {
    match (there && same, held) {
        (false, _) => Slot::Again,
        (true, Some(theirs)) => Slot::Theirs(theirs.clone()),
        (true, None) if stale => Slot::Again,
        (true, None) => Slot::Put,
    }
}

/// Whether `[a, a_end)` and `[b, b_end)` share a byte.
pub(crate) fn overlap(a: u64, a_end: u64, b: u64, b_end: u64) -> bool {
    a < b_end && b < a_end
}

/// Title memory let go (as `crate::shadow::in_place_let_go` lets it go),
/// numbered, the last [`Freed::KEPT`] ranges.
pub(crate) struct Freed {
    log: Mutex<FreedLog>,
}

struct FreedLog {
    /// The number of the last range noted.
    at: u64,
    /// The ranges (number, start, end), oldest first.
    ranges: VecDeque<(u64, u64, u64)>,
    /// The number of the last range no longer kept.
    forgotten: u64,
}

impl Freed {
    const KEPT: usize = 256;

    pub(crate) const fn new() -> Freed {
        Freed { log: Mutex::new(FreedLog { at: 0, ranges: VecDeque::new(), forgotten: 0 }) }
    }

    /// The number to give [`Freed::since`] later: taken before making.
    pub(crate) fn now(&self) -> u64 {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).at
    }

    /// `[start, end)` is let go now.
    pub(crate) fn note(&self, start: u64, end: u64) {
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        log.at += 1;
        let at = log.at;
        log.ranges.push_back((at, start, end));
        while log.ranges.len() > Self::KEPT {
            if let Some((n, ..)) = log.ranges.pop_front() {
                log.forgotten = n;
            }
        }
    }

    /// Whether anything of `[start, end)` was let go after number `since`
    /// ([`Freed::now`]). Yes also when ranges noted after it are forgotten:
    /// nothing says they missed it.
    pub(crate) fn since(&self, since: u64, start: u64, end: u64) -> bool {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        if since < log.forgotten {
            return true;
        }
        log.ranges.iter().rev().take_while(|r| r.0 > since).any(|&(_, a, e)| overlap(a, e, start, end))
    }
}

/// Waits shared by every caller that asked before one began: a caller whose
/// ask came before a wait that went through returns without one of its own.
pub(crate) struct Batcher {
    state: Mutex<Batch>,
    ended: Condvar,
}

struct Batch {
    /// Asks so far (each caller's number).
    asked: u64,
    /// Every ask up to this number is covered by a wait that went through.
    covered: u64,
    /// Whether a wait is going on now.
    leading: bool,
}

/// Puts the leader's round back, also if it panicked.
struct Lead<'a> {
    of: &'a Batcher,
    target: u64,
    through: bool,
}

impl Drop for Lead<'_> {
    fn drop(&mut self) {
        let mut state = self.of.state.lock().unwrap_or_else(|e| e.into_inner());
        state.leading = false;
        if self.through {
            state.covered = state.covered.max(self.target);
        }
        drop(state);
        self.of.ended.notify_all();
    }
}

impl Batcher {
    pub(crate) const fn new() -> Batcher {
        Batcher { state: Mutex::new(Batch { asked: 0, covered: 0, leading: false }), ended: Condvar::new() }
    }

    /// Returns once a run of `wait` that began after this call has gone
    /// through: this caller's own run (`Ok(true)`), or another caller's
    /// (`Ok(false)`). A run that fails covers nobody but tells its own
    /// caller; the others wait for the next run, which one of them makes.
    pub(crate) fn run<E>(&self, wait: impl FnOnce() -> Result<(), E>) -> Result<bool, E> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.asked += 1;
        let mine = state.asked;
        loop {
            if state.covered >= mine {
                return Ok(false);
            }
            if !state.leading {
                state.leading = true;
                // Every ask up to here came before the run begins.
                let target = state.asked;
                drop(state);
                let mut lead = Lead { of: self, target, through: false };
                let result = wait();
                lead.through = result.is_ok();
                drop(lead);
                return result.map(|()| true);
            }
            state = self.ended.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn settle_puts_ours_only_in_the_same_empty_slot() {
        assert_eq!(settle::<u32>(true, true, None, false), Slot::Put);
        assert_eq!(settle(true, true, Some(&7), false), Slot::Theirs(7));
        // Theirs wins even if the memory was let go: it was put in before
        // the let-go took the table, which takes it out again.
        assert_eq!(settle(true, true, Some(&7), true), Slot::Theirs(7));
        assert_eq!(settle::<u32>(true, true, None, true), Slot::Again);
        assert_eq!(settle::<u32>(false, true, None, false), Slot::Again);
        assert_eq!(settle(true, false, Some(&7), false), Slot::Again);
        assert_eq!(settle::<u32>(true, false, None, false), Slot::Again);
    }

    #[test]
    fn overlap_is_half_open() {
        assert!(overlap(0, 10, 9, 20));
        assert!(!overlap(0, 10, 10, 20));
        assert!(!overlap(10, 20, 0, 10));
        assert!(overlap(5, 6, 0, 100));
    }

    #[test]
    fn freed_sees_only_what_came_after_and_overlaps() {
        let freed = Freed::new();
        freed.note(0, 100);
        let since = freed.now();
        assert!(!freed.since(since, 0, 100), "before the maker began");
        freed.note(200, 300);
        assert!(!freed.since(since, 0, 100));
        assert!(freed.since(since, 250, 260));
        assert!(freed.since(since, 100, 201));
        assert!(!freed.since(freed.now(), 250, 260));
    }

    #[test]
    fn freed_counts_forgotten_ranges_as_overlapping() {
        let freed = Freed::new();
        let since = freed.now();
        for i in 0..(Freed::KEPT as u64 + 3) {
            freed.note(1_000 + i, 1_001 + i);
        }
        assert!(freed.since(since, 0, 1), "ranges after it were forgotten");
        let later = freed.now();
        assert!(!freed.since(later, 0, 1));
    }

    #[test]
    fn one_maker_per_key_and_the_others_wait_for_it() {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let flights: &'static InFlight<u32> = Box::leak(Box::new(InFlight::new()));
        let table: &'static Mutex<Option<u32>> = Box::leak(Box::new(Mutex::new(None)));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(move || {
                    loop {
                        if let Some(v) = *table.lock().unwrap() {
                            return v;
                        }
                        let Ok(maker) = flights.begin(1) else { continue };
                        if let Some(v) = *table.lock().unwrap() {
                            return v;
                        }
                        // Made outside the table's lock, slowly.
                        MADE.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        let mut slot = table.lock().unwrap();
                        let v = match settle(true, true, slot.as_ref(), false) {
                            Slot::Put => {
                                *slot = Some(42);
                                42
                            }
                            Slot::Theirs(v) => v,
                            Slot::Again => unreachable!(),
                        };
                        drop(slot);
                        drop(maker);
                        return v;
                    }
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), 42);
        }
        assert_eq!(MADE.load(Ordering::SeqCst), 1, "made once");
        assert_eq!(flights.len(), 0, "no key left behind");
    }

    #[test]
    fn different_keys_are_made_at_once() {
        let flights = InFlight::new();
        let a = flights.begin(1).expect("free");
        let b = flights.begin(2).expect("another key is free too");
        assert_eq!(flights.len(), 2);
        drop(a);
        drop(b);
        assert_eq!(flights.len(), 0);
    }

    #[test]
    fn a_maker_that_panics_lets_the_others_on() {
        let flights: &'static InFlight<u32> = Box::leak(Box::new(InFlight::new()));
        let panicked = std::thread::spawn(move || {
            let _maker = flights.begin(5).expect("free");
            panic!("making failed");
        });
        assert!(panicked.join().is_err());
        assert_eq!(flights.len(), 0);
        assert!(flights.begin(5).is_ok(), "the key is free again");
    }

    #[test]
    fn one_wait_covers_everyone_who_asked_before_it() {
        let batcher: &'static Batcher = Box::leak(Box::new(Batcher::new()));
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let threads: Vec<_> = (0..16)
            .map(|_| {
                std::thread::spawn(move || {
                    batcher
                        .run(|| {
                            RUNS.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(30));
                            Ok::<(), ()>(())
                        })
                        .unwrap()
                })
            })
            .collect();
        let led = threads.into_iter().map(|t| t.join().unwrap()).filter(|&led| led).count();
        let runs = RUNS.load(Ordering::SeqCst);
        assert_eq!(led, runs);
        assert!((1..16).contains(&runs), "{runs} runs for 16 callers");
    }

    #[test]
    fn a_wait_that_began_before_the_ask_does_not_cover_it() {
        // A caller that asks while a run is going on gets a run of its own
        // after it (its object may have been made after the signal).
        let batcher: &'static Batcher = Box::leak(Box::new(Batcher::new()));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let first = std::thread::spawn(move || {
            batcher.run(|| {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
                Ok::<(), ()>(())
            })
        });
        started_rx.recv().unwrap();
        let second = std::thread::spawn(move || batcher.run(|| Ok::<(), ()>(())));
        std::thread::sleep(Duration::from_millis(20));
        go_tx.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Ok(true));
        assert_eq!(second.join().unwrap(), Ok(true), "it ran its own wait");
    }

    #[test]
    fn a_failed_wait_covers_nobody() {
        let batcher = Batcher::new();
        assert_eq!(batcher.run(|| Err::<(), _>(3)), Err(3));
        assert_eq!(batcher.run(|| Ok::<(), ()>(())), Ok(true));
    }
}
