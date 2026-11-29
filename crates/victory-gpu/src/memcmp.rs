//! `memcmp` of our own, in place of the C runtime's, for every comparison of
//! bytes in this program (slices compared with `==` among them):
//! `VICTORY_MEMCMP_SSE2`: on by default under Wine (`=0` the C runtime's; `=1` on Windows too).
//!
//! Under Wine the C runtime's `memcmp` compares eight bytes at a step, where
//! Windows' compares 32: the threads that compare host copies of title memory
//! with what the title wrote spent 6.7 % of the process's processor time in
//! that loop on another machine (an RTX 5060, DoubleGhosty's d78b9eb5, by way
//! of dfmbrollins's Linux fork c1ba9b7, where it is on whenever Wine runs
//! us). Defined here, the linker takes it before the import library's; other
//! modules keep their own. Sixteen bytes at a step with SSE2, which every
//! x86-64 processor has, four steps at a time.
//!
//! With the switch off the C runtime's own is called (`vcruntime140.dll`,
//! found once): what runs then is what ran before this file. Ours is also
//! used if that one is not found.
//!
//! `VICTORY_AB=<s>,VICTORY_MEMCMP_SSE2` (diagnostics) changes between the two
//! while the title runs ([`switched`]).
//!
//! Nothing here may compare bytes the usual way, nor read the environment
//! through `std` (which does): this is what such a comparison calls.

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// The switch's variable, and its name among `VICTORY_AB`'s.
#[cfg(feature = "diagnostics")]
pub(crate) const SWITCH: &str = "VICTORY_MEMCMP_SSE2";
const SWITCH_Z: &[u8] = b"VICTORY_MEMCMP_SSE2\0";

type Compare = unsafe extern "C" fn(*const c_void, *const c_void, usize) -> i32;

/// Not decided yet, ours ([`sse2`]), the C runtime's.
const UNDECIDED: usize = 0;
const OURS: usize = 1;
const RUNTIME: usize = 2;

/// Which `memcmp` runs.
static MODE: AtomicUsize = AtomicUsize::new(UNDECIDED);
/// Where the C runtime's is (0: not found, or not looked for yet).
static RUNTIMES: AtomicUsize = AtomicUsize::new(0);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> usize;
    fn GetEnvironmentVariableA(name: *const u8, value: *mut u8, size: u32) -> u32;
}

/// Whether `text` holds `word`, a byte at a time, read so that the compiler
/// does not make the loop a call of `memcmp` (this one).
fn holds(text: &[u8], word: &[u8]) -> bool {
    let same = |at: usize| {
        let mut k = 0;
        while k < word.len() {
            // SAFETY: both indices are inside their slices.
            let (x, y) = unsafe { (core::ptr::read_volatile(text.as_ptr().add(at + k)), core::ptr::read_volatile(word.as_ptr().add(k))) };
            if x != y {
                return false;
            }
            k += 1;
        }
        true
    };
    let mut at = 0;
    while at + word.len() <= text.len() {
        if same(at) {
            return true;
        }
        at += 1;
    }
    false
}

/// What the switch says with `value` its variable's text (`None`: not set)
/// and `ab` that of `VICTORY_AB`: on with `1`, but off to begin with when
/// `VICTORY_AB` names it (its phase 0 has every switch off). Unset: on under
/// Wine (`wine`) since 2026-11-28 (in-process A/B there: -2.4 ms a frame
/// median, -1.3 mean, n=16), the C runtime's AVX2 one on Windows.
fn asked(value: Option<&[u8]>, ab: Option<&[u8]>, wine: bool) -> bool {
    let named = ab.is_some_and(|ab| holds(ab, &SWITCH_Z[..SWITCH_Z.len() - 1]));
    !named && match value {
        Some(b"0") => false,
        Some(b"1") => true,
        _ => wine,
    }
}

/// Finds the C runtime's `memcmp` and reads the switch. Neither compares
/// bytes with this program's `memcmp`.
#[cold]
fn choose() -> usize {
    // SAFETY: plain module, export and environment lookups with NUL-terminated
    // names and buffers of the sizes given.
    let (runtime, on) = unsafe {
        let module = GetModuleHandleA(c"vcruntime140.dll".as_ptr().cast());
        let runtime = if module.is_null() { 0 } else { GetProcAddress(module, c"memcmp".as_ptr().cast()) };
        let mut value = [0u8; 8];
        let n = GetEnvironmentVariableA(SWITCH_Z.as_ptr(), value.as_mut_ptr(), value.len() as u32) as usize;
        let value = (n > 0 && n < value.len()).then(|| &value[..n]);
        let mut ab = [0u8; 1024];
        let n = if cfg!(feature = "diagnostics") {
            GetEnvironmentVariableA(c"VICTORY_AB".as_ptr().cast(), ab.as_mut_ptr(), ab.len() as u32) as usize
        } else {
            0
        };
        let ab = (n > 0 && n < ab.len()).then(|| &ab[..n]);
        (runtime, asked(value, ab, victory_shader::emit::on_wine()))
    };
    RUNTIMES.store(runtime, Relaxed);
    let mode = if on || runtime == 0 { OURS } else { RUNTIME };
    // (Another thread may have chosen meanwhile, or `switched` said: theirs stays.)
    match MODE.compare_exchange(UNDECIDED, mode, Relaxed, Relaxed) {
        Ok(_) => mode,
        Err(theirs) => theirs,
    }
}

