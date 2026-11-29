//! List calls that only write down their arguments (`VICTORY_THIN=1`); what
//! they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title makes 45,000 to 60,000 list calls a frame. Each was
//! translated inside the call, 3.5 us of it, 160 to 190 ms of processor time a
//! frame on the title's five recording threads; its own code between the calls
//! is a tenth of that. Nothing else of the title's frame could go on
//! meanwhile: recording took 55 of 65 ms, and behind it the card stood idle
//! for half the frame (timeline waits-3). On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a list
//! of ours ([`Recording::back`]) that the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), several
//! lists at a time. A submission goes into the line of submissions
//! (`crate::queue::behind`) as it was made, by the recordings' names; the
//! thread that serves the line goes on with it when they are translated.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the card of the console looks at when the list runs (descriptor heaps,
//! constants, upload memory, indirect arguments): it must stay as it is until
//! the list has run, and no fence behind the list is set before. What D3D12
//! reads at the call is copied at the call: the arrays and structures passed,
//! and the render target and depth views, whose slots may be written again
//! right after. Objects named (pipelines, resources) must live until the list
//! has run; a recording the title resets or releases without submitting it is
//! not run any further.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::descriptor::RtvRecord;
use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

/// Words after which a stream is handed to the translating threads.
const CHUNK: usize = 1024;

/// [`CHUNK`], or what `VICTORY_THIN_CHUNK=<words>` says (64 to 16,384).
///
/// A list of the title's is some 190 calls, a little under 1,024 words: such
/// a list was handed over whole, when the title closed it, and translated
/// from then on, behind the lists the title closed with it. With fewer
/// words to a hand-over the threads translate while the title still
/// records.
#[inline]
fn chunk() -> usize {
    static WORDS: OnceLock<usize> = OnceLock::new();
    *WORDS.get_or_init(|| {
        std::env::var("VICTORY_THIN_CHUNK").ok().and_then(|v| v.trim().parse::<usize>().ok()).map_or(CHUNK, |n| n.clamp(64, 16 * CHUNK))
    })
}

/// Whether list calls are only written down (`VICTORY_THIN=1`; needs the line
/// of submissions, which it turns on).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        wanted() && crate::host::host().is_some() && crate::queue::line_on() && {
            start();
            true
        }
    })
}

/// Whether it is asked for.
pub(crate) fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN").is_some_and(|v| v == "1"))
}

