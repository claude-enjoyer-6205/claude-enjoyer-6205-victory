//! What the title's fence signals wait for, measured.
//!
//! A fence signal the title asks for on a queue is set when everything the
//! queue was given before it is done: prepared and sent by us (its turn in
//! the line of `crate::queue`, where there is one), run by the card, and
//! landed (what its shaders wrote is in title memory: [`late`], [`relay`]).
//! A title that paces itself on fence values begins nothing that waits for
//! one before all of that, so its recording, our preparing, the card and the
//! landing would run one after the other where they could overlap. Whether
//! that is so is what the line made here says, with the frame rate: for the
//! signals of a frame, how long each of the steps took, and how long the
//! title waited for fences in the ways it can (`crate::fence`).
//!
//! When the card had run the flights a signal is behind is not known to
//! the thread that lands them until it is free to look (it may be landing
//! earlier ones), so a thread of its own waits for exactly that
//! ([`watcher`]): for each signal behind flights, for the host's fence to
//! reach the value signalled behind the last flight ahead of it. It does
//! nothing else; it wakes once for every such signal at most.
//!
//! Everything is counted in atomics; the signals behind flights are kept
//! under the line's lock, which whoever puts them there holds already.
//!
//! The same thread is where one probe sets such a signal's fence without
//! waiting for the landing ([`early`]), to see what the landing costs the
//! title's frame.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use super::*;

/// Since the last frame-rate line; times in microseconds.
static STATS: [AtomicU64; 22] = [const { AtomicU64::new(0) }; 22];
/// Signals the title asked for on its queues.
const ASKED: usize = 0;
/// Those set with no flight in the air, and from the ask to the set.
const AT_ONCE: usize = 1;
const AT_ONCE_US: usize = 2;
/// Those set behind flights; from the ask to their going behind the
/// flights, from there to the card having run them, from there to the
/// set; the longest from the ask to the set.
const BEHIND: usize = 3;
const TURN_US: usize = 4;
const CARD_US: usize = 5;
const LANDING_US: usize = 6;
const LONGEST_US: usize = 7;
/// Frames whose last signal's set was timed against the present call, of
/// them those set before it, and the time of the others.
const LAST: usize = 8;
const LAST_BEFORE: usize = 9;
const LAST_US: usize = 10;
/// The title's waits without an event and the time its threads stood in
/// them.
const BLOCKING: usize = 11;
const BLOCKING_US: usize = 12;
/// Events asked for at a value not reached, those whose value was set
/// since and their time from the asking to that; events and waits asked
/// for at a value already reached.
const EVENTS: usize = 13;
const EVENTS_SET: usize = 14;
const EVENTS_US: usize = 15;
const REACHED: usize = 16;
/// The title's `GetCompletedValue` calls.
const POLLS: usize = 17;
/// Bottom-of-pipe writes done at landings.
const WRITES: usize = 18;
/// The title's waits on the frame clock (`crate::frame::wait`) and the
/// time slept in them: no fence, but the other wait of ours it paces
/// itself by.
const FRAME_WAITS: usize = 19;
const FRAME_WAITS_US: usize = 20;
/// Of the signals set behind flights, those set ahead of the landing
/// ([`early`]).
const EARLY: usize = 21;

fn add(stat: usize, n: u64) {
    STATS[stat].fetch_add(n, Ordering::Relaxed);
}

/// Microseconds since the first call, never 0.
fn now_us() -> u64 {
    static FIRST: OnceLock<std::time::Instant> = OnceLock::new();
    FIRST.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64 + 1
}

/// Signals asked for so far: the number of the last one.
static NUMBER: AtomicU64 = AtomicU64::new(0);

/// By a signal's number (the last 64): when it was set, 0 until then.
static SET_AT: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];

/// By the title's presents (the last 8): the number of the last signal asked
/// for before the call, until its set has been timed against it (0 then),
/// and when the call was.
static FRAME_LAST: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static FRAME_AT: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// A queue signal as the title asked for it: when, and its number.
#[derive(Clone, Copy)]
pub(crate) struct Asked {
    at: u64,
    number: u64,
}

