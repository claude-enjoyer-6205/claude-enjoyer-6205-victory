//! Texture contents the title writes itself (decision 0007, "Texture
//! memory"): streamed pages, layout-library copies, movie frames, glyph
//! atlases. Such a texture lives in console memory in its tiled layout;
//! before a submission samples its host copy, the memory is detiled into a
//! staging buffer when its content changed, and the staging buffer is
//! copied into the host texture.
//!
//! "Changed" means a page of the memory was written since the last detiling
//! ([`crate::watch`]), in write-watched memory; in physical-page views,
//! which cannot be watched, a content hash of the whole memory at every
//! submission that samples it.
//!
//! shortcut: a change detiles the whole texture, not the pages written.
//! Only textures read through descriptor tables are brought up to date
//! (directly indexed views are not known per draw); plane 0 is uploaded
//! (every mip and array slice), depth and stencil planes are not.

pub(crate) mod ahead;
pub(crate) mod events;
pub(crate) mod untile;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::{HostList, host};
use crate::object::This;

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// A texture's upload state: the staging buffer laid out as the host
/// texture's subresources, and what was last detiled.
pub(crate) struct Staging {
    /// A buffer of its own, or the block [`Staging::piece`] is part of;
    /// `None`: the texture is untiled on the card from title memory in
    /// place ([`untile`]), into scratch of `untile_bytes`.
    buffer: Option<ID3D12Resource>,
    untile_bytes: u64,
    /// Where the change events stood at its last check, and whether they
    /// announced anything then ([`events`]).
    events_seen: std::sync::atomic::AtomicU64,
    events_graced: std::sync::atomic::AtomicBool,
    /// Where in `buffer` it begins (the footprints count from there).
    base: u64,
    /// Back in the pool with the last list that names it.
    _piece: Option<crate::pool::StagingPiece>,
    /// Its bytes.
    #[cfg(feature = "diagnostics")]
    size: u64,
    data: *mut u8,
    footprints: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    layout: victory_formats::texture::Layout,
    /// Mips per array slice, of the title's texture.
    mips: u32,
    /// The first of them that is read and uploaded
    /// (`crate::resource::held_only`), the one the host copy begins at, and
    /// the bytes of title memory read.
    first: u32,
    level0: u32,
    read: usize,
    /// Which host copy it uploads into, and what that is told to hold.
    serial: u64,
    holds: Arc<crate::resource::Holds>,
    /// Made by the pass over textures picked by index, for one upload
    /// ([`once`]): read when the list is submitted, and never looked at again.
    once: std::sync::atomic::AtomicBool,
    /// The staging buffer's bytes (counted in `STAGED` while it lives).
    bytes: u64,
    memory: *const u8,
    last: Mutex<Last>,
    /// Whether the staging buffer was detiled since a submitted list last
    /// uploaded it, and whether one has uploaded it at all: a list records
    /// the upload only then. (Every list that sampled a title texture
    /// uploaded all of it again, changed or not: 5,411 subresource copies
    /// of 1,120 textures in one frame of run 18.)
    dirty: std::sync::atomic::AtomicBool,
    uploaded: std::sync::atomic::AtomicBool,
    /// The title texture it is of.
    of: usize,
    /// A list left its upload to the prelude of its submission
    /// ([`own_uploads_late`]): uploaded there whatever the check finds.
    late: std::sync::atomic::AtomicBool,
    /// When a list last recorded a use of it (`crate::host::moment`).
    used: std::sync::atomic::AtomicU64,
    /// How many bytes of the texture's memory were mapped when a list last
    /// recorded an upload of it ([`fill_unlocked`]; 0: not asked).
    expected: std::sync::atomic::AtomicU64,
    /// Levels on demand (`crate::tiles`): the texture's host copy was made
    /// without memory of its own when the staging buffer was made.
    on_demand: bool,
    /// For such a texture: the levels that were the title's at the last
    /// detiling (a bit a level; the staging buffer holds zeros for the
    /// others), and what that was judged by ([`Staging::judgement`]).
    detiled: std::sync::atomic::AtomicU32,
    judged: [std::sync::atomic::AtomicU64; 2],
    /// For such a texture: when an upload last left a held level without
    /// tiles (`crate::host::moment`, never 0; 0: none did). The upload is
    /// recorded again about a second later if the card has room by then
    /// ([`upload`]).
    waiting: std::sync::atomic::AtomicU64,
    /// Recorded for a one-shot decoration bake (`BAKING`): submission-time
    /// refresh must wait for title memory to stop remapping
    /// (`title_memory_reading`) instead of taking `no_wait()` /
    /// `refresh_unlocked()` or the 30-frame partial-read throttle.
    exact: std::sync::atomic::AtomicBool,
}

/// What a texture's staging buffer holds: the hash of the memory detiled
/// (memory not watched), or the write-watch asking it was detiled after.
#[derive(Default)]
struct Last {
    hash: Option<Digest>,
    asked: u64,
    /// A conversion ran to its end: the staging buffer holds a whole
    /// picture that can be copied. (Not so one never filled, of a texture
    /// none of whose pages were there.)
    converted: bool,
    /// The frame a partly mapped texture was last read in.
    partial: Option<u64>,
    /// The last read of a partly mapped texture found nothing but zeros: it
    /// is the one a streaming arrival changes next, so it is looked at again
    /// in a frame or two rather than after thirty ([`partial_every`];
    /// DoubleGhosty c34104617: character skins stayed black for seconds on
    /// an 8 GB card).
    zero: bool,
    /// The texture was found all mapped by a look without the lock
    /// ([`seq_partial`]), and not partly mapped since: not looked at so
    /// again (it is read in place under the lock).
    all_mapped: bool,
    /// Until this frame a guarded texture is hashed at every check: its
    /// first checks, and after the hash found a change the guard had not
    /// seen ([`hot_textures`]). 0: not checked under the guard yet.
    hot_until: u64,
    /// Change detection by events (`VICTORY_TEXTURE_EVENTS=1`).
    events: ByEvents,
}

impl Last {
    /// Whether nothing was written since the staging buffer was last filled
    /// whole, by the write watch's answer `written`.
    fn unwritten(&self, written: &[(usize, u64)]) -> bool {
        self.converted && self.asked != 0 && written.iter().all(|&(_, w)| w <= self.asked)
    }

    /// Fills the staging buffer by `convert` from memory whose digest is
    /// `hash` (`None`: write-watched memory, which has none and is
    /// converted whenever it is due), unless it holds that already. True if
    /// this made a new whole picture. The digest is kept only then: a
    /// conversion that stopped at a later level read as done at the next
    /// refresh, the memory being as it was, and its levels stayed stale or
    /// broken; now it is tried again (avatarmanz PR #419).
    fn convert(&mut self, hash: Option<Digest>, convert: impl FnOnce() -> bool) -> bool {
        if hash.is_some() && self.hash == hash {
            return false;
        }
        self.converted = convert();
        if !self.converted {
            self.hash = None;
            self.asked = 0;
            return false;
        }
        self.hash = hash;
        true
    }
}

/// Frames between reads of a partly mapped texture: 2 while its last read
/// found nothing but zeros (the pages a stream fills next), 30 otherwise.
fn partial_every(last: &Last) -> u64 {
    if last.zero { 2 } else { 30 }
}

/// A texture's state under change detection by events
/// ([`Staging::refresh_by_events`]).
#[derive(Default)]
struct ByEvents {
    /// The frame its learning ends (0: not checked yet), and its checks so
    /// far.
    learn_until: u64,
    learn_checks: u32,
    /// On the CPU-written list ([`events::listed`]): checked as before.
    listed: bool,
    /// Marked changed by events alone (its learning is over).
    driven: bool,
    /// A GPU write was announced at the last check: marked changed at this
    /// one too.
    again: bool,
    /// The safety net's last hash of its memory, and where the events stood
    /// at the check before it (a change since counts as announced if an
    /// event came after that); the frame of that hash.
    net: Option<(Digest, u64)>,
    net_frame: u64,
}

/// Frames a guarded texture is hashed at every check from its first check,
/// and after the hash found a change the guard did not see.
const HOT_FRAMES: u64 = 64;

/// Whether a guarded texture whose memory the hash found changed although
/// the guard saw no write is hashed at every check for a while
/// ([`HOT_FRAMES`]), not every eighth frame. A title that writes such a
/// texture through another view of its pages (the guard sees none of it)
/// every frame, a video's frames in a ring of three, showed each one up
/// to eight frames late and in turns: the boot logo video and the loading
/// animation flickered between old and new pictures (fx-flicker run 1441:
/// the presented picture cycled through three, a new one every eight
/// frames). A texture also starts hot, for the ones written that way from
/// the start (the six-star screen of the first seconds, which the hash
/// never caught changing). `VICTORY_TEXTURE_HOT=0`: every eighth frame
/// only, as before.
fn hot_textures() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_HOT").is_none_or(|v| v != "0"))
}

// SAFETY: the staging mapping is written only at submission, under
// `last`'s lock; the title memory is only read.
unsafe impl Send for Staging {}
// SAFETY: as above.
unsafe impl Sync for Staging {}

static STAGING: Mutex<Option<HashMap<usize, Arc<Staging>>>> = Mutex::new(None);

/// The buffer a texture the host writes is copied through into the texture
/// of a view the title placed in its memory in another format
/// ([`alias`]): every level of every layer as each of the two formats lays
/// it out for a copy (the same bytes: the texels are as wide), the written
/// texture's layout first.
struct Through {
    buffer: ID3D12Resource,
    parts: Vec<(
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    )>,
}

/// The most levels times layers [`alias`] copies (a cube of nine levels).
const ALIAS_PARTS: u32 = 54;

// SAFETY: a device-local buffer only lists record copies with.
unsafe impl Send for Through {}
// SAFETY: as above.
unsafe impl Sync for Through {}

/// The copy buffers of [`alias`], by the placed view's texture.
static THROUGH: Mutex<Option<HashMap<usize, Arc<Through>>>> = Mutex::new(None);

/// Brings `placed`, the texture of a view the title placed in the memory
/// of `source` in another format (`crate::resource::alias_of`), up to date
/// with what the host wrote to `source`: the texels of every level and
/// layer are copied as they are, through a buffer (the host copies between
/// two formats of one texel width in no other way). Recorded the first time
/// the list reads the view
/// and again whenever the list used `source` in another way since (wrote
/// it, or read it itself). Leaves `placed` in the copy destination state,
/// as [`upload`] does. False if the copy cannot be made: the caller fills
/// the texture from title memory, as before.
pub(crate) fn alias(list: &HostList, placed: This, source: This) -> bool {
    const TARGET_OR_UNORDERED: u32 = 0x4 | 0x8;
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    // (All of its levels: the copy is level by level.)
    crate::resource::want_level(placed, 0);
    let (Some(to), Some(from)) = (
        crate::resource::host_resource(placed),
        crate::resource::host_resource(source),
    ) else {
        return false;
    };
    let Some(host) = host() else { return false };
    let through = {
        let mut map = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
        let map = map.get_or_insert_with(HashMap::new);
        match map.get(&(placed as usize)) {
            Some(through) => through.clone(),
            None => {
                // SAFETY: live textures.
                let (of_from, of_to) = unsafe { (from.GetDesc(), to.GetDesc()) };
                // Levels times layers (a volume's slices are one part).
                let count = |d: &D3D12_RESOURCE_DESC| {
                    let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
                        1
                    } else {
                        u32::from(d.DepthOrArraySize)
                    };
                    u32::from(d.MipLevels) * layers
                };
                let parts = count(&of_from);
                if parts == 0 || parts > ALIAS_PARTS || parts != count(&of_to) {
                    return false;
                }
                let mut rows = [(); 2]
                    .map(|()| vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); parts as usize]);
                let mut bytes = [0u64; 2];
                // SAFETY: plain queries; the out pointers are ours and
                // hold `parts` layouts each.
                unsafe {
                    host.device.GetCopyableFootprints(
                        &of_from,
                        0,
                        parts,
                        0,
                        Some(rows[0].as_mut_ptr()),
                        None,
                        None,
                        Some(&mut bytes[0]),
                    );
                    host.device.GetCopyableFootprints(
                        &of_to,
                        0,
                        parts,
                        0,
                        Some(rows[1].as_mut_ptr()),
                        None,
                        None,
                        Some(&mut bytes[1]),
                    );
                }
                let alike = rows[0].iter().zip(&rows[1]).all(|(a, b)| {
                    let (fa, fb) = (a.Footprint, b.Footprint);
                    a.Offset == b.Offset
                        && (fa.Width, fa.Height, fa.Depth, fa.RowPitch)
                            == (fb.Width, fb.Height, fb.Depth, fb.RowPitch)
                });
                if bytes[0] == 0 || bytes[0] != bytes[1] || !alike {
                    return false;
                }
                let Some(buffer) = host.uav_buffer(bytes[0]) else {
                    return false;
                };
                crate::host::name(&buffer, || {
                    format!(
                        "alias copy {}x{} f{} to f{}",
                        of_from.Width, of_from.Height, of_from.Format.0, of_to.Format.0
                    )
                });
                tracing::info!(
                    view = ?placed,
                    texture = ?source,
                    width = of_from.Width,
                    height = of_from.Height,
                    parts,
                    written_as = of_from.Format.0,
                    read_as = of_to.Format.0,
                    "a view placed in the memory of a texture the host writes, in another format: read from that texture by a copy on the host"
                );
                let [of_written, of_read] = rows;
                let through = Arc::new(Through {
                    buffer,
                    parts: of_written.into_iter().zip(of_read).collect(),
                });
                map.insert(placed as usize, through.clone());
                through
            }
        }
    };
    list.first_use(placed as usize);
    // (fxceless 19a45d1, via Scarlett) An upload of this view from title memory earlier in
    // the list has used its first use already: only a copy from the same card-written
    // source satisfies this read (before: the copy was skipped and the shader read the
    // uploaded bytes, zero where the card wrote packed light).
    let new_source = list.alias_source_changed(&to, &from);
    // The source's first use in the list records nothing (its prelude
    // brings it to the state); a use in another way since the last copy
    // shows as a change of state.
    let before = list.transition(source, COPY_SOURCE).map(|(texture, before)| {
        let state = crate::host::legal_state(texture, COPY_SOURCE);
        let barrier = crate::host::transition(
            texture,
            D3D12_RESOURCE_STATES(before as i32),
            D3D12_RESOURCE_STATES(state as i32),
        );
        // SAFETY: an open list and a live texture.
        unsafe { list.list.ResourceBarrier(&[barrier]) };
        before
    });
    if !new_source && before.is_none() {
        return true;
    }
    card_writes(list, placed, to, None);
    crate::list::ensure_state(list, placed, COPY_DEST);
    let part = |texture: &ID3D12Resource, index: usize| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: index as u32,
        },
    };
    let rows = |row: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(&through.buffer) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: *row,
        },
    };
    let (common, read, written) = (
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("alias copy of {source:?} into {placed:?}"));
    // SAFETY: an open list and live resources; the buffer is as big as
    // the footprints and rests in the common state between copies.
    unsafe {
        list.list
            .ResourceBarrier(&[crate::host::transition(&through.buffer, common, written)]);
        for (index, (of_written, _)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&rows(of_written), 0, 0, 0, &part(from, index), None);
        }
        list.list
            .ResourceBarrier(&[crate::host::transition(&through.buffer, written, read)]);
        for (index, (_, of_read)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&part(to, index), 0, 0, 0, &rows(of_read), None);
        }
        list.list
            .ResourceBarrier(&[crate::host::transition(&through.buffer, read, common)]);
    }
    list.keep(&through.buffer);
    // A draw that also writes the source (a view of it handled before
    // this one) needs it in that state again; the next read of the alias
    // then copies once more, as it must after a write.
    if let Some(before) = before
        && before & TARGET_OR_UNORDERED != 0
    {
        crate::list::ensure_state(list, source, before);
    }
    true
}