/// What a title list keeps: the recording being written and the words of it
/// not handed over yet.
#[derive(Default)]
pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    words: Vec<u64>,
    closed: bool,
    submitted: bool,
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Front {
    /// Lets go of the recording there is: one never submitted is not run any
    /// further.
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take()
            && !self.submitted
        {
            recording.abandoned.store(true, Release);
        }
        self.words.clear();
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        self.recording = Some(Arc::new(Recording::new(kind)));
        self.closed = false;
        self.submitted = false;
        self.put(RESET, &[pipeline as u64]);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        self.words.push(op | (args.len() as u64) << 16);
        self.words.extend_from_slice(args);
        if self.words.len() >= chunk() {
            self.hand_over();
        }
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        let at = self.words.len();
        self.words.push(0);
        self.words.extend_from_slice(args);
        for blob in blobs {
            let from = self.words.len();
            self.words.resize(from + blob.len().div_ceil(8), 0);
            // SAFETY: the words just made hold the bytes; plain data.
            unsafe {
                std::ptr::copy_nonoverlapping(blob.as_ptr(), self.words.as_mut_ptr().add(from).cast(), blob.len())
            };
        }
        let len = (self.words.len() - at - 1) as u64;
        self.words[at] = op | len << 16;
        if self.words.len() >= chunk() {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.words.is_empty() {
            return;
        }
        let fresh = held(&WORDS).pop().unwrap_or_else(|| Vec::with_capacity(CHUNK + 256));
        let words = std::mem::replace(&mut self.words, fresh);
        CHUNKS.fetch_add(1, Relaxed);
        let _ = recording.first_at.compare_exchange(0, clock(), Relaxed, Relaxed);
        let whole = self.closed;
        let schedule = {
            let mut inner = held(&recording.inner);
            inner.chunks.push_back(Arc::new(words));
            recording.waiting.fetch_add(1, Relaxed);
            inner.whole |= whole;
            !std::mem::replace(&mut inner.scheduled, true)
        };
        if schedule {
            ready(recording.clone());
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.put(CLOSE, &[]);
        self.closed = true;
        self.hand_over();
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Vec<Vec<u64>>> = Mutex::new(Vec::new());
/// Recordings with words to translate, and who waits for them.
static READY: Mutex<Ready> = Mutex::new(Ready { halves: VecDeque::new(), any: VecDeque::new(), mine: Vec::new(), idle: Vec::new() });
/// What each translating thread waits on (by its number).
static WORK: [Condvar; MOST_THREADS] = [const { Condvar::new() }; MOST_THREADS];
const MOST_THREADS: usize = 32;

/// Recordings to translate: for any thread, and for one that waits (the one
/// that translated the recording's words before).
struct Ready {
    /// Later halves of split recordings ([`Half`]): before anything else.
    halves: VecDeque<Half>,
    any: VecDeque<Arc<Recording>>,
    mine: Vec<VecDeque<Arc<Recording>>>,
    /// By thread: it waits for work.
    idle: Vec<bool>,
}

/// Whether a recording's words go back to the thread that translated its
/// words before when that thread waits (`VICTORY_THIN_AFFINITY=0`: to any
/// thread, as before).
///
/// What a thread knows of a list stays with that thread: the views its
/// tables hold (`crate::descriptor::host::ListViews`), the copies of title
/// buffers it found last (`crate::shadow`'s `FOUND`), and the list's draw
/// state in its processor's caches. Handed to whichever thread woke first,
/// a list's pieces went round all eight.
fn affinity() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN_AFFINITY").is_none_or(|v| v != "0"))
}

/// `recording` has words to translate: to the thread that translated it
/// before if that one waits, else to any, and a waiting thread is woken.
fn ready(recording: Arc<Recording>) {
    let mut ready = held(&READY);
    let last = recording.last.load(Relaxed);
    if affinity() && ready.idle.get(last).copied().unwrap_or(false) {
        ready.idle[last] = false;
        ready.mine[last].push_back(recording);
        WORK[last].notify_one();
        return;
    }
    ready.any.push_back(recording);
    if let Some(i) = ready.idle.iter().position(|&idle| idle) {
        ready.idle[i] = false;
        WORK[i].notify_one();
    }
}

/// What a translating thread takes next.
enum Work {
    Whole(Arc<Recording>),
    Half(Half),
}

/// A later half is there for a thread to take: one that waits is woken.
fn ready_half(half: Half) {
    let mut ready = held(&READY);
    ready.halves.push_back(half);
    if let Some(i) = ready.idle.iter().position(|&idle| idle) {
        ready.idle[i] = false;
        WORK[i].notify_one();
    }
}

/// Whether the line of submissions, while it stands for recordings our
/// threads have not finished (`held-lists`), translates some of them on its
/// own thread (`VICTORY_LINE_HELPS=1`): one that no
/// thread has taken yet, whole; or, of one a thread translates now, the
/// later half of the streams still waiting (as `VICTORY_THIN_SPLIT` does).
/// Off by default (`VICTORY_LINE_HELPS=1` turns it on): measured at no
/// change of the frame (37.7 and 38.1 ms against 37.7 and 38.3 with the
/// switches against the waits for flights), with a fifth more slow frames
/// (500 to 520 a minute against 380 to 410); the line translated 0.6
/// recordings and 0.5 halves a frame, 3.6 ms, and stood as long as before.
///
/// Why: with no submission waiting for flights the line stood 6 ms a frame
/// on average for our threads, 11 to 20 ms in the slow frames (a quarter of
/// all frames), while the frame's 150 recordings were done in bursts and the
/// longest of them (1,819 calls, 20 to 25 ms of a thread) waited 10 ms for a
/// thread after it was submitted.
fn line_helps() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LINE_HELPS").is_some_and(|v| v == "1"))
}

/// Whether a translating thread with nothing else to do takes the later
/// half of what still waits of a long recording another thread translates
/// (`VICTORY_THIN_STEAL=1`; off by default): it makes the state the calls
/// before it leave, then its calls, on a list of ours of its own, which the
/// submission runs after those before it. A recording is split up to
/// [`STEAL_MOST`] times, each split taking half of what still waits.
///
/// Why: the frame's longest recordings (1,819 calls in 7 streams at the
/// fixed scene, now and then 4,000 in 15) took one thread 20 to 25 ms, done
/// 25 to 30 ms after their submission, while the translating threads stood
/// idle 40 % of the time; the line of submissions stood for them (`held-lists`
/// 11 to 20 ms in the slow frames, a quarter of all frames with the
/// switches against the waits for flights).
fn steal_on() -> bool {
    // (Live in an A/B: a half taken before a change is translated to its end.)
    crate::opted_live!("VICTORY_THIN_STEAL")
}

/// The fewest streams of a recording still waiting for a thread to split
/// it ([`steal_on`]; `VICTORY_THIN_STEAL_MIN`, 3: some 600 calls).
fn steal_from() -> usize {
    static FROM: OnceLock<usize> = OnceLock::new();
    *FROM.get_or_init(|| std::env::var("VICTORY_THIN_STEAL_MIN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(3usize).max(2))
}

/// Splits of one recording at most ([`steal_on`]).
const STEAL_MOST: usize = 6;

/// Recordings being translated that may be split ([`steal_on`]).
static ACTIVE: Mutex<Vec<std::sync::Weak<Recording>>> = Mutex::new(Vec::new());

/// Since the last line of the log: halves taken by threads with nothing
/// else to do ([`steal_on`]).
static STOLEN: AtomicU64 = AtomicU64::new(0);

/// One translating thread that waits for work is woken (to look for a
/// recording to split, [`steal_on`]).
fn wake_idle() {
    let mut ready = held(&READY);
    if let Some(i) = ready.idle.iter().position(|&idle| idle) {
        ready.idle[i] = false;
        WORK[i].notify_one();
    }
}

/// A half for a thread with nothing else to do ([`steal_on`]): of the
/// recording with the most streams still waiting; another thread that
/// waits is woken if enough of it still waits after.
fn steal() -> Option<Half> {
    let candidates: Vec<Arc<Recording>> = {
        let mut active = held(&ACTIVE);
        active.retain(|w| w.upgrade().is_some_and(|r| !r.done()));
        active.iter().filter_map(std::sync::Weak::upgrade).collect()
    };
    let best = candidates.into_iter().max_by_key(|r| r.waiting.load(Relaxed))?;
    if best.waiting.load(Relaxed) < steal_from() {
        return None;
    }
    let half = best.half_to_steal()?;
    STOLEN.fetch_add(1, Relaxed);
    if best.waiting.load(Relaxed) >= steal_from() {
        wake_idle();
    }
    Some(half)
}

/// The number the line's thread goes by as a translating thread (none of
/// theirs: what it translated goes back to any of them).
const LINE: usize = usize::MAX - 1;

/// Since the last line of the log: recordings the line translated whole,
/// halves it translated, and the microseconds that took.
static HELPS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// For the line of submissions, which stands for `recordings` ([`line_helps`]):
/// some of their work done on this thread. Whether any was.
pub(crate) fn help(recordings: &[Arc<Recording>]) -> bool {
    if !line_helps() || !on() {
        return false;
    }
    for r in recordings {
        if r.done() {
            continue;
        }
        let began = std::time::Instant::now();
        // Not taken by a thread yet: here, whole.
        let taken = {
            let mut ready = held(&READY);
            let at = ready.any.iter().position(|o| Arc::ptr_eq(o, r));
            let mine = ready.mine.iter().enumerate().find_map(|(t, q)| q.iter().position(|o| Arc::ptr_eq(o, r)).map(|i| (t, i)));
            match (at, mine) {
                (Some(at), _) => ready.any.remove(at).is_some(),
                (None, Some((t, i))) => ready.mine[t].remove(i).is_some(),
                _ => false,
            }
        };
        if taken {
            r.run(LINE);
            HELPS[0].fetch_add(1, Relaxed);
            HELPS[2].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            return true;
        }
        // A thread translates it: what waits of it is split, the later
        // half here.
        if let Some(half) = r.half_for_line() {
            half.run();
            HELPS[1].fetch_add(1, Relaxed);
            HELPS[2].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            return true;
        }
    }
    false
}

/// The next recording for thread `me` to translate, waited for: one handed
/// to it, else the oldest.
fn next(me: usize) -> Work {
    let mut ready = held(&READY);
    loop {
        // One of the threads there are more of with [`wide_on`], while it
        // is off: only what was handed to it before, then nothing (it looks
        // again now and then: nobody wakes it at the change).
        if me >= BASE_THREADS.load(Relaxed) && !wide_on() {
            if let Some(r) = ready.mine.get_mut(me).and_then(VecDeque::pop_front) {
                return Work::Whole(r);
            }
            ready = WORK[me].wait_timeout(ready, std::time::Duration::from_millis(20)).unwrap_or_else(|e| e.into_inner()).0;
            continue;
        }
        if let Some(half) = ready.halves.pop_front() {
            return Work::Half(half);
        }
        if let Some(r) = ready.mine.get_mut(me).and_then(VecDeque::pop_front) {
            return Work::Whole(r);
        }
        // (The oldest, also if another thread translated it before: the
        // line of submissions waits for the oldest first.)
        if submitted_first()
            && let Some((at, _)) =
                ready.any.iter().enumerate().map(|(i, r)| (i, r.rank.load(Relaxed))).filter(|r| r.1 != u64::MAX).min_by_key(|r| r.1)
            && let Some(r) = ready.any.remove(at)
        {
            return Work::Whole(r);
        }
        if longest_first()
            && let Some((at, _)) = ready.any.iter().enumerate().map(|(i, r)| (i, r.waiting.load(Relaxed))).max_by_key(|r| (r.1, std::cmp::Reverse(r.0)))
            && let Some(r) = ready.any.remove(at)
        {
            return Work::Whole(r);
        }
        if let Some(r) = ready.any.pop_front() {
            return Work::Whole(r);
        }
        // Nothing waits: half of what still waits of a long recording
        // another thread translates ([`steal_on`]).
        if steal_on() {
            drop(ready);
            if let Some(half) = steal() {
                return Work::Half(half);
            }
            ready = held(&READY);
            if !ready.any.is_empty() || !ready.halves.is_empty() || ready.mine.get(me).is_some_and(|q| !q.is_empty()) {
                continue;
            }
        }
        if let Some(idle) = ready.idle.get_mut(me) {
            *idle = true;
        }
        ready = WORK[me].wait(ready).unwrap_or_else(|e| e.into_inner());
        if let Some(idle) = ready.idle.get_mut(me) {
            *idle = false;
        }
    }
}

/// Lists of ours nobody uses, closed.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Since the last line of the log: streams handed over; calls translated and
/// the microseconds that took (all threads), recordings translated, and
/// recordings let go of in the middle.
static CHUNKS: AtomicU64 = AtomicU64::new(0);
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One recording of a title list: what was written of it and not translated
/// yet, and the list of ours it goes to.
pub(crate) struct Recording {
    kind: u32,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    moved: Condvar,
    abandoned: AtomicBool,
    /// The thread that translated its words last (`usize::MAX`: none yet).
    last: AtomicUsize,
    /// Its place among the recordings submitted (`u64::MAX`: not yet), and
    /// when that was (microseconds of [`clock`]; 0: not yet).
    rank: AtomicU64,
    submitted_at: AtomicU64,
    /// Calls translated of it so far, and the microseconds that took.
    calls: AtomicU64,
    spent: AtomicU64,
    /// When its first words were handed over ([`clock`]; 0: none yet), and
    /// when a thread first took words of it.
    first_at: AtomicU64,
    taken_at: AtomicU64,
    /// Streams of it handed over and not yet taken by a thread.
    waiting: AtomicUsize,
    /// Of a split recording ([`clock`]): when it was split, when the second
    /// thread took its half, had made the state and was done, and when the
    /// first thread was done.
    marks: [AtomicU64; 5],
    /// The title's frame its list was submitted in ([`submitted`];
    /// `crate::queue::TITLE_FRAME` then), `u64::MAX` until it is.
    sent: AtomicU64,
}

thread_local! {
    /// On a thread that translates a recording: that recording's `sent`, as
    /// an address (0: none). The recording is held while it is translated.
    static TRANSLATING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether this thread is translating a list of a later frame than the one
/// being sent: one the title has not submitted yet, or one it submitted in a
/// frame whose predecessor's present has not run. The lists of the frame
/// being sent stand in the line or are in the air and give their descriptor
/// slots back as they run, and nothing of a later frame runs before them:
/// `descriptor::host::HostHeap::dynamic_waiting` has such a list wait longer
/// for slots and leave a reserve (`VICTORY_DYNAMIC_WAIT_MS`).
pub(crate) fn translating_ahead() -> bool {
    let at = TRANSLATING.get();
    if at == 0 {
        return false;
    }
    // SAFETY: set by the worker around a recording's translation, of a
    // recording it holds.
    let sent = unsafe { &*(at as *const AtomicU64) }.load(Relaxed);
    frame_ahead(sent, crate::queue::RUN_FRAME.load(Relaxed))
}

/// Of [`translating_ahead`]: a list `sent` in that title frame (`u64::MAX`:
/// not yet) is ahead of the frame being sent when presents `run` have run.
fn frame_ahead(sent: u64, run: u64) -> bool {
    sent > run
}

/// Whether, of the recordings with words to translate, a thread takes the
/// one with the most streams waiting (`VICTORY_THIN_LONGEST_FIRST=1`; off:
/// the one whose words came first).
///
/// The title closes and submits a hundred lists in a few milliseconds, one
/// of them ten times as long as the others. In the order their words came
/// that one stood behind the short ones for a thread, and was then the last
/// to be done, with the line of submissions standing for it.
fn longest_first() -> bool {
    crate::opted_live!("VICTORY_THIN_LONGEST_FIRST")
}

/// Microseconds since the first ask.
fn clock() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64 + 1
}

/// Whether a recording the title has submitted is translated ahead of those
/// it still records, the earliest submitted first
/// (`VICTORY_THIN_SUBMITTED_FIRST=1`; off: whichever had words first, as
/// before).
///
/// The line of submissions takes them in the order they were submitted and
/// stands while the first is not translated (`held-lists` on the frame
/// line: 12 ms a frame once it no longer stands for flights). The threads
/// took recordings in the order their words came, so a list the title was
/// still recording, for a later submission, could be ahead of one the line
/// stood for.
fn submitted_first() -> bool {
    crate::opted_live!("VICTORY_THIN_SUBMITTED_FIRST")
}

/// Whether more threads translate than `VICTORY_THIN_THREADS` says
/// (`VICTORY_THIN_WIDE=1`, off by default; live in an A/B):
/// `VICTORY_THIN_WIDE_THREADS` of them in all (14).
///
/// Why: the title submits its two hundred lists in bursts; at 8 threads a
/// frame's 250 ms of translation (of 340 there are) left recordings waiting
/// 15 to 25 ms for a thread after their submission, and the line of
/// submissions stood for them 8 to 10 ms a frame (`held-lists`) on a
/// machine with 32 processors. The threads past the first ones take work
/// only while the switch is on.
fn wide_on() -> bool {
    crate::opted_live!("VICTORY_THIN_WIDE")
}

/// The threads that translate whatever [`wide_on`] says (those numbered
/// from here on only while it is on).
static BASE_THREADS: AtomicUsize = AtomicUsize::new(MOST_THREADS);

/// Whether the line of submissions is woken by a recording's end only if it
/// stands at that recording (`VICTORY_LINE_QUIET`, on unless `0` since
/// 2026-11-28: two in-process A/Bs in the release build, a house indoors,
/// -1.4/-2.4 ms (n=16) and -3.0/-1.8 ms (n=9) median/mean; live in an A/B).
/// `0`: by every recording's end, as before.
///
/// Why: two hundred recordings end in a frame and each had the line look
/// at all its heads again (`line` 2.8 ms a frame), though it can go on only
/// when the first unfinished recording of a head is done.
fn line_quiet() -> bool {
    crate::toggled_live!("VICTORY_LINE_QUIET")
}

/// The recordings the line stands at ([`line_quiet`]), by address: of each
/// head it stands for, the first not translated. 0: none; `usize::MAX` in
/// the first: any (more heads than places).
static AWAITED: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

/// The line stands at the recordings of `heads` (each a submission's, in
/// order): from now on it is woken by the end of the first unfinished one of
/// each. Whether one of those ended meanwhile, or a head has none left: the
/// line looks again at once. Without [`line_quiet`]: false, and every end
/// wakes it.
pub(crate) fn line_stands_at<'a>(heads: impl Iterator<Item = &'a [Arc<Recording>]>) -> bool {
    if !line_quiet() {
        return false;
    }
    let mut firsts: Vec<&Arc<Recording>> = Vec::new();
    let mut met = false;
    for head in heads {
        match head.iter().find(|r| !r.done()) {
            Some(first) => firsts.push(first),
            None => met = true,
        }
    }
    if firsts.len() > AWAITED.len() {
        AWAITED[0].store(usize::MAX, SeqCst);
        return met;
    }
    // (From the last place down: the first is written last, so that `any`
    // stays until all of them stand.)
    for (i, place) in AWAITED.iter().enumerate().rev() {
        place.store(firsts.get(i).map_or(0, |r| Arc::as_ptr(r) as usize), SeqCst);
    }
    // One that ended before its address stood there woke nobody.
    met || firsts.iter().any(|r| r.done())
}

/// Whether the end of `recording` is told to the line ([`line_quiet`]).
fn awaited(recording: &Recording) -> bool {
    if !line_quiet() {
        return true;
    }
    let at = std::ptr::from_ref(recording) as usize;
    AWAITED[0].load(SeqCst) == usize::MAX || AWAITED.iter().any(|a| a.load(SeqCst) == at)
}

/// Of the recording that was longest in coming ([`LATE`]): its calls by
/// kind (indirect executions, draws, dispatches, mesh dispatches, barriers,
/// copies, state, others), its streams, whether it could be split and
/// whether it was.
static LATE_KINDS: Mutex<([u32; 8], usize, bool, bool)> = Mutex::new(([0; 8], 0, false, false));

/// Recordings submitted so far ([`Recording::rank`]).
static SUBMITTED: AtomicU64 = AtomicU64::new(0);

/// Since the last line of the log: recordings translated to their end after
/// they were submitted, the microseconds from the submission to that end,
/// the longest of those and the calls of that recording.
static LATE: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Words>,
    /// Streams translated (commands may name places in them until the end).
    kept: Vec<Words>,
    /// The stream a thread translates now (taken from `chunks`, not yet in
    /// `kept`), for a half split off by the line ([`help`]).
    current: Option<Words>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
    /// The title closed the list: every word of it has been handed over.
    whole: bool,
    /// Later parts of it go to lists of ours of their own, on other threads
    /// ([`split_on`], [`steal_on`]): those lists and whether each was
    /// closed, the latest split first (each split takes the end of what
    /// still waits for the first thread, so it runs before those split
    /// earlier); the parts still being translated (the first thread's
    /// among them); and the streams of the parts done, kept until the end.
    extra: Vec<(usize, bool)>,
    halves: u8,
    later: Vec<Words>,
}

/// A stream of a recording's words, shared by the threads that read it.
type Words = Arc<Vec<u64>>;

/// Whether a long recording is translated by two threads
/// (`VICTORY_THIN_SPLIT=1`; off by default): once the title has closed the
/// list and at least [`split_from`] streams of it wait, the later half of
/// those goes to a second list of ours on another thread, which first
/// makes the state of all the calls before them (their pipeline, tables,
/// constants, views, buffers, viewports and render targets; no draw, copy,
/// clear or barrier of theirs), then the calls of its half. The submission
/// runs the two lists one after the other where it ran the one.
///
/// Why: one list of a frame at the fixed scene holds 1,819 calls and takes a
/// thread 22 ms to translate; the title records it in 2.4 ms and submits it,
/// and the line of submissions stands for it (`held-lists`) once nothing
/// else holds it.
///
/// Not split: a recording with a wait for a memory value, a sync, resolved
/// queries or a pass of ours in it.
fn split_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN_SPLIT").is_some_and(|v| v == "1"))
}

