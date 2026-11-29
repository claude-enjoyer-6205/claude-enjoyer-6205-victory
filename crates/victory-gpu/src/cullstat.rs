//! Diagnostics: how much of the title's indirect work is empty when it is
//! recorded, and which queries it asks for, logged with the frame-rate line.
//!
//! A count (count buffer) or a record's instance or group count read in
//! title memory as the command is recorded is what the GPU last wrote there,
//! not what this frame's culling passes will write: a zero here is an upper
//! bound on what a prediction could skip, not a proof.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Counters since the last line.
#[derive(Clone, Copy)]
pub(crate) enum K {
    /// Indirect executions seen, by kind (draw, indexed, dispatch, mesh, other).
    Seen0,
    Seen1,
    Seen2,
    Seen3,
    Seen4,
    /// Of them with a count buffer, and with a count of 0 read.
    Counted,
    CountZero,
    /// With a count buffer whose count read is at most 1/8 of the maximum.
    CountLow,
    /// Without a count buffer, one record: whose instance (draw) or group
    /// (dispatch, mesh) count read is 0.
    Single,
    SingleZero,
    /// Records named by counted executions (their maximum), and the count read.
    MaxSum,
    CountSum,
    /// Queries begun, by type (occlusion, binary occlusion, timestamp, other),
    /// and results resolved by type.
    Begin0,
    Begin1,
    Begin2,
    Begin3,
    Resolved0,
    Resolved1,
    Resolved2,
    Resolved3,
    /// Occlusion results that came from the host GPU (`VICTORY_REAL_OCCLUSION`).
    RealResolved,
}
const N: usize = 21;
static COUNT: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

pub(crate) fn add(k: K, n: u64) {
    COUNT[k as usize].fetch_add(n, Relaxed);
}

/// The u32 at title address `at`, or `None` for a null one.
fn read(at: u64) -> Option<u32> {
    if at == 0 || at % 4 != 0 {
        return None;
    }
    // SAFETY: `at` is inside a title buffer the caller found (mapped title memory).
    Some(unsafe { std::ptr::read_volatile(at as *const u32) })
}

/// Notes one indirect execution of `kind` (title numbering after the
/// single-pass dispatch is folded: 0 draw, 1 indexed, 2 dispatch, 10 mesh),
/// `max` records at `arguments`, count at `count`.
pub(crate) fn indirect(kind: u32, max: u32, arguments: Option<u64>, count: Option<u64>) {
    let slot = match kind {
        0 => K::Seen0,
        1 => K::Seen1,
        2 => K::Seen2,
        10 => K::Seen3,
        _ => K::Seen4,
    };
    add(slot, 1);
    if let Some(at) = count {
        add(K::Counted, 1);
        if let Some(n) = read(at) {
            let n = n.min(max);
            add(K::MaxSum, u64::from(max));
            add(K::CountSum, u64::from(n));
            if n == 0 {
                add(K::CountZero, 1);
            } else if u64::from(n) * 8 <= u64::from(max) {
                add(K::CountLow, 1);
            }
        }
        return;
    }
    if max != 1 {
        return;
    }
    let Some(a) = arguments else {
        return;
    };
    add(K::Single, 1);
    let zero = match kind {
        // (vertex or index count, instance count, ...)
        0 | 1 => matches!(read(a), Some(0)) || matches!(read(a + 4), Some(0)),
        // (x, y, z)
        _ => (0..3).any(|i| matches!(read(a + 4 * i), Some(0))),
    };
    if zero {
        add(K::SingleZero, 1);
    }
}

pub(crate) fn query(begin: bool, kind: u32, n: u64) {
    let k = kind.min(3) as usize;
    let base = if begin { K::Begin0 } else { K::Resolved0 } as usize;
    COUNT[base + k].fetch_add(n, Relaxed);
}

/// Title globals logged with the line: `VICTORY_CULL_PEEK` is a list of
/// image offsets in hex (`a15e200,6b520b0`), each read as a float and as
/// a whole number. By default the title's lodScale and its LOD distance.
fn peek() -> String {
    let base = crate::TITLE_IMAGE.load(Relaxed) as u64;
    if base == 0 {
        return String::new();
    }
    let list = std::env::var("VICTORY_CULL_PEEK").unwrap_or_else(|_| "a15e200,6b520b0".to_owned());
    list.split(',')
        .filter_map(|r| u64::from_str_radix(r.trim().trim_start_matches("0x"), 16).ok())
        .map(|rva| {
            let at = base + rva;
            if !crate::texture::committed(at as *const u8, 4) {
                return format!("{rva:#x}=?");
            }
            // SAFETY: committed memory of the title's image.
            let v = unsafe { std::ptr::read_volatile(at as *const u32) };
            format!("{rva:#x}={} ({v:#x})", f32::from_bits(v))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `VICTORY_CULL_POKE`: image offsets in hex and floats (`a15e200=0.3`),
/// written into the title's globals with each line, after they are logged
/// (a test of whether a global the settings fill governs anything; the log
/// shows whether the title wrote it back meanwhile).
fn poke() {
    let base = crate::TITLE_IMAGE.load(Relaxed) as u64;
    let Ok(list) = std::env::var("VICTORY_CULL_POKE") else { return };
    if base == 0 {
        return;
    }
    for item in list.split(',') {
        let Some((rva, value)) = item.split_once('=') else { continue };
        let (Ok(rva), Ok(value)) = (u64::from_str_radix(rva.trim().trim_start_matches("0x"), 16), value.trim().parse::<f32>()) else {
            continue;
        };
        let at = base + rva;
        if crate::texture::committed(at as *const u8, 4) {
            // SAFETY: committed memory of the title's image (its data section).
            unsafe { std::ptr::write_volatile(at as *mut u32, value.to_bits()) };
        }
    }
}

pub(crate) fn log(frames: f64) {
    tracing::info!("cullstat title globals: {}", peek());
    crate::titleaudit::log();
    poke();
    let c: Vec<f64> = COUNT.iter().map(|a| a.swap(0, Relaxed) as f64 / frames.max(1.0)).collect();
    let g = |k: K| c[k as usize];
    tracing::info!(
        "cullstat per frame: indirect draw {:.0} indexed {:.0} dispatch {:.0} mesh {:.0} other {:.0}; \
         counted {:.0} (count 0 read: {:.0}, at most 1/8 of max: {:.0}; records {:.0} of max {:.0}); \
         single records {:.0} (zero instances or groups read: {:.0}); queries begun occl {:.1} binary {:.1} \
         time {:.1} other {:.1}; resolved occl {:.1} binary {:.1} time {:.1} other {:.1}; real occlusion results {:.1}",
        g(K::Seen0),
        g(K::Seen1),
        g(K::Seen2),
        g(K::Seen3),
        g(K::Seen4),
        g(K::Counted),
        g(K::CountZero),
        g(K::CountLow),
        g(K::CountSum),
        g(K::MaxSum),
        g(K::Single),
        g(K::SingleZero),
        g(K::Begin0),
        g(K::Begin1),
        g(K::Begin2),
        g(K::Begin3),
        g(K::Resolved0),
        g(K::Resolved1),
        g(K::Resolved2),
        g(K::Resolved3),
        g(K::RealResolved),
    );
}
