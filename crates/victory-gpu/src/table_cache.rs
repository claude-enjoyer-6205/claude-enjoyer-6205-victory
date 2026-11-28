//! Descriptor tables made once for every list that binds them
//! (`VICTORY_TABLE_CACHE=1`; off by default; `=verify` checks every use).
//!
//! What it is for. A draw whose shader reads a constant buffer through a
//! descriptor table gets that table made afresh in dynamic slots of the host
//! heap (`crate::draw::State::tables`): every slot looked up among the list's
//! own views and copied, or made from its record, then made readable. A list
//! makes a table once (`fresh_tables`), but the next list that binds the same
//! title table makes it all again: about 60,000 slots a frame, 85 to 140 ms of
//! the translating threads' time (`docs/performance.md`, "At about 26
//! frames per second"). On this card the host view heap holds every title
//! slot, so a table is made afresh *only* because the shader reads a constant
//! buffer through it: nearly every such table holds a constant buffer view.
//!
//! What is kept. Not the dynamic slots themselves: a constant buffer's slot
//! shows memory of the list's own (scratch filled at that list's submission,
//! or the destination of a copy at its place in that list), so no two lists
//! may read one run. What is kept is the table as made on the host, in a heap
//! the card does not see (a *template*, `descriptor::host::TemplateRun`): each
//! slot's descriptor and raw twin, its stride word, whether its twin shows,
//! and the host resource it views (held while the template lives). A list
//! that binds the table takes its own run of dynamic slots as before, copies
//! the template into it with one call (two with twins), writes the per-slot
//! words, makes its own constant buffer slots as before, and does its own
//! readable work. What it saves: per slot the list's view lookups and its
//! descriptor copy (or the view made from its record), per table the walk.
//!
//! How a template is found ([`Key`], [`check`]): by the title heap, the
//! table's first title slot and its slot count; it is used only if
//! - the 12 bytes of every record in the table are the ones it was made from
//!   (read from title memory at the bind, as the table made the old way reads
//!   them: what port 2's marks and the heap-sync rounds tell of writes to the
//!   heap is a part of this, and later, so neither is needed for it);
//! - nothing host-side that a made descriptor depends on changed since
//!   ([`Cache::host_changed`]: the texture pass remade slots of textures whose
//!   shown levels changed, a title heap went);
//! - it was made in this frame or the [`window_frames`] before.
//!
//! The cases a template must keep apart, and where each is handled:
//! - *constant buffers*: never in a template; a template slot that holds one
//!   is null and names the view, and every list makes it its own way
//!   (`State::constant_slot`, the code the old path runs);
//! - *dynamic slot counts per list*: each list takes, holds and gives back
//!   its own run as before (`State::dynamic`); no run is shared, so no count
//!   of lists per run is needed. The template is the CPU's alone: the card
//!   never reads it, and a list's slots hold what they view themselves
//!   (`HostHeap::keep_ref`), so it may go as soon as the cache drops it;
//! - *readable work per list*: every list makes the slots its draw reads
//!   readable itself (refreshes, texture uploads, states, twins), with the
//!   per-recording memo of what is up to date (`descriptor::host::listed_ready`);
//! - *textures shown later* (`SHOW_NEW_LATER`, `texture_slots_flip`): those
//!   flips are of title slots; each list marks the table's title slots and
//!   asks for its own flips (`mirror_after` with its own list) exactly as the
//!   old path does. The dynamic slots show the texture at once, as made the
//!   old way;
//! - *port 2 and the rounds*: they leave a table's title slots to the draws
//!   that read them (`HostHeap::slot_tabled` stamps); a list that uses a
//!   template stamps them as the old path does;
//! - *records changed between lists*: compared at every use, above;
//! - *host copies changed since*: a slot the draw reads whose buffer view
//!   is now brought up to date in another host copy, or whose view is gone,
//!   is made again in the list's own run the old way, and the template is
//!   dropped ([`C::FixedCopy`], [`C::FixedGone`]). Slots the draw does not
//!   read are not looked at: they hold the resource they were made from;
//! - *lifetime*: a template holds its slots' resources; the list's slots
//!   hold them once copied; templates leave the cache by age at the first
//!   use of each frame ([`Cache::sweep_if_due`]).
//!
//! `VICTORY_TABLE_CACHE=verify`: every table a template exists for is
//! copied from it, then made the old way over the same run, and the slots
//! compared (host resource, stride word, twin): the frame line counts the
//! tables and slots that differ, which must be none. Slower than either.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Whether templates are made and used, and whether each use is checked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Off,
    On,
    Verify,
}