/// The title asks for a signal on a queue (its call).
pub(crate) fn asked() -> Asked {
    let number = NUMBER.fetch_add(1, Ordering::SeqCst) + 1;
    SET_AT[number as usize % SET_AT.len()].store(0, Ordering::SeqCst);
    add(ASKED, 1);
    Asked { at: now_us(), number }
}

/// The signal's fence was set at `now`: if it is the last one of a frame
/// whose present was called, that frame's time is counted, once.
fn was_set(asked: Asked, now: u64) {
    SET_AT[asked.number as usize % SET_AT.len()].store(now, Ordering::SeqCst);
    for (last, at) in FRAME_LAST.iter().zip(&FRAME_AT) {
        if last.load(Ordering::SeqCst) == asked.number
            && last.compare_exchange(asked.number, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok()
        {
            add(LAST, 1);
            add(LAST_US, now.saturating_sub(at.load(Ordering::SeqCst)));
        }
    }
}

/// The title calls present: the last signal it asked for before is the
/// frame's last one. If its fence is set already the frame counts with no
/// time; else whoever sets it counts the time since this call
/// ([`was_set`]: one of the two sees the other, and one of them counts).
pub(crate) fn present() {
    /// Presents so far, and the signals asked for before the last one.
    static PRESENTS: AtomicU64 = AtomicU64::new(0);
    static BEFORE: AtomicU64 = AtomicU64::new(0);
    let now = now_us();
    let frame = PRESENTS.fetch_add(1, Ordering::Relaxed) as usize % FRAME_LAST.len();
    let number = NUMBER.load(Ordering::SeqCst);
    if BEFORE.swap(number, Ordering::Relaxed) == number {
        // No signal in this frame.
        return;
    }
    FRAME_AT[frame].store(now, Ordering::SeqCst);
    FRAME_LAST[frame].store(number, Ordering::SeqCst);
    if SET_AT[number as usize % SET_AT.len()].load(Ordering::SeqCst) != 0
        && FRAME_LAST[frame].compare_exchange(number, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    {
        add(LAST, 1);
        add(LAST_BEFORE, 1);
    }
}

/// A signal was set with no flight in the air: at the title's call, or
/// when its queue's turn came in the line.
pub(crate) fn at_once(asked: Asked) {
    let now = now_us();
    add(AT_ONCE, 1);
    add(AT_ONCE_US, now.saturating_sub(asked.at));
    was_set(asked, now);
}

/// Whether a fence signal behind flights is set as soon as the card has
/// run those flights, without waiting for their landing
/// (`VICTORY_FENCE_EARLY=1`; off by default; only with [`relay`]).
///
/// A probe, not a fix: it is there to say how much of a frame the title
/// spends waiting for landings, by taking that wait away and looking at
/// the frame rate and at the line made here. A fence value tells the title
/// that the work before the signal is done, and with the switch it is told
/// so while part of that work is still ours to do:
///
/// - What the flights' shaders wrote (buffers they write, read-backs of
///   textures, resolved queries) is not in title memory yet. A title that
///   reads it once the fence is there reads what the memory held before,
///   or, while the landing is at it, a part of both.
/// - The flights' bottom-of-pipe writes are not done yet: a value in
///   memory that goes with the fence is still the old one.
/// - The title may take the fence as its leave to write, reuse or free
///   memory those flights used. The landing still compares that memory
///   with the host copies and writes into it: the title's new bytes may
///   be taken for a shader's and overwritten, or go up to the card as if
///   a shader had left them, and memory let go may be written.
///
/// Any of these may show as a wrong picture, a stall or a crash that the
/// run without the switch does not have, and none of them says anything
/// about the rest of the runtime.
///
/// What it leaves alone: bottom-of-pipe writes are done at the landing, in
/// the line's order, as before; a wait for a memory value is met by the
/// same rules ([`late_met`]; a fence's value is memory too, and a wait at
/// its address sees the value when it is set); every point where our own
/// preparing waits for flights to land before it reads title memory
/// ([`late`]'s list) waits as before, all but the title's own wait on a
/// fence without an event (`crate::fence`), which returns when the value
/// is there. A signal is left to the landing if a bottom-of-pipe write
/// that is still to be done, ahead of it in the line or among those of
/// the flights being landed, lies over its fence's value: the write would
/// put the value back. Signals that are behind no flight are set at once
/// either way. Without the relay the switch does nothing: the thread that
/// settles takes the line before it waits for the card.
///
/// A signal is set once, by whichever of the two threads comes to it
/// first ([`Behind::tell`]), and with the switch one at a time
/// ([`TELLING`]): this thread takes them in the line's order as the card
/// gets to them, the landing in the line's order too, so a fence never
/// gets a signal's value after a later signal's.
pub(crate) fn early() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var_os("VICTORY_FENCE_EARLY").is_some_and(|v| v == "1");
        if asked && !relay() {
            tracing::warn!("VICTORY_FENCE_EARLY=1 does nothing without the relay (VICTORY_RELAY)");
        } else if asked {
            tracing::warn!(
                "fence signals behind flights are set when the card has run them, ahead of their landing \
                 (VICTORY_FENCE_EARLY=1): a probe, not a fix; the title may read memory before what shaders wrote is in it"
            );
        }
        asked && relay()
    })
}

