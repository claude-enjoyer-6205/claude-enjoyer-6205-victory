//! A host list's D3D12 list, whose barriers can wait to be sent together
//! (`VICTORY_JOIN_BARRIERS=1`; off unless asked for; `VICTORY_AB` turns it
//! on and off in every build). Idea from eikkapine/victory-amd (RAZDA4A-XEN
//! dev).
//!
//! The host copies' state changes (`crate::list::ensure_state`) and the
//! title's own barriers are held by [`Rec::barriers`] instead of going to the
//! list at once. Every other use of the list goes through [`Rec`]'s `Deref`,
//! which sends what is held first, in the order it was asked for, in one
//! `ResourceBarrier`: nothing is recorded ahead of a barrier asked for
//! before it. Under vkd3d-proton each call is a `vkCmdPipelineBarrier2`, and
//! RADV flushes its caches for each.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

/// Whether barriers are held now.
fn join() -> bool {
    crate::opted_live!("VICTORY_JOIN_BARRIERS")
}

/// Barriers held, as asked for. Their resources are borrowed: host copies
/// the list's states keep alive, and what the title keeps alive until the
/// list has run.
struct Held(Vec<D3D12_RESOURCE_BARRIER>);

// SAFETY: borrowed pointers to free-threaded D3D12 objects; never released
// through these descriptions.
unsafe impl Send for Held {}

/// Barrier calls asked for while held, and the calls sent for them, since
/// the start.
static JOINED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) struct Rec {
    list: ID3D12GraphicsCommandList,
    /// Something is held (read on every use, without the lock).
    holding: AtomicBool,
    held: Mutex<Held>,
}

impl Rec {
    pub(crate) fn new(list: ID3D12GraphicsCommandList) -> Rec {
        Rec { list, holding: AtomicBool::new(false), held: Mutex::new(Held(Vec::new())) }
    }

    /// Records `barriers`, or holds them until the next use of the list.
    ///
    /// # Safety
    /// As `ResourceBarrier`: an open list, live resources.
    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        if barriers.is_empty() {
            return;
        }
        if !join() {
            // `Deref` sends what was held while the switch was on first.
            // SAFETY: the caller's.
            unsafe { (**self).ResourceBarrier(barriers) };
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        // One call changes a resource's state once: a resource held already
        // sends what is held first.
        if barriers.iter().filter_map(named).any(|r| held.0.iter().filter_map(named).any(|h| h == r)) {
            self.send(&mut held);
        }
        // SAFETY: plain copies of the descriptions; their interface pointers
        // are `ManuallyDrop`, borrowed, never released through them.
        held.0.extend(barriers.iter().map(|b| unsafe { std::ptr::read(b) }));
        self.holding.store(true, Relaxed);
        let asked = JOINED[0].fetch_add(1, Relaxed) + 1;
        if asked.is_power_of_two() && asked >= 1 << 16 {
            tracing::info!(
                asked,
                sent = JOINED[1].load(Relaxed),
                "barrier calls held and sent together (VICTORY_JOIN_BARRIERS): asked for, calls sent"
            );
        }
    }

    /// Sends what is held, in one call.
    fn send(&self, held: &mut Held) {
        self.holding.store(false, Relaxed);
        if held.0.is_empty() {
            return;
        }
        // SAFETY: barriers asked for on this open list, in order; their
        // resources are alive (`Held`).
        unsafe { self.list.ResourceBarrier(&held.0) };
        held.0.clear();
        JOINED[1].fetch_add(1, Relaxed);
    }
}

/// The resource a state change or aliasing barrier names.
fn named(b: &D3D12_RESOURCE_BARRIER) -> Option<usize> {
    // SAFETY: the union member `Type` names; pointers only read.
    unsafe {
        let r: Option<&ID3D12Resource> = match b.Type {
            D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => b.Anonymous.Transition.pResource.as_ref(),
            D3D12_RESOURCE_BARRIER_TYPE_ALIASING => b.Anonymous.Aliasing.pResourceAfter.as_ref(),
            _ => None,
        };
        r.map(|r| windows::core::Interface::as_raw(r) as usize)
    }
}

impl std::ops::Deref for Rec {
    type Target = ID3D12GraphicsCommandList;

    /// The list, after what is held is sent.
    fn deref(&self) -> &ID3D12GraphicsCommandList {
        if self.holding.load(Relaxed) {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            self.send(&mut held);
        }
        &self.list
    }
}