/// `VICTORY_TABLE_CACHE`: `1` on, `verify` on and checked, else off.
pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_TABLE_CACHE").as_deref().map(str::trim) {
        Ok("1") => Mode::On,
        Ok("verify") => Mode::Verify,
        _ => Mode::Off,
    })
}

/// Frames after the one it was made in that a template is used
/// (`VICTORY_TABLE_CACHE_FRAMES`, 0 to 8; 1 by default: a list of a frame
/// translated beside the title's next one still finds it). A list made the
/// old way keeps the views it made for its whole recording, so its
/// descriptors already lag host-side changes for about a frame.
pub(crate) fn window_frames() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_TABLE_CACHE_FRAMES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(1u64).min(8)
    })
}

/// Descriptors of the heap templates are kept in
/// (`VICTORY_TABLE_CACHE_SLOTS`; 2^18 by default): a template takes its
/// slot count, twice that where slots have raw twins.
pub(crate) fn pool_slots() -> u32 {
    static N: OnceLock<u32> = OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_TABLE_CACHE_SLOTS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1u32 << 18)
            .clamp(1 << 12, 1 << 22)
    })
}

/// The most slots a templated table has: a bigger one is made the old way
/// ([`C::Big`]). The world's biggest tables run to hundreds of slots.
pub(crate) const MOST_SLOTS: u32 = 4096;

/// What a template is found by: the title heap (its address), the table's
/// first title slot (or, [`by_records`], a hash of its records), and its slot
/// count.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Key {
    pub(crate) heap: usize,
    pub(crate) base: u64,
    pub(crate) n: u32,
}

/// Whether templates are found by a hash of the table's records in place of
/// its first title slot (`VICTORY_TABLE_CACHE_KEY=records` or `views`; off:
/// by the slot). A template does not depend on where the table lies (each
/// list marks its own table's title slots), so the same records written at
/// another place for each list find it too; the records are compared at
/// every use either way.
pub(crate) fn by_records() -> bool {
    key_mode() != 0
}

/// Whether a constant buffer's record counts as one whatever its address
/// and size (`VICTORY_TABLE_CACHE_KEY=views`): a template leaves those
/// slots null and each list makes them from its own records, so tables
/// that differ only in where their constants lie (one draw's and the
/// next's) share one template.
pub(crate) fn constants_alike() -> bool {
    key_mode() == 2
}

/// 0: by first slot; 1: `records`; 2: `views`.
fn key_mode() -> u8 {
    static ON: OnceLock<u8> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("VICTORY_TABLE_CACHE_KEY").as_deref().map(str::trim) {
        Ok("records") => 1,
        Ok("views") => 2,
        _ => 0,
    })
}

const SHARDS: usize = 64;

impl Key {
    fn shard(&self) -> usize {
        let h = (self.heap as u64 ^ self.base.rotate_left(17) ^ u64::from(self.n).rotate_left(41))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (h >> 58) as usize % SHARDS
    }
}

/// When a template was made, or what is now: the frame (`crate::frame`)
/// and the count of host-side changes ([`Cache::host_changed`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stamp {
    pub(crate) frame: u64,
    pub(crate) epoch: u64,
}

/// Why a template was not used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Miss {
    /// None was made for the key (or it left the cache).
    Unseen,
    /// The title wrote other records into the table's slots since.
    Records,
    /// Something host-side a made descriptor depends on changed since.
    Host,
    /// Made more than [`window_frames`] frames ago.
    Old,
}

/// Whether a template made at `built` from the records `then` stands for the
/// records `now_records` at `now`.
pub(crate) fn check(built: Stamp, then: &[[u32; 3]], now: Stamp, now_records: &[[u32; 3]], window: u64) -> Result<(), Miss> {
    if then != now_records {
        return Err(Miss::Records);
    }
    // (One made after `now` was taken saw the change itself.)
    if built.epoch < now.epoch {
        return Err(Miss::Host);
    }
    if now.frame.saturating_sub(built.frame) > window {
        return Err(Miss::Old);
    }
    Ok(())
}

/// A table as made once: what it was made from, a description of each slot
/// (`S`), and what holds its descriptors (`R`, given back when the last
/// holder lets go).
pub(crate) struct Entry<R, S> {
    key: Key,
    records: Box<[[u32; 3]]>,
    slots: Box<[S]>,
    built: Stamp,
    run: R,
}

impl<R, S> Entry<R, S> {
    pub(crate) fn new(key: Key, records: Box<[[u32; 3]]>, slots: Box<[S]>, built: Stamp, run: R) -> Self {
        debug_assert_eq!(records.len(), key.n as usize);
        debug_assert_eq!(slots.len(), key.n as usize);
        Entry { key, records, slots, built, run }
    }

