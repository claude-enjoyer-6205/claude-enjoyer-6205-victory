//! How many submissions went to the card, for the frame-rate line: the
//! title's parts given to the host, the flights (fence signals) they went
//! in, and the `ExecuteCommandLists` calls of those flights and of our own.

use std::sync::atomic::AtomicU64;

use super::*;

/// Since the last frame-rate line: parts of the title's submissions given to
/// the host; flights they went in; `ExecuteCommandLists` calls of those
/// flights; of the host's queue's other calls, those of our present copies
/// sent ahead and of synchronous submissions; the sends of copies in the
/// card's memory ahead of a submission; flights of more than one part; the
/// sends that went in the submission's own call instead
/// (`VICTORY_CARD_SEND_ONE_EXECUTE`); ranges joined into others across gaps
/// and the bytes of those gaps (`VICTORY_CARD_SEND_JOIN`).
static STATS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
const PARTS: usize = 0;
const FLIGHTS: usize = 1;
const CALLS: usize = 2;
const OWN: usize = 3;
const SYNC: usize = 4;
const CARD_UP: usize = 5;
const GROUPS: usize = 6;
const CARD_UP_DEFERRED: usize = 7;
const CARD_JOINED: usize = 8;
const CARD_GAP_BYTES: usize = 9;

fn add(stat: usize, n: u64) {
    STATS[stat].fetch_add(n, Ordering::Relaxed);
}

/// A flight of the title's of `parts` parts went in `calls` calls.
pub(super) fn sent(parts: usize, calls: usize) {
    add(PARTS, parts as u64);
    add(FLIGHTS, 1);
    add(CALLS, calls as u64);
    if parts > 1 {
        add(GROUPS, 1);
    }
}

/// A present's copy of ours went as a flight.
pub(super) fn own_sent() {
    add(OWN, 1);
}

/// A synchronous submission went in `calls` calls.
pub(super) fn sync_sent(calls: usize) {
    add(SYNC, calls as u64);
}

/// The changes to copies in the card's memory went ahead of a submission,
/// in a call of their own.
pub(super) fn card_up_sent() {
    add(CARD_UP, 1);
}

/// The changes to copies in the card's memory went in front of the
/// submission's lists, in its own call (`VICTORY_CARD_SEND_ONE_EXECUTE`).
pub(super) fn card_up_deferred() {
    add(CARD_UP_DEFERRED, 1);
}

/// `ranges` ranges sent up to copies in the card's memory were joined into
/// others, with `bytes` bytes between them (`VICTORY_CARD_SEND_JOIN`).
pub(super) fn card_up_joined(ranges: u64, bytes: u64) {
    add(CARD_JOINED, ranges);
    add(CARD_GAP_BYTES, bytes);
}

/// For the frame-rate line: submissions per frame.
pub(super) fn log(frames: f64) {
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    tracing::info!(
        "submissions per frame: the title's {:.1} parts went to the host as {:.1} flights (fence signals) in {:.1} \
         ExecuteCommandLists calls; {:.1} flights of more than one part, {:.1} parts prepared with another; besides, {:.1} \
         calls of present copies sent ahead, {:.1} of synchronous submissions, {:.1} sends to copies in the card's memory \
         ({:.1} more went in their submission's call, VICTORY_CARD_SEND_ONE_EXECUTE; {:.0} ranges joined into others \
         across {:.2} MB of gaps, VICTORY_CARD_SEND_JOIN)",
        s[PARTS],
        s[FLIGHTS],
        s[CALLS],
        s[GROUPS],
        (s[PARTS] - s[FLIGHTS]).max(0.0),
        s[OWN],
        s[SYNC],
        s[CARD_UP],
        s[CARD_UP_DEFERRED],
        s[CARD_JOINED],
        s[CARD_GAP_BYTES] / 1e6,
    );
}
