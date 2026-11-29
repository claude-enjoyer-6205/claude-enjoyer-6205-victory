//! First uploads of textures picked by index on a copy queue of their own
//! (`VICTORY_UPLOAD_AHEAD`): read, detiled and copied by threads of ours as
//! soon as the texture pass has made them, and the slots that wait for them
//! shown when the copy has run. Recorded into the pass's list, as every other
//! upload is, the copy ran with the frame that needs it, so a slot that shows
//! its texture only after its upload ([`crate::descriptor::host::show_after`])
//! was black or grey in that frame, and in the next.
//!
//! Only a texture that no list has used is taken: made in the last second,
//! in the common state, and never asked for an upload before
//! ([`crate::resource::HostTexture::ahead`]). It stays in the common state
//! (a copy queue's copies leave it there), from which the card's shaders read
//! it as any texture.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::Staging;
use crate::object::This;
use crate::resource::HostTexture;

/// [`HostTexture::ahead`]: no upload was asked for yet; one is on its way
/// here; it has run; one was recorded into a list.
pub(crate) const NONE: u8 = 0;
const PENDING: u8 = 1;
const DONE: u8 = 2;
pub(crate) const LISTED: u8 = 3;

/// Bytes of title memory on their way at most: past it uploads go into the
/// lists, as before.
const MOST: u64 = 96 << 20;
/// Bytes and textures of one submission at most.
const BATCH: (u64, usize) = (16 << 20, 64);

/// Whether it is on (`VICTORY_UPLOAD_AHEAD`; off).
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_UPLOAD_AHEAD") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UPLOAD_AHEAD").is_some_and(|v| v != "0"))
}

/// An upload on its way.
pub(crate) struct Job {
    staging: Arc<Staging>,
    copy: Arc<HostTexture>,
    asked: std::time::Instant,
    /// What to do when it has run. Once the worker is done with the job its
    /// host copy's state stays `DONE` (copied) or `LISTED` (not copied: the
    /// lists' from then on).
    then: Callbacks,
}

impl Job {
    /// Calls `f` when the copy has run: now if it has, never if the job
    /// ended without one.
    pub(crate) fn then(&self, f: impl FnOnce() + Send + 'static) {
        self.then.register(&self.copy.ahead, f);
    }
}

type Callback = Box<dyn FnOnce() + Send>;

/// What waits for a job; `None`: the worker is done with it.
struct Callbacks(Mutex<Option<Vec<Callback>>>);

impl Callbacks {
    fn pending() -> Self {
        Self(Mutex::new(Some(Vec::new())))
    }

    fn register(&self, ahead: &AtomicU8, f: impl FnOnce() + Send + 'static) {
        let mut then = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match then.as_mut() {
            Some(callbacks) => callbacks.push(Box::new(f)),
            None if ahead.load(Relaxed) == DONE => {
                drop(then);
                f();
            }
            None => {}
        }
    }

    /// The job is over: what waited for it, if its copy ran.
    fn finish(&self, copied: bool) -> Vec<Callback> {
        let callbacks = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        callbacks.filter(|_| copied).unwrap_or_default()
    }
}

/// What a texture asked for here gets.
pub(crate) enum Taken {
    /// A job of its own, to be [`send`] once what follows it is added.
    New(Arc<Job>),
    /// One already on its way, or that has run.
    Known(Arc<Job>),
}

static QUEUE: (Mutex<VecDeque<Arc<Job>>>, Condvar) = (Mutex::new(VecDeque::new()), Condvar::new());
/// Those on their way, by host copy ([`HostTexture::serial`]).
static ON_THEIR_WAY: Mutex<Vec<(u64, Arc<Job>)>> = Mutex::new(Vec::new());
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static LANDED: Condvar = Condvar::new();
static BYTES: AtomicU64 = AtomicU64::new(0);
/// Since the start: uploads, bytes, microseconds from the asking until the
/// copy had run, the longest; askings turned down; waits of lists; jobs
/// ended without a copy.
static STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Takes the first upload of `resource`'s levels from `first` on, `there` of
/// whose bytes are mapped (`u64::MAX`: not known). `None`: the list's.
pub(crate) fn take(resource: This, first: u32, there: u64) -> Option<Taken> {
    if on() { claim(resource, first, there) } else { None }
}