/// With [`early`]: held by whoever sets a fence for a signal behind
/// flights, so that the two threads that may do it never set two values
/// of one fence in the wrong order.
static TELLING: Mutex<()> = Mutex::new(());

/// A signal behind flights ([`late_signal`]): the fence (its address) and
/// the value, and its times.
pub(super) struct Behind {
    fence: usize,
    value: u64,
    /// Its fence has been set.
    told: AtomicBool,
    asked: Asked,
    /// When it went behind them.
    behind: u64,
    /// The value signalled on the host's fence behind the last of them.
    target: u64,
    /// When the card was seen to have run them ([`watcher`]); 0 until then.
    card: AtomicU64,
    /// The host fence value of the newest flight ahead of it that leaves
    /// work for a landing (`diet::heavy_mark`): with
    /// `VICTORY_SIGNAL_EARLY_INPLACE` it is set early once that one landed.
    heavy: u64,
}

impl Behind {
    /// Under the line's lock, whose `target` this is.
    pub(super) fn new(fence: usize, value: u64, asked: Asked, target: u64) -> Arc<Behind> {
        Arc::new(Behind {
            fence,
            value,
            told: AtomicBool::new(false),
            asked,
            behind: now_us(),
            target,
            card: AtomicU64::new(0),
            heavy: super::diet::heavy_mark(),
        })
    }

    /// Sets its fence, unless that was done; whether it was done here.
    fn tell(&self) -> bool {
        if self.told.swap(true, Ordering::AcqRel) {
            return false;
        }
        crate::fence::set(self.fence as crate::object::This, self.value);
        self.set();
        true
    }

    /// The landing has come to it, in the line's order: its fence is set,
    /// if [`early`] has not set it.
    pub(super) fn land(&self) {
        let _one = (early() || super::diet::early_in_place()).then(|| TELLING.lock().unwrap_or_else(|e| e.into_inner()));
        self.tell();
    }

    /// [`early`]: the card has run the flights ahead of it, and so its
    /// fence is set now, unless the landing was there first or a
    /// bottom-of-pipe write still to be done lies over the fence's value
    /// (the landing then does both in their order). Whether it was set
    /// here.
    ///
    /// With `VICTORY_SIGNAL_EARLY_INPLACE` and not [`early`]: only if no
    /// flight ahead of it leaves work for a landing that is not done
    /// (`diet::may_tell`): then nothing of theirs is still to come into
    /// title memory, and the host fence having passed them, the card's
    /// writes are visible.
    fn tell_early(self: &Arc<Self>) -> bool {
        let in_place = !early();
        if in_place && !super::diet::may_tell(self.heavy) {
            return false;
        }
        let _one = TELLING.lock().unwrap_or_else(|e| e.into_inner());
        if self.told.load(Ordering::Acquire) {
            return false;
        }
        {
            let line = line();
            let at = crate::fence::gpu_address(self.fence as crate::object::This) as usize;
            let over = |from: usize, bytes: usize| from < at + size_of::<u64>() && at < from + bytes;
            // Those of the flights being landed, whichever side of it.
            if line.in_hand.iter().any(|(from, _, bytes)| over(*from, *bytes)) {
                return false;
            }
            for item in &line.line {
                match item {
                    Late::Write(from, _, bytes) if over(*from, *bytes) => return false,
                    Late::Signal(behind) if Arc::ptr_eq(behind, self) => break,
                    _ => {}
                }
            }
        }
        let told = self.tell();
        if told && in_place {
            super::diet::told_early();
        } else if told {
            add(EARLY, 1);
        }
        told
    }

