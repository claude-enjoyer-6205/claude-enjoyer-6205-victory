//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

#[cfg(windows)]
mod ambient;
#[cfg(windows)]
mod alloc;
#[cfg(all(windows, feature = "diagnostics"))]
mod capture;
#[cfg(windows)]
#[allow(dead_code)]
mod compose;
pub mod console;
#[cfg(all(windows, feature = "diagnostics"))]
mod copystat;
#[cfg(all(windows, feature = "diagnostics"))]
mod cullstat;
#[cfg(all(windows, feature = "diagnostics"))]
mod titleaudit;

/// Where the title's main image is mapped (set by the HLE; 0 before): the
/// diagnostics read title globals by their image offsets.
pub static TITLE_IMAGE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The title's image is mapped ([`TITLE_IMAGE`] set): the game settings
/// that are set are written into its settings collection before its
/// settings apply runs.
pub fn title_image_mapped() {
    #[cfg(windows)]
    titleknobs::early();
}
#[cfg(all(windows, feature = "diagnostics"))]
mod faultbook;
#[cfg(windows)]
mod lodknob;
#[cfg(windows)]
mod titleknobs;
#[cfg(windows)]
mod titleseq;
#[cfg(windows)]
mod cores;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod draw;
pub mod dxgi;
pub mod fence;
pub mod frame;
#[cfg(all(windows, feature = "diagnostics"))]
mod book;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod indirect;
#[cfg(windows)]
mod inplace;
#[cfg(windows)]
mod port;
#[cfg(windows)]
pub use port::{port_private, port_private_gone};
#[cfg(windows)]
mod port_cbv;
#[cfg(windows)]
mod port_journal;
#[cfg(windows)]
pub mod port_descriptors;
#[cfg(windows)]
mod land;
pub mod list;
pub mod object;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
pub(crate) mod fgstat;
#[cfg(windows)]
mod ffx;
#[cfg(windows)]
mod framegen;
#[cfg(windows)]
pub mod fsrcheck;
#[cfg(windows)]
pub mod upscale;
pub mod pipeline;
#[cfg(windows)]
mod picked;
#[cfg(windows)]
mod pool;
#[cfg(windows)]
mod profile;
#[cfg(all(windows, feature = "diagnostics"))]
mod popwatch;
#[cfg(windows)]
mod primitive;
pub mod query;
pub mod queue;
#[cfg(all(windows, feature = "diagnostics"))]
pub mod replay;
#[cfg(windows)]
mod residency;
pub mod resource;
pub mod root;
#[cfg(windows)]
mod safecopy;
#[cfg(windows)]
mod sampler;
#[cfg(windows)]
pub mod shader_cache;
#[cfg(windows)]
mod making;
mod manyread;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod shadow;
#[cfg(windows)]
mod tiles;
pub mod signature;
mod switch;
#[cfg(windows)]
mod table_cache;
#[cfg(windows)]
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
mod ab;
#[cfg(windows)]
mod tdr;
#[cfg(windows)]
mod texture;
pub mod timeline;
#[cfg(windows)]
mod title_memory;
#[cfg(windows)]
pub mod titlewrite;
#[cfg(windows)]
mod upload;
#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod wc;
/// Which host copies the copying is for (`VICTORY_COPY_WHO`).
mod who;
#[cfg(windows)]
mod texback;
/// `memcmp` of our own for the whole program (`VICTORY_MEMCMP_SSE2=1`).
#[cfg(all(windows, target_arch = "x86_64"))]
mod memcmp;
/// Driver-mapped unified memory (`VICTORY_UNIFIED=1` or `auto`; from VIctory-xmem).
#[cfg(windows)]
pub mod um;

#[cfg(windows)]
pub use host::on_failure;

/// What this thread is doing in the host driver now, if it is making or
/// loading a pipeline: for the thread's crash report, which then names the
/// pipeline and its shaders.
#[cfg(windows)]
pub fn thread_doing() -> Option<String> {
    pipeline::library::doing()
}

/// Whether `switch` is on now, if it is one of those `VICTORY_AB` turns on and
/// off while the title runs (`ab`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn switched(switch: &str) -> Option<bool> {
    ab::pick(switch)
}

/// For other crates' switches read like `opted_live!` (in every build): the
/// number `VICTORY_AB` gives `switch`, if it names it ([`live_on`]).
#[cfg(windows)]
pub fn live_bit(switch: &str) -> Option<u32> {
    ab::bit(switch)
}

/// Whether the switch of that number ([`live_bit`]) is on now.
#[cfg(windows)]
pub fn live_on(bit: u32) -> bool {
    ab::on(bit)
}

/// Frames the title has begun (its frame waits that ended), for logs.
pub fn frames_begun() -> u64 {
    frame::current()
}

/// The monitor's refresh rate in frames a second (60 if the system does
/// not say): the `fps_limit` setting's `display`.
pub fn display_rate() -> u64 {
    frame::display_rate()
}

/// What the frame is at (`copystat::phase`), for the sampling profiler.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn frame_phase() -> u32 {
    copystat::phase()
}
#[cfg(windows)]
pub use inplace::arena::{ArenaCount, arena_count, arena_reserved, arena_wanted};
#[cfg(windows)]
pub use inplace::{
    inplace_probe_on, title_memory_family, title_memory_family_gone, title_memory_freeing, title_memory_section, title_memory_section_gone,
    title_memory_section_window, title_memory_view,
};
#[cfg(windows)]
pub use wc::title_memory_write_combined;
#[cfg(windows)]
pub use watch::{
    SoftViews, kernel_writing, soft_view_guards, title_memory_allocated, title_memory_freed, title_memory_made_real,
    title_memory_reading, title_memory_remapped, title_memory_remapping, title_memory_splitting, title_memory_unmapping,
    title_memory_written, use_soft_views, writing as kernel_will_write,
};