fn claim(resource: This, first: u32, there: u64) -> Option<Taken> {
    workers()?;
    let turned_down = || {
        STATS[4].fetch_add(1, Relaxed);
        None
    };
    let copy = crate::resource::host_copy(resource)?;
    if copy.ahead.load(Relaxed) == PENDING {
        let way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        return way.iter().find(|(serial, _)| *serial == copy.serial).map(|(_, job)| Taken::Known(job.clone()));
    }
    let most = if crate::residency::limited_host_ram() { 32 << 20 } else { MOST };
    if !crate::residency::allow_staging_growth(false)
        || BYTES.load(Relaxed) >= most
        || copy.flags() & 0x7 != 0
        || copy.state.load(Relaxed) != 0
        || copy.grown.load(Relaxed)
        || copy.tiled.is_some()
        || copy.holds.lock().unwrap_or_else(|e| e.into_inner()).is_some()
        || !crate::pool::fresh(&copy.texture)
        || super::host_wrote(resource as usize)
        || crate::resource::is_aliased(resource)
    {
        return turned_down();
    }
    if copy.ahead.compare_exchange(NONE, PENDING, Relaxed, Relaxed).is_err() {
        return turned_down();
    }
    super::PICKING.set(Some(there));
    let staging = super::staging(resource, &copy, first, true);
    super::PICKING.set(None);
    // (One untiled on the card is the lists': a copy queue has no compute.)
    let Some(staging) = staging.filter(|s| {
        !s.untiled()
            && !s.on_demand && s.first == s.level0 && !s.uploaded.load(Relaxed) && s.once.load(Relaxed)
    }) else {
        copy.ahead.store(LISTED, Relaxed);
        // (A list that found it on its way here waits in `listed`.)
        let _way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        LANDED.notify_all();
        return turned_down();
    };
    if super::no_wait() && super::fill_unlocked() {
        staging.expected.store(if there == u64::MAX { super::mapped_bytes(staging.memory, staging.read) } else { there }, Relaxed);
    }
    let job = Arc::new(Job { staging, copy, asked: std::time::Instant::now(), then: Callbacks::pending() });
    BYTES.fetch_add(job.staging.read as u64, Relaxed);
    {
        let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        way.push((job.copy.serial, job.clone()));
        IN_FLIGHT.store(way.len(), std::sync::atomic::Ordering::Release);
    }
    Some(Taken::New(job))
}

/// Sends a job of [`take`] on its way.
pub(crate) fn send(job: &Arc<Job>) {
    QUEUE.0.lock().unwrap_or_else(|e| e.into_inner()).push_back(job.clone());
    QUEUE.1.notify_one();
}