    pub(crate) fn key(&self) -> Key {
        self.key
    }

    pub(crate) fn slots(&self) -> &[S] {
        &self.slots
    }

    pub(crate) fn run(&self) -> &R {
        &self.run
    }
}

/// The counters of the frame line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum C {
    /// Tables copied from a template, and their slots (not made one by one).
    Hits,
    HitSlots,
    /// Lookups that found none to use, by [`Miss`].
    MissUnseen,
    MissRecords,
    MissHost,
    MissOld,
    /// Tables made the old way for want of a template: no room in the
    /// template heap, too many slots, no template heap at all.
    Full,
    Big,
    NoPool,
    /// Templates made while another list put one in for the same table.
    Twice,
    /// Templates put in, and their slots.
    Put,
    PutSlots,
    /// Templates dropped, by why.
    DropRecords,
    DropHost,
    DropOld,
    DropHeap,
    DropFixed,
    /// Slots of used templates made again in the list's own run: the view
    /// is gone; it is brought up to date in another host copy now.
    FixedGone,
    FixedCopy,
    /// Constant buffer slots of used templates, made by each list.
    ConstantSlots,
    /// Host-side changes: shown levels remade, title heaps gone.
    ChangeLevels,
    ChangeHeap,
    /// `verify`: tables checked; of them, with a slot that differs; slots.
    VerifyTables,
    VerifyBadTables,
    VerifyBadSlots,
}

const COUNTERS: usize = C::VerifyBadSlots as usize + 1;

/// One shard's counters, on cache lines of their own.
#[repr(align(128))]
struct Row([AtomicU64; COUNTERS]);

/// A hasher for [`Key`]s (two multiplications; the standard one is slow).
#[derive(Default)]
struct KeyHash(u64);

impl std::hash::Hasher for KeyHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }
    fn write_u64(&mut self, n: u64) {
        let h = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 32);
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

type Map<R, S> = HashMap<Key, Arc<Entry<R, S>>, std::hash::BuildHasherDefault<KeyHash>>;

/// The templates in use, by [`Key`], in shards that each have a lock.
pub(crate) struct Cache<R, S> {
    window: u64,
    shards: Box<[Mutex<Map<R, S>>]>,
    rows: Box<[Row]>,
    /// Host-side changes so far ([`Cache::host_changed`]).
    epoch: AtomicU64,
    /// The frame (+1) and epoch of the last sweep ([`Cache::sweep_if_due`]).
    swept: [AtomicU64; 2],
    /// Templates in the cache, and their slots.
    held: [AtomicU64; 2],
}

impl<R, S> Cache<R, S> {
    pub(crate) fn new(window: u64) -> Self {
        Cache {
            window,
            shards: (0..SHARDS).map(|_| Mutex::new(Map::default())).collect(),
            rows: (0..SHARDS).map(|_| Row(std::array::from_fn(|_| AtomicU64::new(0)))).collect(),
            epoch: AtomicU64::new(0),
            swept: [AtomicU64::new(0), AtomicU64::new(0)],
            held: [AtomicU64::new(0), AtomicU64::new(0)],
        }
    }

    fn shard(&self, key: Key) -> std::sync::MutexGuard<'_, Map<R, S>> {
        self.shards[key.shard()].lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds `by` to counter `c`, in the row of `key`'s shard.
    pub(crate) fn count(&self, key: Key, c: C, by: u64) {
        self.rows[key.shard()].0[c as usize].fetch_add(by, Ordering::Relaxed);
    }

    /// What is now: `frame` and the host-side changes so far.
    pub(crate) fn stamp(&self, frame: u64) -> Stamp {
        Stamp { frame, epoch: self.epoch.load(Ordering::Acquire) }
    }