    /// Its fence has just been set.
    fn set(&self) {
        let now = now_us();
        // (Set before the thread that waits for the card had looked: the
        // card was done by now at the latest.)
        let card = match self.card.load(Ordering::Acquire) {
            0 => now,
            at => at.min(now),
        };
        add(BEHIND, 1);
        add(TURN_US, self.behind.saturating_sub(self.asked.at));
        add(CARD_US, card.saturating_sub(self.behind));
        add(LANDING_US, now - card);
        STATS[LONGEST_US].fetch_max(now.saturating_sub(self.asked.at), Ordering::Relaxed);
        was_set(self.asked, now);
    }
}

/// The signals behind flights whose flights the card has not been seen to
/// have run, in the line's order (in [`Line`], under its lock).
pub(super) type Watched = VecDeque<Arc<Behind>>;

/// Told when a signal joins [`Watched`].
pub(super) static WATCH: std::sync::Condvar = std::sync::Condvar::new();

/// Whether [`watcher`] runs: without it nothing would take signals out of
/// [`Watched`].
static WATCHING: AtomicBool = AtomicBool::new(false);

pub(super) fn watching() -> bool {
    WATCHING.load(Ordering::Acquire)
}

/// The thread that waits for the card where a signal is behind flights:
/// for the host's fence to reach the value signalled behind the last flight
/// ahead of the first signal it has, as the thread that lands flights does
/// for the first flight of the line. What it writes down is when it woke
/// with that value reached: the card had run those flights by then, a
/// thread's wake-up earlier at most (or was done before the signal went
/// behind them, and this is when the thread first looked).
pub(super) fn watcher() {
    let Some(host) = host() else {
        return;
    };
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        tracing::warn!("no event for the thread that times fence signals behind flights: their landing counts as time on the card");
        return;
    };
    WATCHING.store(true, Ordering::Release);
    loop {
        let target = {
            let mut line = line();
            loop {
                match line.watched.front() {
                    Some(first) => break first.target,
                    None => line = WATCH.wait(line).unwrap_or_else(|e| e.into_inner()),
                }
            }
        };
        // SAFETY: a plain query.
        if unsafe { host.fence.GetCompletedValue() } < target {
            // SAFETY: the host's fence and this thread's event.
            let waited = unsafe {
                host.fence.SetEventOnCompletion(target, event).map(|()| {
                    WaitForSingleObject(event, INFINITE);
                })
            };
            if waited.is_err() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        // SAFETY: a plain query.
        let completed = unsafe { host.fence.GetCompletedValue() };
        let now = now_us();
        let run: Vec<Arc<Behind>> = {
            let mut line = line();
            let n = line.watched.iter().take_while(|b| b.target <= completed).count();
            line.watched.drain(..n).collect()
        };
        for behind in &run {
            let _ = behind.card.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire);
        }
        // In the line's order, as they were put here.
        if (early() || super::diet::early_in_place()) && run.iter().filter(|behind| behind.tell_early()).count() > 0 {
            // A queue may stand at one of them: the helper thread looks at
            // what queues hold, as after a landing.
            line().poke = true;
            LINE_MOVED.notify_one();
        }
    }
}

/// A thread of the title's stands in a fence wait without an event, until
/// this is dropped.
pub(crate) struct Blocked(std::time::Instant);