/// Whether a texture refresh that finds the runtime remapping title memory
/// goes on without waiting for it (`VICTORY_TEXTURE_NO_WAIT=1`; off by
/// default).
///
/// A texture whose memory is all mapped is read in place, under a lock
/// the runtime takes alone while it changes a mapping
/// (`crate::watch::title_memory_reading`), so that no page goes away under
/// the read. While the world streams in the runtime remaps all the time,
/// and each of the frame's 150-360 refreshes waited for it: runs 99-101
/// have 4, 15 and 16 frame lines with over 300 ms of "textures", up to
/// 3,708 ms, and on every one of them the wait for this lock is the whole
/// of it (1,345 of 1,381 ms; 3,630 of 3,708; the write-watch askings 3-12
/// ms, the texture's own lock 0).
///
/// With the switch the refresh asks for the lock without waiting. If the
/// runtime has it, the texture is read through the kernel instead, which
/// needs no lock: it fails if a page is not there, and then the texture is
/// left as it is and read at its next refresh, a frame later. A read
/// through the kernel costs about 0.6 ms a megabyte against 0.3 in place.
///
/// What changes for the picture: a texture that arrives while the runtime
/// is remapping may show a frame later. A staging buffer that holds nothing
/// yet is filled with what is there all the same ([`fill_unlocked`]): a list
/// has recorded the upload from it by then.
fn no_wait() -> bool {
    // (A setting: read again when it changes in a running title.)
    static ON: victory_settings::Cached = victory_settings::Cached::new();
    ON.get("VICTORY_TEXTURE_NO_WAIT", |v| u64::from(v == Some("1"))) != 0
}

/// Whether a refresh that does not wait ([`no_wait`]) and finds a page
/// missing fills a staging buffer that was never filled from the pages that
/// are there (`VICTORY_TEXTURE_FILL=0`: it was left as it was made).
///
/// Left for the next refresh, it was uploaded as it was: the upload is
/// recorded before the refresh, and a texture picked by index has no next
/// refresh (its staging buffer goes with the upload). A texture the title
/// holds only the smaller levels of is never all there, so whenever the
/// runtime was remapping at that moment, its levels became zeros on the
/// card, good ones too: of 16,135 textures a recorded frame's slots show,
/// 2,382 had zeros in the first level shown; 137 of that frame's 787 repeated
/// uploads put zeros over a filled level (run pic1-1; 68,700 refreshes left
/// in the 150 s of world of run play1).
fn fill_unlocked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_FILL").is_none_or(|v| v != "0"))
}

/// Whether the refresh of a texture partly mapped at its last read looks at
/// it without the lock the runtime remaps under (`VICTORY_TEXTURE_SEQ=0`:
/// under the lock, as before).
///
/// A partly mapped texture is read through the kernel, which needs no lock
/// to be safe; the lock only made the look at which pages are there and the
/// read one moment of the memory's. While the world streams in, most such
/// refreshes found the texture read less than 30 frames before and went
/// without reading at all, after waiting for the lock all the same; the
/// others held it through a slow read around unmapped pages, which the
/// runtime's next change waited for, and every refresh behind that change.
/// Now the count of changes ([`crate::watch::changes`]) is read before and
/// after: if it is even and the same, no change was under way at any time
/// in between, and what was seen is what the lock would have shown. Else,
/// and for a texture all mapped now (read in place), it is done under the
/// lock as before. The same outcome, without the wait.
fn seq_partial() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_SEQ").is_none_or(|v| v != "0"))
}

/// Whether a refresh of [`seq_partial`] that finds a change of a mapping
/// under way, of a texture read less than 30 frames before while partly
/// mapped, is passed over instead of waiting for the change
/// (`VICTORY_TEXTURE_PARTIAL_SKIP=1`; off by default).
///
/// Under the lock it would wait, find the texture still partly mapped and
/// not read it (the 30-frame rule) nearly always. What changes: if this very
/// change made the texture all mapped, it is read at its next refresh
/// instead of this one (the write watch's answer is given back, so that the
/// next refresh does not take it as unwritten).
fn partial_skip() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_PARTIAL_SKIP").is_some_and(|v| v == "1"))
}

/// Since the last frame-rate line, refreshes of [`seq_partial`]: passed over within the
/// 30 frames, read, passed over with a change under way ([`partial_skip`]),
/// and done under the lock after all.
pub(crate) static SEQ_PARTIAL: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Since the last frame-rate line, with [`no_wait`]: refreshes that read
/// through the kernel because title memory was being remapped, and those
/// left for the next refresh because a page was not there; staging buffers
/// filled from the pages there ([`fill_unlocked`]), and of them those that
/// got less than was mapped (their slots are looked at again).
pub(crate) static UNLOCKED: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Since the last frame-rate line, exact refreshes (for a bake) that found
/// the runtime remapping title memory ([`exact_unlocked`]): read whole
/// through the kernel without waiting, and those that had to wait (a page
/// was not there).
pub(crate) static EXACT_UNLOCKED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether an exact refresh (the uploads before a bake, `BAKING`) that
/// finds the runtime remapping title memory first reads the texture whole
/// through the kernel, and waits for the remapping to end only if a page of
/// it is not there (`VICTORY_EXACT_NO_WAIT=0`: it always waits, as before).
/// From readmet3xt-lab/foxhound `3cb7b8f`.
///
/// A read through the kernel that succeeds got every byte as title memory
/// holds it at that moment, which is what waiting gave; it fails, rather
/// than reading something else, where a page is away. At the source,
/// waiting made the texture refreshes of a cutscene second 866 ms a frame,
/// 808 of them waiting for title memory to hold still (with
/// `VICTORY_TEXTURE_NO_WAIT=1`, where only exact refreshes wait).
fn exact_unlocked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_EXACT_NO_WAIT").is_none_or(|v| v != "0"))
}

/// Since the last frame-rate line, of texture refreshes on every thread, in
/// microseconds: waiting for the texture's own lock (another thread is
/// refreshing the same texture), asking the write watch and the guards,
/// waiting for title memory to hold still (the lock the runtime takes
/// alone while it remaps, `crate::watch::title_memory_reading`), and the
/// refreshes in all.
///
/// While the world streams in, the frame line's "textures" is seconds a
/// frame in some runs and tenths in others for the same megabytes (2,566
/// ms for 110 MB in run 93, 314 ms for 132 MB in run 91; before these
/// counters, runs 81, 83, 85 and 94 each had lines of 1.5-2.9 s), and the
/// submitting thread is not running while it lasts (run 93: 240-310 ms of
/// its own time a frame beside 1,100-1,800 ms of "textures"): it waits.
/// These say for what.
pub(crate) static REFRESH_WAITS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// `f`'s result, its time added to [`REFRESH_WAITS`]' place `slot`.
fn waited<T>(slot: usize, f: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let out = f();
    REFRESH_WAITS[slot].fetch_add(started.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    out
}

thread_local! {
    /// Room to read a texture's memory into: one buffer per submitting
    /// thread. Each texture kept its own, a second copy in memory of every
    /// write-watched or partly mapped texture ever sampled, for the run.
    static READ: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Calls `f` with `size` bytes of this thread's read buffer (their
/// contents are whatever the last texture left).
fn with_read<R>(size: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    READ.with(|read| {
        let mut read = read.borrow_mut();
        if read.len() < size {
            read.resize(size, 0);
        }
        f(&mut read[..size])
    })
}

/// Whether a texture all of whose memory is mapped is read through the
/// kernel's copy instead of in place (`VICTORY_TEXTURE_COPY=1`; off by
/// default). Round 3 of the memory work read every such texture that way
/// to be safe from pages taken away under the read; it cost 0.6 ms per MB
/// against 0.3 in place (90-105 ms a frame while the world streams in, runs
/// 72 and 73, against 20-40), and both runs with it lost the graphics
/// device, for a reason not found. The read in place is safe now for
/// another reason (`crate::watch::title_memory_reading`); this switch is
/// left to tell whether the copy was what lost the device.
fn through_copy() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_COPY").is_some_and(|v| v == "1"))
}

/// Calls `f` with the `size` bytes of title memory at `memory`, read
/// through the kernel into this thread's read buffer; pages that are not
/// there read as zeros. The bytes are those a read in place would see.
fn with_title<R>(memory: *const u8, size: usize, f: impl FnOnce(&[u8]) -> R) -> R {
    with_read(size, |read| {
        crate::host::copy_mapped(read.as_mut_ptr(), memory, size, false);
        f(read)
    })
}

/// Staging buffers alive (also those only a list still holds) and their
/// bytes.
static STAGED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

pub(crate) fn live_staging_bytes() -> u64 {
    STAGED[1].load(std::sync::atomic::Ordering::Relaxed)
}

impl Drop for Staging {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        STAGED[0].fetch_sub(1, Relaxed);
        STAGED[1].fetch_sub(self.bytes, Relaxed);
    }
}

/// For the memory line: staging buffers alive, their bytes, and how many
/// of them their texture still has (the others wait for a list's reset).
#[cfg(feature = "diagnostics")]
pub(crate) fn memory() -> [u64; 3] {
    use std::sync::atomic::Ordering::Relaxed;
    let kept = STAGING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |map| map.len() as u64);
    [STAGED[0].load(Relaxed), STAGED[1].load(Relaxed), kept]
}

/// Staging buffers let go as idle since the start, and their bytes.
static LET_GO: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// For the memory line: staging buffers let go as idle, and their bytes.
#[cfg(feature = "diagnostics")]
pub(crate) fn let_go() -> [u64; 2] {
    use std::sync::atomic::Ordering::Relaxed;
    [LET_GO[0].load(Relaxed), LET_GO[1].load(Relaxed)]
}

/// Lets go of the staging buffers no list recorded a use of for `IDLE_MS`
/// and `IDLE_FRAMES` frames and no list holds: a staging buffer is system memory the size of its
/// texture, kept so that an unchanged texture is not uploaded again, and
/// those of textures no longer sampled were kept for the run (2,246 of
/// them, 2.1 GB, at the end of run 24). The next list that samples such a
/// texture makes a staging buffer anew, detiles and uploads once more.
/// Called before a submission starts, by the thread that submits.
pub(crate) fn let_go_idle() {
    use std::sync::atomic::Ordering::Relaxed;
    untile::trim();
    const IDLE_FRAMES: u64 = 4;
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = map.as_mut() else {
        return;
    };
    if map.is_empty() {
        return;
    }
    let idle_ms = crate::host::ram_idle_ms(crate::residency::headroom());
    // A list that recorded an upload or a check holds the staging until it
    // is reset: one only the table holds is named by no list, recorded or
    // running.
    let (mut went, mut bytes) = (0u64, 0u64);
    map.retain(|_, s| {
        let keep = Arc::strong_count(s) > 1
            || !crate::host::long_ago(s.used.load(Relaxed), idle_ms, IDLE_FRAMES);
        if !keep {
            LET_GO[0].fetch_add(1, Relaxed);
            LET_GO[1].fetch_add(s.bytes, Relaxed);
            went += 1;
            bytes += s.bytes;
        }
        keep
    });
    if went > 0 {
        crate::host::trail(|| format!("sweep: {went} staging buffers of textures let go ({} KiB), held by no list", bytes >> 10));
    }
}

/// Textures the host GPU wrote by a copy or resolve: their contents are on
/// the host, not in title memory, which stays as it was.
static HOST_WRITTEN: Mutex<Option<std::collections::HashSet<usize>>> = Mutex::new(None);

/// A host copy or resolve writes `resource`.
pub(crate) fn host_written(resource: This) {
    let new = {
        let mut set = HOST_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        set.get_or_insert_with(Default::default).insert(resource as usize)
    };
    // Diagnostics (run 177): where its title memory is, for placed views
    // the title reads that memory through ([`placed_in_host_written`]).
    if new && let Some((at, desc)) = crate::resource::texture_memory(resource) {
        // SAFETY: 56 bytes in the description's layout.
        let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
        let bytes = crate::resource::placed_bytes(&words).unwrap_or(0);
        if !at.is_null() && bytes > 0 {
            HOST_WRITTEN_AT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(at as u64, (bytes, words[4], words[6], words[7], words[8], resource as usize));
        }
    }
    views_due(resource, 1);
}

/// Whether a texture the title placed where a texture the host copied into
/// lies (same address, size, levels, layers and texel or block width) is
/// read from that texture's host copy (`crate::resource::alias_of`), as one
/// placed over a target is. On by default; `VICTORY_ALIAS_HOST_WRITTEN=0`:
/// filled from title memory, as before. (After Legendary 65498fd: the
/// title's decoration atlas is a 2048x2048 BC3 texture a bake copies
/// 256x256 of at most; title memory never has those texels.)
///
/// shortcut: the view then takes nothing from title memory for as long as
/// that texture lives, as the texture itself does once the host wrote it
/// ([`upload_from`]): what the title's CPU writes there afterwards is not
/// shown.
pub(crate) fn alias_host_written() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ALIAS_HOST_WRITTEN").is_none_or(|v| v != "0"))
}

/// The texture the host copied into whose title memory starts at `address`
/// ([`host_written`]), if [`alias_host_written`], with the table's lock:
/// the texture is not freed while that is held ([`forget`]).
pub(crate) fn host_written_at(address: u64) -> Option<(This, impl Sized)> {
    if !alias_host_written() {
        return None;
    }
    let map = HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner());
    let resource = map.get(&address)?.5 as This;
    Some((resource, map))
}

/// Whether the textures the title placed in the memory of a texture the
/// host writes are brought up to date after each such write
/// (`VICTORY_UAV_RECHECK=0`: only when their slot is written or their
/// memory mapped, as before; the name is Legendary's, 54ebfc1). A write on
/// the card changes no title memory, writes no descriptor and maps nothing,
/// so nothing told the texture pass: a view picked by index kept what the
/// other texture held when its slot was last looked at.
fn uav_recheck() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UAV_RECHECK").is_none_or(|v| v != "0"))
}

/// Since the start: writes of title textures through unordered access and
/// by copies that a placed view reads ([`views_due`]).
pub(crate) static GPU_WRITES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Shaders of `list` write title texture `resource` through unordered
/// access (`crate::draw`): the textures placed in its memory that are read
/// from it are looked at again ([`views_due`]). Asked once a list.
pub(crate) fn gpu_written(list: &HostList, resource: This) {
    if uav_recheck() && list.first_use(1 << 62 | resource as usize) {
        views_due(resource, 0);
    }
}

