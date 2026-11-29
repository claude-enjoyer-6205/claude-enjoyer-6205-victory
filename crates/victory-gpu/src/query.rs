//! Query heaps. The heap remembers its description; with
//! `VICTORY_REAL_OCCLUSION` an occlusion heap has a host heap behind it,
//! and the title's occlusion queries run on the host GPU ([`begin`],
//! [`end`], [`resolve`]). Without it no query runs and results are made up
//! when resolved (`list.rs`, `resolve_queries`).
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, QUERY_HEAP, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

const HEAP_IIDS: [Iid; 4] = [
    guid(
        0x0d9658ae,
        0xed45,
        0x469e,
        [0xa6, 0x1d, 0x97, 0x0e, 0xc5, 0x83, 0xca, 0xb4],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Desc {
    kind: u32,
    count: u32,
    nodes: u32,
}

#[repr(C)]
struct Heap {
    object: Object,
    desc: Desc,
    #[cfg(windows)]
    real: Real,
}

/// The host side of an occlusion heap ([`real`]).
#[cfg(windows)]
#[derive(Default)]
struct Real {
    /// Made on first use (`None` if it could not be).
    host: std::sync::OnceLock<Option<windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap>>,
    slots: std::sync::Mutex<Vec<Slot>>,
}

#[cfg(windows)]
#[derive(Clone, Copy, Default)]
struct Slot {
    /// Begun as the title recorded it (and not ended since).
    recorded: bool,
    /// The host list it is running on (its raw pointer), between begin and end.
    on: usize,
    /// Ended on the host list it was begun on: a result is there.
    ended: bool,
}

/// Whether the title's occlusion queries run on the host GPU (an A/B switch):
/// the title's own query-based culling then sees what was really visible.
/// Off, every occlusion query reports visible (nothing culled by one).
#[cfg(windows)]
pub(crate) fn real() -> bool {
    crate::opted_live!("VICTORY_REAL_OCCLUSION")
}

#[cfg(windows)]
fn heap<'a>(this: This) -> Option<&'a Heap> {
    // SAFETY: the title passes one of our heaps (or null).
    unsafe { this.cast::<Heap>().as_ref() }
}

#[cfg(windows)]
fn slots<R>(heap: &Heap, f: impl FnOnce(&mut Vec<Slot>) -> R) -> R {
    let mut slots = heap.real.slots.lock().unwrap_or_else(|e| e.into_inner());
    if slots.len() < heap.desc.count as usize {
        slots.resize(heap.desc.count as usize, Slot::default());
    }
    f(&mut slots)
}

/// As the title records `BeginQuery(heap, kind, index)`: whether the query
/// runs on the host (then [`begin`] is made in the list's place).
#[cfg(windows)]
pub(crate) fn record_begin(this: This, kind: u32, index: u32) -> bool {
    const OCCLUSION_HEAP: u32 = 0;
    let Some(heap) = heap(this) else { return false };
    if kind > 1 || heap.desc.kind != OCCLUSION_HEAP || index >= heap.desc.count || !real() {
        return false;
    }
    slots(heap, |s| s[index as usize].recorded = true);
    true
}

/// As the title records `EndQuery(heap, kind, index)`: whether its begin
/// ran on the host (then [`end`] is made in the list's place).
#[cfg(windows)]
pub(crate) fn record_end(this: This, kind: u32, index: u32) -> bool {
    let Some(heap) = heap(this) else { return false };
    if kind > 1 || index >= heap.desc.count {
        return false;
    }
    slots(heap, |s| std::mem::take(&mut s[index as usize].recorded))
}

#[cfg(windows)]
fn host_heap(heap: &Heap) -> Option<windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap> {
    use windows::Win32::Graphics::Direct3D12::*;
    heap.real
        .host
        .get_or_init(|| {
            let host = crate::host::host()?;
            let mut out: Option<ID3D12QueryHeap> = None;
            // SAFETY: a plain description.
            unsafe {
                host.device.CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION, Count: heap.desc.count.max(1), NodeMask: 0 },
                    &mut out,
                )
            }
            .ok()?;
            tracing::info!(count = heap.desc.count, "real occlusion: a host query heap");
            out
        })
        .clone()
}

/// The query begins on `list` here.
#[cfg(windows)]
pub(crate) fn begin(list: &crate::host::HostList, this: This, kind: u32, index: u32) {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::Interface;
    let Some(heap) = heap(this) else { return };
    let Some(host) = host_heap(heap) else { return };
    list.keep(&host);
    // SAFETY: a host heap of the title heap's size; `index` was checked.
    unsafe { list.list.BeginQuery(&host, D3D12_QUERY_TYPE(kind as i32), index) };
    let on = list.list.as_raw() as usize;
    slots(heap, |s| s[index as usize] = Slot { recorded: false, on, ended: false });
}

/// The query ends on `list` here, if it began on it.
#[cfg(windows)]
pub(crate) fn end(list: &crate::host::HostList, this: This, kind: u32, index: u32) {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::Interface;
    let Some(heap) = heap(this) else { return };
    let Some(host) = heap.real.host.get().cloned().flatten() else { return };
    let on = list.list.as_raw() as usize;
    let mine = slots(heap, |s| {
        let slot = &mut s[index as usize];
        let mine = slot.on == on;
        slot.on = 0;
        slot.ended = mine;
        mine
    });
    if mine {
        // SAFETY: begun on this list, above.
        unsafe { list.list.EndQuery(&host, D3D12_QUERY_TYPE(kind as i32), index) };
    }
}