/// The fewest streams of a closed recording still waiting for it to be split
/// (`VICTORY_THIN_SPLIT_MIN`, 6: some 1,200 calls).
fn split_from() -> usize {
    static FROM: OnceLock<usize> = OnceLock::new();
    *FROM.get_or_init(|| std::env::var("VICTORY_THIN_SPLIT_MIN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(6usize).max(2))
}

/// The later half of a recording, for another thread: the streams before it
/// (their state is made first) and its own.
struct Half {
    recording: Arc<Recording>,
    before: Vec<Words>,
    own: Vec<Words>,
    back: usize,
}

/// Since the last line of the log: recordings split, and the microseconds
/// the second threads spent making the state of the first halves.
static SPLITS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

impl Recording {
    fn new(kind: u32) -> Self {
        Recording {
            kind,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            moved: Condvar::new(),
            abandoned: AtomicBool::new(false),
            last: AtomicUsize::new(usize::MAX),
            rank: AtomicU64::new(u64::MAX),
            submitted_at: AtomicU64::new(0),
            calls: AtomicU64::new(0),
            spent: AtomicU64::new(0),
            first_at: AtomicU64::new(0),
            taken_at: AtomicU64::new(0),
            waiting: AtomicUsize::new(0),
            marks: [const { AtomicU64::new(0) }; 5],
            sent: AtomicU64::new(u64::MAX),
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    /// Waits until it is translated.
    pub(crate) fn wait(&self) {
        let mut inner = held(&self.inner);
        while !self.done() {
            inner = self.moved.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The list of ours it went to (null: it was never begun).
    pub(crate) fn back(&self) -> This {
        held(&self.inner).back as This
    }

    /// The lists of ours it went to, in the order they run: one, or more if
    /// it was split ([`split_on`], [`steal_on`]).
    pub(crate) fn backs(&self) -> impl Iterator<Item = This> {
        let inner = held(&self.inner);
        std::iter::once(inner.back)
            .chain(inner.extra.iter().rev().map(|e| e.0))
            .filter(|&b| b != 0)
            .map(|b| b as This)
            .collect::<Vec<_>>()
            .into_iter()
            .chain(
            // (Never begun: the one null, as before.)
            (inner.back == 0).then_some(std::ptr::null()),
        )
    }

    /// Translates what there is, on thread `me`.
    fn run(self: &Arc<Self>, me: usize) {
        self.last.store(me, Relaxed);
        loop {
            // A thread that waits is woken to split this one ([`steal_on`]).
            let mut wake = false;
            let (chunk, back) = {
                let mut inner = held(&self.inner);
                let Some(chunk) = inner.chunks.pop_front() else {
                    // Its later half is another thread's: this one's list
                    // ends here.
                    let ends = !inner.extra.is_empty() && !inner.closed;
                    if ends {
                        inner.closed = true;
                    } else {
                        inner.scheduled = false;
                    }
                    let back = inner.back as This;
                    drop(inner);
                    if ends {
                        super::close(back);
                        self.marks[4].store(clock(), Relaxed);
                        self.half_done();
                    }
                    // What its slots let go meanwhile goes to the line now.
                    crate::host::retire_flush();
                    return;
                };
                self.waiting.fetch_sub(1, Relaxed);
                let _ = self.taken_at.compare_exchange(0, clock(), Relaxed, Relaxed);
                if inner.back == 0 {
                    inner.back = back_list(self.kind) as usize;
                }
                if steal_on() && inner.whole && inner.chunks.len() >= steal_from() {
                    let mut active = held(&ACTIVE);
                    active.retain(|w| w.strong_count() > 0);
                    if !active.iter().any(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(self))) {
                        active.push(Arc::downgrade(self));
                        wake = true;
                    }
                }
                if split_on() && inner.whole && inner.extra.is_empty() && inner.chunks.len() >= split_from() {
                    self.split(&mut inner, &chunk);
                }
                inner.current = Some(chunk.clone());
                (chunk, inner.back as This)
            };
            if wake {
                wake_idle();
            }
            let began = std::time::Instant::now();
            let (calls, closed) = translate(back, &chunk, || self.abandoned.load(Acquire));
            STATS[0].fetch_add(calls, Relaxed);
            let took = began.elapsed().as_micros() as u64;
            STATS[1].fetch_add(took, Relaxed);
            self.spent.fetch_add(took, Relaxed);
            self.calls.fetch_add(calls, Relaxed);
            let mut inner = held(&self.inner);
            inner.current = None;
            inner.kept.push(chunk);
            if closed {
                inner.closed = true;
                drop(inner);
                self.finish();
            }
        }
    }

    /// With the recording's lock held, on the thread that translates it: its
    /// last streams still waiting become a [`Half`] for another thread, if
    /// nothing in the recording forbids it ([`split_on`]). `now`: the stream
    /// this thread took just now.
    fn split(self: &Arc<Self>, inner: &mut Inner, now: &Words) {
        if let Some(half) = self.half(inner, Some(now)) {
            ready_half(half);
        }
    }

    /// With the recording's lock held: its last streams still waiting as a
    /// [`Half`], if nothing in the recording forbids it. `now`: the stream
    /// the thread that translates it has taken and not finished, if any.
    fn half(self: &Arc<Self>, inner: &mut Inner, now: Option<&Words>) -> Option<Half> {
        let fits = inner.kept.iter().chain(now).chain(&inner.chunks).all(|stream| splits(stream));
        if !fits {
            // (Not looked at again.)
            inner.whole = false;
            return None;
        }
        let stay = inner.chunks.len() / 2;
        let own: Vec<Words> = inner.chunks.split_off(stay).into();
        self.waiting.fetch_sub(own.len(), Relaxed);
        let before: Vec<Words> = inner.kept.iter().chain(now).chain(&inner.chunks).cloned().collect();
        let back = back_list(self.kind) as usize;
        inner.extra.push((back, false));
        inner.halves = if inner.extra.len() == 1 { 2 } else { inner.halves + 1 };
        if inner.extra.len() == 1 {
            self.marks[0].store(clock(), Relaxed);
        }
        SPLITS[0].fetch_add(1, Relaxed);
        Some(Half { recording: self.clone(), before, own, back })
    }

    /// For the line ([`help`]), on its thread: the later half of what still
    /// waits of this recording, if a thread translates it now, the title has
    /// closed it, and at least two streams of it wait.
    fn half_for_line(self: &Arc<Self>) -> Option<Half> {
        let mut inner = held(&self.inner);
        if !inner.whole || !inner.extra.is_empty() || inner.back == 0 || inner.chunks.len() < 2 {
            return None;
        }
        let now = inner.current.clone();
        self.half(&mut inner, now.as_ref())
    }

    /// For a translating thread with nothing else to do ([`steal_on`]): the
    /// later half of what still waits of this recording, if a thread
    /// translates it now, the title has closed it, at least
    /// [`steal_from`] streams of it wait, and it was split fewer than
    /// [`STEAL_MOST`] times.
    fn half_to_steal(self: &Arc<Self>) -> Option<Half> {
        let mut inner = held(&self.inner);
        if !inner.whole || inner.back == 0 || inner.chunks.len() < steal_from() || inner.extra.len() >= STEAL_MOST {
            return None;
        }
        let now = inner.current.clone();
        self.half(&mut inner, now.as_ref())
    }

    /// One of the two halves of a split recording is translated and its
    /// list closed: with the other's, the recording is.
    fn half_done(self: &Arc<Self>) {
        let both = {
            let mut inner = held(&self.inner);
            inner.halves = inner.halves.saturating_sub(1);
            inner.halves == 0
        };
        if both {
            self.finish();
        }
    }

    /// Every call of it is translated and its lists are closed.
    fn finish(&self) {
        let at = self.submitted_at.load(Relaxed);
        if at != 0 {
            let late = clock().saturating_sub(at);
            LATE[0].fetch_add(1, Relaxed);
            LATE[1].fetch_add(late, Relaxed);
            if LATE[2].fetch_max(late, Relaxed) < late {
                LATE[3].store(self.calls.load(Relaxed), Relaxed);
                LATE[4].store(self.spent.load(Relaxed), Relaxed);
                LATE[5].store(at.saturating_sub(self.first_at.load(Relaxed)), Relaxed);
                LATE[6].store(self.taken_at.load(Relaxed).saturating_sub(self.first_at.load(Relaxed)), Relaxed);
                // What it is made of (said with the line).
                let inner = held(&self.inner);
                let mut kinds = [0u32; 8];
                let mut fits = true;
                for stream in &inner.kept {
                    fits &= splits(stream);
                    let mut i = 0;
                    while i < stream.len() {
                        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
                        let kind = if op == Plain::EXECUTE_INDIRECT as u64 {
                            0
                        } else if op == Plain::DRAW as u64 || op == Plain::DRAW_INDEXED as u64 {
                            1
                        } else if op == Plain::DISPATCH as u64 || op == Plain::DISPATCH_X as u64 {
                            2
                        } else if op == Plain::DISPATCH_MESH as u64 || op == Plain::DISPATCH_MESH_X as u64 {
                            3
                        } else if op == BARRIER || op == BARRIER_GROUPS {
                            4
                        } else if op == Plain::COPY_BUFFER as u64 || op == Plain::COPY_RESOURCE as u64 || op == COPY_TEXTURE || op == Plain::COPY_MEMORY as u64 {
                            5
                        } else if sets_state(op) || op == TARGETS {
                            6
                        } else {
                            7
                        };
                        kinds[kind] += 1;
                        i += 1 + len;
                    }
                }
                *held(&LATE_KINDS) = (kinds, inner.kept.len(), fits, !inner.extra.is_empty());
            }
        }
        // A split recording's times, now and then (ms from its first words).
        let m = self.marks.each_ref().map(|m| m.load(Relaxed));
        if m[0] != 0 {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) % 512 == 0 {
                let first = self.first_at.load(Relaxed);
                let ms = |at: u64| at.saturating_sub(first) as f64 / 1e3;
                tracing::info!(
                    "a recording translated by two threads, ms from its first words: taken {:.1}, submitted {:.1}, split {:.1}, the second \
                     thread took its half {:.1}, had made the state {:.1}, was done {:.1}; the first thread was done {:.1}; {} calls, {:.1} ms of \
                     threads' time",
                    ms(self.taken_at.load(Relaxed)),
                    ms(at),
                    ms(m[0]),
                    ms(m[1]),
                    ms(m[2]),
                    ms(m[3]),
                    ms(m[4]),
                    self.calls.load(Relaxed),
                    self.spent.load(Relaxed) as f64 / 1e3
                );
            }
        }
        let mut inner = held(&self.inner);
        let mut kept = std::mem::take(&mut inner.kept);
        kept.append(&mut inner.later);
        self.done.store(true, SeqCst);
        self.moved.notify_all();
        drop(inner);
        give_back(kept);
        STATS[2].fetch_add(1, Relaxed);
        if awaited(self) {
            crate::queue::line_moved();
        }
    }
}

impl Half {
    /// Makes the state the calls before it leave, then its own calls, on
    /// its list.
    fn run(self) {
        let list = self.back as This;
        let recording = &self.recording;
        recording.marks[1].store(clock(), Relaxed);
        let began = std::time::Instant::now();
        // (Also of a recording the title let go of: its list is reset by
        // the first of those calls, and closed below.)
        state_of(list, &self.before);
        SPLITS[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        recording.marks[2].store(clock(), Relaxed);
        let mut closed = false;
        for stream in &self.own {
            let began = std::time::Instant::now();
            let (calls, ended) = translate(list, stream, || recording.abandoned.load(Acquire));
            closed |= ended;
            STATS[0].fetch_add(calls, Relaxed);
            let took = began.elapsed().as_micros() as u64;
            STATS[1].fetch_add(took, Relaxed);
            recording.spent.fetch_add(took, Relaxed);
            recording.calls.fetch_add(calls, Relaxed);
        }
        if !closed {
            // (Its last stream always closes it; a list left open could not
            // be sent.)
            super::close(list);
        }
        {
            let mut inner = held(&recording.inner);
            if let Some(e) = inner.extra.iter_mut().find(|e| e.0 == self.back) {
                e.1 = true;
            }
            // Named by its list until that was closed, as the others are
            // (apart from `kept`, which holds what comes before a split).
            inner.later.extend(self.own.iter().cloned());
        }
        recording.marks[3].store(clock(), Relaxed);
        crate::host::retire_flush();
        recording.half_done();
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        give_back(inner.chunks.drain(..).chain(std::mem::take(&mut inner.kept)).chain(std::mem::take(&mut inner.later)).collect());
        let parts: Vec<(usize, bool)> = std::iter::once((inner.back, inner.closed)).chain(inner.extra.iter().copied()).collect();
        for (back, closed) in parts {
            if back != 0 {
                if !closed {
                    // Left in the middle.
                    STATS[3].fetch_add(1, Relaxed);
                    super::close(back as This);
                }
                held(&BACKS).push(back);
            }
        }
    }
}

fn give_back(streams: Vec<Words>) {
    let mut words = held(&WORDS);
    // (One that another thread still reads is that thread's to let go.)
    for mut s in streams.into_iter().filter_map(|s| Arc::try_unwrap(s).ok()) {
        if words.len() < 1024 && s.capacity() <= 16 * CHUNK {
            s.clear();
            words.push(s);
        }
    }
}

/// A list of ours, closed.
fn back_list(kind: u32) -> This {
    if let Some(back) = held(&BACKS).pop() {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    let list: This = Box::into_raw(super::boxed(kind, std::ptr::null(), false)).cast_const().cast();
    super::close(list);
    list
}

fn start() {
    let base = std::env::var("VICTORY_THIN_THREADS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8usize).clamp(1, MOST_THREADS);
    // More of them with `VICTORY_THIN_WIDE` (made if it is on or changes in
    // an A/B; they take work only while it is on).
    let wide = std::env::var("VICTORY_THIN_WIDE_THREADS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(14usize).clamp(base, MOST_THREADS);
    let may_widen = crate::ab::bit("VICTORY_THIN_WIDE").is_some() || wide_on();
    let threads = if may_widen { wide } else { base };
    BASE_THREADS.store(base, Relaxed);
    {
        let mut ready = held(&READY);
        ready.mine.resize_with(threads, VecDeque::new);
        ready.idle.resize(threads, false);
    }
    for i in 0..threads {
        let worker = move || {
            crate::cores::keep_many_on_fast_cores("victory-list");
            crate::queue::no_drain_here();
            crate::host::slow::translating_thread();
            loop {
                let work = next(i);
                let sent = match &work {
                    Work::Whole(recording) => std::ptr::from_ref(&recording.sent) as usize,
                    Work::Half(half) => std::ptr::from_ref(&half.recording.sent) as usize,
                };
                TRANSLATING.set(sent);
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match work {
                    Work::Whole(recording) => recording.run(i),
                    Work::Half(half) => half.run(),
                }));
                TRANSLATING.set(0);
                if done.is_err() {
                    crate::host::fail(format_args!("a thread that translates lists panicked"));
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name(format!("victory-list-{i}")).spawn(worker) {
            tracing::warn!(error = %e, "a thread less to translate lists");
        }
    }
    tracing::info!(threads, base, "list calls are written down and translated by threads of ours (VICTORY_THIN=1)");
}

/// The recordings of submitted lists, in order (one that was not begun is left
/// out).
pub(crate) fn submitted(lists: &[This]) -> Arc<[Arc<Recording>]> {
    lists
        .iter()
        .filter(|l| !l.is_null())
        .filter_map(|&l| {
            // SAFETY: the title passes its lists, which nobody records into now.
            let front = unsafe { &mut (*l.cast_mut().cast::<List>()).thin };
            front.close();
            front.submitted = true;
            if let Some(recording) = &front.recording {
                recording.sent.store(crate::queue::TITLE_FRAME.load(Relaxed), Relaxed);
            }
            if let Some(recording) = &front.recording
                && !recording.done()
            {
                recording.rank.fetch_min(SUBMITTED.fetch_add(1, Relaxed), Relaxed);
                let _ = recording.submitted_at.compare_exchange(0, clock(), Relaxed, Relaxed);
            }
            front.recording.clone()
        })
        .collect()
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    if !wanted() || !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
    tracing::info!(
        "list calls translated by threads of ours per frame (VICTORY_THIN): {:.0} in {:.1} ms (all threads), {:.1} lists, {:.1} pieces; left in the middle {:.2}",
        s[0],
        s[1] / 1000.0,
        s[2],
        CHUNKS.swap(0, Relaxed) as f64 / frames,
        s[3]
    );
    if split_on() {
        let [split, us] = SPLITS.each_ref().map(|n| n.swap(0, Relaxed));
        tracing::info!(
            "recordings translated by two threads per frame (VICTORY_THIN_SPLIT=1): {:.2}, {:.2} ms making the state of their first halves",
            split as f64 / frames,
            us as f64 / 1e3 / frames
        );
    }
    if op_time() {
        let mut kinds: Vec<(usize, f64, f64)> = OP_TIME
            .iter()
            .enumerate()
            .map(|(op, t)| (op, t[0].swap(0, Relaxed) as f64 / frames, t[1].swap(0, Relaxed) as f64 / frames / 1e6))
            .filter(|k| k.1 > 0.0)
            .collect();
        kinds.sort_by(|a, b| b.2.total_cmp(&a.2));
        let text: Vec<String> =
            kinds.iter().take(12).map(|(op, n, ms)| format!("{} {n:.0} calls {ms:.2} ms ({:.1} us each)", op_name(*op), ms * 1e3 / n.max(1.0))).collect();
        tracing::info!("translation per frame by kind of call (VICTORY_THIN_OPTIME=1): {}", text.join(", "));
        let parts: Vec<String> = crate::draw::PARTS
            .iter()
            .zip(crate::draw::PART_NAMES)
            .map(|(p, name)| format!("{name} {:.2} ms", p.swap(0, Relaxed) as f64 / frames / 1e6))
            .collect();
        let [known, new, slots] = crate::draw::PART_COUNTS.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
        tracing::info!(
            "translation of draws and dispatches per frame by part (VICTORY_THIN_OPTIME=1): {}; tables made before in the list {known:.0}, \
             new {new:.0} of {slots:.0} slots",
            parts.join(", ")
        );
    }
    if steal_on() {
        tracing::info!(
            "halves of long recordings taken by translating threads with nothing else to do, per frame (VICTORY_THIN_STEAL=1): {:.2}",
            STOLEN.swap(0, Relaxed) as f64 / frames
        );
    }
    if line_helps() {
        let [whole, halves, us] = HELPS.each_ref().map(|h| h.swap(0, Relaxed) as f64 / frames);
        tracing::info!(
            "recordings translated by the line while it stood for them, per frame (VICTORY_LINE_HELPS): {whole:.2} whole, {halves:.2} later \
             halves, {:.2} ms",
            us / 1000.0
        );
    }
    let late: Vec<u64> = LATE.iter().map(|l| l.swap(0, Relaxed)).collect();
    {
        let (k, streams, fits, split) = *held(&LATE_KINDS);
        tracing::info!(
            "the recording longest in coming: {} indirect executions, {} draws, {} dispatches, {} mesh dispatches, {} barriers, {} copies, \
             {} calls that set state, {} others, in {streams} streams; it could be split: {fits}; it was: {split}",
            k[0],
            k[1],
            k[2],
            k[3],
            k[4],
            k[5],
            k[6],
            k[7]
        );
    }
    tracing::info!(
        "recordings translated to their end only after they were submitted, per frame: {:.1}, {:.1} ms after the submission in all, \
         the longest {:.1} ms (a recording of {} calls, {:.1} ms of a thread's time to translate, its first words handed over {:.1} ms \
         before its submission and taken by a thread {:.1} ms after that); the earliest submitted taken first (VICTORY_THIN_SUBMITTED_FIRST=1): {}",
        late[0] as f64 / frames,
        late[1] as f64 / 1e3 / frames,
        late[2] as f64 / 1e3,
        late[3],
        late[4] as f64 / 1e3,
        late[5] as f64 / 1e3,
        late[6] as f64 / 1e3,
        if submitted_first() { "on" } else { "off" }
    );
}

#[inline]
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// A pass of ours among the calls of `this` ([`super::own_pass`]): written
/// down like them and made in its place. `Err` gives it back where the
/// list's calls are made as they come.
pub(super) fn own_pass(this: This, record: super::OwnPass) -> Result<(), super::OwnPass> {
    let front = front(this);
    if front.recording.is_none() {
        return Err(record);
    }
    if !front.closed {
        front.put(OWN_PASS, &[Box::into_raw(Box::new(record)) as u64]);
    }
    Ok(())
}

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64, This);
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title calls,
/// and the call made of it later.
macro_rules! plain {
    ($($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($op),* , END }
        /// Their names, in order ([`op_name`]).
        const PLAIN_NAMES: &[&str] = &[$(stringify!($op)),*];
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            front(this).put(Plain::$op as u64, &[$(Word::word($a)),*]);
        })*
        /// Whether `op` was one of them; done on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
    };
}

plain! {
    TOPOLOGY topology = state::topology, (v: u32);
    STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
    DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
    COMPUTE_TABLE compute_table = state::compute_table, (slot: u32, handle: u64);
    GRAPHICS_TABLE graphics_table = state::graphics_table, (slot: u32, handle: u64);
    COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
    GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
    COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
    GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
    SET_PIPELINE set_pipeline = super::set_pipeline, (pipeline: This);
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_region = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource = super::copy_resource, (dst: This, src: This);
    COPY_RESOURCE_X copy_resource_x = super::copy_resource_x, (dst: This, src: This, flags: u32);
    COPY_MEMORY copy_memory = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    BEGIN_QUERY begin_query_put = super::query_begin_now, (heap: This, kind: u32, index: u32);
    END_QUERY end_query_put = super::query_end_now, (heap: This, kind: u32, index: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u32, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64);
    SYNC sync = super::sync, (flags: u32, control: u32, address: u64, size: u64);
}

/// `BeginQuery`: written down only if it runs on the host
/// ([`crate::query::record_begin`]; counted for the diagnostics).
extern "system" fn begin_query(this: This, heap: This, kind: u32, index: u32) {
    #[cfg(feature = "diagnostics")]
    crate::cullstat::query(true, kind, 1);
    if crate::query::record_begin(heap, kind, index) {
        begin_query_put(this, heap, kind, index);
    }
}

/// `EndQuery`: written down only if its begin was.
extern "system" fn end_query(this: This, heap: This, kind: u32, index: u32) {
    if crate::query::record_end(heap, kind, index) {
        end_query_put(this, heap, kind, index);
    }
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
const OWN_PASS: u64 = after(17);

/// The name of a recorded call (for [`OP_TIME`]).
fn op_name(op: usize) -> &'static str {
    const AFTER: [&str; 18] = [
        "RESET",
        "CLOSE",
        "UPLOAD",
        "BARRIER",
        "BARRIER_GROUPS",
        "VIEWPORTS",
        "SCISSORS",
        "BLEND_FACTOR",
        "HEAPS",
        "COMPUTE_CONSTANTS",
        "GRAPHICS_CONSTANTS",
        "INDEX_BUFFER",
        "VERTEX_BUFFERS",
        "TARGETS",
        "CLEAR_RTV",
        "CLEAR_DSV",
        "COPY_TEXTURE",
        "OWN_PASS",
    ];
    PLAIN_NAMES.get(op).or_else(|| AFTER.get(op.wrapping_sub(Plain::END as usize))).copied().unwrap_or("?")
}

/// Whether each recorded call's translation is timed by its kind
/// (`VICTORY_THIN_OPTIME=1`; off by default): the kinds that took most of
/// the translating threads' time, on the frame line. Diagnostic: each call
/// costs two clock reads more.
pub(crate) fn op_time() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN_OPTIME").is_some_and(|v| v == "1"))
}

/// Per kind of call ([`op_time`]): how many, and the nanoseconds they took.
static OP_TIME: [[AtomicU64; 2]; 64] = [const { [const { AtomicU64::new(0) }; 2] }; 64];

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A view's record as it is now (zeros for no view), so that its slot may be
/// written again: the copy stands for the handle.
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a descriptor slot the title passes (they are larger).
        unsafe {
            std::ptr::copy_nonoverlapping(handle as *const u8, words.as_mut_ptr().cast(), size_of::<RtvRecord>())
        };
    }
    words
}
const RECORD: usize = size_of::<RtvRecord>().div_ceil(8);

extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes one of our lists.
    let kind = unsafe { (*this.cast::<List>()).kind };
    front(this).begin(kind, pipeline);
    S_OK
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}
extern "system" fn allocate_upload(this: This, size: u64, alignment: u64) -> *mut u8 {
    let align = usize::try_from(alignment).unwrap_or(0).max(16);
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let front = front(this);
    if front.closed || front.recording.is_none() {
        return std::ptr::null_mut();
    }
    let Some(mut block) = Upload::new(len) else {
        return std::ptr::null_mut();
    };
    let start = block.start();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    front.put(UPLOAD, &[Box::into_raw(Box::new(block)) as u64]);
    place
}
extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        front(this).put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}
extern "system" fn barrier_groups(this: This, count: u32, _groups: *const u8) {
    front(this).put(BARRIER_GROUPS, &[u64::from(count)]);
}
extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let given = !factor.is_null();
    front(this).put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let count = if values.is_null() { 0 } else { count };
    front(this).put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}
extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let given = !view.is_null();
    front(this).put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let given = !views.is_null();
    front(this).put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, count as usize)],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views of 128 bytes.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let boxed = !source_box.is_null();
    front(this).put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

/// Makes the one call `op` with the words `w` on `list`: whether it closed
/// the list.
fn one(list: This, op: u64, w: &[u64]) -> bool {
    if run_plain(op, list, w) {
        return false;
    }
    let mut closed = false;
    let n = w.first().map_or(0, |&n| n as usize);
    match op {
        RESET => {
            // (Only whether there is an allocator is looked at.)
            let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
            super::reset(list, allocator, w[0] as This);
        }
        CLOSE => {
            super::close(list);
            closed = true;
        }
        BARRIER => {
            super::barrier(list, n as u32, at_or(w, 1));
        }
        BARRIER_GROUPS => super::barrier_groups(list, n as u32, std::ptr::null()),
        VIEWPORTS => state::viewports(list, n as u32, at(w, 1, n)),
        SCISSORS => state::scissors(list, n as u32, at(w, 1, n)),
        BLEND_FACTOR => state::blend_factor(list, at(w, 1, n)),
        HEAPS => state::heaps(list, n as u32, at(w, 1, n)),
        COMPUTE_CONSTANTS => {
            state::compute_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
        }
        GRAPHICS_CONSTANTS => {
            state::graphics_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
        }
        INDEX_BUFFER => state::index_buffer(list, at(w, 1, n)),
        VERTEX_BUFFERS => {
            let views = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
            state::vertex_buffers(list, w[0] as u32, (w[0] >> 32) as u32, views);
        }
        TARGETS => {
            let mut handles = [0u64; 8];
            let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
            for (k, h) in handles.iter_mut().enumerate().take(n) {
                if w[1] >> k & 1 != 0 {
                    *h = place(k);
                }
            }
            let depth = if w[2] != 0 { place(n) } else { 0 };
            state::targets(list, n as u32, handles.as_ptr(), 0, &depth);
        }
        CLEAR_RTV => {
            super::clear_rtv(
                list,
                w[1..].as_ptr() as u64,
                at_or(w, 1 + RECORD),
                n as u32,
                at(w, 1 + RECORD + 2, n),
            );
        }
        CLEAR_DSV => {
            super::clear_dsv(
                list,
                w[3..].as_ptr() as u64,
                w[1] as u32,
                Word::unword(w[2]),
                (w[1] >> 32) as u8,
                n as u32,
                at(w, 3 + RECORD, n),
            );
        }
        COPY_TEXTURE => {
            let step = size_of::<CopyLocation>().div_ceil(8);
            let boxed = (w[1] >> 32) as usize;
            super::copy_texture_region(
                list,
                at_or(w, 2),
                w[0] as u32,
                (w[0] >> 32) as u32,
                w[1] as u32,
                at_or(w, 2 + step),
                at(w, 2 + 2 * step, boxed),
            );
        }
        _ => {}
    }
    closed
}