/// Waits until every upload currently on its way here has finished copying
/// and run its completion callbacks (queuing slot flips into `FLIPS`).
/// Returns how many jobs were waited for.
pub(crate) fn drain() -> usize {
    if IN_FLIGHT.load(std::sync::atomic::Ordering::Acquire) == 0 {
        return 0;
    }
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    let waiting = way.len();
    let started = std::time::Instant::now();
    while !way.is_empty() && started.elapsed().as_millis() < 2000 {
        way = LANDED
            .wait_timeout(way, std::time::Duration::from_millis(50))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    waiting
}

/// A list is about to record an upload into `copy`: one on its way here runs
/// first, and no other is taken after it.
///
/// The wait is for the state, not for the job: [`claim`] marks the texture
/// on its way before its job exists (the staging buffer is made in between,
/// under the staging table's lock), and a list that looked for the job then
/// went on at once and recorded the same upload on the drawing queue while
/// the copy queue wrote the texture too (and the worker refreshed the
/// staging buffer the list's copy read). Up to 1 s used to be waited: past
/// it the same happened; now 10 s, said in the log.
pub(crate) fn listed(copy: &HostTexture) {
    if copy.ahead.compare_exchange(NONE, LISTED, Relaxed, Relaxed) != Err(PENDING) {
        return;
    }
    STATS[5].fetch_add(1, Relaxed);
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    let started = std::time::Instant::now();
    while copy.ahead.load(Relaxed) == PENDING {
        if started.elapsed().as_secs() >= 10 {
            tracing::warn!("an upload ahead of the lists did not run in 10 s: the list's own goes beside it");
            return;
        }
        way = LANDED.wait_timeout(way, std::time::Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Whether a job whose staging buffer holds no whole picture after its
/// refresh ends without a copy and leaves the texture to the lists
/// (`VICTORY_UPLOAD_AHEAD_WHOLE=0`: copied all the same, zeros or what an
/// earlier refresh left, and its slots shown, as before).
fn whole_only() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UPLOAD_AHEAD_WHOLE").is_none_or(|v| v != "0"))
}

/// The copy queue and its threads, made on first use.
fn workers() -> Option<&'static ID3D12CommandQueue> {
    /// Free-threaded.
    struct Queue(ID3D12CommandQueue);
    // SAFETY: a command queue is free-threaded.
    unsafe impl Send for Queue {}
    // SAFETY: as above.
    unsafe impl Sync for Queue {}
    static WORKERS: OnceLock<Option<Queue>> = OnceLock::new();
    WORKERS
        .get_or_init(|| {
            let host = crate::host::host()?;
            // SAFETY: plain object creation.
            let queue: ID3D12CommandQueue = unsafe {
                host.device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_COPY,
                        ..Default::default()
                    })
                    .ok()?
            };
            for n in 0..2 {
                let worker = Worker::new(&host.device, queue.clone()).ok()?;
                std::thread::Builder::new().name(format!("uploads ahead {n}")).spawn(move || {
                    crate::cores::stay_off_submit_core();
                    worker.work()
                }).ok()?;
            }
            Some(Queue(queue))
        })
        .as_ref()
        .map(|q| &q.0)
}

struct Worker {
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
}

// SAFETY: a worker's objects are its thread's own; the queue is free-threaded.
unsafe impl Send for Worker {}

impl Worker {
    fn new(device: &ID3D12Device, queue: ID3D12CommandQueue) -> windows::core::Result<Worker> {
        // SAFETY: plain object creation.
        unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
            list.Close()?;
            Ok(Worker { queue, allocator, list, fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? })
        }
    }

    fn work(self) {
        let mut value = 0;
        loop {
            let mut jobs = Vec::new();
            {
                let mut queue = QUEUE.0.lock().unwrap_or_else(|e| e.into_inner());
                while queue.is_empty() {
                    queue = QUEUE.1.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
                let mut bytes = 0;
                while bytes < BATCH.0 && jobs.len() < BATCH.1
                    && let Some(job) = queue.pop_front()
                {
                    bytes += job.staging.read as u64;
                    jobs.push(job);
                }
            }
            process_batch(
                jobs,
                |job| {
                    job.staging.refresh();
                    !whole_only() || job.staging.converted()
                },
                |ready| {
                    value += 1;
                    let result = self.copy(ready, value);
                    if let Err(e) = &result {
                        tracing::warn!(error = %e, "uploads ahead did not run");
                    }
                    result.is_ok()
                },
                finish,
            );
        }
    }

    fn copy(&self, jobs: &[Arc<Job>], value: u64) -> windows::core::Result<()> {
        // SAFETY: this worker's allocator and list, whose last submission has
        // run; the jobs hold what the list names until after the wait.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            for job in jobs {
                job.record(&self.list);
            }
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.queue.Signal(&self.fence, value)?;
            // (Without an event: this waits.)
            self.fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default())?;
        }
        Ok(())
    }
}

/// One batch of the worker's: the jobs whose staging buffer holds no whole
/// picture after its refresh (`ready`; none of the texture's pages were
/// there, or its conversion failed) are let go without a copy, and one copy
/// and its fence decide for the others. (avatarmanz PR #419: such a job's
/// copy filled the texture with an empty buffer, and the texture counted as
/// there.)
fn process_batch<J>(
    mut jobs: Vec<J>,
    mut ready: impl FnMut(&J) -> bool,
    copy: impl FnOnce(&[J]) -> bool,
    mut finish: impl FnMut(Vec<J>, bool),
) {
    let (left, skipped): (Vec<J>, Vec<J>) = jobs.drain(..).partition(|job| ready(job));
    if !skipped.is_empty() {
        finish(skipped, false);
    }
    if !left.is_empty() {
        let copied = copy(&left);
        finish(left, copied);
    }
}