pub(crate) fn blocked() -> Blocked {
    add(BLOCKING, 1);
    Blocked(std::time::Instant::now())
}

impl Drop for Blocked {
    fn drop(&mut self) {
        add(BLOCKING_US, self.0.elapsed().as_micros() as u64);
    }
}

/// The title asked for an event, or to wait, at a fence value that was
/// reached already.
pub(crate) fn reached() {
    add(REACHED, 1);
}

/// The title asked for an event at a fence value not reached.
pub(crate) fn event_asked() {
    add(EVENTS, 1);
}

/// The value of an event asked for at `asked` was set.
pub(crate) fn event_set(asked: std::time::Instant) {
    add(EVENTS_SET, 1);
    add(EVENTS_US, asked.elapsed().as_micros() as u64);
}

/// The title's `GetCompletedValue`.
pub(crate) fn polled() {
    add(POLLS, 1);
}

/// A wait of the title's on the frame clock slept this long.
pub(crate) fn frame_waited(slept: std::time::Duration) {
    add(FRAME_WAITS, 1);
    add(FRAME_WAITS_US, slept.as_micros() as u64);
}

/// A bottom-of-pipe write was done at a landing.
pub(super) fn wrote() {
    add(WRITES, 1);
}

/// For the frame-rate line: the title's fence signals and fence waits per
/// frame since the last one. Signals count where their fence was set.
pub(super) fn log(frames: f64) {
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64).collect();
    if s.iter().all(|&n| n == 0.0) {
        return;
    }
    // Milliseconds for each of `n`.
    let each = |us: usize, n: usize| if s[n] > 0.0 { s[us] / 1000.0 / s[n] } else { 0.0 };
    tracing::info!(
        "fence signals per frame: {:.1} asked for by the title on its queues; {:.1} set with no flight in the air, {:.1} ms after \
         the ask (its queue's turn in our line); {:.1} set behind flights ({:.1} of them when the card had run those, ahead of \
         the landing: VICTORY_FENCE_EARLY=1): on average {:.1} ms from the title's ask to the card \
         having run the flights ahead of it ({:.1} ms of them before its queue's turn came and it went behind them; the card's end \
         is when a thread of ours waiting for it woke), {:.1} ms more until the landing set the fence, {:.1} ms in all (the \
         longest {:.1}); the frame's last signal was set {:.1} ms after the title's present call ({:.2} frames counted, {:.2} of \
         them set before the call and counted as 0); the title's fence waits: {:.2} without an event, its threads {:.1} ms a \
         frame in them; {:.1} events asked for at values not reached, set {:.1} ms after the asking on average ({:.1} ms a \
         frame: the most its threads waited for them), {:.1} asked for at values already reached; {:.0} calls of \
         GetCompletedValue; {:.1} bottom-of-pipe writes done at landings; {:.1} waits on the frame clock, {:.1} ms a frame \
         slept in them",
        s[ASKED] / frames,
        s[AT_ONCE] / frames,
        each(AT_ONCE_US, AT_ONCE),
        s[BEHIND] / frames,
        s[EARLY] / frames,
        each(TURN_US, BEHIND) + each(CARD_US, BEHIND),
        each(TURN_US, BEHIND),
        each(LANDING_US, BEHIND),
        each(TURN_US, BEHIND) + each(CARD_US, BEHIND) + each(LANDING_US, BEHIND),
        s[LONGEST_US] / 1000.0,
        each(LAST_US, LAST),
        s[LAST] / frames,
        s[LAST_BEFORE] / frames,
        s[BLOCKING] / frames,
        s[BLOCKING_US] / 1000.0 / frames,
        s[EVENTS] / frames,
        each(EVENTS_US, EVENTS_SET),
        s[EVENTS_US] / 1000.0 / frames,
        s[REACHED] / frames,
        s[POLLS] / frames,
        s[WRITES] / frames,
        s[FRAME_WAITS] / frames,
        s[FRAME_WAITS_US] / 1000.0 / frames,
    );
}
