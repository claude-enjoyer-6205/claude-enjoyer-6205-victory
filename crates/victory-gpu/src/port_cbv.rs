//! Renderer port #5: the title's constant buffers read by the card where the
//! title has them (`VICTORY_PORT_CBV=1`, off by default; read in [`on`]).
//!
//! What the console allows: a constant buffer anywhere on 16 bytes. What
//! D3D12 asks: a constant buffer view on 256. So the layer made every
//! constant buffer a draw's tables name afresh at each submission: a copy of
//! its bytes (out of title memory, on the CPU) into upload memory of its own
//! on 256, and a view of that ([`crate::draw`]'s tables, `defer_constants`):
//! ~23,000 a frame of the city, ~9 MB, and as many steps of the submitting
//! thread. With renderer port 1 (`VICTORY_PORT_CONSTANTS=1`) the memory they
//! are copied out of is the card's to read in place already.
//!
//! What is done here instead: shaders are translated to read constant buffers
//! as raw bytes (`victory_shader::emit::constants_raw`): a table's through
//! the raw twin of its slot, a root one as a root SRV. A raw view starts on 16
//! bytes, a root SRV on 4. So a constant buffer of a table in title memory in
//! place is a raw view of the title's bytes, made in the twin of its slot,
//! and nothing is copied or done at submission; a root one is bound at its
//! address as root SRVs are. Constant buffers anywhere else are copied as
//! before (the twin of their slot is a raw view of the copy, as it was).
//! The twin of a title slot that holds a constant buffer view is a raw view
//! of its bytes too (it was a constant buffer view: a raw read through one
//! on AMD has no end).
//!
//! What it assumes: what the card reads of a constant buffer at a draw is
//! what the title's CPU wrote before it submitted, as for every other title
//! buffer in place (renderer port 1): before, the copy at submission was
//! taken then whatever the title wrote after. The title does not wait on its
//! fences before it writes its ring of constants again (no fence wait in the
//! fence line); with submissions sent ahead the card ran frame N while the
//! title wrote frame N + 2 over the same ring, and skinned meshes stretched
//! across the screen. What holds the title back now is
//! `crate::host::lead`: while title memory is in place, a present returns
//! once the card has run the frame before, as copies had it prepared.
//!
//! The views (`descriptor::host::constant_raw_at`, `constant_twinned`): the
//! offset is the title address's in the placed buffer (its bias included),
//! on 16 bytes or the bytes are copied as before. The bytes viewed end where
//! the title's view does ([`view_bytes`], `VICTORY_PORT_CBV_EXACT`): the
//! console's buffer descriptor holds the view's size, and its loads past it
//! give 0. They were the size rounded up to 256, as the copies' views have,
//! and in place that is the title's next bytes: the ring of constants may
//! pack its allocations on 16 bytes (sizes below 16 KiB are kept to the
//! byte, `descriptor::constant_words`), so what a shader read past the end
//! of its constants was another draw's, where the console reads 0. The
//! likely cause of bloom and lens glare blown out around lights with ports
//! 1 and 5 (a kernel's weights or a flare's terms read past their count),
//! not yet confirmed by a run. A copy did not show that: it holds the
//! view's bytes alone, and the rest of its 256 is whatever the list's upload
//! chunk held there (zeros in a fresh chunk).
//!
//! Root constant buffers (read as root SRVs, `crate::draw`) are given where
//! they are when on 16 bytes; else, or with `VICTORY_PORT_CBV_ROOT=0`, their
//! bytes are copied at submission as before (64 KiB, a root view has no
//! size) and the root SRV is a raw view of the copy. They read zeros there
//! before.
//!
//! The frame line counts each kind ([`Class`]); a kind that falls back to
//! copies says so once.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether renderer port #5 is on: the shaders' side
/// (`victory_shader::emit::constants_raw`) and the host's views follow the
/// same switch.
pub(crate) fn on() -> bool {
    victory_shader::emit::constants_raw()
}

/// Whether a table's constant buffer in title memory in place is given to the
/// card where it is (on with the port; `VICTORY_PORT_CBV_PLACE=0`: copied as
/// before, and read through the raw twin all the same). With
/// `VICTORY_AB=<s>,VICTORY_PORT_CBV_PLACE` (diagnostics builds) on and off
/// while the title runs: both sides measured in one run.
pub(crate) fn in_place_on() -> bool {
    on() && crate::toggled!("VICTORY_PORT_CBV_PLACE")
}

/// `VICTORY_PORT_CBV_EXACT` (on unless `0`): the raw views constant buffers
/// are read through end at the title's size ([`view_bytes`]), as the
/// console's descriptor does; `0`: at the size rounded up to 256, as before.
pub(crate) fn exact() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PORT_CBV_EXACT").is_none_or(|v| v != "0"))
}

/// `VICTORY_PORT_CBV_ROOT` (on unless `0`): a root constant buffer on 16
/// bytes is read where it is; `0`: every root constant buffer is copied at
/// submission, as before the port, and read through a raw view of the copy.
pub(crate) fn root_in_place() -> bool {
    on() && crate::toggled!("VICTORY_PORT_CBV_ROOT")
}

/// The most a constant buffer view shows: what a shader can index.
const LARGEST: u32 = 64 << 10;

/// The bytes of the raw view a constant buffer of the title's `size` is read
/// through, before the end of the buffer cuts it: the size itself on 4
/// bytes ([`exact`]; the console's loads past it give 0, and so do a raw
/// view's), else whole 256s as a constant buffer view has. At most 64 KiB.
pub(crate) fn view_bytes(size: u32) -> u32 {
    bytes_for(size, on() && exact())
}