    /// Something host-side that made descriptors depend on changed: every
    /// template made before is not used again ([`Miss::Host`]).
    pub(crate) fn host_changed(&self, why: C) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.rows[0].0[why as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// The template made for `key`, if it stands for `records` now.
    pub(crate) fn find(&self, key: Key, records: &[[u32; 3]], now: Stamp) -> Result<Arc<Entry<R, S>>, Miss> {
        self.sweep_if_due(now);
        let found = self.shard(key).get(&key).cloned();
        let Some(entry) = found else {
            self.count(key, C::MissUnseen, 1);
            return Err(Miss::Unseen);
        };
        match check(entry.built, &entry.records, now, records, self.window) {
            Ok(()) => {
                self.count(key, C::Hits, 1);
                self.count(key, C::HitSlots, u64::from(key.n));
                Ok(entry)
            }
            Err(miss) => {
                self.forget(&entry, drop_cause(miss));
                self.count(
                    key,
                    match miss {
                        Miss::Unseen => C::MissUnseen,
                        Miss::Records => C::MissRecords,
                        Miss::Host => C::MissHost,
                        Miss::Old => C::MissOld,
                    },
                    1,
                );
                Err(miss)
            }
        }
    }

    /// Puts `entry` in, in place of one that no longer stands; false if one
    /// for the same records stands already (the caller uses its own and lets
    /// it go).
    pub(crate) fn put(&self, entry: Arc<Entry<R, S>>, now: Stamp) -> bool {
        self.sweep_if_due(now);
        let key = entry.key;
        let replaced = {
            let mut map = self.shard(key);
            if let Some(old) = map.get(&key) {
                if let Err(miss) = check(old.built, &old.records, now, &entry.records, self.window) {
                    let old = map.insert(key, entry);
                    Some((old, miss))
                } else {
                    drop(map);
                    self.count(key, C::Twice, 1);
                    return false;
                }
            } else {
                map.insert(key, entry);
                None
            }
        };
        self.count(key, C::Put, 1);
        self.count(key, C::PutSlots, u64::from(key.n));
        match replaced {
            Some((old, miss)) => {
                // One in, one out (the same key: the same slot count).
                self.count(key, drop_cause(miss), 1);
                drop(old);
            }
            None => {
                self.held[0].fetch_add(1, Ordering::Relaxed);
                self.held[1].fetch_add(u64::from(key.n), Ordering::Relaxed);
            }
        }
        true
    }

    /// Drops `entry` from the cache if it is still the one there for its key.
    pub(crate) fn forget(&self, entry: &Arc<Entry<R, S>>, why: C) {
        let key = entry.key;
        let gone = {
            let mut map = self.shard(key);
            match map.get(&key) {
                Some(there) if Arc::ptr_eq(there, entry) => map.remove(&key),
                _ => None,
            }
        };
        if let Some(gone) = gone {
            self.left(&[gone], why);
        }
    }

    /// Counts templates that left the cache (let go here, outside any lock:
    /// the last holder gives its descriptors back).
    fn left(&self, gone: &[Arc<Entry<R, S>>], why: C) {
        for entry in gone {
            self.count(entry.key, why, 1);
            self.held[0].fetch_sub(1, Ordering::Relaxed);
            self.held[1].fetch_sub(u64::from(entry.key.n), Ordering::Relaxed);
        }
    }

    /// Drops the templates for which `goes` holds; how many slots they had.
    fn drop_where(&self, why: C, goes: impl Fn(&Entry<R, S>) -> bool) -> u64 {
        let mut slots = 0;
        for shard in self.shards.iter() {
            let gone: Vec<_> = {
                let mut map = shard.lock().unwrap_or_else(|e| e.into_inner());
                let keys: Vec<Key> = map.iter().filter(|(_, e)| goes(e)).map(|(k, _)| *k).collect();
                keys.iter().filter_map(|k| map.remove(k)).collect()
            };
            slots += gone.iter().map(|e| u64::from(e.key.n)).sum::<u64>();
            self.left(&gone, why);
        }
        slots
    }

    /// The first call of each frame, and the first after a host-side change,
    /// drops the templates that are too old or made before the change.
    pub(crate) fn sweep_if_due(&self, now: Stamp) {
        let frame = now.frame.wrapping_add(1);
        if self.swept[0].load(Ordering::Relaxed) == frame && self.swept[1].load(Ordering::Relaxed) == now.epoch {
            return;
        }
        let was = (self.swept[0].swap(frame, Ordering::AcqRel), self.swept[1].swap(now.epoch, Ordering::AcqRel));
        if was == (frame, now.epoch) {
            return;
        }
        let window = self.window;
        self.drop_where(C::DropHost, |e| e.built.epoch < now.epoch);
        self.drop_where(C::DropOld, |e| now.frame.saturating_sub(e.built.frame) > window);
    }

    /// Drops the templates of the title heap at `heap` (it went); how many
    /// slots they had.
    pub(crate) fn heap_gone(&self, heap: usize) -> u64 {
        self.host_changed(C::ChangeHeap);
        self.drop_where(C::DropHeap, |e| e.key.heap == heap)
    }

    /// Templates in the cache, and their slots.
    pub(crate) fn held(&self) -> (u64, u64) {
        (self.held[0].load(Ordering::Relaxed), self.held[1].load(Ordering::Relaxed))
    }

    /// The counters since the last call, set to 0.
    pub(crate) fn take_counts(&self) -> [u64; COUNTERS] {
        let mut out = [0u64; COUNTERS];
        for row in self.rows.iter() {
            for (o, c) in out.iter_mut().zip(row.0.iter()) {
                *o += c.swap(0, Ordering::Relaxed);
            }
        }
        out
    }
}

/// Why a template that missed so leaves the cache.
fn drop_cause(miss: Miss) -> C {
    match miss {
        Miss::Records | Miss::Unseen => C::DropRecords,
        Miss::Host => C::DropHost,
        Miss::Old => C::DropOld,
    }
}

/// The frame line of the counters `v` over `frames` frames.
pub(crate) fn line_text(mode: Mode, v: &[u64; COUNTERS], frames: f64, held: (u64, u64)) -> String {
    let f = frames.max(1.0);
    let at = |c: C| v[c as usize] as f64 / f;
    let looked = at(C::Hits) + at(C::MissUnseen) + at(C::MissRecords) + at(C::MissHost) + at(C::MissOld);
    let mut text = format!(
        "descriptor tables made once for every list (VICTORY_TABLE_CACHE={}, found by {}), per frame: {:.0} copied from a template \
         ({:.1} % of {:.0} looked up), {:.0} slots not made one by one, {:.0} constant buffer slots made by each list; \
         not found: none made {:.0}, records rewritten {:.0}, host change {:.0}, older than {} frame(s) {:.0}; \
         made the old way: template heap full {:.1}, over {} slots {:.1}, no template heap {:.1}; \
         put in {:.0} ({:.0} slots), made twice {:.1}; dropped: records {:.0}, host change {:.0}, age {:.0}, heap gone {:.1}, \
         a slot made again {:.2}; slots made again in a list's own run: view gone {:.2}, other host copy {:.2}; \
         host changes: levels remade {:.2}, heaps gone {:.2}; held {} templates, {} slots",
        if mode == Mode::Verify { "verify" } else { "1" },
        match key_mode() {
            0 => "first slot",
            1 => "records",
            _ => "views, constant buffers alike",
        },
        at(C::Hits),
        100.0 * at(C::Hits) / looked.max(1e-9),
        looked,
        at(C::HitSlots),
        at(C::ConstantSlots),
        at(C::MissUnseen),
        at(C::MissRecords),
        at(C::MissHost),
        window_frames(),
        at(C::MissOld),
        at(C::Full),
        MOST_SLOTS,
        at(C::Big),
        at(C::NoPool),
        at(C::Put),
        at(C::PutSlots),
        at(C::Twice),
        at(C::DropRecords),
        at(C::DropHost),
        at(C::DropOld),
        at(C::DropHeap),
        at(C::DropFixed),
        at(C::FixedGone),
        at(C::FixedCopy),
        at(C::ChangeLevels),
        at(C::ChangeHeap),
        held.0,
        held.1,
    );
    if mode == Mode::Verify {
        text.push_str(&format!(
            "; verify: {:.0} tables checked, {:.2} with a slot unlike the table made the old way, {:.2} such slots (must be 0)",
            at(C::VerifyTables),
            at(C::VerifyBadTables),
            at(C::VerifyBadSlots),
        ));
    }
    text
}

/// Which descriptors of the template heap are taken: runs of them, found
/// a 64-bit word at a time.
pub(crate) struct Runs {
    words: Vec<u64>,
    len: u32,
    /// Where the next search starts.
    cursor: u32,
    free: u32,
}

impl Runs {
    pub(crate) fn new(len: u32) -> Self {
        Runs { words: vec![0; len.div_ceil(64) as usize], len, cursor: 0, free: len }
    }