/// The host writes title texture `resource` (`how`: 0 through unordered
/// access, 1 by a copy or resolve). If a texture the title placed at its
/// address is read from it (`crate::resource::alias_of`), the memory is
/// told to the texture pass as memory that changed
/// (`crate::descriptor::host::remapped`): the slots that show it are due
/// from the next frame, and the pass copies the texture into the view's
/// ([`unchanged`], [`alias`]). Slots draws read through tables are left to
/// those draws, which copy at their first read in every list.
fn views_due(resource: This, how: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    if !uav_recheck() || !crate::resource::aliased_by_a_view(resource) {
        return;
    }
    let Some((at, len)) = title_span(resource, 0) else {
        return;
    };
    crate::descriptor::host::remapped(at as usize, len as usize);
    let n = GPU_WRITES[how].fetch_add(1, Relaxed) + 1;
    if n == 1 || n.is_multiple_of(10_000) {
        tracing::info!(
            "writes on the card of textures a placed view is read from, the view looked at again the frame after (VICTORY_UAV_RECHECK=1), since the start: {} through unordered access (once a list), {} by copies",
            GPU_WRITES[0].load(Relaxed),
            GPU_WRITES[1].load(Relaxed)
        );
    }
}

/// The title memory of textures the host copied into, by address: bytes
/// and description words 4, 6, 7 and 8 (width, height, layers and levels,
/// format).
static HOST_WRITTEN_AT: Mutex<std::collections::BTreeMap<u64, (u64, u32, u32, u32, u32, usize)>> =
    Mutex::new(std::collections::BTreeMap::new());

/// A texture the title placed at `address` (description words `desc`) was
/// made: says so once if it lies in the memory of a texture the host
/// copied into ([`host_written`]). Its own host copy is filled from title
/// memory, which the copy never reached: the copied texels are on the
/// card in the other texture, where no shader that reads this view finds
/// them.
pub(crate) fn placed_in_host_written(address: u64, desc: &[u32; 14]) {
    let hit = {
        let map = HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner());
        map.range(..=address)
            .next_back()
            .filter(|(at, d)| address < **at + d.0)
            .map(|(at, d)| (*at, *d))
    };
    if let Some((at, (bytes, width, height, layers_levels, format, _))) = hit {
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 200 {
            tracing::warn!(
                view_address = format_args!("{address:#x}"),
                view_offset = address - at,
                view_width = desc[4],
                view_height = desc[6],
                view_layers_levels = format_args!("{:#x}", desc[7]),
                view_format = desc[8],
                copied_address = format_args!("{at:#x}"),
                copied_bytes = bytes,
                copied_width = width,
                copied_height = height,
                copied_layers_levels = format_args!("{layers_levels:#x}"),
                copied_format = format,
                "HERO LEAD: a placed texture view lies in the memory of a texture the host copied into: it is filled from title memory, which the copy never reached"
            );
        }
    }
}

/// Title textures a host copy wrote in a list that has been submitted
/// ([`copied_submitted`]).
static COPIED_SUBMITTED: Mutex<Option<std::collections::HashSet<usize>>> = Mutex::new(None);

/// At the submission of a list that copies into title texture `resource`
/// (`crate::list`): from here on an upload of it from title memory in a
/// list submitted later runs behind that copy on the card.
pub(crate) fn copied_submitted(resource: usize) {
    COPIED_SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(resource);
}

/// Whether a list that copies into `resource` has been submitted
/// ([`copied_submitted`]).
pub(crate) fn copy_went_first(resource: usize) -> bool {
    COPIED_SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|set| set.contains(&resource))
}

/// At the submission of a list that recorded an upload of `resource` from
/// title memory at a place of its own: said (the first 64) if a list that
/// copies into the texture was submitted before. The upload was recorded
/// before that copy was ([`upload_from`] records none after), and runs
/// behind it: title memory, which the copy never reached, over what the
/// copy put there.
pub(crate) fn upload_submitted(resource: usize) {
    if !copy_went_first(resource) {
        return;
    }
    static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 64 {
        tracing::warn!(
            frame = crate::frame::current(),
            texture = format_args!("{resource:#x}"),
            kind = ?crate::resource::texture_kind(resource as This),
            "a list submitted behind a copy into a title texture holds an upload of that texture from title memory, recorded before the copy: it runs over what the copy put there"
        );
    }
}

/// Whether the host GPU wrote `resource` by a copy or resolve
/// ([`host_written`]): its host copy cannot be made again from title
/// memory.
pub(crate) fn host_wrote(resource: usize) -> bool {
    HOST_WRITTEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(&resource))
}

/// The title released a resource.
pub(crate) fn forget(resource: usize) {
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = map.as_mut() {
        map.remove(&resource);
    }
    let mut set = HOST_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = set.as_mut() {
        set.remove(&resource);
    }
    if let Some(set) = COPIED_SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        set.remove(&resource);
    }
    // Its memory may be given to other textures now (run 177: most of the
    // "HERO LEAD" lines were views in memory a released texture had held).
    HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, d| d.5 != resource);
    let mut through = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(through) = through.as_mut() {
        through.remove(&resource);
    }
}

/// Whether `resource`'s host copy takes its contents from title memory:
/// a texture the host GPU does not render to or write.
pub(crate) fn title_written(texture: &ID3D12Resource) -> bool {
    const TARGET_DEPTH_UNORDERED: i32 = 0x7;
    // SAFETY: a live resource.
    unsafe { texture.GetDesc() }.Flags.0 & TARGET_DEPTH_UNORDERED == 0
}

/// Records, once per list, the copy of `resource`'s staging buffer into
/// its host copy, and the detiling that refreshes the staging buffer at
/// submission if the memory changed. Leaves the texture in the copy
/// destination state.
///
/// For the textures of a copy or resolve (`crate::list`): the upload is
/// recorded at this place of the list, ahead of the copy, also where it
/// would be left to the list's prelude ([`own_uploads_late`]).
pub(crate) fn upload(list: &HostList, resource: This, _texture: &ID3D12Resource) {
    let before = IN_PLACE_OF_LIST.replace(true);
    upload_from(list, resource, 0);
    IN_PLACE_OF_LIST.set(before);
}

/// Whether the upload from title memory of a texture object of the
/// title's own (not one made for a view it placed in memory,
/// `crate::resource::texture_at`) that a draw samples is left to the
/// prelude of the list's submission, and left out there if a copy into the
/// texture has been recorded by then (`VICTORY_OWN_UPLOADS_LATE`, on;
/// `0`: recorded in the list where the draw is, as before).
///
/// The title bakes a character's decorations (tattoos, make-up, marks) and
/// copies the result on the card into a small block-compressed texture of
/// its own, a new one each time, and draws the character with it in the
/// same frame. Title memory never holds those texels. The lists are
/// recorded side by side: where the draw's list was recorded before the
/// copy's, it took the texture for one the title fills and recorded its
/// upload from title memory ([`upload_from`] leaves it out only once a copy
/// is recorded), and submitted behind the copy's list that upload ran over
/// what the bake had just put there, for as long as the character lived.
/// Zeros in that memory left the character without decorations; another
/// texture's bytes there drew blocks of every colour or a pale mask over
/// face and arms (2026-11-29/30; in one run of the fixed scene 13 of the 21
/// copies into such textures were followed by such an upload, found by the
/// order of the lists' submissions, [`upload_submitted`]).
///
/// The prelude is recorded when the list is submitted, in the order of the
/// submissions: every list submitted before has recorded all it holds, so a
/// copy that runs ahead of this list is known ([`host_wrote`]), and the
/// upload is not made. A copy recorded by then in a list that is submitted
/// later runs behind this list and writes what it writes either way.
fn own_uploads_late() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_OWN_UPLOADS_LATE").is_none_or(|v| v != "0"))
}

/// Since the start: uploads left to a prelude ([`own_uploads_late`]), and
/// those of them left out because a copy into the texture was recorded.
static OWN_LATE: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

thread_local! {
    /// The thread records uploads for a draw that bakes from them.
    pub(crate) static BAKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The thread records an upload that must stand at its place in the
    /// list ([`upload`]).
    static IN_PLACE_OF_LIST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The thread records the upload of a texture picked by index, of which
    /// that many bytes were found mapped just now (`u64::MAX`: not asked).
    pub(crate) static PICKING: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Whether a staging buffer made for one upload of a texture picked by index
/// is filled without asking the write watch and the guards
/// (`VICTORY_TEXTURE_ONCE=0`: with, as before). What they say is for the next
/// refresh, and there is none: the buffer goes with the upload. Asking guards
/// the texture's blocks (a change of protection, under the lock every other
/// refresh wants), and the title's next write there faults to open them.
fn once() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_ONCE").is_none_or(|v| v != "0"))
}

/// A 128-bit digest of `bytes`, to tell a texture's memory changed: four
/// lanes of folded multiplications over 64 bytes at a time. (Not a
/// cryptographic one, which took 0.27 ms a megabyte, four times the detiling
/// it was to spare; nobody makes up textures to collide.)
pub(crate) fn digest(bytes: &[u8]) -> Digest {
    const K: [u64; 8] = [
        0xa076_1d64_78bd_642f,
        0xe703_7ed1_a0b4_28db,
        0x8ebc_6af0_9c88_c6e3,
        0x5899_65cc_7537_4cc3,
        0x1d8e_4e27_c47d_124f,
        0xeb44_acca_b455_d165,
        0x9e37_79b9_7f4a_7c15,
        0xc2b2_ae3d_27d4_eb4f,
    ];
    let fold = |a: u64, b: u64| {
        let p = u128::from(a) * u128::from(b);
        p as u64 ^ (p >> 64) as u64
    };
    let word = |b: &[u8]| {
        let mut w = [0; 8];
        w[..b.len()].copy_from_slice(b);
        u64::from_le_bytes(w)
    };
    let mut lanes = [K[0], K[1], K[2], K[3]];
    let mut step = |block: &[u8; 64]| {
        for (i, lane) in lanes.iter_mut().enumerate() {
            let a = word(&block[16 * i..16 * i + 8]);
            let b = word(&block[16 * i + 8..16 * i + 16]);
            // (What went in is added again: a product with a factor of zero
            // forgets neither the lane nor the block.)
            *lane = fold(a ^ K[4 + i], b ^ *lane).wrapping_add(a.rotate_left(23) ^ lane.rotate_left(41)) ^ b;
        }
    };
    let mut blocks = bytes.chunks_exact(64);
    for block in &mut blocks {
        step(block.try_into().unwrap_or(&[0; 64]));
    }
    let rest = blocks.remainder();
    let mut last = [0u8; 64];
    last[..rest.len()].copy_from_slice(rest);
    step(&last);
    let len = bytes.len() as u64;
    let low = fold(lanes[0] ^ K[1], lanes[1] ^ len) ^ fold(lanes[2] ^ K[3], lanes[3] ^ K[5]);
    let high = fold(lanes[0].rotate_left(32) ^ K[6], lanes[2] ^ len) ^ fold(lanes[1].rotate_left(32) ^ K[7], lanes[3] ^ K[2]);
    Digest(u128::from(low) << 64 | u128::from(high))
}

/// See [`digest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Digest(u128);

/// [`upload`] of the levels from `first` on, the ones a view shows: of a
/// texture the title placed there may be no memory of the larger ones, and
/// what lies there is another texture's. (After myokex's victory-amd.)
pub(crate) fn upload_from(list: &HostList, resource: This, first: u32) {
    let first = if crate::resource::held_only() { first } else { 0 };
    let host_written = HOST_WRITTEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(&(resource as usize)));
    // shortcut: a texture the host copied into keeps the host's contents
    // even if the title later writes its memory too.
    if host_written {
        return;
    }
    // Once a list for each first level; not again for one that the list's
    // upload of larger ones held too.
    if !list.first_use(1 << 63 | (resource as usize) << 4 | first as usize & 15) {
        return;
    }
    if !list.first_use(resource as usize) && staged_from(resource) <= first {
        return;
    }
    let Some(copy) = crate::resource::host_copy(resource) else {
        return;
    };
    let texture = &copy.texture;
    ahead::listed(&copy);
    // A texture object of the title's own: see [`own_uploads_late`].
    let own = !crate::resource::made_for_a_view(resource);
    let Some(mut staging) = staging(resource, &copy, first, true) else {
        return;
    };
    // Untiled on the card: only while the card reads the texture in place.
    // Not now: back to the CPU path, a staging buffer from here on.
    let mut reach = None;
    if staging.untiled() {
        match untile::reachable(&staging) {
            Ok(r) => reach = Some(r),
            Err(_) => {
                unstage(resource);
                let Some(cpu) = self::staging(resource, &copy, first, false) else {
                    return;
                };
                staging = cpu;
            }
        }
    }
    use std::sync::atomic::Ordering::Relaxed;
    let baking = BAKING.get();
    if baking {
        staging.exact.store(true, Relaxed);
    }
    let picking = PICKING.get();
    if picking.is_none() {
        // A draw samples it through a table: kept and checked from here on.
        staging.once.store(false, Relaxed);
    }
    staging.used.store(crate::host::moment(), Relaxed);
    // Levels on demand: a view of the texture now starts at another
    // level, or another texture now starts inside its span, with no byte
    // of its memory changed. The levels are judged anew: detiled again at
    // this list's submission, and uploaded by this list.
    if staging.on_demand && staging.judgement() != staging.judged() {
        staging.forget();
        staging.dirty.store(true, Relaxed);
    }
    // Levels on demand: the last upload left a held level without tiles
    // (the card had no room, or no heap could be had), and nothing else
    // would record an upload again until the title writes the texture: the
    // level stayed empty, the texture blurred or black. Asked again about
    // once a second, and only when the card has room; the staging buffer
    // still holds the level's bytes.
    if staging.on_demand {
        let since = staging.waiting.load(Relaxed);
        if since != 0 && crate::host::long_ago(since, 1000, 2) {
            if crate::resource::room_lately() {
                staging.waiting.store(0, Relaxed);
                staging.dirty.store(true, Relaxed);
                crate::tiles::STATS[10].fetch_add(1, Relaxed);
            } else {
                staging.waiting.store(crate::host::moment().max(1), Relaxed);
            }
        }
    }
    // The video decoder cycles CPU-written linear plane buffers. Keep a
    // dedicated per-list upload buffer through the list's GPU fence so
    // concurrent frames never overwrite each other or stall on staging hashes.
    if staging.movie_plane() {
        let (at, len) = staging.memory();
        let footprint = staging.footprints[0].Footprint;
        let pitch = footprint.RowPitch as usize;
        let bytes = pitch * staging.rows[0] as usize;
        let plane = staging.clone();
        let Some(source) = list.plane_upload(bytes as u64, (at, len), move |dst| {
            fill_plane(&plane.layout, at, len, dst, bytes, pitch);
        }) else {
            once!("no upload buffer for a CPU-written movie plane");
            return;
        };
        record_upload(list, resource, texture, &staging, &source, 0);
        staging.uploaded.store(true, Relaxed);
        return;
    }
    // The host texture has the staging buffer's contents: only the check
    // at submission is left, and what it finds changed the next list that
    // samples the texture uploads (a frame late where every list of the
    // frame was recorded before that check). During a one-shot bake we
    // always record the copy so any change found at submission lands in
    // VRAM before the bake draw executes.
    // What the check at this list's submission finds changed is uploaded in
    // the list's prelude ([`prelude_upload_on`]).
    if !baking && staging.uploaded.load(Relaxed) && !staging.dirty.load(Relaxed) {
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexSkipped, 1);
        if prelude_upload_on() && !staging.on_demand && copy.tiled.is_none() {
            list.sampled_unrecorded(staging.clone(), copy.clone());
        }
        list.defer_texture(staging);
        return;
    }
    if own
        && !baking
        && !IN_PLACE_OF_LIST.get()
        && own_uploads_late()
        && prelude_upload_on()
        && !staging.on_demand
        && copy.tiled.is_none()
        && staging.buffer.is_some()
    {
        staging.late.store(true, Relaxed);
        OWN_LATE[0].fetch_add(1, Relaxed);
        list.sampled_unrecorded(staging.clone(), copy.clone());
        list.defer_texture(staging);
        return;
    }
    if own {
        // (Recorded here: said if it then runs behind a copy all the same.)
        let at = resource as usize;
        list.defer_host(move || upload_submitted(at));
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::TexUploads, 1);
    if no_wait() && fill_unlocked() {
        let there = match picking {
            Some(there) if there != u64::MAX => there,
            _ => mapped_bytes(staging.memory, staging.read),
        };
        staging.expected.store(there, Relaxed);
    }
    match (&staging.buffer, reach) {
        (Some(buffer), _) => record_upload(list, resource, texture, &staging, buffer, staging.base),
        (None, Some(reach)) => {
            // From scratch the list's prelude fills on the card.
            let Some((scratch, base)) = untile::record(list, &staging, reach) else {
                // (Counted.) Looked at again by the next list.
                staging.dirty.store(true, Relaxed);
                return;
            };
            record_upload(list, resource, texture, &staging, &scratch, base);
        }
        (None, None) => return,
    }
    // When the list is submitted, its copy takes what the staging buffer
    // holds by then: noted before the check below, which sets `dirty`
    // again if it detiles (the next list then uploads once more).
    {
        let staging = staging.clone();
        list.defer_host(move || {
            staging.uploaded.store(true, Relaxed);
            staging.dirty.store(false, Relaxed);
        });
    }
    // A host copy that took the place of one with fewer levels: the slots
    // that show that one are made again once this upload has run.
    if staging.first == staging.level0 && copy.grown.swap(false, Relaxed) {
        let start = staging.memory as u64;
        list.defer_host(move || crate::descriptor::host::levels_changed_after(start));
    }
    let noted = staging.clone();
    // Levels on demand (`crate::tiles`): after the check below, in the
    // order of this list's steps, and before the list is executed, the
    // levels the staging buffer holds as the title's are given the card's
    // memory if they have none. The list copies every level, so each one
    // given here is written whole by it (the rest are copies into no
    // memory, which the card drops).
    let on_demand = if staging.on_demand { crate::resource::host_tiled(resource) } else { None };
    let Some(on_demand) = on_demand else {
        // Once per submission however many of its lists sample the texture.
        list.defer_texture(staging);
        // Then what the list's copy puts in the host copy is known.
        list.defer_host(move || noted.note_held());
        return;
    };
    list.defer_texture(staging.clone());
    list.defer_host(move || {
        let waiting = on_demand.uploaded(staging.detiled.load(Relaxed), staging.memory as u64);
        staging.waiting.store(if waiting { crate::host::moment().max(1) } else { 0 }, Relaxed);
        // A texture picked by index has no staging buffer after this
        // upload: its slots are made due again by the texture pass.
        if waiting {
            crate::descriptor::host::levels_waiting(staging.memory as u64);
        }
    });
}

