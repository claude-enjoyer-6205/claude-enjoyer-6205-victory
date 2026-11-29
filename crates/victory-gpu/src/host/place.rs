//! The title's buffer copies, done on the card at their place in the list
//! (`VICTORY_COPIES_IN_PLACE`, on by default; `0`: all at submission, on the
//! CPU, as before).
//!
//! A buffer copy was done in title memory when its list was submitted, before
//! any draw of the submission ran, and the host copies refreshed after it.
//! That is another order than the list's: draws ahead of the copy read what
//! it put; of two copies to the same bytes with a draw behind each, both
//! draws read the second; a source that a dispatch of the same submission
//! writes first was read as it was before it; and a destination the
//! submissions in the air still read changed under them (where its host copy
//! has one side only, `crate::shadow::card_all`).
//!
//! Now the list copies, in the destination's host copy: out of the source's
//! host copy where shaders write that one, else out of upload memory of the
//! list that takes the source's bytes when the list is submitted (a source
//! shaders never wrote is the title's CPU's, or a copy's put there earlier in
//! the submission). What is written there is a shader's write from then on:
//! the bytes are declared, and what the card made of them is put into title
//! memory before the title is told of the submission.
//!
//! Title memory takes the copy at submission as well, as it did: fills of
//! upload memory, textures and host copies that lie over the same bytes read
//! it there. The reference of the destination's host copy takes the same
//! bytes ([`Shadow::placed_copy`]), so what the landing finds is what the card
//! made of them afterwards (a counter copied to zero and counted up; a source
//! that a shader wrote in between), and nothing is sent up over it. Where
//! flights in the air may write the source or the destination this is left to
//! the landing: what they wrote is not in title memory yet, and what they
//! will put there must not stand over this copy's bytes. If a step of the
//! submission reads the destination on the CPU, it waits for them instead
//! ([`Placed::waits`]).
//!
//! Copies to memory that has no host copy yet are done as before: nothing on
//! the card has read or written it. So are those of more than 8 MiB out of
//! memory shaders do not write (streaming).
//!
//! With `VICTORY_CARD_STEPS=3` a source in title memory in place
//! (`crate::inplace`) is read by the card itself at the copy's place, not
//! taken into upload memory on the CPU at submission ([`in_place_source`]).

use super::*;
use crate::shadow::Shadow;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COPIES_IN_PLACE").is_none_or(|v| v != "0"))
}

/// The most bytes copied out of memory shaders do not write.
const MOST: usize = 8 << 20;

/// Since the last frame-rate line: copies at their place, their bytes, those
/// out of a host copy, texture copies out of one, copies out of title memory
/// in place read by the card ([`in_place_source`]), and copies on the CPU
/// behind one of those in a submission that write its source ([`overtaken`]).
pub(super) static STATS: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// What the CPU does at submission for a copy at its place in a list.
pub(super) struct Placed {
    pub(super) dst: usize,
    pub(super) src: usize,
    pub(super) len: usize,
    /// The destination's host copy.
    pub(super) shadow: std::sync::Arc<Shadow>,
    /// Upload memory the list copies from, to be given the source's bytes.
    from: Option<usize>,
    /// Title memory in place that the card copies from ([`in_place_source`]),
    /// kept until the list is reset.
    source: Option<std::sync::Arc<Shadow>>,
    /// The destination is title memory in place ([`card_copies`]): the card
    /// writes it there and the CPU leaves it alone.
    card_only: bool,
}

/// Whether a title buffer copy whose destination is driver-mapped unified
/// memory in place (`crate::um`) is done by the card at its place in the
/// list, in title memory itself (`VICTORY_UNIFIED_CARD_COPIES=1`; off by
/// default; one of `VICTORY_AB`'s switches in diagnostics builds, asked at
/// every copy). From VIctory-xmem's `host/place.rs` (`card_only`).
///
/// Off, such a copy is done on the CPU when its list is submitted, as any
/// copy to memory in place was: it reads its source there, and waits for the
/// flights that may write source or destination. With the page pool the
/// title's 23 copies a frame went into host copies at their place (22 of
/// them read by the card out of memory in place); with unified memory their
/// destinations are in place too and none was placed (run um2-fix,
/// 2026-11-28: "0.0 of 0.0 KB").
///
/// On: the card copies, behind the flights ahead of it and in the list's
/// order; the bytes are declared as a shader's write in place, so a step
/// that reads them on the CPU waits for the flight. Title memory does not
/// take the copy at submission. Not measured, and not run with the title.
fn card_copies() -> bool {
    if !crate::um::on() {
        return false;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_UNIFIED_CARD_COPIES") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UNIFIED_CARD_COPIES").is_some_and(|v| v == "1"))
}