impl Job {
    /// # Safety
    /// `list` is an open copy list, and the job lives until it has run.
    unsafe fn record(&self, list: &ID3D12GraphicsCommandList) {
        let (s, texture) = (&self.staging, &self.copy.texture);
        for (i, footprint) in s.footprints.iter().enumerate() {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: s.first - s.level0 + i as u32 },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(s.buffer.as_ref().expect("a job's staging has a buffer")) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: s.base + footprint.Offset, ..*footprint },
                },
            };
            // SAFETY: the caller's.
            unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }
}

/// The jobs are over, their copies run (`copied`) or not: the lists that
/// wait for them go on either way. Only a copy that ran shows its slots;
/// a texture left without one is the lists' from here on, and the slots
/// that show its memory are looked at again (once: its host copy is not
/// taken here a second time).
fn finish(jobs: Vec<Arc<Job>>, copied: bool) {
    for job in &jobs {
        if copied {
            job.staging.uploaded.store(true, Relaxed);
            job.staging.dirty.store(false, Relaxed);
            job.staging.note_held();
        }
        job.copy.ahead.store(if copied { DONE } else { LISTED }, Relaxed);
        BYTES.fetch_sub(job.staging.read as u64, Relaxed);
    }
    for job in &jobs {
        let callbacks = job.then.finish(copied);
        if !copied {
            STATS[6].fetch_add(1, Relaxed);
            crate::descriptor::host::remapped(job.staging.memory as usize, job.staging.read);
            continue;
        }
        let us = job.asked.elapsed().as_micros() as u64;
        let n = STATS[0].fetch_add(1, Relaxed) + 1;
        let bytes = STATS[1].fetch_add(job.staging.read as u64, Relaxed) + job.staging.read as u64;
        let all = STATS[2].fetch_add(us, Relaxed) + us;
        let most = STATS[3].fetch_max(us, Relaxed).max(us);
        if n == 1 || n.is_multiple_of(5000) {
            tracing::info!(
                "textures uploaded ahead of the lists (VICTORY_UPLOAD_AHEAD=1), since the start: {n}, {} MB, {:.1} ms from the asking until they were there, the longest {:.0}; {} turned down, {} waited for by lists, {} left to the lists without a copy (nothing whole to copy)",
                bytes >> 20,
                all as f64 / n as f64 / 1e3,
                most as f64 / 1e3,
                STATS[4].load(Relaxed),
                STATS[5].load(Relaxed),
                STATS[6].load(Relaxed)
            );
        }
        for f in callbacks {
            f();
        }
    }
    // Remove from `ON_THEIR_WAY` only after `job.then` callbacks have queued
    // their `FLIPS` entries so `drain()` observes every flip ready to apply.
    {
        let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        way.retain(|(serial, _)| !jobs.iter().any(|job| job.copy.serial == *serial));
        IN_FLIGHT.store(way.len(), std::sync::atomic::Ordering::Release);
        LANDED.notify_all();
    }
    if copied {
        crate::descriptor::host::flip_now();
    }
}

/// Whether `resource`'s host copy was filled here: no list still brings what
/// it shows.
pub(crate) fn there(resource: This) -> bool {
    crate::resource::made_copy(resource).is_some_and(|copy| copy.ahead.load(Relaxed) == DONE)
}