/// Whether a texture a list samples without recording its upload, and that
/// the check at the list's submission finds changed, is uploaded in the
/// list's prelude (`VICTORY_PRELUDE_UPLOAD`, on; `0`: not, as before).
///
/// A list records a texture's upload only if the last check found it
/// changed (`dirty`), but the check that tells what the list should sample
/// is its own, at its submission. When that one found the texture changed,
/// the upload was left to "the next list that samples it", and this list
/// sampled what the host copy held from the upload before. The intro video
/// writes its planes in a ring of three sets, each sampled every third
/// frame: such a frame showed its set's picture of three frames earlier,
/// the next one a new picture again, and the video went back and forth.
/// (After the submission-prelude uploads of the RX 9070 XT fork, 5d6bd841,
/// and the "uploaded in front" of a combined fork base, 3a42436b.)
pub(crate) fn prelude_upload_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PRELUDE_UPLOAD").is_none_or(|v| v != "0"))
}

/// Since the start: textures uploaded in a list's prelude
/// ([`Staging::claim_behind`]), and their bytes.
static PRELUDE_UPLOADS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

impl Staging {
    /// At a list's submission, after this submission's check of the texture,
    /// for a list that samples it without recording its upload: whether the
    /// host copy is behind the staging buffer (detiled since a submitted
    /// list last uploaded it). If so it is claimed: the list's prelude
    /// uploads it, and later lists of the submission need not.
    pub(crate) fn claim_behind(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let late = self.late.swap(false, Relaxed);
        // A copy into the texture is recorded: it keeps what the host put
        // there ([`own_uploads_late`]; as [`upload_from`] for a list
        // recorded after the copy).
        if own_uploads_late() && host_wrote(self.of) {
            if late {
                let n = OWN_LATE[1].fetch_add(1, Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::info!(
                        "uploads from title memory of the title's own textures left to their lists' preludes (VICTORY_OWN_UPLOADS_LATE=0: recorded in the lists), since the start: {}; {n} of them left out, a copy into the texture having been recorded by then (they ran over what a bake had copied there)",
                        OWN_LATE[0].load(Relaxed)
                    );
                }
            }
            return false;
        }
        if !self.dirty.swap(false, Relaxed) && !late {
            return false;
        }
        if late {
            self.uploaded.store(true, Relaxed);
        }
        self.note_held();
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexUploads, 1);
        let n = PRELUDE_UPLOADS[0].fetch_add(1, Relaxed) + 1;
        let bytes = PRELUDE_UPLOADS[1].fetch_add(self.read as u64, Relaxed) + self.read as u64;
        if n <= 16 || n.is_multiple_of(1000) {
            tracing::info!(
                memory = ?self.memory,
                bytes = self.read,
                frame = crate::frame::current(),
                since_start = n,
                mb_since_start = bytes >> 20,
                "a sampled texture found changed at its list's submission, with no upload recorded: uploaded in the list's prelude (VICTORY_PRELUDE_UPLOAD)"
            );
        }
        true
    }

    /// Records the copies of the staging buffer into `texture`, its host copy
    /// in the copy-destination state, into `list` (the prelude of `holder`).
    /// Untiled on the card ([`untile`]): the untile into scratch first, which
    /// `holder` keeps until it is reset.
    pub(crate) fn record_into(&self, list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, holder: &HostList) {
        match &self.buffer {
            Some(buffer) => self.copies_into(list, texture, buffer, self.base),
            None => {
                untile::record_now(holder, list, self, texture);
            }
        }
    }

    /// The copies of every part, laid out as the footprints say from `base`
    /// in `source`, into `texture` (in the copy-destination state).
    fn copies_into(&self, list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, source: &ID3D12Resource, base: u64) {
        for (i, footprint) in self.footprints.iter().enumerate() {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: self.first - self.level0 + i as u32,
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above; the list that samples the texture holds
                // the source until it is reset.
                pResource: unsafe { std::mem::transmute_copy(source) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: base + footprint.Offset,
                        ..*footprint
                    },
                },
            };
            // SAFETY: an open list; both locations name live resources.
            unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }

    /// Whether it has no staging buffer: untiled on the card ([`untile`]).
    pub(crate) fn untiled(&self) -> bool {
        self.buffer.is_none()
    }

    /// The scratch bytes an untile of it writes (its footprints' total).
    fn untile_bytes(&self) -> u64 {
        self.untile_bytes
    }
}

fn record_upload(
    list: &HostList,
    resource: This,
    texture: &ID3D12Resource,
    staging: &Staging,
    source: &ID3D12Resource,
    base: u64,
) {
    use std::sync::atomic::Ordering::Relaxed;
    const COPY_DEST: u32 = 0x400;
    // A texture cut from a block may lie where another did: what the card
    // holds of that one is done with before the first upload into this one.
    if crate::pool::on() && !staging.uploaded.load(Relaxed) {
        let aliasing = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    // SAFETY: a borrowed pointer the barrier never releases.
                    pResourceAfter: unsafe { std::mem::transmute_copy(texture) },
                }),
            },
        };
        // SAFETY: an open list and a live texture.
        unsafe { list.list.ResourceBarrier(&[aliasing]) };
    }
    crate::list::ensure_state(list, resource, COPY_DEST);
    // The staging/plane upload buffer lives until the list is reset.
    for (i, footprint) in staging.footprints.iter().enumerate() {
        #[cfg(feature = "diagnostics")]
        {
            let f = footprint.Footprint;
            // SAFETY: live resources.
            let (gpu, d) = unsafe { (source.GetGPUVirtualAddress(), texture.GetDesc()) };
            let len = u64::from(f.RowPitch) * u64::from(staging.rows[i]) * u64::from(f.Depth);
            list.note_read(
                || {
                    format!(
                        "texture upload {resource:?} ({}x{}x{} f{} mips {}) sub {i} of {} from staging {gpu:#x}+{:#x}: offset {:#x} {}x{}x{} pitch {}",
                        d.Width,
                        d.Height,
                        d.DepthOrArraySize,
                        d.Format.0,
                        d.MipLevels,
                        staging.footprints.len(),
                        staging.size,
                        base + footprint.Offset,
                        f.Width,
                        f.Height,
                        f.Depth,
                        f.RowPitch
                    )
                },
                (gpu + base + footprint.Offset, len),
            );
        }
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: staging.first - staging.level0 + i as u32,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(source) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: base + footprint.Offset,
                    ..*footprint
                },
            },
        };
        // SAFETY: an open list; both locations name live resources.
        unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
}

fn fill_plane(
    layout: &victory_formats::texture::Layout,
    at: usize,
    len: usize,
    dst: usize,
    bytes: usize,
    pitch: usize,
) {
    let _pin = crate::watch::title_memory_reading();
    // SAFETY: the list owns this full upload allocation until its GPU work completes.
    let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut u8, bytes) };
    let mip = &layout.mips[0];
    if mip.offset == 0
        && mip.pitch as usize * layout.desc.element_bytes as usize == pitch
        && bytes <= len
        && crate::host::read_into(at as *const _, out)
    {
        return;
    }
    with_read(len, |read| {
        crate::host::copy_mapped(read.as_mut_ptr(), at as *const u8, len, false);
        if let Err(error) = layout.detile(read, 0, 0, out, pitch, bytes) {
            out.fill(0);
            once!("could not copy the linear plane into the list's upload buffer: {error:?}");
        }
    });
}

/// Levels on demand: the levels a list claimed for its zeros
/// (`crate::tiles::Tiled::claim`), held by the list's submission-time
/// step. A list that is reset without having been submitted gives the
/// claim up, or the next list that writes those levels would send no zeros
/// and what its write does not cover would be what the tiles' last owner
/// left.
struct Claimed {
    on_demand: crate::resource::OnDemand,
    fresh: u32,
    ran: std::sync::atomic::AtomicBool,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        if self.fresh != 0
            && !*self.ran.get_mut()
            && let Some(tiled) = self.on_demand.tiled()
        {
            tiled.unclaim(self.fresh);
        }
    }
}

/// Records copies of zeros into every subresource of `texture`, which is in
/// the copy destination state.
pub(crate) fn zeros(list: &HostList, host: &crate::host::Host, texture: &ID3D12Resource) {
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize) };
    let count = u32::from(d.MipLevels) * layers;
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
    let mut bytes = 0u64;
    // SAFETY: outputs for `count` subresources.
    unsafe {
        host.device
            .GetCopyableFootprints(&d, 0, count, 0, Some(footprints.as_mut_ptr()), None, None, Some(&mut bytes));
    }
    if bytes == 0 || bytes == u64::MAX {
        return;
    }
    let Some((buffer, data)) = list.upload(host, bytes) else {
        return;
    };
    // SAFETY: a mapped buffer of `bytes` bytes, just made.
    unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
    for (i, footprint) in footprints.iter().enumerate() {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above; the list holds the buffer until it is reset.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
        };
        // SAFETY: an open list; both locations name live resources.
        unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
}