/// Since the last frame-rate line: copies done by the card into title memory
/// in place ([`card_copies`]), and their bytes.
pub(super) static CARD_ONLY: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

impl Placed {
    /// Whether its source is read on the CPU at submission (into the list's
    /// upload memory).
    pub(super) fn takes_source(&self) -> bool {
        self.from.is_some()
    }

    /// Whether the card alone writes the destination ([`card_copies`]).
    pub(super) fn card_only(&self) -> bool {
        self.card_only
    }

    /// Whether flights that write `written` are waited for.
    pub(super) fn waits(&self, written: &[(usize, usize)]) -> Waits {
        let source = touches(written, self.src, self.src + self.len);
        if source && self.from.is_some() {
            return Waits::Yes;
        }
        // Nothing of it is read or written on the CPU.
        if self.card_only {
            return Waits::No;
        }
        match source || touches(written, self.dst, self.dst + self.len) {
            true => Waits::ForReaders,
            false => Waits::No,
        }
    }

    /// At submission, in the order of the steps: the list's upload memory
    /// takes the source's bytes and, if `free` (no flight in the air may write
    /// source or destination), title memory at the destination does. Gives
    /// the bytes if it took them.
    pub(super) fn prepare(&self, free: bool) -> Option<Vec<u8>> {
        if !free && self.from.is_none() {
            return None;
        }
        let mut bytes = vec![0u8; self.len];
        // (What is not there reads as zeros, as any copy's source.)
        copy_mapped(bytes.as_mut_ptr(), self.src as *const u8, self.len, false);
        if let Some(to) = self.from {
            // SAFETY: the list's own upload memory of that many bytes.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, self.len) };
        }
        if !free || self.card_only {
            return None;
        }
        copy_mapped(self.dst as *mut u8, bytes.as_ptr(), self.len, true);
        crate::watch::wrote(self.dst, self.len);
        // Title memory that is not all there was left alone.
        let mut there = vec![0u8; self.len];
        (read_into(self.dst as *const u8, &mut there) && there == bytes).then_some(bytes)
    }
}

/// Whether a copy waits for flights before its submission is prepared: not;
/// yes, as it takes a source on the CPU that they may write; or only if
/// another step of the submission reads its destination on the CPU.
pub(super) enum Waits {
    No,
    ForReaders,
    Yes,
}

/// Whether a step of `runs` reads one of `ranges` on the CPU.
pub(super) fn read_by(runs: &[&HostList], mut ranges: Vec<(usize, usize)>) -> bool {
    join_ranges(&mut ranges, []);
    runs.iter().any(|list| list.deferred().copies.iter().any(|step| reads(step, &ranges)))
}

/// Whether `step` reads one of `ranges` (in order, joined) on the CPU.
pub(super) fn reads(step: &Step, ranges: &[(usize, usize)]) -> bool {
    match step {
        &Step::Copy(_, src, len) | &Step::Fill(_, src, len, _) => touches(ranges, src, src + len),
        Step::Texture(staging) => {
            let (at, len) = staging.memory();
            touches(ranges, at, at + len)
        }
        &Step::Plane((at, len), _) => touches(ranges, at, at.saturating_add(len)),
        Step::Host(_, (from, to)) => touches(ranges, *from, *to),
        Step::Placed(p) => p.from.is_some() && touches(ranges, p.src, p.src + p.len),
        _ => false,
    }
}

