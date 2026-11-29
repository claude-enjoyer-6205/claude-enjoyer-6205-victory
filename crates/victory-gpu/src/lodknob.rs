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

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

struct Global {
    rva: u64,
    /// The title's value (its default, and every platform's).
    default: f32,
    /// What we last wrote (bits; 0: nothing).
    wrote: AtomicU32,
}

static SCALE: Global = Global { rva: 0xa15e200, default: 1.0, wrote: AtomicU32::new(0) };
static DISTANCE: Global = Global { rva: 0x6b520b0, default: 1000.0, wrote: AtomicU32::new(0) };

/// Whether the globals are where this build has them (checked once the
/// image is mapped): each holds its default, or 0 before the title's
/// settings apply ran.
fn ours() -> bool {
    static OURS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if crate::TITLE_IMAGE.load(Relaxed) == 0 {
        return false;
    }
    *OURS.get_or_init(|| {
        let fine = [&SCALE, &DISTANCE].iter().all(|g| read(g).is_some_and(|v| v == g.default || v == 0.0));
        if !fine {
            tracing::warn!("level of detail: the title's globals are not where this build has them; left alone");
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

/// Makes `g` hold `want` (`None`: the title's own), if it holds the title's
/// default or what we wrote last: a value the title set itself is its own.
fn set(g: &Global, want: Option<f32>) {
    let Some(p) = at(g) else { return };
    // SAFETY: committed memory of the title's image (its data section).
    let now = unsafe { std::ptr::read_volatile(p) };
    let wrote = g.wrote.load(Relaxed);
    let want = want.unwrap_or(g.default).to_bits();
    if now == want {
        return;
    }
    if now != g.default.to_bits() && (wrote == 0 || now != wrote) {
        return;
    }
    // SAFETY: as above.
    unsafe { std::ptr::write_volatile(p, want) };
    g.wrote.store(if want == g.default.to_bits() { 0 } else { want }, Relaxed);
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
    set(&SCALE, want);
    set(&DISTANCE, want.map(|l| 50.0 + 950.0 * l));
}