/// Levels on demand (`crate::tiles`): the card itself is about to write
/// title texture `resource` in `list` (a copy or a resolve into level
/// `level`, or into every level). If its host copy `texture` was made
/// without memory, the levels written get theirs when the list is
/// submitted, ahead of it on the queue; the ones that have none yet are
/// first written with zeros, here in the same list, so that what the
/// card's write does not cover is not what the tiles' last owner left.
/// To be called before the list is brought to the state of that write.
/// shortcut: two lists that write the same new level, submitted in the
/// other order than recorded, lose the first one's write under the zeros
/// of the other; so does an upload recorded and not yet submitted.
pub(crate) fn card_writes(list: &HostList, resource: This, texture: &ID3D12Resource, level: Option<u32>) {
    let Some(on_demand) = crate::resource::host_tiled(resource) else {
        return;
    };
    let Some(tiled) = on_demand.tiled() else {
        return;
    };
    let levels = match level {
        Some(level) => tiled.with_level(level),
        None => tiled.every_level(),
    };
    if levels == 0 {
        return;
    }
    let fresh = tiled.claim(levels);
    // Of them, the ones whose zeros could not be recorded.
    let mut unzeroed = if host().is_none() { fresh } else { 0 };
    if fresh != 0
        && let Some(host) = host()
    {
        const COPY_DEST: u32 = 0x400;
        crate::list::ensure_state(list, resource, COPY_DEST);
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        for level in (0..u32::from(d.MipLevels).min(32)).filter(|&level| fresh & (1u32 << level) != 0) {
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut bytes = 0u64;
            // SAFETY: outputs for one subresource.
            unsafe {
                host.device
                    .GetCopyableFootprints(&d, level, 1, 0, Some(&mut footprint), None, None, Some(&mut bytes));
            }
            let Some((buffer, data)) = list.upload(host, bytes) else {
                // (With the levels that share its tiles, if it is one of
                // the small ones.)
                unzeroed |= tiled.with_level(level);
                continue;
            };
            // SAFETY: a mapped buffer of `bytes` bytes, just made.
            unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: level },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above; the list holds the buffer until it is reset.
                pResource: unsafe { std::mem::transmute_copy(&buffer) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            // SAFETY: an open list; both locations name live resources.
            unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }
    // A new level without its zeros gets no tiles from this list: the
    // card's write into it is lost (the level reads zeros, as before the
    // write), which is less wrong than a part write over what the tiles'
    // last owner left. The next list that writes it claims it again.
    unzeroed &= fresh;
    if unzeroed != 0 {
        tiled.unclaim(unzeroed);
    }
    let levels = levels & !unzeroed;
    if levels == 0 {
        return;
    }
    let memory = crate::resource::texture_memory(resource).map_or(0, |(memory, _)| memory as u64);
    let step = Claimed {
        on_demand,
        fresh: fresh & !unzeroed,
        ran: std::sync::atomic::AtomicBool::new(false),
    };
    list.defer_host(move || {
        step.ran.store(true, std::sync::atomic::Ordering::Relaxed);
        step.on_demand.card_wrote(levels, memory);
    });
}

impl Staging {
    /// Levels on demand: what says, beside the mapping, which levels of
    /// the texture are the title's now. First the lowest level a live view
    /// of the texture shows (0 without a view that says): the title's own
    /// word, a texture it holds from level 3 on is viewed from level 3.
    /// Then where the next texture placed in this one's span starts, in
    /// bytes from this one's start (`u64::MAX`: none does): for a texture
    /// viewed from level 0 although a neighbour sits where its large
    /// levels would be.
    fn judgement(&self) -> [u64; 2] {
        let start = self.memory as u64;
        let first = crate::descriptor::host::first_viewed(start).map_or(0, u64::from);
        let limit = crate::descriptor::host::next_start(start, start.saturating_add(self.layout.size))
            .map_or(u64::MAX, |at| at - start);
        [first, limit]
    }

    /// What [`Staging::judgement`] said at the last detiling.
    fn judged(&self) -> [u64; 2] {
        use std::sync::atomic::Ordering::Relaxed;
        [self.judged[0].load(Relaxed), self.judged[1].load(Relaxed)]
    }

    /// Levels on demand: the levels that are the title's now, a bit a
    /// level. A level is held if no view starts above it, its bytes end
    /// before the next texture starts, and all of them are mapped. The
    /// smallest levels share the texture's first block and are held
    /// together. (The console layout: that block first, then the other
    /// levels from the smallest up, level 0 last:
    /// `victory_formats::texture::Layout`.) A texture this cannot tell
    /// the levels of holds them all.
    fn held_levels(&self, [first, limit]: [u64; 2]) -> u32 {
        let mips = &self.layout.mips;
        if self.layout.slices != 1 || mips.is_empty() || mips.len() > 32 {
            return u32::MAX;
        }
        let tail = (self.layout.first_tail_mip as usize).min(mips.len());
        let there = |from: u64, to: u64| {
            to > from && to <= limit && committed(self.memory.wrapping_add(from as usize), (to - from) as usize)
        };
        let mut held = 0u32;
        for (level, m) in mips.iter().enumerate().take(tail) {
            let end = if level == 0 { self.layout.slice_size } else { mips[level - 1].offset };
            if level as u64 >= first && there(m.offset, end) {
                held |= 1 << level;
            }
        }
        if tail < mips.len() && there(0, self.layout.alignment.min(self.layout.slice_size)) {
            for level in tail..mips.len() {
                if level as u64 >= first {
                    held |= 1 << level;
                }
            }
        }
        held
    }

    /// Forgets what the staging buffer was last filled from: the next
    /// refresh detiles anew, whether the memory changed or not.
    fn forget(&self) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        *last = Last { converted: last.converted, ..Last::default() };
    }

    /// The title memory the texture is read from: address and bytes.
    pub(crate) fn memory(&self) -> (usize, usize) {
        (self.memory as usize, self.read)
    }

    /// The title's level and the array slice of the staging buffer's part
    /// `i`.
    fn part(&self, i: usize) -> (u32, u32) {
        let mips = self.mips - self.first;
        (self.first + i as u32 % mips, i as u32 / mips)
    }

    /// The host copy holds what the staging buffer was filled from
    /// ([`unchanged`]).
    fn note_held(&self) {
        let hash = self.last.lock().unwrap_or_else(|e| e.into_inner()).hash;
        *self.holds.lock().unwrap_or_else(|e| e.into_inner()) = hash.map(|hash| (self.first, hash));
    }

    /// Whether the staging buffer holds a whole picture ([`Last::convert`]).
    fn converted(&self) -> bool {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).converted
    }

    /// Detiles the texture memory into the staging buffer if it changed
    /// since the last time (and is mapped at all).
    pub(crate) fn refresh(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        let started = std::time::Instant::now();
        let _texture = crate::timeline::span("a texture's refresh");
        let read = if events::driving() && self.untiled() { self.refresh_by_events() } else { self.refresh_watched().0 };
        let preparing = &crate::host::PREPARING;
        preparing[2].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
        preparing[3].fetch_add(read as u64, Relaxed);
    }

    fn movie_plane(&self) -> bool {
        movie_plane(&self.layout, self.on_demand, &self.footprints)
    }

    /// The check as it was (write watch, guards, hash), with what events
    /// said counted when asked for ([`events::checked`]): the bytes read,
    /// and whether a change was found that no event announced.
    fn refresh_watched(&self) -> (usize, bool) {
        let count = events::on() || events::driving() && self.untiled();
        let before = count.then(|| events::DETILED.replace(false));
        let read = self.refresh_now();
        let mut blind = false;
        if let Some(before) = before {
            let changed = events::DETILED.replace(before);
            blind = events::checked(self.memory as usize, self.read, &self.events_seen, &self.events_graced, changed);
        }
        (read, blind)
    }

    /// Marks the texture changed without reading it: the upload the next
    /// list records (or this one's prelude) untiles it on the card.
    fn mark_changed(&self) {
        self.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
        events::DETILED.set(true);
    }

    /// The check of a texture untiled on the card under
    /// `VICTORY_TEXTURE_EVENTS=1`. Returns the bytes of title memory read.
    ///
    /// For its first [`events::learn_frames`] frames (and at least
    /// [`events::LEARN_CHECKS`] checks) it is checked as before, and what
    /// events said is held against it: a change no event announced (at this
    /// check or the one before) puts it on the CPU-written list, where it
    /// stays checked as before (write watch, guards, hash) for the run.
    /// After a clean learning only events mark it changed: streaming writes,
    /// GPU writes in lists (and at the next check again: the card writes
    /// after the submission that announced it), remaps of its pages. Its
    /// memory is neither asked about nor guarded nor read, but by the safety
    /// net now and then ([`events::net_turn`]), which marks it changed if
    /// its bytes changed at all, and lists it if no event since its last
    /// look announced that.
    ///
    /// The card reads the texture when the list's prelude runs, after this
    /// check: an event that comes after this check is found by the next one.
    fn refresh_by_events(&self) -> usize {
        use events::Driven;
        use std::sync::atomic::Ordering::Relaxed;
        let (start, size) = (self.memory as usize, self.read);
        // One upload of a texture picked by index, or a bake: as before.
        if self.once.load(Relaxed) || self.exact.load(Relaxed) {
            events::count(Driven::Other, 1);
            return self.refresh_watched().0;
        }
        let frame = crate::frame::current();
        let mut last = waited(0, || self.last.lock().unwrap_or_else(|e| e.into_inner()));
        let state = &mut last.events;
        if state.learn_until == 0 {
            state.learn_until = frame.saturating_add(events::learn_frames()).max(1);
            state.listed = events::cpu_written(start);
        }
        if state.listed {
            drop(last);
            events::count(Driven::Listed, 1);
            return self.refresh_watched().0;
        }
        if !state.driven {
            if frame < state.learn_until || state.learn_checks < events::LEARN_CHECKS {
                state.learn_checks += 1;
                let from = self.events_seen.load(Relaxed);
                drop(last);
                events::count(Driven::Learning, 1);
                let (read, blind) = self.refresh_watched();
                let mut last = waited(0, || self.last.lock().unwrap_or_else(|e| e.into_inner()));
                if blind {
                    last.events.listed = true;
                    events::listed(start, size, events::Why::Learnt);
                } else {
                    // What the safety net compares with first.
                    last.events.net = last.hash.map(|hash| (hash, from));
                    last.events.net_frame = frame;
                }
                return read;
            }
            state.driven = true;
            events::count(Driven::Graduated, 1);
        }
        events::count(Driven::ByEvents, 1);
        let before = self.events_seen.load(Relaxed);
        let since = events::since(start, size, before);
        self.events_seen.store(since.now, Relaxed);
        let again = std::mem::replace(&mut state.again, since.gpu());
        let changed = since.any() || again;
        if changed {
            events::marked(&since, again);
            // What the host copy holds is no longer known by a hash.
            last.hash = None;
            self.mark_changed();
        }
        let state = &mut last.events;
        if !events::net_turn(&mut state.net_frame, size) {
            events::count(Driven::Avoided, 1);
            events::count(Driven::AvoidedBytes, size as u64);
            return 0;
        }
        events::count(Driven::Net, 1);
        events::count(Driven::NetBytes, size as u64);
        // Through the kernel: pages not there read as zeros (a remap,
        // which is an event, brings them).
        let hash = with_title(self.memory, size, digest);
        if let Some((was, from)) = state.net
            && was != hash
        {
            events::count(Driven::NetChanged, 1);
            if !changed {
                self.mark_changed();
            }
            if !events::since(start, size, from).any() {
                state.listed = true;
                events::listed(start, size, events::Why::Caught);
            }
        }
        state.net = Some((hash, before));
        size
    }

    /// Returns the bytes of title memory read.
    fn refresh_now(&self) -> usize {
        let whole = std::time::Instant::now();
        let read = self.refresh_timed();
        REFRESH_WAITS[3].fetch_add(whole.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
        read
    }

    fn refresh_timed(&self) -> usize {
        let size = self.read;
        let start = self.memory as usize;
        let mut last = waited(0, || self.last.lock().unwrap_or_else(|e| e.into_inner()));
        let last = &mut *last;
        let exact = self.exact.swap(false, std::sync::atomic::Ordering::Relaxed);
        let alone = self.once.load(std::sync::atomic::Ordering::Relaxed);
        // (What the write watch was asked at before this refresh: given back
        // by a refresh that is passed over, [`partial_skip`].)
        let asked_before = last.asked;
        if alone && !exact && last.hash.is_some() {
            return 0;
        }
        if !alone && let Some((now, written)) = waited(1, || crate::watch::writes(start, start + size, false)) {
            if !exact && last.unwritten(&written) {
                return 0;
            }
            // Read through the copy, which stands unmapped pages: memory of
            // big pools is too slow to ask page by page.
            with_read(size, |read| {
                crate::host::copy_mapped(read.as_mut_ptr(), self.memory, size, false);
                // (The asking counts only for a buffer filled whole.)
                if last.convert(None, || self.detile(read)) {
                    last.asked = now;
                }
            });
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexWatched, size as u64);
            return size;
        }
        // View memory has no write-watch, and a texture there was hashed
        // whole at every check: 229 MB and 51 ms a frame in a gameplay view
        // where two textures change (run 58). It is guarded now, as buffers
        // in view memory are: a write of the title's to it faults once and
        // is noted, a mapping is announced by the runtime. While neither
        // happened the texture is as it was. What the guard cannot see (a
        // write to the same pages through another view) is still found by
        // the hash, which is taken every eighth frame only, by the
        // texture's address, so the textures take turns.
        // `VICTORY_TEXTURE_GUARD=0` hashes at every check, as before.
        static GUARD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // The guard saw no write: a change the hash finds came another way.
        let mut blind = false;
        if !alone
            && *GUARD.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_GUARD").is_none_or(|v| v != "0"))
            && let Some((now, written)) = waited(1, || crate::watch::writes(start, start + size, true))
        {
            const HASH_EVERY: u64 = 8;
            // (Also of a buffer never filled: its pages' arrival is told
            // here as a write, and every eighth frame looks all the same. A
            // conversion that failed forgets the asking, [`Last::convert`].)
            let unwritten = last.asked != 0 && written.iter().all(|&(_, w)| w <= last.asked);
            last.asked = now;
            let frame = crate::frame::current();
            let turn = frame
                .wrapping_add((start >> 16) as u64)
                .is_multiple_of(HASH_EVERY);
            // A texture starts hot: one written that way from its first
            // frames on changes before the hash has ever caught it.
            if last.hot_until == 0 {
                last.hot_until = frame + HOT_FRAMES;
            }
            let hot = hot_textures() && frame < last.hot_until;
            if !exact && unwritten && !turn && !hot {
                return 0;
            }
            blind = unwritten;
        }
        // A change the guard did not see: hashed at every check for a while.
        let found_blind = |last: &mut Last| {
            if blind && hot_textures() {
                last.hot_until = crate::frame::current() + HOT_FRAMES;
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::TexHot, 1);
            }
        };
        // A texture partly mapped at its last read, while it streams in:
        // looked at without the lock below where nothing remaps meanwhile
        // ([`seq_partial`]).
        if !exact
            && !no_wait()
            && last.partial.is_some()
            && !last.all_mapped
            && seq_partial()
            && let Some((read, changed)) = self.refresh_partial_seq(last, size, asked_before)
        {
            if changed {
                found_blind(last);
            }
            return read;
        }
        // From here on the texture's memory may be read in place. Held until
        // that read is done: the runtime changes what title memory shows
        // only with this taken alone, so what `committed` finds mapped
        // stays mapped (see `crate::watch::title_memory_reading`; without
        // it a page went between the asking and the read in runs 71 and
        // 74).
        let _mapped = if no_wait() && !exact {
            // Not waited for: while the runtime remaps title memory the
            // texture is read through the kernel instead, whole or not at
            // all (`no_wait`).
            let Some(mapped) = crate::watch::title_memory_reading_now() else {
                return self.refresh_unlocked(last, size);
            };
            mapped
        } else if exact && exact_unlocked() {
            // Exact (a bake's source): read whole through the kernel while
            // the runtime remaps, waited for only if a page is away.
            match crate::watch::title_memory_reading_now() {
                Some(mapped) => mapped,
                None => match self.refresh_exact_unlocked(last, size) {
                    Some(changed) => {
                        if changed {
                            found_blind(last);
                        }
                        return size;
                    }
                    None => waited(2, crate::watch::title_memory_reading),
                },
            }
        } else {
            waited(2, crate::watch::title_memory_reading)
        };
        if !committed(self.memory, size) {
            // Partly mapped: a streamed texture with only some mips' pages
            // there, the usual state while it streams in. Read through the
            // copy, which stands unmapped pages (zeros), and upload what
            // is there; nothing at all mapped changes nothing.
            // shortcut: read again at most every 30 frames (reading around
            // unmapped pages is slow, and nothing tells us when pages
            // arrive): a mip that streams in shows up to 30 frames late;
            // every 2 frames while the last read found only zeros
            // ([`partial_every`]).
            last.all_mapped = false;
            let frame = crate::frame::current();
            if !exact && last.partial.is_some_and(|at| frame < at + partial_every(last)) {
                return 0;
            }
            last.partial = Some(frame);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
            let changed = with_read(size, |read| {
                crate::host::copy_mapped(read.as_mut_ptr(), self.memory, size, false);
                let hash = digest(read);
                if last.hash == Some(hash) {
                    return false;
                }
                if read.iter().all(|&b| b == 0) {
                    last.hash = Some(hash);
                    last.zero = true;
                    return false;
                }
                last.zero = false;
                last.convert(Some(hash), || self.detile(read))
            });
            #[cfg(feature = "diagnostics")]
            if changed {
                crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
            }
            if changed {
                found_blind(last);
            }
            return size;
        }
        // (A texture with pages in views the runtime keeps in its books
        // alone, `VICTORY_SOFT_VIEWS`, has no memory of the host's to read
        // in place: its bytes come from the pages, through the copy, which
        // leaves the views as they are. `_mapped` is held: no view becomes
        // one of those before the read in place below is done.)
        if through_copy() || !crate::watch::soft_runs(self.memory as usize, size).is_empty() {
            return with_title(self.memory, size, |tiled| {
                let hash = digest(tiled);
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
                if last.convert(Some(hash), || self.detile(tiled)) {
                    found_blind(last);
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
                }
                size
            });
        }
        // SAFETY: committed memory of the texture's layout size, and it
        // stays committed while `_mapped` is held.
        let tiled = unsafe { std::slice::from_raw_parts(self.memory, size) };
        let hash = digest(tiled);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
        if last.convert(Some(hash), || self.detile(tiled)) {
            found_blind(last);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
        }
        size
    }

    /// The refresh of a texture that was partly mapped at its last read,
    /// without the lock the runtime remaps under ([`seq_partial`]): the bytes
    /// read and whether they changed, or `None` to do it under the lock (a
    /// change of a mapping was under way, began meanwhile, or the texture is
    /// all mapped now and is read in place).
    fn refresh_partial_seq(&self, last: &mut Last, size: usize, asked_before: u64) -> Option<(usize, bool)> {
        let since = crate::watch::changes();
        if !since.is_multiple_of(2) {
            // A change under way: what the lock would wait for.
            if partial_skip() && last.partial.is_some_and(|at| crate::frame::current() < at + partial_every(last)) {
                // Most likely still partly mapped and not to be read for some
                // frames: passed over, and looked at again next time as if
                // this refresh had not asked the write watch.
                last.asked = asked_before;
                SEQ_PARTIAL[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Some((0, false));
            }
            SEQ_PARTIAL[3].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return None;
        }
        // Nothing remapped from `since` to the last look at `changes` below:
        // what is seen is what the lock would have shown.
        let still = || crate::watch::changes() == since;
        if committed(self.memory, size) {
            last.all_mapped = true;
            return None;
        }
        let frame = crate::frame::current();
        if last.partial.is_some_and(|at| frame < at + partial_every(last)) {
            if still() {
                SEQ_PARTIAL[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Some((0, false));
            }
            SEQ_PARTIAL[3].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return None;
        }
        // As the locked branch for a partly mapped texture does, but the
        // staging buffer and what is remembered change only if nothing was
        // remapped during the read.
        let changed = with_read(size, |read| {
            crate::host::copy_mapped(read.as_mut_ptr(), self.memory, size, false);
            if !still() {
                return None;
            }
            last.partial = Some(frame);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
            let hash = digest(read);
            if last.hash == Some(hash) {
                return Some(false);
            }
            if read.iter().all(|&b| b == 0) {
                last.hash = Some(hash);
                last.zero = true;
                return Some(false);
            }
            last.zero = false;
            Some(last.convert(Some(hash), || self.detile(read)))
        });
        let Some(changed) = changed else {
            SEQ_PARTIAL[3].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return None;
        };
        #[cfg(feature = "diagnostics")]
        if changed {
            crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
        }
        SEQ_PARTIAL[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some((size, changed))
    }

    /// An exact refresh (for a bake) that finds the runtime remapping
    /// title memory ([`exact_unlocked`]): the texture is read whole through
    /// the kernel, which needs no lock and fails if a page of it is not
    /// there; read, it is what title memory holds now, as a read under the
    /// lock would be. `Some(changed)` if read (and detiled if it changed),
    /// `None` if a page was missing: then the refresh waits for the lock
    /// as before.
    fn refresh_exact_unlocked(&self, last: &mut Last, size: usize) -> Option<bool> {
        use std::sync::atomic::Ordering::Relaxed;
        let mut changed = false;
        let read = with_read(size, |read| {
            if !crate::host::read_into(self.memory, read) {
                return false;
            }
            changed = last.convert(Some(digest(read)), || self.detile(read));
            true
        });
        EXACT_UNLOCKED[usize::from(!read)].fetch_add(1, Relaxed);
        read.then_some(changed)
    }

    /// A refresh while the runtime is remapping title memory ([`no_wait`]):
    /// the texture is read through the kernel, which fails if a page of it
    /// is not there at this moment. Then a staging buffer that was filled
    /// before keeps what it holds and the texture is looked at again at its
    /// next refresh (what was learnt about writes to it is forgotten, so
    /// that it is not passed over as unwritten); one never filled takes the
    /// pages that are there ([`Staging::fill`]). Returns the bytes read.
    fn refresh_unlocked(&self, last: &mut Last, size: usize) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        let read = with_read(size, |read| {
            if !crate::host::read_into(self.memory, read) {
                return false;
            }
            last.convert(Some(digest(read)), || self.detile(read));
            true
        });
        if read {
            UNLOCKED[0].fetch_add(1, Relaxed);
            size
        } else if last.hash.is_none() && fill_unlocked() {
            self.fill(last, size)
        } else {
            UNLOCKED[1].fetch_add(1, Relaxed);
            last.asked = 0;
            0
        }
    }

    /// The first filling of the staging buffer while the runtime is
    /// remapping title memory, of a texture not all of which can be read:
    /// with the pages that are there, zeros for the others, as a partly
    /// mapped texture is filled under the lock. Pages that are away only
    /// for the moment of a change (the runtime unmaps the rest of a view to
    /// change one page of it) are read when that change is over. If less
    /// was read than was mapped when the upload was recorded, or is mapped
    /// now, the texture's slots are looked at again.
    fn fill(&self, last: &mut Last, size: usize) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        let start = self.memory as u64;
        let mut there = 0;
        let got = with_read(size, |read| {
            let mut got = 0;
            for _ in 0..4 {
                got = crate::host::read_there(self.memory, read) as u64;
                there = mapped_bytes(self.memory, size);
                if got >= there.max(self.expected.load(Relaxed)) {
                    break;
                }
                crate::watch::change_over();
            }
            if got != 0 {
                last.convert(Some(digest(read)), || self.detile(read));
            }
            got
        });
        last.partial = Some(crate::frame::current());
        UNLOCKED[2].fetch_add(1, Relaxed);
        if got < there.max(self.expected.load(Relaxed)) {
            UNLOCKED[3].fetch_add(1, Relaxed);
            last.asked = 0;
            crate::descriptor::host::read_short(start);
        } else {
            crate::descriptor::host::read_all(start);
        }
        size
    }

    /// Detiles `tiled` (the texture's memory) into the staging buffer: all
    /// of it, or (false) nothing, the buffer left as it was
    /// ([`detile_parts`]).
    fn detile(&self, tiled: &[u8]) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        events::DETILED.set(true);
        // Untiled on the card: what changed is read there, by the upload the
        // next list records (or this one's prelude).
        if self.buffer.is_none() {
            self.dirty.store(true, Relaxed);
            return true;
        }
        // Levels on demand: which levels are the title's is judged here,
        // once, for what the staging buffer holds from now on. The step
        // that gives levels their memory goes by this answer.
        let judged = self.on_demand.then(|| self.judgement());
        let held = judged.map_or(u32::MAX, |judged| self.held_levels(judged));
        #[cfg(feature = "diagnostics")]
        if tiled.iter().all(|&b| b == 0) {
            tracing::debug!(
                memory = ?self.memory,
                desc = ?self.layout.desc,
                "a sampled texture's memory is all zero (not streamed yet, or a failed BCPack read)"
            );
        }
        let parts = self.footprints.iter().zip(&self.rows).enumerate().map(|(i, (footprint, &rows))| {
            let (mip, slice) = self.part(i);
            let f = footprint.Footprint;
            let pitch = f.RowPitch as usize;
            let depth_pitch = pitch * rows as usize;
            // The last row of the last subresource is not padded to its pitch
            // (VIctory 4fc9d70): to the end of the buffer at most, where a
            // block of the pool goes on with another texture's.
            let start = footprint.Offset as usize;
            let end = start.saturating_add(depth_pitch.saturating_mul(f.Depth as usize));
            DetilePart { mip, slice, range: start..end.min(self.bytes as usize), pitch, depth_pitch }
        });
        // SAFETY: the mapped staging buffer (or this texture's piece of a
        // pooled one) is that many bytes; refreshes are one at a time, under
        // `last`'s lock.
        let staging = unsafe { std::slice::from_raw_parts_mut(self.data, self.bytes as usize) };
        if let Err((e, mip, slice)) = detile_parts(&self.layout, tiled, staging, parts, held) {
            tracing::warn!(?e, mip, slice, "texture not detiled");
            return false;
        }
        if let Some(judged) = judged {
            self.judged[0].store(judged[0], Relaxed);
            self.judged[1].store(judged[1], Relaxed);
            self.detiled.store(held, Relaxed);
        }
        self.dirty.store(true, Relaxed);
        true
    }
}