/// With `VICTORY_CARD_STEPS=3`: the title memory in place that holds all of
/// `[src, src + len)`, for the card to copy from at the copy's place.
///
/// Why: the card writes such memory itself, so a flight in the air may still
/// change the source, and the CPU could only take it into upload memory
/// after waiting for every flight that may write it. In steady state that
/// was two waits a frame (a copy of 20 KiB and one of 888 bytes out of
/// memory written in place, at a new place each frame), each leaving
/// the card idle while the submitting thread prepared the next submission.
/// Read by the card, the copy runs behind those flights on the queue, after
/// the barrier in front of it ([`wait_for_all`]), which is the order the
/// title asked for.
///
/// What changes: the copy reads the source when the card runs it, not when
/// the list is submitted. A write of the title's CPU to the source after the
/// submission (without waiting for it) is seen by the copy, as by any shader
/// that reads memory in place: the assumption [`late`] already makes. A copy
/// on the CPU behind it in the same submission that writes its source is
/// seen too ([`overtaken`] counts those).
fn in_place_source(src: usize, len: usize) -> Option<std::sync::Arc<Shadow>> {
    if super::card_steps::stage() < 3 {
        return None;
    }
    let (src, len) = (src as u64, len as u64);
    crate::shadow::peek(src, len).filter(|s| s.in_place() && s.offset_in(src).is_some() && s.left(src) >= len)
}

/// With `VICTORY_CARD_STEPS=3`: the copies on the CPU in `runs` that stand
/// behind a copy at its place out of title memory in place
/// ([`in_place_source`]) and write its source. The card's copy reads what
/// they put there, where the CPU's would have read what was there before.
pub(super) fn overtaken(runs: &[&HostList]) -> u64 {
    let mut sources: Vec<(usize, usize)> = Vec::new();
    let mut n = 0;
    for list in runs {
        for step in &list.deferred().copies {
            match step {
                Step::Placed(p) if p.source.is_some() => join_ranges(&mut sources, [(p.src, p.src + p.len)]),
                &Step::Copy(dst, _, len) if touches(&sources, dst, dst + len) => n += 1,
                _ => {}
            }
        }
    }
    n
}

/// Whether a constant buffer of a descriptor table, or the source of a copy
/// into a texture, that lies in the destination of a copy at its place is
/// read by the card out of that destination's host copy, at its place in the
/// list (`VICTORY_PLACED_CONSTANTS=1`, with `VICTORY_CARD_STEPS=3`; off by
/// default).
///
/// The wait left with stage 3 at the fixed scene, 12 ms a frame: the title
/// copies 288 bytes on the card into a buffer of its own (out of memory that
/// flights write in place, at a new place each frame) and then draws with
/// that buffer as constants. The copy is done by the card at its place; the
/// constants were a fill of upload memory on the CPU at submission, when
/// title memory does not hold the copy's bytes yet (they come with the
/// landing), so the submission stood until the flights had landed. Here the
/// list copies the bytes on the card, out of the destination's host copy
/// into a buffer of its own that the slot shows: behind the copy, which is
/// the order the title asked for, and with nothing read on the CPU.
///
/// Only for memory a copy at its place wrote in the last two seconds
/// ([`DESTINATIONS`]): other constants keep their fill.
fn constants_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        super::card_steps::stage() >= 3
            && match std::env::var_os("VICTORY_PLACED_CONSTANTS") {
                Some(v) => v == "1",
                // On with [`super::card_steps::one_wait`] where the
                // launcher's stage 2 was raised.
                None => super::card_steps::one_wait() && std::env::var("VICTORY_CARD_STEPS").is_ok_and(|v| v == "2"),
            }
    })
}

/// The destinations of the last copies at their place: from, to, and when
/// (ms). A few a frame, most at the same places every frame.
static DESTINATIONS: Mutex<Vec<(usize, usize, u64)>> = Mutex::new(Vec::new());

/// How long a destination is remembered (ms).
const DESTINATION_MS: u64 = 2000;

/// Since the last frame-rate line: constants and texture sources read by the
/// card out of a copy at its place's destination ([`constants_on`]).
pub(super) static FROM_DESTINATION: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

fn destination_noted(dst: usize, len: usize) {
    if !constants_on() {
        return;
    }
    let now = now_ms();
    let mut all = DESTINATIONS.lock().unwrap_or_else(|e| e.into_inner());
    match all.iter_mut().find(|d| d.0 <= dst && dst + len <= d.1) {
        Some(d) => d.2 = now,
        None => {
            all.retain(|d| d.2 + DESTINATION_MS >= now);
            if all.len() < 256 {
                all.push((dst, dst + len, now));
            }
        }
    }
}