/// [`view_bytes`], `exact` or not.
fn bytes_for(size: u32, exact: bool) -> u32 {
    let size = size.min(LARGEST);
    if exact { size.next_multiple_of(4) } else { size.next_multiple_of(256) }
}

/// What port 5 did with a constant buffer, for the frame line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Class {
    /// A table's, in place, on 256 bytes (its slot a constant buffer view too).
    TableOn256,
    /// A table's, in place, on 16 bytes only (its slot a null constant
    /// buffer view: only the twin shows it).
    TableOn16,
    /// A table's, copied: not in title memory in place.
    CopiedNotInPlace,
    /// A table's, copied: in place but not on 16 bytes.
    CopiedNot16,
    /// A table's, copied: no raw twin for its slot, or nothing to show.
    CopiedNoTwin,
    /// A title slot's constant buffer view with a raw twin.
    SlotTwin,
    /// A root one, in place.
    RootInPlace,
    /// A root one, copied: `VICTORY_PORT_CBV_ROOT=0`.
    RootCopied,
    /// A root one, copied: not on 16 bytes (it read zeros before).
    RootCopiedNot16,
    /// A root one with no host copy or memory in place: zeros.
    RootNothing,
}

const CLASSES: usize = 10;

impl Class {
    fn name(self) -> &'static str {
        match self {
            Class::TableOn256 => "a table's constant buffer in place on 256 bytes",
            Class::TableOn16 => "a table's constant buffer in place on 16 bytes only",
            Class::CopiedNotInPlace => "a table's constant buffer not in place: copied",
            Class::CopiedNot16 => "a table's constant buffer in place but not on 16 bytes: copied",
            Class::CopiedNoTwin => "a table's constant buffer without a raw twin or bytes: copied",
            Class::SlotTwin => "a title slot's constant buffer with a raw twin",
            Class::RootInPlace => "a root constant buffer in place",
            Class::RootCopied => "a root constant buffer copied (VICTORY_PORT_CBV_ROOT=0)",
            Class::RootCopiedNot16 => "a root constant buffer not on 16 bytes: copied (it read zeros before)",
            Class::RootNothing => "a root constant buffer with nothing of the host's behind it: reads zeros",
        }
    }

    /// Whether it falls back from in place to something else (said once).
    fn fallback(self) -> bool {
        matches!(self, Class::CopiedNot16 | Class::CopiedNoTwin | Class::RootCopiedNot16 | Class::RootNothing)
    }
}

/// Since the last line: constant buffers by [`Class`]; then the bytes given
/// in place (tables'), and those of them whose view the title's size cut
/// short of 256 ([`view_bytes`]).
static STATS: [AtomicU64; CLASSES + 2] = [const { AtomicU64::new(0) }; CLASSES + 2];
/// Which fallback classes were said.
static SAID: AtomicU64 = AtomicU64::new(0);

/// A constant buffer went as `class`.
pub(crate) fn count(class: Class) {
    STATS[class as usize].fetch_add(1, Relaxed);
    if class.fallback() && SAID.fetch_or(1 << class as u32, Relaxed) & 1 << class as u32 == 0 {
        tracing::info!("renderer port 5: {} (said once)", class.name());
    }
}

/// A table's constant buffer of `size` bytes was given in place as `class`.
pub(crate) fn in_place(class: Class, size: u32) {
    count(class);
    STATS[CLASSES].fetch_add(u64::from(size), Relaxed);
    if !size.is_multiple_of(256) {
        STATS[CLASSES + 1].fetch_add(1, Relaxed);
    }
}

/// Whether a constant buffer at host address `gpu` can be a raw view of
/// those bytes: on 16 bytes.
pub(crate) fn raw_ok(gpu: u64) -> bool {
    gpu.is_multiple_of(16)
}

/// For the frame-rate line.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames.max(1e-9)).collect();
    let c = |class: Class| s[class as usize];
    tracing::info!(
        "renderer port 5 (VICTORY_PORT_CBV=1) per frame: tables' constant buffers in place {:.0} on 256 bytes, {:.0} on 16 only \
         ({:.1} KB not copied; {:.0} of a size not of whole 256s, views {}); copied as before: {:.0} not in place, {:.0} not on 16 bytes, \
         {:.0} no twin; {:.0} title slots' with a raw twin; root ones: {:.0} in place, {:.0} copied by the switch, {:.0} copied not on 16, \
         {:.0} with nothing behind",
        c(Class::TableOn256),
        c(Class::TableOn16),
        s[CLASSES] / 1024.0,
        s[CLASSES + 1],
        if exact() { "end at the title's size (VICTORY_PORT_CBV_EXACT)" } else { "of whole 256s" },
        c(Class::CopiedNotInPlace),
        c(Class::CopiedNot16),
        c(Class::CopiedNoTwin),
        c(Class::SlotTwin),
        c(Class::RootInPlace),
        c(Class::RootCopied),
        c(Class::RootCopiedNot16),
        c(Class::RootNothing),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_views_need_sixteen_bytes() {
        assert!(raw_ok(0x3500_0010));
        assert!(raw_ok(0x3500_0100));
        assert!(!raw_ok(0x3500_0008));
        assert!(!raw_ok(0x3500_0004));
    }

    #[test]
    fn exact_views_end_at_the_titles_size() {
        assert_eq!(bytes_for(48, true), 48);
        assert_eq!(bytes_for(50, true), 52);
        assert_eq!(bytes_for(48, false), 256);
        assert_eq!(bytes_for(512, true), 512);
        assert_eq!(bytes_for(1 << 20, true), 64 << 10);
        assert_eq!(bytes_for(1 << 20, false), 64 << 10);
        assert_eq!(bytes_for(0, true), 0);
    }
}
