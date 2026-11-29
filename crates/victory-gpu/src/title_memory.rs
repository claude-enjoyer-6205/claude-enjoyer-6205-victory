//! The title memory backend: one boundary for everything the runtime does
//! to give the card title memory (Stage 6 of `docs/in-place-plan.md`; the
//! design, every method and its call sites in
//! `docs/title-memory-backend.md`).
//!
//! [`Copies`] is today's runtime, unchanged: host copies of title buffers
//! and windows, write watch and guards, refreshes, copy-back, landing,
//! relay, card steps and texture staging, with the in-place islands it
//! already has (the page pool through `VICTORY_UMA`, renderer port 1, the
//! GPU arena, the page list). Each method calls the function that answered
//! before. A second backend, `InPlace`, is to answer from the in-place
//! tables alone, so that with it the copy stack is never reached; it is not
//! written yet, and [`backend`] always gives [`Copies`].
//!
//! Only methods with a caller exist; the doc lists those still to come.

use std::sync::Arc;

use crate::host::HostList;
use crate::host::diet::InPlace;
use crate::inplace::Placed;
use crate::inplace::reach::{Away, Reach};
use crate::shadow::Shadow;

/// What the runtime asks of title memory for the card.
pub(crate) trait TitleMemory: Sync {
    /// Whether anything of title memory is in place now, so that the card
    /// reads it when it runs rather than when a submission is prepared
    /// (the present lead, `crate::host::lead`, and what relies on it).
    fn any_in_place(&self) -> bool;

    /// Whether `shadow` is title memory itself rather than a copy of it.
    fn is_in_place(&self, shadow: &Shadow) -> bool;

    /// `[at, at + len)` in place now, as a buffer and an offset in it, if it
    /// is (making nothing new but a unified-memory window over a section
    /// run).
    fn in_place_at(&self, at: usize, len: usize) -> Option<InPlace>;

    /// `[at, at + len)` for a reader that takes a page list (the GPU untile),
    /// if the card can read all of it in place now.
    fn card_range(&self, at: usize, len: usize) -> Result<Reach, Away>;

    /// Title memory `[start, start + len)` in place for a title buffer or
    /// (`window`) a window outside buffers, if it can be; `None` leaves the
    /// caller to make a copy. `own`: memory other than renderer port 1's
    /// may be placed too (not for the big buffers kept on the card).
    fn place(&self, start: u64, len: u64, window: bool, own: bool) -> Option<Placed>;

    /// `[address, address + len)` of `shadow` is up to date when `list` is
    /// submitted, and `list` keeps `shadow` alive until it is reset.
    fn refresh(&self, shadow: &Arc<Shadow>, list: &HostList, address: u64, len: u64);

    /// Shaders of `list` may write `[address, address + len)` of `shadow`:
    /// declared to the texture events, and to the flights where the CPU
    /// must not read it before the card has written it. Call after
    /// [`TitleMemory::refresh`].
    fn gpu_writes(&self, shadow: &Arc<Shadow>, list: &HostList, address: u64, len: u64);
}

/// Today's runtime: copies, with what it already keeps in place.
pub(crate) struct Copies;

static COPIES: Copies = Copies;

/// The backend in use. Always [`Copies`] until `InPlace` exists.
pub(crate) fn backend() -> &'static dyn TitleMemory {
    &COPIES
}

impl TitleMemory for Copies {
    fn any_in_place(&self) -> bool {
        crate::inplace::any()
    }

    fn is_in_place(&self, shadow: &Shadow) -> bool {
        shadow.in_place()
    }

    fn in_place_at(&self, at: usize, len: usize) -> Option<InPlace> {
        crate::host::diet::in_place_at(at, len)
    }

    fn card_range(&self, at: usize, len: usize) -> Result<Reach, Away> {
        crate::inplace::reach::card_range(at, len)
    }

    fn place(&self, start: u64, len: u64, window: bool, own: bool) -> Option<Placed> {
        // Driver-mapped unified memory (`VICTORY_UNIFIED=1`, `crate::um`)
        // first, as VIctory-xmem's `shadow.rs` asks it: the title's memory
        // is the driver's own there, big or not.
        if let Some(placed) = crate::um::place_for(start, len, window) {
            return Some(placed);
        }
        // Renderer port 1 (`VICTORY_PORT_CONSTANTS=1`) first, big or not.
        if let Some(placed) = crate::port::place_for(start, len, window) {
            return Some(placed);
        }
        if own { crate::inplace::place_for(start, len, window) } else { None }
    }

    fn refresh(&self, shadow: &Arc<Shadow>, list: &HostList, address: u64, len: u64) {
        shadow.refresh(list, address, len);
    }

    fn gpu_writes(&self, shadow: &Arc<Shadow>, list: &HostList, address: u64, len: u64) {
        shadow.gpu_writes(list, address, len);
    }
}
