//! The title's level of detail, set from the host (GTA VI Series X 1.0.2.1
//! only: fixed image offsets, each checked to hold the title's default
//! before it is first written).
//!
//! The title copies `lodScale` from its settings collection into a global
//! (apply at RVA 0x22434a0) and derives a LOD distance from it
//! (50 + 950 x lodScale, RVA 0x5edebc0). settings.xml does not reach them on
//! this dump (the collection keeps 1.0), but the globals, once written, stay
//! as written, and the title reads lodScale every frame: at 0.3 a still
//! camera draws 18% fewer draws, 3.5 ms a frame less (the distance global
//! alone, and the small-object cull global, change nothing).
//!
//! Setting (live): `VICTORY_LOD_LEVEL` (0.1-1.0, 1.0 = the title's own)
//! writes lodScale and, as the title does, the distance. A/B test
//! (opted_live): `VICTORY_LODK_SCALE` writes lodScale `VICTORY_LODK_VALUE`
//! (default 0.3) the same way.
//!
//! The distance's slope is not always 950: on one path the title adds a
//! tunable to it (RVA 0x5edec10; 1004 at lodScale 1 has been seen). The
//! distance the title wrote itself is taken as its own and scaled as the
//! title scales it (`50 + (own - 50) x level`).

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

struct Global {
    rva: u64,
    /// The title's value (its default, and every platform's; for the
    /// distance, before the title is seen writing its own: [`TITLE_DISTANCE`]).
    default: f32,
    /// What we last wrote (bits; 0: nothing).
    wrote: AtomicU32,
}

static SCALE: Global = Global { rva: 0xa15e200, default: 1.0, wrote: AtomicU32::new(0) };
static DISTANCE: Global = Global { rva: 0x6b520b0, default: 1000.0, wrote: AtomicU32::new(0) };
/// The distance the title last wrote itself (bits; 0: not seen yet).
static TITLE_DISTANCE: AtomicU32 = AtomicU32::new(0);

/// Whether `v` can be the title's LOD distance: 0 before its settings apply
/// ran, else `50 + slope x lodScale` with lodScale at most 1 and the slope
/// 950 give or take a tunable.
fn plausible_distance(v: f32) -> bool {
    v == 0.0 || (v.is_finite() && (50.0..=4000.0).contains(&v))
}

/// The distance for `level`, from the title's own distance at lodScale 1.
fn distance_at(level: f32, own: f32) -> f32 {
    50.0 + (own - 50.0) * level
}

/// Whether the globals are where this build has them (checked once the
/// image is mapped): lodScale holds its default, or 0 before the title's
/// settings apply ran; the distance a value the title can give it
/// ([`plausible_distance`]). (Checked first mid-game when a run starts at
/// level 1.0, after the title wrote its own distance: an exact 1000 there
/// turned the setting off for the whole run.)
fn ours() -> bool {
    static OURS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if crate::TITLE_IMAGE.load(Relaxed) == 0 {
        return false;
    }
    *OURS.get_or_init(|| {
        let scale = read(&SCALE);
        let distance = read(&DISTANCE);
        let fine = scale.is_some_and(|v| v == SCALE.default || v == 0.0) && distance.is_some_and(plausible_distance);
        if fine {
            tracing::info!(?scale, ?distance, "level of detail: the title's globals found");
        } else {
            tracing::warn!(?scale, ?distance, "level of detail: the title's globals are not where this build has them; left alone");
        }
        fine
    })
}

fn at(g: &Global) -> Option<*mut u32> {
    let base = crate::TITLE_IMAGE.load(Relaxed) as u64;
    let at = base.checked_add(g.rva)?;
    (base != 0 && crate::texture::committed(at as *const u8, 4)).then_some(at as *mut u32)
}

fn read(g: &Global) -> Option<f32> {
    // SAFETY: committed memory of the title's image.
    at(g).map(|p| f32::from_bits(unsafe { std::ptr::read_volatile(p) }))
}

/// Makes `g` hold `want` (`None`: `own`, the title's value), if it holds
/// `own` or what we wrote last: a value the title set itself is its own.
fn set(g: &Global, own: f32, want: Option<f32>) {
    let Some(p) = at(g) else { return };
    // SAFETY: committed memory of the title's image (its data section).
    let now = unsafe { std::ptr::read_volatile(p) };
    let wrote = g.wrote.load(Relaxed);
    let want = want.unwrap_or(own).to_bits();
    if now == want {
        return;
    }
    if now != own.to_bits() && (wrote == 0 || now != wrote) {
        return;
    }
    // SAFETY: as above.
    unsafe { std::ptr::write_volatile(p, want) };
    g.wrote.store(if want == own.to_bits() { 0 } else { want }, Relaxed);
}

/// The title's own distance: what the global holds when it is not what we
/// wrote (the title wrote it, at lodScale 1), else the last such value.
fn own_distance() -> f32 {
    if let Some(now) = read(&DISTANCE) {
        let wrote = DISTANCE.wrote.load(Relaxed);
        if now != 0.0 && plausible_distance(now) && (wrote == 0 || now.to_bits() != wrote) {
            TITLE_DISTANCE.store(now.to_bits(), Relaxed);
        }
    }
    match TITLE_DISTANCE.load(Relaxed) {
        0 => DISTANCE.default,
        bits => f32::from_bits(bits),
    }
}

fn number(env: &'static str, cached: &victory_settings::Cached, default: f32) -> f32 {
    f32::from_bits(cached.get(env, |v| {
        let v = v.and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(default);
        u64::from(v.clamp(0.1, 1.0).to_bits())
    }) as u32)
}

/// Each presented frame: lodScale as the setting (or the test) wants it.
pub(crate) fn frame() {
    static LEVEL: victory_settings::Cached = victory_settings::Cached::new();
    static TEST: victory_settings::Cached = victory_settings::Cached::new();
    let level = if crate::opted_live!("VICTORY_LODK_SCALE") {
        number("VICTORY_LODK_VALUE", &TEST, 0.3)
    } else {
        number("VICTORY_LOD_LEVEL", &LEVEL, 1.0)
    };
    // Nothing asked, and nothing of ours to take back: the title's own.
    static TOUCHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if level == 1.0 && !TOUCHED.load(Relaxed) {
        return;
    }
    if !ours() {
        return;
    }
    TOUCHED.store(true, Relaxed);
    let want = (level != 1.0).then_some(level);
    set(&SCALE, SCALE.default, want);
    let own = own_distance();
    set(&DISTANCE, own, want.map(|l| distance_at(l, own)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_titles_own_distance_is_taken_and_scaled_as_it_scales_it() {
        // Before its settings apply, as on every platform, and with the
        // tunable the title adds on one path (seen: 1004).
        for v in [0.0, 1000.0, 1004.0, 335.0] {
            assert!(plausible_distance(v), "{v}");
        }
        for v in [-1.0, 10.0, 1.0e9, f32::NAN, f32::INFINITY] {
            assert!(!plausible_distance(v), "{v}");
        }
        assert_eq!(distance_at(1.0, 1004.0), 1004.0);
        assert_eq!(distance_at(0.4, 1000.0), 50.0 + 950.0 * 0.4);
        assert!((distance_at(0.15, 1004.0) - (50.0 + 954.0 * 0.15)).abs() < 1e-3);
    }
}