/// `ResolveQueryData` of `count` queries from `first`: a read-back buffer
/// the host results go to on `list` (8 bytes each), if the switch is on and
/// every one of them ran on the host. Otherwise `None`: the caller makes
/// them up.
#[cfg(windows)]
pub(crate) fn resolve(list: &crate::host::HostList, this: This, kind: u32, first: u32, count: u32) -> Option<windows::Win32::Graphics::Direct3D12::ID3D12Resource> {
    use windows::Win32::Graphics::Direct3D12::*;
    if kind > 1 || count == 0 || !real() {
        return None;
    }
    let heap = heap(this)?;
    let end = first.checked_add(count)?;
    if end > heap.desc.count {
        return None;
    }
    let host = heap.real.host.get().cloned().flatten()?;
    if !slots(heap, |s| s[first as usize..end as usize].iter().all(|q| q.ended)) {
        return None;
    }
    let buffer = crate::host::host()?.read_back_buffer(u64::from(count) * 8)?;
    list.keep(&host);
    // SAFETY: every query was ended; the buffer holds them all.
    unsafe { list.list.ResolveQueryData(&host, D3D12_QUERY_TYPE(kind as i32), first, count, &buffer, 0) };
    Some(buffer)
}

/// Device method.
pub(crate) extern "system" fn create(
    _: This,
    desc: *const Desc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "query heap");
    let heap = Box::new(Heap {
        object: Object::new(&FUNCTIONS),
        desc,
        #[cfg(windows)]
        real: Real::default(),
    });
    object::hand_out(QUERY_HEAP, heap, iid, &HEAP_IIDS, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        QUERY_HEAP,
        iid,
        object::is(iid, &HEAP_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Heap>(this)
}

/// IUnknown 3, object 4, device child 1.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<QUERY_HEAP, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{E_NOINTERFACE, E_POINTER, S_FALSE, S_OK, slot};

    #[test]
    fn null_descriptions_are_rejected() {
        let mut heap = std::ptr::null();
        assert_eq!(
            create(std::ptr::null(), std::ptr::null(), &HEAP_IIDS[0], &mut heap),
            E_INVALIDARG
        );
        assert!(heap.is_null());
        // The description is checked first: a probe with no room for the
        // heap fails on it rather than answering S_FALSE.
        assert_eq!(
            create(
                std::ptr::null(),
                std::ptr::null(),
                &HEAP_IIDS[0],
                std::ptr::null_mut()
            ),
            E_INVALIDARG
        );
    }

    #[test]
    fn creation_without_an_out_pointer_only_probes() {
        let desc = Desc {
            kind: 1, // timestamps
            count: 64,
            nodes: 0,
        };
        // A known interface with no out pointer asks whether creation would
        // succeed; the heap is dropped instead of handed out.
        assert_eq!(
            create(std::ptr::null(), &desc, &HEAP_IIDS[0], std::ptr::null_mut()),
            S_FALSE
        );
        // A null interface id is tolerated: no interface, no heap.
        let mut heap = std::ptr::null();
        assert_eq!(
            create(std::ptr::null(), &desc, std::ptr::null(), &mut heap),
            E_NOINTERFACE
        );
        assert!(heap.is_null());
    }

    #[test]
    fn heaps_answer_their_interfaces_and_count_references() {
        let desc = Desc {
            kind: 0, // occlusion
            count: 8,
            nodes: 0,
        };
        let null = std::ptr::null();
        let mut heap = null;
        assert_eq!(create(null, &desc, &HEAP_IIDS[0], &mut heap), S_OK);
        assert!(!heap.is_null());
        let query = slot::<extern "system" fn(This, *const Iid, *mut This) -> HRESULT>(heap, 0x0);
        // Every interface the heap answers to hands out the same object.
        for iid in &HEAP_IIDS {
            let mut out = null;
            assert_eq!(query(heap, iid, &mut out), S_OK);
            assert_eq!(out as usize, heap as usize);
        }
        // An unknown interface writes null behind and reports it missing.
        let unknown = [0u8; 16];
        let mut out = heap;
        assert_eq!(query(heap, &unknown, &mut out), E_NOINTERFACE);
        assert!(out.is_null());
        // A null interface id is tolerated rather than matched.
        let mut out = heap;
        assert_eq!(query(heap, std::ptr::null(), &mut out), E_NOINTERFACE);
        assert!(out.is_null());
        // No room for the answer is a pointer error.
        assert_eq!(query(heap, &unknown, std::ptr::null_mut()), E_POINTER);
        // References: one from creation, four from the queries, one added;
        // each release hands back what is left, the last frees the heap.
        assert_eq!(slot::<extern "system" fn(This) -> u32>(heap, 0x8)(heap), 6);
        let release = slot::<extern "system" fn(This) -> u32>(heap, 0x10);
        for left in [5, 4, 3, 2, 1, 0] {
            assert_eq!(release(heap), left);
        }
    }
}