/// The host copy of `[src, src + len)` if all of it is in the destination of
/// a copy at its place of the last two seconds ([`constants_on`]).
fn destination(src: usize, len: usize) -> Option<std::sync::Arc<Shadow>> {
    if !constants_on() || len == 0 {
        return None;
    }
    let now = now_ms();
    let known = DESTINATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|d| d.0 <= src && src + len <= d.1 && d.2 + DESTINATION_MS >= now);
    if !known {
        return None;
    }
    crate::shadow::peek(src as u64, len as u64)
        .filter(|s| !crate::title_memory::backend().is_in_place(s) && s.offset_in(src as u64).is_some() && s.left(src as u64) >= len as u64)
}

/// Buffers [`HostList::place_constants`] copied constants into, of lists
/// that were reset since: for the next list ([`constants_back`]).
static CONSTANTS: Mutex<Vec<ID3D12Resource>> = Mutex::new(Vec::new());
/// The bytes of one, and the most kept.
const CONSTANTS_BYTES: u64 = 1 << 16;
const CONSTANTS_KEPT: usize = 256;

/// A list that held `buffers` for constants is reset (it has run, and what
/// it named may go): they are the next lists' to use.
pub(super) fn constants_back(buffers: Vec<ID3D12Resource>) {
    if buffers.is_empty() {
        return;
    }
    let mut kept = CONSTANTS.lock().unwrap_or_else(|e| e.into_inner());
    let room = CONSTANTS_KEPT.saturating_sub(kept.len());
    kept.extend(buffers.into_iter().take(room));
}

/// Everything recorded so far is done, and seen, before what follows.
///
/// # Safety
/// An open list.
pub(super) unsafe fn wait_for_all(host: &Host, list: &ID3D12GraphicsCommandList) {
    static ENHANCED: OnceLock<bool> = OnceLock::new();
    let enhanced = *ENHANCED.get_or_init(|| {
        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        // SAFETY: a feature structure of its size.
        let known = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut o).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        };
        known.is_ok() && o.EnhancedBarriersSupported.as_bool()
    });
    // SAFETY: the caller's.
    unsafe {
        if enhanced && let Ok(list) = list.cast::<ID3D12GraphicsCommandList7>() {
            let all = [D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            }];
            list.Barrier(&[D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 {
                    pGlobalBarriers: all.as_ptr(),
                },
            }]);
            return;
        }
        let alias = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    pResourceAfter: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        list.ResourceBarrier(&[alias, uav]);
    }
}

/// The host copy of `[src, src + len)` if shaders write it: what it holds at
/// a place in a list is not what title memory holds at submission.
fn shaders_own(src: usize, len: usize) -> Option<std::sync::Arc<Shadow>> {
    crate::shadow::peek(src as u64, len as u64).filter(|s| s.written() && !crate::title_memory::backend().is_in_place(s))
}