/// Whether `op` only sets state of the list: what the calls behind it are
/// made with, and nothing the card does.
fn sets_state(op: u64) -> bool {
    const PLAIN: [u64; 10] = [
        Plain::TOPOLOGY as u64,
        Plain::STENCIL_REF as u64,
        Plain::DEPTH_BOUNDS as u64,
        Plain::COMPUTE_TABLE as u64,
        Plain::GRAPHICS_TABLE as u64,
        Plain::COMPUTE_CONSTANT as u64,
        Plain::GRAPHICS_CONSTANT as u64,
        Plain::COMPUTE_VIEW as u64,
        Plain::GRAPHICS_VIEW as u64,
        Plain::SET_PIPELINE as u64,
    ];
    PLAIN.contains(&op)
        || matches!(
            op,
            RESET | VIEWPORTS | SCISSORS | BLEND_FACTOR | HEAPS | COMPUTE_CONSTANTS | GRAPHICS_CONSTANTS | INDEX_BUFFER | VERTEX_BUFFERS
        )
}

/// Whether a stream holds nothing that keeps its recording from being split
/// ([`split_on`]).
fn splits(stream: &[u64]) -> bool {
    // (A write behind the card stays with the half it is in, and the
    // halves run in order: it is the title's own word that the list's work
    // is done, at the end of the frame's longest list.)
    const NOT: [u64; 6] = [
        Plain::WAIT_VALUE as u64,
        Plain::WAIT_VALUE64 as u64,
        Plain::SYNC as u64,
        Plain::RESOLVE_QUERIES as u64,
        // (A query begun and ended in different host lists ends nowhere.)
        Plain::BEGIN_QUERY as u64,
        Plain::END_QUERY as u64,
    ];
    let mut i = 0;
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        if op == OWN_PASS || NOT.contains(&op) {
            return false;
        }
        i += 1 + len;
    }
    true
}