/// One subresource of a staging buffer: the title's level and slice, its
/// bytes in the buffer, and its row and slice pitch there.
struct DetilePart {
    mip: u32,
    slice: u32,
    range: std::ops::Range<usize>,
    pitch: usize,
    depth_pitch: usize,
}

/// Detiles the levels `held` (a bit a level; zeros for the others) of
/// `tiled` into `staging`, part by part: every part is checked before any
/// is written. A list may have recorded a copy from these bytes already,
/// and a conversion that stopped at a later level left the buffer half new
/// and half old for it (avatarmanz PR #419).
fn detile_parts(
    layout: &victory_formats::texture::Layout,
    tiled: &[u8],
    staging: &mut [u8],
    parts: impl Iterator<Item = DetilePart> + Clone,
    held: u32,
) -> Result<(), (victory_formats::texture::Error, u32, u32)> {
    use victory_formats::texture::Error;
    for check in [true, false] {
        for DetilePart { mip, slice, range, pitch, depth_pitch } in parts.clone() {
            let linear = staging.get_mut(range).ok_or((Error::TooSmall, mip, slice))?;
            if mip < 32 && held & (1 << mip) == 0 {
                // Not the title's: zeros, not what lies in that memory.
                if !check {
                    linear.fill(0);
                }
                continue;
            }
            let result = if check {
                layout.check_detile(tiled.len(), mip, slice, linear.len(), pitch, depth_pitch)
            } else {
                layout.detile(tiled, mip, slice, linear, pitch, depth_pitch)
            };
            result.map_err(|e| (e, mip, slice))?;
        }
    }
    Ok(())
}

/// Lets go of a title texture's staging buffer (lists that recorded an
/// upload from it hold it until they have run); the next upload makes one
/// anew.
pub(crate) fn unstage(resource: This) {
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = map.as_mut() {
        map.remove(&(resource as usize));
    }
}

/// Where a staged title texture's memory is: address and bytes.
pub(crate) fn staged_memory(resource: This) -> Option<(u64, u64)> {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let (at, len) = map.as_ref()?.get(&(resource as usize))?.memory();
    Some((at as u64, len as u64))
}

/// A fingerprint of the title memory `[at, at + len)`, never 0: of all of
/// it up to 48 KiB, else of 16 KiB at its start, its middle and its end
/// (a texture streams in whole mips; the small ones lie first). Read
/// through the kernel, so pages not there count as zeros.
pub(crate) fn fingerprint(at: u64, len: u64) -> u64 {
    const WINDOW: usize = 16 << 10;
    thread_local! {
        static READ: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let len = len as usize;
    let mut print = 0u128;
    READ.with(|read| {
        let mut read = read.borrow_mut();
        read.resize(3 * WINDOW, 0);
        let mut take = |from: usize, bytes: usize| {
            read[..bytes].fill(0);
            crate::host::copy_mapped(read.as_mut_ptr(), (at as usize + from) as *const u8, bytes, false);
            print = print.rotate_left(37) ^ digest(&read[..bytes]).0;
        };
        if len <= 3 * WINDOW {
            take(0, len);
        } else {
            take(0, WINDOW);
            take((len / 2) & !0xfff, WINDOW);
            take(len - WINDOW, WINDOW);
        }
    });
    let first = (print as u64 ^ (print >> 64) as u64).to_le_bytes();
    u64::from_le_bytes(first) | 1
}

/// Whether a title texture has a staging buffer: a list recorded its
/// upload, and the lists that sample it check it at submission.
/// For the frame listing: whether a list has uploaded `resource`'s staging
/// buffer, and whether it was detiled since. None: it has none.
#[cfg(feature = "diagnostics")]
pub(crate) fn staged_state(resource: This) -> Option<(bool, bool)> {
    use std::sync::atomic::Ordering::Relaxed;
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let staging = map.as_ref()?.get(&(resource as usize))?;
    Some((staging.uploaded.load(Relaxed), staging.dirty.load(Relaxed)))
}

/// The first level a title texture's staging buffer holds; `u32::MAX`
/// without one.
fn staged_from(resource: This) -> u32 {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref()
        .and_then(|map| map.get(&(resource as usize)))
        .map_or(u32::MAX, |s| s.first)
}

/// Whether the levels from `first` on of `resource`'s host copy were filled
/// from the bytes title memory holds now: an upload would bring nothing new.
/// (Of 787 repeated uploads of a frame that streams 398 were equal in every
/// byte, and a texture uploaded again costs a staging buffer, a detiling and
/// a copy more than this look.) `VICTORY_TEXTURE_SAME=0`: not asked.
pub(crate) fn unchanged(resource: This, first: u32) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_SAME").is_none_or(|v| v != "0")) {
        return false;
    }
    // A view read from a texture the host writes ([`alias`]) takes nothing
    // from title memory: that it holds what an upload before the other
    // texture was written left there says nothing, and the look that found
    // it so left the view as it was (Legendary 65498fd copies at that look;
    // here the look is not made and the pass goes on to the copy).
    if (uav_recheck() || alias_host_written()) && crate::resource::is_aliased(resource) {
        return false;
    }
    let Some(copy) = crate::resource::made_copy(resource) else {
        return false;
    };
    let Some((from, held)) = *copy.holds.lock().unwrap_or_else(|e| e.into_inner()) else {
        return false;
    };
    let Some((memory, desc)) = crate::resource::texture_memory(resource) else {
        return false;
    };
    let Some(layout) = crate::resource::texture_layout(&desc) else {
        return false;
    };
    let layout = &layout.planes[0].layout;
    if from > crate::resource::read_from(layout, first).max(copy.base) {
        return false;
    }
    let size = layout.bytes_from(from) as usize;
    with_read(size, |read| {
        if crate::host::read_there(memory, read) == 0 {
            return false;
        }
        digest(read) == held
    })
}

/// Where the levels from `first` on of a title texture are: address and
/// bytes.
pub(crate) fn title_span(resource: This, first: u32) -> Option<(u64, u64)> {
    let (memory, desc) = crate::resource::texture_memory(resource)?;
    let layout = crate::resource::texture_layout(&desc)?;
    let layout = &layout.planes[0].layout;
    Some((memory as u64, layout.bytes_from(crate::resource::read_from(layout, first))))
}

pub(crate) fn is_staged(resource: This) -> bool {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref().is_some_and(|map| map.contains_key(&(resource as usize)))
}

/// The bytes of a title texture's memory, and whether all of it is mapped,
/// if the texture has been staged for upload.
/// (Whether it is mapped is asked only if `ask`; else it counts as mapped.)
///
/// Only a texture at an address the title mapped
/// ([`crate::resource::at_title_address`]) can have memory that is not
/// there: any other's is ours while it lives. The pass over textures picked
/// by index asked this of every texture it took, 20,000-57,000 every 5 s,
/// each a question of the kernel per 256 pages (13 us each on the pass's
/// thread, more under Wine). Of one at a title address the runtime's views
/// of physical pages answer where they cover it ([`all_there`], one look).
/// From Viva-La-Vice/VIctory-Sh1t-GPU-NVIDIA (`texture.rs` `staged`).
/// `VICTORY_STAGED_ASK_ALL=1`: the kernel is asked of every texture, as
/// before.
pub(crate) fn staged(resource: This, ask: bool) -> Option<(u64, bool)> {
    static ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let s = {
        let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
        map.as_ref()?.get(&(resource as usize))?.clone()
    };
    let whole = !ask
        || if *ALL.get_or_init(|| std::env::var_os("VICTORY_STAGED_ASK_ALL").is_some_and(|v| v == "1")) {
            committed(s.memory, s.read)
        } else {
            !crate::resource::at_title_address(resource) || all_there(s.memory, s.read)
        };
    Some((s.read as u64, whole))
}