impl HostList {
    /// Copies `len` bytes of title memory at `src` to `dst`, at this place of
    /// the list (see the file). `false` if it is to be done at submission.
    pub(crate) fn place_copy(&self, dst: usize, src: usize, len: usize) -> bool {
        if !on() {
            return false;
        }
        let Some(host) = host() else {
            return false;
        };
        let Some(to) = crate::shadow::peek(dst as u64, len as u64) else {
            return false;
        };
        // A destination in place: only as the card's own copy into
        // driver-mapped unified memory ([`card_copies`]).
        let card_only = crate::title_memory::backend().is_in_place(&to);
        if card_only && !(card_copies() && crate::um::holds(dst, len) && to.offset_in(dst as u64).is_some() && to.left(dst as u64) >= len as u64) {
            return false;
        }
        let own = shaders_own(src, len);
        let source = if own.is_none() { in_place_source(src, len) } else { None };
        let scratch = match (&own, &source) {
            (Some(_), _) | (None, Some(_)) => None,
            (None, None) if len <= MOST => match self.scratch_at(len as u64) {
                Some(scratch) => Some(scratch),
                None => return false,
            },
            (None, None) => return false,
        };
        let at = to.offset(dst as u64);
        // What the title's CPU wrote around and under it so far goes first.
        if !card_only {
            crate::title_memory::backend().refresh(&to, self, dst as u64, len as u64);
        }
        // SAFETY (both): an open list; live buffers (the list holds the
        // copies and its scratch memory), ranges inside them.
        unsafe { wait_for_all(host, &self.list) };
        match (&own, &source, &scratch) {
            (Some(from), _, _) => {
                crate::title_memory::backend().refresh(from, self, src as u64, len as u64);
                let offset = from.offset(src as u64);
                if from.buffer.as_raw() == to.buffer.as_raw() {
                    let Some(between) = self.between(host, len as u64) else {
                        return false;
                    };
                    unsafe {
                        self.list.CopyBufferRegion(&between, 0, &from.buffer, offset, len as u64);
                        self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                        wait_for_all(host, &self.list);
                        self.list.CopyBufferRegion(&to.buffer, at, &between, 0, len as u64);
                    }
                } else {
                    unsafe { self.list.CopyBufferRegion(&to.buffer, at, &from.buffer, offset, len as u64) };
                }
                STATS[2].fetch_add(1, Ordering::Relaxed);
            }
            (None, Some(from), _) if card_only => {
                // Both are title memory in place, and their buffers may show
                // the same bytes (one buffer, or two over one heap): through
                // a buffer between.
                let Some(between) = self.between(host, len as u64) else {
                    return false;
                };
                unsafe {
                    self.list.CopyBufferRegion(&between, 0, &from.buffer, from.offset(src as u64), len as u64);
                    self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    wait_for_all(host, &self.list);
                    self.list.CopyBufferRegion(&to.buffer, at, &between, 0, len as u64);
                }
                STATS[4].fetch_add(1, Ordering::Relaxed);
            }
            (None, Some(from), _) => {
                // Title memory itself: what the flights ahead wrote there is
                // in it when this runs. (Never the destination's buffer: that
                // is a host copy, not memory in place.)
                unsafe { self.list.CopyBufferRegion(&to.buffer, at, &from.buffer, from.offset(src as u64), len as u64) };
                STATS[4].fetch_add(1, Ordering::Relaxed);
            }
            (None, None, Some((from, offset, _))) => unsafe {
                self.list.CopyBufferRegion(&to.buffer, at, from, *offset, len as u64);
            },
            (None, None, None) => return false,
        }
        unsafe { wait_for_all(host, &self.list) };
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(len as u64, Ordering::Relaxed);
        crate::title_memory::backend().gpu_writes(&to, self, dst as u64, len as u64);
        if card_only {
            CARD_ONLY[0].fetch_add(1, Ordering::Relaxed);
            CARD_ONLY[1].fetch_add(len as u64, Ordering::Relaxed);
        } else {
            destination_noted(dst, len);
        }
        let mut deferred = self.deferred();
        deferred.copies.push(Step::Placed(Placed {
            dst,
            src,
            len,
            shadow: to,
            from: scratch.map(|s| s.2 as usize),
            source,
            card_only,
        }));
        // (The card writes it: title memory is not written at submission.)
        if !card_only {
            deferred.title_written();
        }
        self.changed_something();
        true
    }

    /// For a copy of `[src, src + len)` into a texture: a buffer (readable by
    /// copies) that holds what shaders wrote there, at this place of the list.
    /// `None` where shaders do not write it.
    pub(crate) fn place_source(&self, src: usize, len: usize) -> Option<ID3D12Resource> {
        if !on() {
            return None;
        }
        let host = host()?;
        let from = match shaders_own(src, len) {
            Some(from) => from,
            None => {
                let from = destination(src, len)?;
                FROM_DESTINATION[1].fetch_add(1, Ordering::Relaxed);
                from
            }
        };
        let between = self.between(host, len as u64)?;
        crate::title_memory::backend().refresh(&from, self, src as u64, len as u64);
        STATS[3].fetch_add(1, Ordering::Relaxed);
        // SAFETY: an open list; live buffers, ranges inside them.
        unsafe {
            wait_for_all(host, &self.list);
            self.list.CopyBufferRegion(&between, 0, &from.buffer, from.offset(src as u64), len as u64);
            self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            wait_for_all(host, &self.list);
        }
        Some(between)
    }