/// Makes on `list` the state that the calls of `streams` leave, and none of
/// what they do: every call that only sets state, in order, and of the
/// render targets the last ones set.
fn state_of(list: This, streams: &[Words]) {
    let mut targets = None;
    for (s, stream) in streams.iter().enumerate() {
        let mut i = 0;
        while i < stream.len() {
            let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
            let w = &stream[i + 1..i + 1 + len];
            if op == TARGETS {
                targets = Some((s, i + 1, len));
            } else if sets_state(op) {
                one(list, op, w);
            }
            i += 1 + len;
        }
    }
    if let Some((s, at, len)) = targets {
        one(list, TARGETS, &streams[s][at..at + len]);
    }
}

/// Makes the calls of a stream on `list`: how many, and whether the last one
/// closed it. Once `left` says so only what must not be lost is done.
fn translate(list: This, stream: &[u64], left: impl Fn() -> bool) -> (u64, bool) {
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = left();
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..i + 1 + len];
        i += 1 + len;
        calls += 1;
        if calls % 64 == 0 {
            skip = left();
        }
        if op == UPLOAD {
            // SAFETY: made by `allocate_upload`, named once.
            let block = *unsafe { Box::from_raw(w[0] as *mut Upload) };
            // SAFETY: a list of ours.
            let uploads = unsafe { &(*list.cast::<List>()).uploads };
            held(uploads).push(block);
            continue;
        }
        if op == OWN_PASS {
            // SAFETY: made by `own_pass`, named once.
            let record = *unsafe { Box::from_raw(w[0] as *mut super::OwnPass) };
            if !skip {
                super::own_pass_now(list, record);
            }
            continue;
        }
        if skip && op != CLOSE && op != RESET {
            continue;
        }
        if op_time() {
            let began = std::time::Instant::now();
            closed |= one(list, op, w);
            if let Some(t) = OP_TIME.get(op as usize) {
                t[0].fetch_add(1, Relaxed);
                t[1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
            }
            continue;
        }
        closed |= one(list, op, w);
    }
    (calls, closed)
}

