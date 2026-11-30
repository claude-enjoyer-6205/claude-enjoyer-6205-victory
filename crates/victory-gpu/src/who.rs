//! Which host copies of title memory the copying is for
//! (`VICTORY_COPY_WHO=1`; off by default): with the frame-rate line, the
//! copies that cost most since the last one, each by the title memory it
//! holds (start and length), with what went into it and came out of it per
//! frame.
//!
//! The frame-rate line and the lines around it give sums over all copies
//! ("copies 9.4 ms 46 MB", "copying back 21 ms 1.0 MB", "11,228 pieces
//! compared on the card, 102 of them fetched"). Where the card does not
//! read title memory in place those sums are most of the frame, and what to
//! do about a copy depends on which one it is: memory the title's CPU
//! writes every frame and shaders only read, memory shaders write and only
//! shaders read again, or memory shaders write and the title's CPU reads.
//!
//! Counted per copy:
//! - `refreshed`: bytes of title memory copied into it at submissions;
//! - `up`: bytes (and ranges) of those sent to its side in the card's
//!   memory;
//! - `declared`: bytes submissions declared as written by shaders;
//! - `left`: of those, bytes left on the card (`VICTORY_WC_NO_BACK`);
//! - `compared`: 64 KiB pieces the card hashed after flights; `looked`:
//!   bytes the CPU compared with a snapshot (copies in the PC's memory);
//! - `flagged`: pieces that differed, and `down` their bytes brought down;
//! - `new`: bytes that went into title memory, differing from what the
//!   title had.
//!
//! A copy with `declared` and no `new` is written by shaders with what it
//! held; one with `new` and no `refreshed` is written by shaders alone.
//! Whether the title's CPU reads what came back is not seen here.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub(crate) const REFRESHED: usize = 0;
pub(crate) const UP: usize = 1;
pub(crate) const UP_RANGES: usize = 2;
pub(crate) const DECLARED: usize = 3;
pub(crate) const LEFT: usize = 4;
pub(crate) const COMPARED: usize = 5;
pub(crate) const LOOKED: usize = 6;
pub(crate) const FLAGGED: usize = 7;
pub(crate) const DOWN: usize = 8;
pub(crate) const NEW: usize = 9;
const COUNT: usize = 10;

/// A copy's kind: bit 0 a side in the card's memory, bit 1 write-combined
/// title memory, bit 2 a window outside buffers.
pub(crate) const CARD: u8 = 1;
pub(crate) const WC: u8 = 2;
pub(crate) const WINDOW: u8 = 4;

/// Whether the copies are counted.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COPY_WHO").is_some_and(|v| v == "1"))
}

/// By start and length of title memory: the kind, and the counts since the
/// last line.
static ALL: Mutex<Option<HashMap<(u64, u64), (u8, [u64; COUNT])>>> = Mutex::new(None);

/// `n` more of `what` for the copy of `[start, start + len)`.
pub(crate) fn add(start: u64, len: u64, kind: u8, what: usize, n: u64) {
    if n == 0 {
        return;
    }
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    let entry = all.get_or_insert_with(HashMap::new).entry((start, len)).or_insert((kind, [0; COUNT]));
    entry.0 |= kind;
    entry.1[what] += n;
}

/// With the frame-rate line: the copies that cost most, per frame.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let Some(all) = ALL.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let mut rows: Vec<((u64, u64), (u8, [u64; COUNT]))> = all.into_iter().collect();
    // What a copy costs, roughly, in bytes moved or looked at: a piece
    // hashed on the card is cheap beside one brought down.
    let weight = |c: &[u64; COUNT]| c[REFRESHED] + c[UP] + c[LOOKED] + c[COMPARED] * 4096 + c[DOWN] * 8 + c[UP_RANGES] * 256;
    rows.sort_by_key(|r| std::cmp::Reverse(weight(&r.1.1)));
    let mut sums = [0u64; COUNT];
    for (_, (_, c)) in &rows {
        for (sum, n) in sums.iter_mut().zip(c) {
            *sum += n;
        }
    }
    let kb = |n: u64| n as f64 / 1024.0 / frames;
    let per = |n: u64| n as f64 / frames;
    let line = |c: &[u64; COUNT]| {
        format!(
            "refreshed {:.0} KB, up {:.0} KB in {:.0} ranges, declared {:.0} KB (left on the card {:.0} KB), compared {:.0} pieces, \
             looked through {:.0} KB, flagged {:.1} pieces ({:.0} KB down), new {:.1} KB",
            kb(c[REFRESHED]),
            kb(c[UP]),
            per(c[UP_RANGES]),
            kb(c[DECLARED]),
            kb(c[LEFT]),
            per(c[COMPARED]),
            kb(c[LOOKED]),
            per(c[FLAGGED]),
            kb(c[DOWN]),
            kb(c[NEW])
        )
    };
    tracing::info!("copies by cost per frame (VICTORY_COPY_WHO=1): {} copies touched; all of them: {}", rows.len(), line(&sums));
    for ((start, len), (kind, c)) in rows.iter().take(24) {
        tracing::info!(
            "copy who: {start:#x}+{len:#x} [{}{}{}]: {}",
            if kind & CARD != 0 { "card" } else { "pc" },
            if kind & WC != 0 { " wc" } else { "" },
            if kind & WINDOW != 0 { " window" } else { "" },
            line(c)
        );
    }
}