    /// For constants of a descriptor table at `[src, src + len)`: a buffer of
    /// this recording's that holds, at this place of the list, what the host
    /// copy of a copy at its place's destination holds there
    /// ([`constants_on`]), readable as constants from its beginning. `None`:
    /// the bytes are not such a destination's (the caller fills upload memory
    /// at submission, as before).
    pub(crate) fn place_constants(&self, src: usize, len: usize) -> Option<ID3D12Resource> {
        if !on() {
            return None;
        }
        let from = destination(src, len)?;
        // The same bytes asked for again with no write of title memory
        // between (some eighty draws a frame name one such buffer).
        if let Some(known) = self.deferred().placed_constants.get(&(src, len)) {
            return Some(known.clone());
        }
        let host = host()?;
        // One that an earlier list has done with, if there is one: a new
        // buffer waits for its mapping (`crate::host::mapped`), some fifteen
        // times a frame on the thread that translates the frame's longest
        // list, 22 ms of it.
        let pooled = if len <= CONSTANTS_BYTES as usize { CONSTANTS.lock().unwrap_or_else(|e| e.into_inner()).pop() } else { None };
        let again = pooled.is_some();
        let between = match pooled {
            Some(buffer) => buffer,
            None if len <= CONSTANTS_BYTES as usize => {
                let buffer = host.uav_buffer(CONSTANTS_BYTES)?;
                name(&buffer, || "constants out of a copy at its place".into());
                buffer
            }
            None => self.between(host, (len as u64).next_multiple_of(256))?,
        };
        {
            let mut deferred = self.deferred();
            deferred.placed_constants.insert((src, len), between.clone());
            if len <= CONSTANTS_BYTES as usize {
                deferred.placed_buffers.push(between.clone());
            }
        }
        crate::title_memory::backend().refresh(&from, self, src as u64, len as u64);
        FROM_DESTINATION[0].fetch_add(1, Ordering::Relaxed);
        // SAFETY: an open list; live buffers, ranges inside them (the buffer
        // between is of 64 KiB or more; past the bytes copied it holds zeros
        // or an earlier list's constants, which no shader reads past its
        // own).
        unsafe {
            if again {
                // As the list before left it.
                self.list.ResourceBarrier(&[transition(
                    &between,
                    D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
            }
            wait_for_all(host, &self.list);
            self.list.CopyBufferRegion(&between, 0, &from.buffer, from.offset(src as u64), len as u64);
            self.list.ResourceBarrier(&[transition(
                &between,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
            )]);
            wait_for_all(host, &self.list);
        }
        Some(between)
    }

    /// A buffer on the card for this recording alone.
    fn between(&self, host: &Host, len: u64) -> Option<ID3D12Resource> {
        let buffer = host.uav_buffer(len.next_multiple_of(1 << 16))?;
        name(&buffer, || "bytes between copies".into());
        self.keep(&buffer);
        Some(buffer)
    }
}

#[cfg(test)]
mod tests {
    /// What copies with two sides cost to make (ignored: a measurement for
    /// `VICTORY_CARD_ALL`): buffers of 64 KiB on the card and in the PC's
    /// memory.
    #[test]
    #[ignore]
    fn small_buffers_cost() {
        let Some(host) = super::host() else {
            return;
        };
        const N: usize = 1000;
        let used = || host.video_memory().map_or(0, |m| m[1] >> 20);
        let before = used();
        let t = std::time::Instant::now();
        let card: Vec<_> = (0..N).map(|_| host.uav_buffer(1 << 16)).collect();
        let card_us = t.elapsed().as_micros() as f64 / N as f64;
        let after = used();
        let t = std::time::Instant::now();
        let pc: Vec<_> = (0..N).map(|_| host.shared_buffer(1 << 16)).collect();
        let pc_us = t.elapsed().as_micros() as f64 / N as f64;
        println!(
            "{N} buffers of 64 KiB: on the card {card_us:.0} us each, {} MB of its memory; in the PC's memory {pc_us:.0} us each",
            after.saturating_sub(before)
        );
        drop((card, pc));
    }
}