    fn taken(&self, i: u32) -> bool {
        self.words[(i / 64) as usize] & (1 << (i % 64)) != 0
    }

    fn mark(&mut self, first: u32, n: u32, taken: bool) {
        for i in first..first + n {
            let (w, b) = ((i / 64) as usize, i % 64);
            if taken {
                self.words[w] |= 1 << b;
            } else {
                self.words[w] &= !(1 << b);
            }
        }
    }

    /// The first of `n` free descriptors in a row, now taken.
    pub(crate) fn take(&mut self, n: u32) -> Option<u32> {
        if n == 0 || n > self.free {
            return None;
        }
        let first = self.find_from(self.cursor, n).or_else(|| self.find_from(0, n))?;
        self.mark(first, n, true);
        self.free -= n;
        self.cursor = (first + n) % self.len;
        Some(first)
    }

    /// A run of `n` free ones at or past `start` (not across the end).
    fn find_from(&self, start: u32, n: u32) -> Option<u32> {
        let mut i = start;
        let mut run = 0;
        while i < self.len {
            // A whole word taken: past it at once.
            if i.is_multiple_of(64) && run == 0 && self.words[(i / 64) as usize] == u64::MAX {
                i += 64;
                continue;
            }
            if self.taken(i) {
                run = 0;
            } else {
                run += 1;
                if run == n {
                    return Some(i + 1 - n);
                }
            }
            i += 1;
        }
        None
    }

