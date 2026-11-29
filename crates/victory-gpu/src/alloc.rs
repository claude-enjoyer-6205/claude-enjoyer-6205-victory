//! The allocator of the process's Rust code, chosen once at its start
//! (`VICTORY_ALLOC=mimalloc|system`).

use std::sync::atomic::Ordering::Relaxed;

/// Which allocator our blocks come from: 0 not asked yet, 1 the system's,
/// 2 mimalloc ([`mimalloc_on`]).
static WHICH: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether our blocks come from mimalloc instead of the system's heap
/// (`VICTORY_ALLOC=mimalloc`; anything else, or unset: the system's).
///
/// Rust's allocator on Windows is the process heap (`HeapAlloc`,
/// `HeapReAlloc`), which under Wine is one lock for every thread of the
/// process: a profile of the fixed scene had the eight threads that
/// translate lists waiting for it under `realloc` (a `Vec` that grows), and
/// under it while they held locks of ours. mimalloc keeps a heap per thread.
///
/// Asked once, at the process's first allocation, and never again: every
/// block is made, grown and released by the same allocator. The variable is
/// read into a buffer on the stack (`std::env` would allocate, from in
/// here). Two threads that ask at once read the same answer.
#[inline]
fn mimalloc_on() -> bool {
    match WHICH.load(Relaxed) {
        1 => false,
        2 => true,
        _ => choose(),
    }
}

#[cold]
fn choose() -> bool {
    let on = {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
        }
        const NAME: [u16; 14] = {
            let text = b"VICTORY_ALLOC\0";
            let mut wide = [0u16; 14];
            let mut i = 0;
            while i < 14 {
                wide[i] = text[i] as u16;
                i += 1;
            }
            wide
        };
        let mut value = [0u16; 16];
        // SAFETY: a terminated name and a buffer of the size given; the call
        // copies out of the process's environment block and allocates nothing.
        let n = unsafe { GetEnvironmentVariableW(NAME.as_ptr(), value.as_mut_ptr(), value.len() as u32) } as usize;
        allocator_named(value.get(..n).unwrap_or(&[]))
    };
    WHICH.store(if on { 2 } else { 1 }, Relaxed);
    on
}

/// Whether `value` (of `VICTORY_ALLOC`) names mimalloc.
fn allocator_named(value: &[u16]) -> bool {
    value.len() == 8 && value.iter().zip(b"mimalloc").all(|(w, b)| *w == u16::from(*b))
}

/// The allocator's name, for the log.
pub(crate) fn name() -> &'static str {
    if mimalloc_on() { "mimalloc" } else { "system" }
}

/// The allocator chosen ([`mimalloc_on`]): every call goes to it unchanged.
pub(crate) struct Chosen;

/// One call of the allocator chosen.
macro_rules! heap {
    ($call:ident($($arg:expr),*)) => {{
        if mimalloc_on() {
            // SAFETY: the caller's contract, passed on; the block is this allocator's ([`mimalloc_on`]).
            unsafe { std::alloc::GlobalAlloc::$call(&mimalloc::MiMalloc, $($arg),*) }
        } else {
            // SAFETY: as above.
            unsafe { std::alloc::GlobalAlloc::$call(&std::alloc::System, $($arg),*) }
        }
    }};
}

// SAFETY: every call goes to one allocator unchanged, the same one for the
// life of the process.
unsafe impl std::alloc::GlobalAlloc for Chosen {
    #[inline]
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        heap!(alloc(layout))
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        heap!(alloc_zeroed(layout))
    }

    #[inline]
    unsafe fn dealloc(&self, at: *mut u8, layout: std::alloc::Layout) {
        heap!(dealloc(at, layout));
    }

    #[inline]
    unsafe fn realloc(&self, at: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        heap!(realloc(at, layout, size))
    }
}

/// (Diagnostics builds count every block in front of it: `crate::copystat`.)
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: Chosen = Chosen;

#[cfg(test)]
mod tests {
    /// Only the one name chooses mimalloc.
    #[test]
    fn mimalloc_is_asked_for_by_name() {
        let wide = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        assert!(super::allocator_named(&wide("mimalloc")));
        assert!(!super::allocator_named(&wide("system")));
        assert!(!super::allocator_named(&wide("mimalloc2")));
        assert!(!super::allocator_named(&[]));
    }
}