/// `VICTORY_AB` turns the switch on or off.
#[cfg(feature = "diagnostics")]
pub(crate) fn switched(on: bool) {
    if MODE.load(Relaxed) == UNDECIDED {
        choose();
    }
    MODE.store(if on { OURS } else { RUNTIME }, Relaxed);
}

/// # Safety
/// As C's `memcmp`: `n` readable bytes at `a` and at `b`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let mode = match MODE.load(Relaxed) {
        UNDECIDED => choose(),
        mode => mode,
    };
    if mode == RUNTIME {
        let runtime = RUNTIMES.load(Relaxed);
        if runtime != 0 {
            // SAFETY: the C runtime's `memcmp`, with what the caller passed.
            return unsafe { core::mem::transmute::<usize, Compare>(runtime)(a, b, n) };
        }
    }
    // SAFETY: as the caller promised.
    unsafe { sse2(a, b, n) }
}

/// Ours: sixteen bytes a step with SSE2.
unsafe fn sse2(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a.cast::<u8>(), b.cast::<u8>());
    use core::arch::x86_64::{__m128i, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8};
    // SAFETY: the caller passes `n` readable bytes at `a` and at `b`, as for
    // the C function; unaligned loads read only inside them.
    unsafe {
        let mut i = 0usize;
        // The first differing byte of a 16-byte step whose mask is not full.
        let first = |at: usize, mask: i32| -> i32 {
            let k = at + (!(mask as u32) & 0xFFFF).trailing_zeros() as usize;
            i32::from(*a.add(k)) - i32::from(*b.add(k))
        };
        while i + 64 <= n {
            let eq = |k: usize| {
                _mm_cmpeq_epi8(_mm_loadu_si128(a.add(i + k).cast::<__m128i>()), _mm_loadu_si128(b.add(i + k).cast::<__m128i>()))
            };
            let (e0, e1, e2, e3) = (eq(0), eq(16), eq(32), eq(48));
            let all = _mm_and_si128(_mm_and_si128(e0, e1), _mm_and_si128(e2, e3));
            if _mm_movemask_epi8(all) != 0xFFFF {
                for (k, e) in [(0, e0), (16, e1), (32, e2), (48, e3)] {
                    let mask = _mm_movemask_epi8(e);
                    if mask != 0xFFFF {
                        return first(i + k, mask);
                    }
                }
            }
            i += 64;
        }
        while i + 16 <= n {
            let mask =
                _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128(a.add(i).cast::<__m128i>()), _mm_loadu_si128(b.add(i).cast::<__m128i>())));
            if mask != 0xFFFF {
                return first(i, mask);
            }
            i += 16;
        }
        // The last bytes one at a time, read so that the compiler does not
        // make the loop a call of `memcmp` (this one).
        while i < n {
            let (x, y) = (core::ptr::read_volatile(a.add(i)), core::ptr::read_volatile(b.add(i)));
            if x != y {
                return i32::from(x) - i32::from(y);
            }
            i += 1;
        }
        0
    }
}

#[cfg(test)]
mod tests {
    /// The sign the C function gives, by the first differing byte (unsigned).
    fn reference(a: &[u8], b: &[u8]) -> i32 {
        for (x, y) in a.iter().zip(b) {
            if x != y {
                return i32::from(*x) - i32::from(*y);
            }
        }
        0
    }

    #[test]
    fn agrees_with_a_byte_at_a_time_at_every_length_and_place() {
        let base: Vec<u8> = (0..300u32).map(|i| (i * 37 % 251) as u8).collect();
        for len in 0..200 {
            for offset in 0..3 {
                let a = &base[offset..offset + len];
                // SAFETY: both slices hold `len` bytes.
                assert_eq!(unsafe { super::sse2(a.as_ptr().cast(), a.as_ptr().cast(), len) }, 0);
                for at in 0..len {
                    for delta in [1u8, 0x80, 0xFF] {
                        let mut b = a.to_vec();
                        b[at] = b[at].wrapping_add(delta);
                        // SAFETY: as above.
                        let got = unsafe { super::sse2(a.as_ptr().cast(), b.as_ptr().cast(), len) };
                        assert_eq!(got.signum(), reference(a, &b).signum(), "len {len} at {at}");
                        // SAFETY: as above.
                        let chosen = unsafe { super::memcmp(a.as_ptr().cast(), b.as_ptr().cast(), len) };
                        assert_eq!(chosen.signum(), reference(a, &b).signum(), "chosen, len {len} at {at}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_switch_is_on_with_one_and_off_to_begin_with_under_ab() {
        assert!(super::asked(None, None, true));
        assert!(!super::asked(None, None, false));
        assert!(super::asked(Some(b"1"), None, false));
        assert!(!super::asked(Some(b"0"), None, true));
        assert!(!super::asked(Some(b"1"), Some(b"30,VICTORY_SPANS_QUICK,VICTORY_MEMCMP_SSE2"), true));
        assert!(super::asked(Some(b"1"), Some(b"30,VICTORY_SPANS_QUICK"), true));
        assert!(super::holds(b"abcabd", b"abd") && !super::holds(b"abcab", b"abd") && !super::holds(b"ab", b"abd"));
    }
}
