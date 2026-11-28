//! Frame generation, as the performance overlay shows it
//! (`victory_settings::graph`): whoever runs frame generation says the
//! multiplier it uses, and whoever presents frames to the screen counts
//! them (rendered and generated). Nothing here depends on how frames are
//! generated.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static MULTIPLIER: AtomicU32 = AtomicU32::new(0);
static SHOWN: AtomicU64 = AtomicU64::new(0);

/// Frame generation is off (`0`) or shows `multiplier` frames (1 to 4) for
/// each one rendered.
#[allow(dead_code)]
pub(crate) fn set_frame_generation(multiplier: u32) {
    MULTIPLIER.store(multiplier.min(4), Ordering::Relaxed);
}

/// `n` more frames were presented to the screen, rendered and generated.
#[allow(dead_code)]
pub(crate) fn note_shown_frames(n: u64) {
    SHOWN.fetch_add(n, Ordering::Relaxed);
}

/// The multiplier (0: off).
pub(crate) fn multiplier() -> u32 {
    MULTIPLIER.load(Ordering::Relaxed)
}

/// Frames counted by [`note_shown_frames`] so far (0: none counted yet).
pub(crate) fn shown() -> u64 {
    SHOWN.load(Ordering::Relaxed)
}