/// The table of a list whose calls are written down: that of the others with
/// the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 52] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline as *const ()),
    (26, barrier as *const ()),
    (28, begin_query as *const ()),
    (29, end_query as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_view as *const ()),
    (44, graphics_view as *const ()),
    (45, compute_view as *const ()),
    (46, graphics_view as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (59, execute_indirect as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync as *const ()),
    (130, sync as *const ()),
    (137, list_reset_x as *const ()),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// (`VICTORY_DYNAMIC_WAIT_MS`) A list not submitted yet, or submitted in a
    /// frame whose predecessor's present has not run, is of a later frame
    /// than the one being sent; one of that frame or before is not.
    #[test]
    fn lists_of_a_later_frame_are_ahead() {
        assert!(frame_ahead(u64::MAX, 7));
        assert!(frame_ahead(8, 7));
        assert!(!frame_ahead(7, 7));
        assert!(!frame_ahead(3, 7));
        // Not translating a recording: not ahead.
        assert!(!translating_ahead());
    }

    /// Every method of the tables that records is written down too: what is
    /// left in both tables alike records nothing.
    #[test]
    fn every_recording_method_is_written_down() {
        const NOTHING: [usize; 14] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 33, 34, 73, 99, 124];
        let mine: Vec<usize> = MINE.iter().map(|m| m.0).collect();
        for (slot, _) in METHODS.iter().chain(MORE_METHODS.iter()) {
            assert!(mine.contains(slot) != NOTHING.contains(slot), "slot {slot}");
        }
        for &slot in &mine {
            assert!(
                METHODS.iter().chain(MORE_METHODS.iter()).any(|m| m.0 == slot),
                "slot {slot} is written down and not there"
            );
        }
    }

    /// Arguments come out of a stream as they went in.
    #[test]
    fn a_stream_gives_back_what_was_written() {
        let mut f = Front::default();
        f.recording = Some(Arc::new(Recording::new(0)));
        f.put(Plain::DRAW_INDEXED as u64, &[3, 1, 0, Word::word(-7i32), 5]);
        let viewport = [1.0f32, 2.0, 3.0, 4.0, 0.0, 1.0];
        f.put_with(VIEWPORTS, &[1], &[bytes_of(viewport.as_ptr(), 6)]);
        f.put_with(COMPUTE_CONSTANTS, &[4 | 2 << 32, 3], &[bytes_of([7u32, 8, 9].as_ptr(), 3)]);
        let s = std::mem::take(&mut f.words);
        assert_eq!((s[0] & 0xffff, s[0] >> 16), (Plain::DRAW_INDEXED as u64, 5));
        assert_eq!(<i32 as Word>::unword(s[4]), -7);
        let w = &s[6..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16, w[1]), (VIEWPORTS, 4, 1));
        // SAFETY: what was written just now.
        assert_eq!(unsafe { *at::<[f32; 6]>(&w[1..], 1, 1) }, viewport);
        let w = &w[5..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16), (COMPUTE_CONSTANTS, 4));
        // SAFETY: as above.
        assert_eq!(unsafe { *at::<[u32; 3]>(&w[1..], 2, 3) }, [7, 8, 9]);
        assert!(at::<u32>(&w[1..], 2, 0).is_null());
    }

    /// A view's record is the one at the call, also if its slot is written
    /// again right after.
    #[test]
    fn a_target_is_the_one_at_the_call() {
        let mut slot = [0x5256_5476u64, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let kept = record(slot.as_ptr() as u64);
        slot[1] = 99;
        assert_eq!(kept[1], 2);
        assert_eq!(record(0), [0; RECORD]);
    }
}