/// Whether all of `[at, at + len)` is mapped: by the runtime's views of
/// physical pages where any lies there, else by asking the kernel
/// ([`committed`]); `VICTORY_MAPPED_BY_VIEWS=0`: always the kernel.
fn all_there(at: *const u8, len: usize) -> bool {
    static BY_VIEWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let by_views = *BY_VIEWS.get_or_init(|| std::env::var_os("VICTORY_MAPPED_BY_VIEWS").is_none_or(|v| v != "0"));
    match by_views.then(|| crate::inplace::shown_bytes(at as usize, len)).flatten() {
        Some(there) => there >= len as u64,
        None => committed(at, len),
    }
}

/// Whether `[at, at + len)` is committed memory (streamed textures may be
/// unmapped until their pages arrive).
pub(crate) fn committed(at: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    // Views the runtime keeps in its books alone (`VICTORY_SOFT_VIEWS`) are
    // committed as far as the title goes, and stay as they are; the host is
    // asked about what lies between them.
    let runs = crate::watch::soft_runs(at as usize, len);
    if !runs.is_empty() {
        let (mut from, end) = (at as usize, at as usize + len);
        for (run, bytes) in runs {
            if run > from && !committed_there(from, run - from) {
                return false;
            }
            from = run + bytes;
        }
        return from >= end || committed_there(from, end - from);
    }
    committed_there(at as usize, len)
}

/// [`committed`], of memory the host has mapped or has not.
fn committed_there(at: usize, len: usize) -> bool {
    let (there, of) = readable(at, len, true);
    there == of
}

/// Of the kernel's pages that hold `[at, at + len)` (`len > 0`): how many
/// can be read, and how many there are; with `all`, it stops at the first
/// that cannot. One question to the kernel for up to 256 pages at once
/// (`QueryWorkingSetEx`: the state of each page asked about, no walk); a
/// page not in the working set may still be there (never touched, or
/// trimmed), and a one-byte read through the kernel says.
/// A page that is committed and may not be read counts as not there, which
/// is what the callers ask for: they read or write the memory next.
fn readable(at: usize, len: usize, all: bool) -> (usize, usize) {
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const KERNEL_PAGE: usize = 4096;
    let (first, last) = (at / KERNEL_PAGE, at.saturating_add(len - 1) / KERNEL_PAGE);
    let of = last - first + 1;
    let mut there = 0;
    // SAFETY: plain data.
    let mut info: [PSAPI_WORKING_SET_EX_INFORMATION; 256] = unsafe { std::mem::zeroed() };
    let mut page = first;
    while page <= last {
        let n = (last - page + 1).min(info.len());
        for (i, entry) in info[..n].iter_mut().enumerate() {
            entry.VirtualAddress = ((page + i) * KERNEL_PAGE) as *mut _;
        }
        // SAFETY: `n` entries of the size given; our own process.
        let asked = unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                info.as_mut_ptr().cast(),
                (n * size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32,
            )
        } != 0;
        for (i, entry) in info[..n].iter().enumerate() {
            // Bit 0 of the answer: the page is in the working set.
            // SAFETY: plain data the query filled in.
            let valid = asked && unsafe { entry.VirtualAttributes.Flags } & 1 != 0;
            let mut byte = [0u8];
            if valid || crate::host::read_into(((page + i) * KERNEL_PAGE) as *const u8, &mut byte) {
                there += 1;
            } else if all {
                return (there, of);
            }
        }
        page += n;
    }
    (there, of)
}

/// How many bytes of `[at, at + len)` are committed memory: all of a
/// texture that is there, some of one streaming in (its smaller mips lie
/// at the start of its memory, and their pages are mapped first), none of
/// one not there. With neither the first nor the last page committed the
/// answer is none without a look at the pages between (two queries for the
/// slots whose texture is away, which are asked again and again).
pub(crate) fn mapped_bytes(at: *const u8, len: usize) -> u64 {
    if len == 0 {
        return 0;
    }
    let start = at as usize;
    let end = start.saturating_add(len);
    // Streamed textures lie in views of physical pages, of which the runtime
    // knows which are there: one look, where the host was asked for every
    // 64 KiB of the texture (and once more for each that is not there).
    // `VICTORY_MAPPED_BY_VIEWS=0`: the host is asked, as before.
    static BY_VIEWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *BY_VIEWS.get_or_init(|| std::env::var_os("VICTORY_MAPPED_BY_VIEWS").is_none_or(|v| v != "0"))
        && let Some(there) = crate::inplace::shown_bytes(start, len)
    {
        return there;
    }
    if !committed(at, 1) && !committed((end - 1) as *const u8, 1) {
        return 0;
    }
    // By 64 KiB block, one page asked of each: the title's memory is
    // mapped in blocks of that size (the console's page), and the
    // answer is a measure of how much of a texture has arrived, not a
    // promise that every byte can be read (the upload reads through the
    // kernel). By page, a texture half there cost a failed kernel read
    // for each of its missing pages, every frame it stayed due: 1,663
    // textures "uploaded in part" kept the pass over the heap's views at
    // 90-160 ms a frame (run 81).
    const BLOCK: usize = 64 << 10;
    let mut there = 0u64;
    let mut block = start & !(BLOCK - 1);
    while block < end {
        let (lo, hi) = (block.max(start), block.saturating_add(BLOCK).min(end));
        // (`committed`: a view kept in the runtime's books alone counts.)
        if committed(lo as *const u8, 1) {
            there += (hi - lo) as u64;
        }
        block = block.saturating_add(BLOCK);
    }
    there
}

/// Whether a texture is a CPU-written linear movie plane (its upload goes
/// through a per-list buffer of its own, [`upload_from`]).
fn movie_plane(layout: &victory_formats::texture::Layout, on_demand: bool, footprints: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT]) -> bool {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UNORM;
    let desc = &layout.desc;
    !on_demand
        && desc.dimension == victory_formats::texture::Dimension::Tex2d
        && desc.swizzle.0 == 0
        && desc.depth == 1
        && desc.mips == 1
        && desc.samples == 1
        && footprints.len() == 1
        && footprints[0].Offset == 0
        && footprints[0].Footprint.Format == DXGI_FORMAT_R8_UNORM
}

/// The staging state of a title texture, made on first use. With
/// `untile` it may have no staging buffer: untiled on the card from
/// title memory in place ([`untile`]); without, it has one (a texture back
/// on the CPU path).
fn staging(resource: This, copy: &crate::resource::HostTexture, first: u32, untile: bool) -> Option<Arc<Staging>> {
    let texture = &copy.texture;
    // Asked before the table is locked: the sweep lets go of a staging
    // buffer with its texture's host side locked, in that order.
    let on_demand = crate::resource::host_tiled(resource).is_some();
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    if let Some(s) = map.get(&(resource as usize))
        && s.first <= first.max(copy.base)
        && s.serial == copy.serial
        && (untile || !s.untiled())
    {
        return Some(s.clone());
    }
    let (memory, desc) = crate::resource::texture_memory(resource)?;
    let Some(layout) = crate::resource::texture_layout(&desc).map(|t| t.planes[0].layout.clone())
    else {
        once!(
            ?desc,
            "texture contents without a console layout not uploaded"
        );
        return None;
    };
    if layout.desc.swizzle.xor() {
        once!(?desc, "texture contents in an XOR mode not uploaded");
        return None;
    }
    let host = host()?;
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let level0 = copy.base;
    let mips = level0 + u32::from(d.MipLevels);
    let first = crate::resource::read_from(&layout, first).max(level0).min(mips - 1);
    let read = layout.bytes_from(first) as usize;
    let count = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        mips - first
    } else {
        (mips - first) * u32::from(d.DepthOrArraySize)
    };
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
    let mut rows = vec![0u32; count as usize];
    let mut total = 0;
    // SAFETY: outputs for `count` subresources.
    unsafe {
        host.device.GetCopyableFootprints(
            &d,
            first - level0,
            count,
            0,
            Some(footprints.as_mut_ptr()),
            Some(rows.as_mut_ptr()),
            None,
            Some(&mut total),
        );
    }
    // Untiled on the card: no staging buffer. (Whether the texture is in
    // place is asked at each upload.)
    let untiled = untile && untile::on() && {
        let subs = untile::subs(&layout, first, mips, &footprints, &rows);
        untile::plan(&layout, on_demand, movie_plane(&layout, on_demand, &footprints), subs.as_deref().map_err(|w| *w))
    };
    let (piece, buffer, base, data, staged) = if untiled {
        (None, None, 0, std::ptr::null_mut(), 0)
    } else {
        let (piece, buffer, base, data) = match crate::pool::staging(host, total) {
            Some((piece, buffer, base, data)) => (Some(piece), buffer, base, data),
            None => {
                let speculative = PICKING.get().is_some() && !BAKING.get();
                if crate::residency::upload_refused()
                    || (speculative && !crate::residency::allow_staging_growth(false))
                {
                    crate::residency::note_staging_deferred();
                    return None;
                }
                let (buffer, data) = host.upload_buffer(total)?;
                crate::host::name(&buffer, || {
                    format!(
                        "staging of {resource:?} {}x{}x{} f{}",
                        d.Width, d.Height, d.DepthOrArraySize, d.Format.0
                    )
                });
                (None, buffer, 0, data)
            }
        };
        (piece, Some(buffer), base, data, total)
    };
    tracing::debug!(?desc, total, untiled, "texture contents uploaded from title memory");
    STAGED[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    STAGED[1].fetch_add(staged, std::sync::atomic::Ordering::Relaxed);
    let s = Arc::new(Staging {
        of: resource as usize,
        late: std::sync::atomic::AtomicBool::new(false),
        buffer,
        untile_bytes: total.saturating_add(256),
        events_seen: std::sync::atomic::AtomicU64::new(0),
        events_graced: std::sync::atomic::AtomicBool::new(false),
        base,
        _piece: piece,
        #[cfg(feature = "diagnostics")]
        size: total,
        data,
        footprints,
        rows,
        layout,
        mips,
        first,
        level0,
        read,
        serial: copy.serial,
        holds: copy.holds.clone(),
        once: std::sync::atomic::AtomicBool::new(once() && !on_demand && PICKING.get().is_some()),
        bytes: staged,
        memory,
        last: Mutex::default(),
        dirty: std::sync::atomic::AtomicBool::new(true),
        uploaded: std::sync::atomic::AtomicBool::new(false),
        used: std::sync::atomic::AtomicU64::new(crate::host::moment()),
        expected: std::sync::atomic::AtomicU64::new(0),
        on_demand,
        detiled: std::sync::atomic::AtomicU32::new(0),
        judged: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
        waiting: std::sync::atomic::AtomicU64::new(0),
        exact: std::sync::atomic::AtomicBool::new(BAKING.get()),
    });
    map.insert(resource as usize, s.clone());
    Some(s)
}

#[cfg(test)]
mod partial_tests {
    use super::{Last, partial_every};

    /// A partly mapped texture whose last read found only zeros is read
    /// again in 2 frames, one with something in it after 30.
    #[test]
    fn a_texture_read_as_zeros_is_looked_at_again_soon() {
        let mut last = Last::default();
        assert_eq!(partial_every(&last), 30);
        last.zero = true;
        assert_eq!(partial_every(&last), 2);
    }
}

/// After avatarmanz PR #419.
#[cfg(test)]
mod detile_retry {
    use super::{DetilePart, Last, detile_parts, digest};
    use victory_formats::texture::{Desc, Dimension, Error, Layout, Swizzle};

    fn layout() -> Layout {
        Layout::new(&Desc {
            dimension: Dimension::Tex2d,
            width: 4,
            height: 1,
            depth: 1,
            mips: 2,
            element_bytes: 1,
            block: 1,
            samples: 1,
            swizzle: Swizzle::LINEAR,
        })
        .unwrap()
    }

    // The output rows are four and two bytes. With the second cut short the
    // first level's detiling runs before the second says TooSmall.
    fn refresh(last: &mut Last, layout: &Layout, input: &[u8], output: &mut [u8], calls: &mut usize) -> bool {
        last.convert(Some(digest(input)), || {
            *calls += 1;
            let (first, second) = output.split_at_mut(4);
            layout.detile(input, 0, 0, first, 4, 4).unwrap();
            layout.detile(input, 1, 0, second, 2, 2).is_ok()
        })
    }

    /// Memory as it was is converted again after a conversion that failed
    /// at a later level, and not again after one that ran to its end.
    #[test]
    fn unchanged_input_retries_a_failed_detile_then_skips_a_completed_one() {
        let layout = layout();
        let input = vec![0x42; layout.size as usize];
        let mut output = [0; 6];
        let mut last = Last::default();
        let mut calls = 0;
        assert!(!refresh(&mut last, &layout, &input, &mut output[..5], &mut calls));
        assert_eq!(output, [0x42, 0x42, 0x42, 0x42, 0, 0]);
        assert!(!last.converted && last.hash.is_none());
        assert!(refresh(&mut last, &layout, &input, &mut output, &mut calls));
        assert_eq!(output, [0x42; 6]);
        assert!(last.converted);
        assert_eq!(last.hash, Some(digest(&input)));
        assert!(!refresh(&mut last, &layout, &input, &mut output, &mut calls));
        assert_eq!(calls, 2);
    }

    /// A conversion of new bytes that failed forgets the digest and the
    /// write watch's asking: the bytes before it are converted again too.
    #[test]
    fn a_partial_replacement_cannot_skip_restoring_the_last_complete_input() {
        let layout = layout();
        let a = vec![0xa1; layout.size as usize];
        let b = vec![0xb2; layout.size as usize];
        let mut output = [0; 6];
        let mut last = Last::default();
        let mut calls = 0;
        assert!(refresh(&mut last, &layout, &a, &mut output, &mut calls));
        assert_eq!(output, [0xa1; 6]);
        last.asked = 7;
        assert!(last.unwritten(&[(0, 7)]) && !last.unwritten(&[(0, 8)]));
        assert!(!refresh(&mut last, &layout, &b, &mut output[..5], &mut calls));
        assert_eq!(output, [0xb2, 0xb2, 0xb2, 0xb2, 0xa1, 0xa1]);
        assert!(!last.converted);
        assert_eq!(last.hash, None);
        assert_eq!(last.asked, 0);
        assert!(!last.unwritten(&[]));
        assert!(refresh(&mut last, &layout, &a, &mut output, &mut calls));
        assert_eq!(output, [0xa1; 6]);
        assert_eq!(calls, 3);
    }

    /// The staging buffer is written only when every part can be: a list
    /// may have recorded a copy from it already.
    #[test]
    fn keeps_staging_intact_when_a_later_mip_is_short() {
        let layout = layout();
        let tiled = vec![0x42; layout.size as usize];
        let parts = |end| {
            [(0, 0..4, 4), (1, 4..end, 2)]
                .into_iter()
                .map(|(mip, range, pitch)| DetilePart { mip, slice: 0, range, pitch, depth_pitch: pitch })
        };
        // The first level would be written (every level held) or zeroed
        // (only level 1 held) before the second fails.
        for held in [u32::MAX, 0b10] {
            let mut staging = [0xa1; 6];
            assert_eq!(
                detile_parts(&layout, &tiled, &mut staging, parts(5), held),
                Err((Error::TooSmall, 1, 0))
            );
            assert_eq!(staging, [0xa1; 6]);
            detile_parts(&layout, &tiled, &mut staging, parts(6), held).unwrap();
            assert_eq!(staging[..4], [if held == u32::MAX { 0x42 } else { 0 }; 4]);
            assert_eq!(staging[4..], [0x42; 2]);
        }
    }