/// The state of [`HostTexture::ahead`] of a new host copy.
pub(crate) fn fresh() -> AtomicU8 {
    AtomicU8::new(NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a staging buffer that holds a whole picture reaches the copy
    /// queue's copy; the jobs of the others end without one, and the list's
    /// own path can still fill them, the very bytes whose conversion failed
    /// included. (After avatarmanz PR #419.)
    #[test]
    fn only_converted_staging_can_finish_an_ahead_upload() {
        use crate::texture::{Last, digest};

        let fresh = Last::default();
        assert!(!fresh.unwritten(&[]), "nothing converted: nothing to pass over");
        let hash = Some(digest(&[0x54; 4]));
        let mut failed = Last::default();
        assert!(!failed.convert(hash, || false));
        let mut cached = Last::default();
        assert!(cached.convert(hash, || true));
        assert!(!cached.convert(hash, || panic!("unchanged input was detiled again")));
        let mut watched = Last::default();
        assert!(watched.convert(None, || true));

        let mut states = [fresh, failed, cached, watched];
        let mut finished = Vec::new();
        process_batch(
            vec![0usize, 1, 2, 3],
            |&i| states[i].converted,
            |jobs| {
                assert_eq!(jobs, &[2, 3], "only whole staging pictures reach the copy");
                true
            },
            |jobs, copied| finished.push((jobs, copied)),
        );
        assert_eq!(finished, [(vec![0, 1], false), (vec![2, 3], true)]);
        // The two let go are converted by a later refresh, the same bytes too.
        for last in &mut states[..2] {
            assert!(last.convert(hash, || true) && last.converted);
        }
    }

    /// What waits for a job is called only when its copy ran, also when it
    /// asks during the copy or after the job is over.
    #[test]
    fn callbacks_require_a_completed_copy() {
        for (ready, copy_succeeds) in [(false, false), (true, false), (true, true)] {
            let callbacks = Callbacks::pending();
            let ahead = AtomicU8::new(PENDING);
            let (sent, received) = std::sync::mpsc::channel();
            let register = |n| {
                let sent = sent.clone();
                callbacks.register(&ahead, move || sent.send(n).unwrap());
            };
            register(1);
            let mut attempts = 0;
            let mut releases = 0;
            process_batch(
                vec![()],
                |_| ready,
                |_| {
                    attempts += 1;
                    register(2);
                    assert!(received.try_recv().is_err());
                    copy_succeeds
                },
                |jobs, copied| {
                    releases += jobs.len();
                    ahead.store(if copied { DONE } else { LISTED }, Relaxed);
                    for callback in callbacks.finish(copied) {
                        callback();
                    }
                },
            );
            register(3);
            assert_eq!(attempts, usize::from(ready));
            assert_eq!(releases, 1);
            let expected = if copy_succeeds { vec![1, 2, 3] } else { vec![] };
            assert_eq!(received.try_iter().collect::<Vec<_>>(), expected);
        }
    }

    /// A list that records an upload of a texture while [`claim`] is still
    /// making its job (here: held at the staging table's lock, where it makes
    /// the staging buffer) waits until the copy queue has run it. Before, it
    /// found no job on its way, went on at once and recorded the same upload
    /// into its own list: the drawing queue and the copy queue then wrote the
    /// texture at the same time.
    #[test]
    fn a_list_waits_for_an_upload_still_being_taken() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        if crate::host::host().is_none() {
            return;
        }
        // 256x256 BC7, nine levels (as below).
        let desc = [3u32, 0, 0, 0, 256, 0, 256, 0x9_0001, 98, 1, 0, 0x105, 0, 0];
        let whole = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays.
        let at = unsafe { VirtualAlloc(std::ptr::null(), whole, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        // SAFETY: as above.
        unsafe { (0..whole).for_each(|i| at.add(i).write((i * 7 + i / 311) as u8)) };
        let texture = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(texture, 0);
        let copy = crate::resource::host_copy(texture).unwrap();
        if !crate::pool::fresh(&copy.texture) {
            return;
        }
        let held = super::super::STAGING.lock().unwrap_or_else(|e| e.into_inner());
        let raw = texture as usize;
        let taker = std::thread::spawn(move || match claim(raw as This, 0, u64::MAX) {
            Some(Taken::New(job)) => {
                send(&job);
                true
            }
            _ => false,
        });
        let started = std::time::Instant::now();
        while copy.ahead.load(Relaxed) != PENDING {
            assert!(started.elapsed().as_secs() < 10, "the claim never began");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // A draw's list records an upload of it now, on another thread.
        let (told, heard) = std::sync::mpsc::channel();
        let lister = copy.clone();
        let list = std::thread::spawn(move || {
            listed(&lister);
            told.send(lister.ahead.load(Relaxed)).unwrap();
        });
        let early = heard.recv_timeout(std::time::Duration::from_millis(300));
        drop(held);
        assert!(taker.join().unwrap(), "taken ahead");
        let seen = early.or_else(|_| heard.recv_timeout(std::time::Duration::from_secs(20)));
        list.join().unwrap();
        assert_eq!(
            seen,
            Ok(DONE),
            "the list went on while the upload ahead was still on its way (state {seen:?}; 1: on its way, 2: run)"
        );
        assert!(there(texture));
    }

    /// The texels of a placed texture arrive by the copy queue, all levels of
    /// them, and what waits for them is called then; a second asking finds the
    /// first on its way, and a later one is the list's.
    #[test]
    fn a_placed_texture_is_filled_ahead_of_the_lists() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(host) = crate::host::host() else { return };
        // 256x256 BC7, nine levels.
        let desc = [3u32, 0, 0, 0, 256, 0, 256, 0x9_0001, 98, 1, 0, 0x105, 0, 0];
        let whole = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays.
        let at = unsafe { VirtualAlloc(std::ptr::null(), whole, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        // SAFETY: as above.
        unsafe { (0..whole).for_each(|i| at.add(i).write((i * 13 + i / 509) as u8)) };
        let texture = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(texture, 0);
        let copy = crate::resource::host_copy(texture).unwrap();
        if !crate::pool::fresh(&copy.texture) {
            return;
        }
        assert!(!there(texture));
        let Some(Taken::New(job)) = claim(texture, 0, u64::MAX) else { panic!("not taken") };
        let (told, heard) = std::sync::mpsc::channel();
        let also = told.clone();
        let Some(Taken::Known(same)) = claim(texture, 0, u64::MAX) else { panic!("not known") };
        assert!(Arc::ptr_eq(&job, &same));
        job.then(move || told.send(1).unwrap());
        same.then(move || also.send(2).unwrap());
        send(&job);
        let wait = std::time::Duration::from_secs(20);
        assert_eq!((heard.recv_timeout(wait), heard.recv_timeout(wait)), (Ok(1), Ok(2)));
        assert!(there(texture) && claim(texture, 0, u64::MAX).is_none());
        // Level 0 as the card has it, and as the layout says.
        let layout = crate::resource::texture_memory(texture)
            .and_then(|(_, d)| crate::resource::texture_layout(&d).map(|t| t.planes[0].layout.clone()))
            .unwrap();
        let (pitch, rows) = (1024usize, 64usize);
        let mut expected = vec![0u8; pitch * rows];
        // SAFETY: the memory above.
        let tiled = unsafe { std::slice::from_raw_parts(at, whole) };
        layout.detile(tiled, 0, 0, &mut expected, pitch, pitch * rows).unwrap();
        let back = host.read_back_buffer((pitch * rows) as u64).unwrap();
        let list = host.new_list().unwrap();
        list.close();
        list.reset();
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(98),
                Width: 256,
                Height: 256,
                Depth: 1,
                RowPitch: pitch as u32,
            },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&back) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&copy.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        // SAFETY: an open list, live resources; the mapping spans the buffer.
        unsafe {
            list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.close();
            host.execute(&[&list]);
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).unwrap();
            let seen = std::slice::from_raw_parts(data.cast::<u8>(), pitch * rows);
            assert!(seen == expected.as_slice(), "level 0's blocks");
            back.Unmap(0, None);
        }
    }

    #[test]
    fn drain_waits_until_then_callbacks_have_run() {
        use std::sync::atomic::AtomicBool;
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(_host) = crate::host::host() else { return };
        let desc = [3u32, 0, 0, 0, 128, 0, 128, 0x8_0001, 98, 1, 0, 0x105, 0, 0];
        let whole = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays for the test.
        let at = unsafe { VirtualAlloc(std::ptr::null(), whole, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        // SAFETY: as above.
        unsafe { std::ptr::write_bytes(at, 0x5a, whole) };
        let texture = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(texture, 0);
        let copy = crate::resource::host_copy(texture).unwrap();
        if !crate::pool::fresh(&copy.texture) {
            return;
        }
        let Some(Taken::New(job)) = claim(texture, 0, u64::MAX) else { panic!("not taken") };
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        job.then(move || flag.store(true, std::sync::atomic::Ordering::Release));
        send(&job);
        assert!(drain() >= 1);
        assert!(ran.load(std::sync::atomic::Ordering::Acquire), "job.then callback must run before drain() returns");
        assert_eq!(drain(), 0);
    }
}