    /// Gives back the `n` from `first` ([`Runs::take`]'s).
    pub(crate) fn give(&mut self, first: u32, n: u32) {
        debug_assert!(first + n <= self.len && (first..first + n).all(|i| self.taken(i)));
        self.mark(first, n, false);
        self.free += n;
    }

    #[cfg(test)]
    fn free(&self) -> u32 {
        self.free
    }
}

#[cfg(windows)]
mod glue {
    //! The cache of this process, and its frame line.
    use super::*;
    use crate::descriptor::host::{TemplateRun, TemplateSlot};

    /// A template as the draws use it.
    pub(crate) type Made = Entry<TemplateRun, TemplateSlot>;

    static CACHE: std::sync::LazyLock<Cache<TemplateRun, TemplateSlot>> =
        std::sync::LazyLock::new(|| Cache::new(window_frames()));

    pub(crate) fn cache() -> &'static Cache<TemplateRun, TemplateSlot> {
        &CACHE
    }

    /// What is now ([`Stamp`]).
    pub(crate) fn now() -> Stamp {
        CACHE.stamp(crate::frame::current())
    }

    /// The texture pass remade the slots of textures whose shown levels
    /// changed (`HostHeap::texture_views_remade`): a template's views of
    /// them show the levels from before.
    pub(crate) fn levels_remade() {
        if mode() != Mode::Off {
            CACHE.host_changed(C::ChangeLevels);
        }
    }

    /// The title heap at `heap` went: its templates go with it (a heap made
    /// later at the same address is another).
    pub(crate) fn heap_gone(heap: usize) {
        if mode() != Mode::Off {
            let _ = CACHE.heap_gone(heap);
        }
    }

    /// For the frame lines.
    pub(crate) fn line(frames: f64) {
        let mode = mode();
        if mode == Mode::Off {
            return;
        }
        let v = CACHE.take_counts();
        tracing::info!("{}", line_text(mode, &v, frames, CACHE.held()));
    }
}