    /// Write-watched memory, which has no digest: a failed conversion is
    /// tried again, and forgetting what a buffer was filled from does not
    /// make it one never filled.
    #[test]
    fn a_failed_watched_conversion_is_tried_again() {
        let mut last = Last { asked: 7, ..Last::default() };
        assert!(!last.convert(None, || false));
        assert_eq!((last.asked, last.converted), (0, false));
        assert!(last.convert(None, || true));
        assert!(last.converted);
        assert!(last.convert(None, || true), "converted whenever it is due");
        let forgotten = Last { converted: last.converted, ..Last::default() };
        assert!(forgotten.converted && forgotten.hash.is_none());
    }
}

#[cfg(test)]
mod title_memory_tests {
    use super::with_title;

    /// Title memory whose tail is reserved and not committed reads through
    /// the copy as its bytes and then zeros, without a fault; so does
    /// memory a page of which is taken away between two reads, and the
    /// zeros are zeros whatever the read buffer held before.
    #[test]
    fn an_uncommitted_tail_reads_as_zeros() {
        use windows_sys::Win32::System::Memory::*;
        const HEAD: usize = 0xb_0000;
        const SIZE: usize = 0x20_0000;
        // SAFETY: a private reservation of our own; only committed pages
        // are written in place, and nothing else reads them in place.
        unsafe {
            // The read buffer holds something else first.
            let other = vec![0x77u8; SIZE];
            with_title(other.as_ptr(), SIZE, |bytes| assert!(bytes.iter().all(|&b| b == 0x77)));
            let base = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            assert_eq!(VirtualAlloc(base.cast(), HEAD, MEM_COMMIT, PAGE_READWRITE), base.cast());
            base.write_bytes(0x5a, HEAD);
            with_title(base, SIZE, |bytes| {
                assert!(bytes[..HEAD].iter().all(|&b| b == 0x5a), "what is mapped");
                assert!(bytes[HEAD..].iter().all(|&b| b == 0), "what is not: zeros");
            });
            // The title takes a page in the middle away: zeros from then
            // on, the rest as before.
            assert_ne!(VirtualFree(base.add(0x4_0000).cast(), 0x1_0000, MEM_DECOMMIT), 0);
            with_title(base, SIZE, |bytes| {
                assert!(bytes[..0x4_0000].iter().all(|&b| b == 0x5a));
                assert!(bytes[0x4_0000..0x5_0000].iter().all(|&b| b == 0));
                assert!(bytes[0x5_0000..HEAD].iter().all(|&b| b == 0x5a));
                assert!(bytes[HEAD..].iter().all(|&b| b == 0));
            });
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
        }
    }

    /// The texture both device-loss runs named last (16 texels wide, 4 or 8
    /// high, format 10, layout 0x100, console flags 0x300000; its memory
    /// began 0x300 into a page in run 73 and 0x700 in run 72, and here also
    /// 0xf00, so that a page line runs through it): what the detiling is
    /// given and what it writes are the same read in place and read through
    /// the copy, and the rows it writes end where the staging buffer the
    /// host sizes for it ends (896 bytes for 4 rows of 128 bytes 256 apart,
    /// 1,920 for 8).
    #[test]
    fn the_small_texture_of_runs_72_and_73_detiles_the_same_both_ways() {
        use windows_sys::Win32::System::Memory::*;
        for (height, within) in [(4u32, 0x300usize), (8, 0x700), (4, 0xf00), (8, 0xf00)] {
            // The description as the log printed it, word for word.
            let words: [u32; 14] = [3, 0, 0, 0, 16, 0, height, 65537, 10, 1, 0, 256, 3_145_728, 0];
            // SAFETY: fourteen words are a resource description (56 bytes,
            // plain numbers).
            let desc: crate::resource::ResourceDesc = unsafe { std::mem::transmute(words) };
            let layout = crate::resource::texture_layout(&desc)
                .expect("a console layout")
                .planes[0]
                .layout
                .clone();
            let size = layout.size as usize;
            let (row, pitch) = (16 * 8, 256usize);
            assert!(size >= row * height as usize, "the layout holds every texel");
            // Committed pages and a reserved one after them; the texture
            // begins `within` bytes into the first, as the title placed it.
            // SAFETY: our own reservation; the committed part is written
            // and read in place, by this thread alone.
            unsafe {
                let pages = size.div_ceil(4096) + 1;
                let base = VirtualAlloc(std::ptr::null(), (pages + 1) * 4096, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
                assert!(!base.is_null());
                assert_eq!(VirtualAlloc(base.cast(), pages * 4096, MEM_COMMIT, PAGE_READWRITE), base.cast());
                for i in 0..pages * 4096 {
                    base.add(i).write((i * 7 + i / 251) as u8);
                }
                let memory = base.add(within);
                let in_place = std::slice::from_raw_parts(memory, size);
                // The bytes: the same in place and through the copy.
                with_title(memory, size, |copied| assert_eq!(copied, in_place));
                // What the detiling writes: the same, and inside the bytes
                // the host's staging buffer for this texture has.
                let staged = (height as usize - 1) * pitch + row;
                assert_eq!(staged, if height == 4 { 896 } else { 1920 });
                let detile = |tiled: &[u8]| {
                    // The slice `Staging::detile` hands over: whole rows.
                    let mut linear = vec![0xeeu8; pitch * height as usize];
                    layout
                        .detile(tiled, 0, 0, &mut linear, pitch, pitch * height as usize)
                        .expect("detiled");
                    linear
                };
                let direct = detile(in_place);
                let through = with_title(memory, size, |copied| detile(copied));
                assert_eq!(direct, through);
                for y in 0..height as usize {
                    assert!(direct[y * pitch..][..row].iter().any(|&b| b != 0xee), "row {y} written");
                    assert!(direct[y * pitch + row..(y + 1) * pitch].iter().all(|&b| b == 0xee), "nothing past row {y}");
                }
                // A buffer of exactly the staged bytes is enough.
                let mut exact = vec![0u8; staged];
                layout
                    .detile(in_place, 0, 0, &mut exact, pitch, pitch * height as usize)
                    .expect("the staging buffer's bytes are enough");
                assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
            }
        }
    }
}

/// How long this PC's card takes to make the allocations a staged texture needs, for
/// `cargo test -p victory-gpu allocation_costs -- --ignored --nocapture`.
#[cfg(test)]
mod allocation_costs {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn texture(size: u32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size),
            Height: size,
            DepthOrArraySize: 1,
            MipLevels: 0,
            Format: DXGI_FORMAT_BC7_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        }
    }

    fn buffer(size: u64) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        }
    }

    fn committed(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, flags: D3D12_HEAP_FLAGS, desc: &D3D12_RESOURCE_DESC) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let state = if kind == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COMMON };
        let mut out = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap, flags, desc, state, None, &mut out) }.expect("committed");
        out.unwrap()
    }

    fn timed(what: &str, n: usize, threads: usize, make: &(dyn Fn(usize) -> ID3D12Resource + Sync)) {
        let began = std::time::Instant::now();
        let all: Vec<_> = std::thread::scope(|s| {
            (0..threads)
                .map(|t| s.spawn(move || (t..n).step_by(threads).map(make).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        });
        let took = began.elapsed().as_secs_f64() * 1e3;
        println!("{what}, {threads} thread(s): {n} in {took:.1} ms, {:.0} us each", took * 1e3 / n as f64);
        drop(all);
    }

    /// What a look at how much of a texture is there costs: by questions to
    /// the host, and by the runtime's record of its views.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn look_costs() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const BLOCK: usize = 64 << 10;
        for (name, blocks, there) in [("350 KB, all there", 6, 6), ("22 MB, all there", 350, 350), ("22 MB, 1 MB there", 350, 16)] {
            let make = || {
                // SAFETY: a reservation of our own, of which the first part
                // is committed and touched.
                unsafe {
                    let at = VirtualAlloc(std::ptr::null(), blocks * BLOCK, MEM_RESERVE, PAGE_READWRITE);
                    VirtualAlloc(at, there * BLOCK, MEM_COMMIT, PAGE_READWRITE);
                    std::ptr::write_bytes(at.cast::<u8>(), 1, there * BLOCK);
                    at as usize
                }
            };
            let (asked, noted) = (make(), make());
            for block in 0..there {
                crate::title_memory_view(noted + block * BLOCK, BLOCK, 9, 0);
            }
            for (how, at) in [("asking the host", asked), ("by the views", noted)] {
                const N: u32 = 200;
                let began = std::time::Instant::now();
                for _ in 0..N {
                    assert_eq!(super::mapped_bytes(at as *const u8, blocks * BLOCK), (there * BLOCK) as u64);
                }
                println!("{name}, {how}: {:.1} us a look", began.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            }
            crate::inplace::views_gone(noted, blocks * BLOCK);
        }
    }

    /// The digest tells every length and every changed byte apart, zeros
    /// among them.
    #[test]
    fn a_digest_tells_bytes_apart() {
        use super::digest;
        let zeros = [0u8; 400];
        let mut seen: Vec<super::Digest> = (0..400).map(|n| digest(&zeros[..n])).collect();
        for at in 0..400 {
            for value in [1u8, 0x80, 0xff] {
                let mut bytes = zeros;
                bytes[at] = value;
                seen.push(digest(&bytes));
            }
        }
        let text: Vec<u8> = (0..400u32).map(|i| (i * 37 >> 2) as u8).collect();
        for at in 0..399 {
            let mut bytes = text.clone();
            bytes.swap(at, at + 1);
            if bytes != text {
                seen.push(digest(&bytes));
            }
        }
        seen.push(digest(&text));
        let n = seen.len();
        seen.sort_unstable_by_key(|d| d.0);
        seen.dedup();
        assert_eq!(seen.len(), n);
        assert_eq!(digest(&text), digest(&text.clone()));
    }

    /// What a texture met for the first time costs, by step, in
    /// milliseconds a megabyte on one thread: for whether a store of
    /// detiled copies on disk could be worth it (its key is a hash of the
    /// title's bytes, so reading and hashing them stay; `VICTORY_BENCH_FILE`
    /// is a big file to read past the system's cache).
    #[test]
    #[ignore = "a measurement, not a check"]
    fn cold_texture_costs() {
        let Some(host) = crate::host::host() else { return };
        let desc = [3u32, 0, 0, 0, 1024, 0, 1024, 0xb_0001, 98, 1, 0, 0x105, 0, 0];
        // SAFETY: 56 bytes in the description's layout.
        let desc = unsafe { desc.as_ptr().cast::<crate::resource::ResourceDesc>().read_unaligned() };
        let layout = crate::resource::texture_layout(&desc).unwrap().planes[0].layout.clone();
        let size = layout.size as usize;
        let title: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let (_buffer, up) = host.upload_buffer(2 * layout.size).unwrap();
        // SAFETY: the mapping.
        let up = unsafe { std::slice::from_raw_parts_mut(up, 2 * size) };
        let mut read = vec![0u8; size];
        const N: u32 = 200;
        let per_mb = |t: std::time::Duration| t.as_secs_f64() * 1e3 / (f64::from(N) * size as f64 / 1e6);
        let timed = |what: &str, f: &mut dyn FnMut()| {
            f();
            let started = std::time::Instant::now();
            (0..N).for_each(|_| f());
            println!("{what}: {:.3} ms/MB", per_mb(started.elapsed()));
        };
        timed("read through the kernel or a safe copy", &mut || {
            std::hint::black_box(crate::host::read_into(title.as_ptr(), &mut read));
        });
        timed("blake3", &mut || {
            std::hint::black_box(blake3::hash(&title));
        });
        timed("digest", &mut || {
            std::hint::black_box(super::digest(&title));
        });
        timed("detiled into upload memory", &mut || {
            let mut at = 0;
            for (mip, m) in layout.mips.iter().enumerate() {
                let pitch = (m.width as usize * 16).next_multiple_of(256);
                let len = pitch * m.height as usize;
                layout.detile(&title, mip as u32, 0, &mut up[at..at + len], pitch, len).unwrap();
                at += len.next_multiple_of(512);
            }
        });
        timed("copied into upload memory", &mut || up[..size].copy_from_slice(&title));
        if let Some(file) = std::env::var_os("VICTORY_BENCH_FILE") {
            use std::os::windows::fs::{FileExt, OpenOptionsExt};
            const NO_BUFFERING: u32 = 0x2000_0000;
            let file = std::fs::OpenOptions::new().read(true).custom_flags(NO_BUFFERING).open(file).unwrap();
            let len = file.metadata().unwrap().len();
            let mut block = vec![0u8; size + 4096];
            let skew = block.as_ptr().align_offset(4096);
            let n = size / 4096 * 4096;
            let mut at = 0u64;
            timed("read from the disk, one request at a time", &mut || {
                at = (at + 7919 * 4096 * 64) % (len - n as u64) / 4096 * 4096;
                file.seek_read(&mut block[skew..skew + n], at).unwrap();
            });
        }
    }

    #[test]
    #[ignore = "a measurement, not a check"]
    fn allocation_costs() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let not_zeroed = D3D12_HEAP_FLAG_CREATE_NOT_ZEROED;
        const N: usize = 1000;
        for size in [128u32, 512, 1024] {
            let (t, b) = (texture(size), buffer(u64::from(size * size) * 4 / 3 + 65536));
            println!("-- BC7 {size}x{size}");
            for threads in [1, 4, 8] {
                timed("texture committed", N, threads, &|_| committed(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_FLAG_NONE, &t));
                timed("texture committed not zeroed", N, threads, &|_| committed(device, D3D12_HEAP_TYPE_DEFAULT, not_zeroed, &t));
                let mapped = |flags| {
                    let b = &b;
                    move |_| {
                        let r = committed(device, D3D12_HEAP_TYPE_UPLOAD, flags, b);
                        let mut data = std::ptr::null_mut();
                        // SAFETY: a live upload buffer.
                        unsafe { r.Map(0, None, Some(&mut data)) }.unwrap();
                        // SAFETY: the first byte of the mapping (its first touch).
                        unsafe { data.cast::<u8>().write_volatile(1) };
                        r
                    }
                };
                timed("staging committed and mapped", N, threads, &mapped(D3D12_HEAP_FLAG_NONE));
                timed("staging committed and mapped, not zeroed", N, threads, &mapped(not_zeroed));
            }
            // SAFETY: plain query.
            let info = unsafe { device.GetResourceAllocationInfo(0, &[t]) };
            let per_heap = ((64u64 << 20) / info.SizeInBytes).max(1) as usize;
            let heaps: Vec<ID3D12Heap> = (0..N.div_ceil(per_heap))
                .map(|_| {
                    let desc = D3D12_HEAP_DESC {
                        SizeInBytes: per_heap as u64 * info.SizeInBytes,
                        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | not_zeroed,
                        ..Default::default()
                    };
                    let mut heap = None;
                    // SAFETY: plain creation.
                    unsafe { device.CreateHeap(&desc, &mut heap) }.expect("heap");
                    heap.unwrap()
                })
                .collect();
            let place = |i: usize| {
                let mut out: Option<ID3D12Resource> = None;
                let at = (i % per_heap) as u64 * info.SizeInBytes;
                // SAFETY: a part of a live heap no other texture has.
                unsafe { device.CreatePlacedResource(&heaps[i / per_heap], at, &t, D3D12_RESOURCE_STATE_COMMON, None, &mut out) }.expect("placed");
                out.unwrap()
            };
            timed("texture placed in 64 MB heaps", N, 1, &place);
            timed("texture placed in 64 MB heaps", N, 8, &place);
        }
    }
}