#[cfg(windows)]
pub(crate) use glue::{Made, cache, heap_gone, levels_remade, line, now};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A run that counts when it is given back.
    struct Held(Arc<AtomicUsize>);

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn key(base: u64, n: u32) -> Key {
        Key { heap: 0x1000, base, n }
    }

    fn records(n: u32, salt: u32) -> Box<[[u32; 3]]> {
        (0..n).map(|k| [0x4549_5676, k + salt, 1]).collect()
    }

    fn entry(key: Key, salt: u32, built: Stamp, given: &Arc<AtomicUsize>) -> Arc<Entry<Held, ()>> {
        Arc::new(Entry::new(key, records(key.n, salt), vec![(); key.n as usize].into(), built, Held(given.clone())))
    }

    fn at(frame: u64, epoch: u64) -> Stamp {
        Stamp { frame, epoch }
    }

    #[test]
    fn keys_differ_by_heap_first_slot_and_count() {
        let a = Key { heap: 1, base: 10, n: 4 };
        assert_ne!(a, Key { heap: 2, ..a });
        assert_ne!(a, Key { base: 11, ..a });
        assert_ne!(a, Key { n: 5, ..a });
        assert_eq!(a.shard(), Key { ..a }.shard());
        assert!(a.shard() < SHARDS);
    }

    #[test]
    fn a_template_stands_for_the_same_records_host_and_frames() {
        let r = records(8, 0);
        assert_eq!(check(at(5, 2), &r, at(5, 2), &r, 1), Ok(()));
        assert_eq!(check(at(5, 2), &r, at(6, 2), &r, 1), Ok(()));
        // One word of one record rewritten.
        let mut other = r.to_vec();
        other[3][2] += 1;
        assert_eq!(check(at(5, 2), &r, at(5, 2), &other, 1), Err(Miss::Records));
        // Another table's count of records.
        assert_eq!(check(at(5, 2), &r, at(5, 2), &r[..7], 1), Err(Miss::Records));
        assert_eq!(check(at(5, 2), &r, at(5, 3), &r, 1), Err(Miss::Host));
        // Made after the caller looked at the count of changes: it stands.
        assert_eq!(check(at(5, 3), &r, at(5, 2), &r, 1), Ok(()));
        assert_eq!(check(at(5, 2), &r, at(7, 2), &r, 1), Err(Miss::Old));
        // A window of 0: the frame it was made in alone.
        assert_eq!(check(at(5, 2), &r, at(6, 2), &r, 0), Err(Miss::Old));
        // Records first: a rewritten table is counted as such whatever else.
        assert_eq!(check(at(5, 2), &r, at(9, 3), &other, 1), Err(Miss::Records));
    }

    #[test]
    fn a_template_put_in_is_found_and_counted() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        let k = key(100, 8);
        assert_eq!(cache.find(k, &records(8, 0), at(1, 0)).err(), Some(Miss::Unseen));
        let e = entry(k, 0, at(1, 0), &given);
        assert!(cache.put(e.clone(), at(1, 0)));
        let found = cache.find(k, &records(8, 0), at(1, 0)).ok().unwrap();
        assert!(Arc::ptr_eq(&found, &e));
        assert_eq!(cache.held(), (1, 8));
        let v = cache.take_counts();
        assert_eq!(v[C::MissUnseen as usize], 1);
        assert_eq!(v[C::Hits as usize], 1);
        assert_eq!(v[C::HitSlots as usize], 8);
        assert_eq!(v[C::Put as usize], 1);
        // Taken: 0 again.
        assert_eq!(cache.take_counts()[C::Hits as usize], 0);
    }

    #[test]
    fn rewritten_records_drop_the_template() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        let k = key(100, 4);
        let e = entry(k, 0, at(1, 0), &given);
        assert!(cache.put(e, at(1, 0)));
        assert_eq!(cache.find(k, &records(4, 7), at(1, 0)).err(), Some(Miss::Records));
        // Dropped from the cache and, with no other holder, given back.
        assert_eq!(given.load(Ordering::Relaxed), 1);
        assert_eq!(cache.held(), (0, 0));
        assert_eq!(cache.find(k, &records(4, 0), at(1, 0)).err(), Some(Miss::Unseen));
        let v = cache.take_counts();
        assert_eq!(v[C::MissRecords as usize], 1);
        assert_eq!(v[C::DropRecords as usize], 1);
    }

    #[test]
    fn a_host_change_drops_every_template_made_before() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        let now = cache.stamp(1);
        assert!(cache.put(entry(key(1, 2), 0, now, &given), now));
        assert!(cache.put(entry(key(9, 2), 0, now, &given), now));
        cache.host_changed(C::ChangeLevels);
        let later = cache.stamp(1);
        assert_ne!(later.epoch, now.epoch);
        // The first lookup after the change sweeps both out.
        assert_eq!(cache.find(key(1, 2), &records(2, 0), later).err(), Some(Miss::Unseen));
        assert_eq!(given.load(Ordering::Relaxed), 2);
        assert_eq!(cache.held(), (0, 0));
        let v = cache.take_counts();
        assert_eq!(v[C::DropHost as usize], 2);
        assert_eq!(v[C::ChangeLevels as usize], 1);
        // One made after the change stands.
        assert!(cache.put(entry(key(1, 2), 0, later, &given), later));
        assert!(cache.find(key(1, 2), &records(2, 0), later).is_ok());
    }

    #[test]
    fn templates_older_than_the_window_are_swept_at_the_next_frame() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        assert!(cache.put(entry(key(1, 3), 0, at(10, 0), &given), at(10, 0)));
        // The next frame: still used.
        assert!(cache.find(key(1, 3), &records(3, 0), at(11, 0)).is_ok());
        // Two frames on: a lookup of any key sweeps it.
        assert_eq!(cache.find(key(50, 1), &records(1, 0), at(12, 0)).err(), Some(Miss::Unseen));
        assert_eq!(given.load(Ordering::Relaxed), 1);
        assert_eq!(cache.held(), (0, 0));
        assert_eq!(cache.take_counts()[C::DropOld as usize], 1);
    }

    #[test]
    fn a_template_lives_while_anything_holds_it() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        let k = key(4, 4);
        assert!(cache.put(entry(k, 0, at(1, 0), &given), at(1, 0)));
        // A list copying from it holds it while the cache lets it go.
        let copying = cache.find(k, &records(4, 0), at(1, 0)).ok().unwrap();
        assert_eq!(cache.heap_gone(0x1000), 4);
        assert_eq!(given.load(Ordering::Relaxed), 0);
        drop(copying);
        assert_eq!(given.load(Ordering::Relaxed), 1);
        let v = cache.take_counts();
        assert_eq!(v[C::DropHeap as usize], 1);
        assert_eq!(v[C::ChangeHeap as usize], 1);
    }

    #[test]
    fn a_heap_that_goes_takes_only_its_own_templates() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        let mine = Key { heap: 7, base: 0, n: 2 };
        let other = Key { heap: 8, base: 0, n: 2 };
        let now = cache.stamp(1);
        assert!(cache.put(entry(mine, 0, now, &given), now));
        assert!(cache.put(entry(other, 0, now, &given), now));
        assert_eq!(cache.heap_gone(7), 2);
        assert_eq!(given.load(Ordering::Relaxed), 1);
        assert_eq!(cache.held(), (1, 2));
        // (The heap's going is a host change: what stayed is made again.)
        let later = cache.stamp(1);
        assert_eq!(cache.find(other, &records(2, 0), later).err(), Some(Miss::Unseen));
    }

    #[test]
    fn a_second_template_for_the_same_records_is_not_put_in() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        let k = key(3, 2);
        let first = entry(k, 0, at(1, 0), &given);
        assert!(cache.put(first.clone(), at(1, 0)));
        let second = entry(k, 0, at(1, 0), &given);
        assert!(!cache.put(second.clone(), at(1, 0)));
        drop(second);
        assert_eq!(given.load(Ordering::Relaxed), 1);
        assert!(Arc::ptr_eq(&cache.find(k, &records(2, 0), at(1, 0)).ok().unwrap(), &first));
        // Other records in the same slots replace it.
        let third = entry(k, 5, at(1, 0), &given);
        assert!(cache.put(third, at(1, 0)));
        drop(first);
        assert_eq!(given.load(Ordering::Relaxed), 2);
        assert_eq!(cache.held(), (1, 2));
        let v = cache.take_counts();
        assert_eq!(v[C::Twice as usize], 1);
        assert_eq!(v[C::DropRecords as usize], 1);
        assert_eq!(v[C::Put as usize], 2);
    }

    #[test]
    fn forgetting_drops_only_the_template_still_there() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let given = Arc::new(AtomicUsize::new(0));
        let k = key(3, 2);
        let old = entry(k, 0, at(1, 0), &given);
        assert!(cache.put(old.clone(), at(1, 0)));
        let new = entry(k, 9, at(1, 0), &given);
        assert!(cache.put(new.clone(), at(1, 0)));
        cache.forget(&old, C::DropFixed);
        assert!(cache.find(k, &records(2, 9), at(1, 0)).is_ok());
        cache.forget(&new, C::DropFixed);
        assert_eq!(cache.find(k, &records(2, 9), at(1, 0)).err(), Some(Miss::Unseen));
        assert_eq!(cache.take_counts()[C::DropFixed as usize], 1);
    }

    #[test]
    fn runs_are_taken_and_given_back() {
        let mut runs = Runs::new(256);
        assert_eq!(runs.take(10), Some(0));
        assert_eq!(runs.take(70), Some(10));
        assert_eq!(runs.take(100), Some(80));
        assert_eq!(runs.free(), 76);
        // From the cursor on, then from the start.
        assert_eq!(runs.take(80), None);
        runs.give(10, 70);
        assert_eq!(runs.take(76), Some(180));
        assert_eq!(runs.take(60), Some(10));
        assert_eq!(runs.free(), 10);
        // Ten free, but not in a row of eleven.
        assert_eq!(runs.take(11), None);
        assert_eq!(runs.take(10), Some(70));
        assert_eq!(runs.free(), 0);
        assert_eq!(runs.take(1), None);
        runs.give(0, 10);
        runs.give(180, 76);
        assert_eq!(runs.take(76), Some(180));
        assert_eq!(runs.take(10), Some(0));
    }

    #[test]
    fn runs_pass_over_words_all_taken() {
        let mut runs = Runs::new(64 * 4);
        assert_eq!(runs.take(64 * 3), Some(0));
        runs.give(64, 1);
        assert_eq!(runs.take(2), Some(192));
        assert_eq!(runs.take(1), Some(194));
        // The one free in the second word, found from the start.
        runs.give(192, 3);
        assert_eq!(runs.take(61), Some(195));
        assert_eq!(runs.take(3), Some(192));
        assert_eq!(runs.take(1), Some(64));
        assert_eq!(runs.free(), 0);
    }

    #[test]
    fn the_line_names_the_switch() {
        let cache: Cache<Held, ()> = Cache::new(1);
        let k = key(1, 1);
        cache.count(k, C::Hits, 30);
        cache.count(k, C::MissUnseen, 10);
        let text = line_text(Mode::Verify, &cache.take_counts(), 10.0, (2, 9));
        assert!(text.contains("VICTORY_TABLE_CACHE=verify"));
        assert!(text.contains("3 copied from a template (75.0 % of 4 looked up)"));
        assert!(text.contains("held 2 templates, 9 slots"));
        assert!(text.contains("must be 0"));
    }
}
