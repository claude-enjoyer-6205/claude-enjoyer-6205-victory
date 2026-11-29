//! Diagnostics: the title's settings collection and the globals its apply
//! fills, logged by name with each cullstat line (GTA VI Series X 1.0.2.1).
//!
//! The settings manager is `*(*(image + 0xaad3ce0) + 8)`; the collection
//! the apply (RVA 0x22434a0) reads is at manager + 0xc98. Field offsets are the collection's
//! (from the title's settings structures: graphics + 0x10, advancedGraphics + 0x90).

use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Copy)]
enum T {
    F,
    I,
    B,
}

/// (name, collection offset, type).
const FIELDS: &[(&str, usize, T)] = &[
    ("lodScale", 0xd4, T::F),
    ("grassLod", 0xc8, T::F),
    ("texLodScale_Global", 0xd8, T::F),
    ("decorationResolutionShift", 0xb4, T::I),
    ("smallCullThreshold", 0x10c, T::F),
    ("manualMipBias", 0x1d0, T::F),
    ("anisotropicFiltering", 0x48, T::I),
    ("motionBlur", 0x11c, T::B),
    ("motionBlurScale", 0x124, T::F),
    ("waterReflectionResX", 0x1a0, T::I),
    ("waterReflectionResY", 0x1a4, T::I),
    ("ssroSampleCount", 0x168, T::I),
    ("directionalScreenSpaceShadowQuality", 0xbc, T::F),
    ("shadowParticleShadows", 0x159, T::B),
    ("shadowLongShadows", 0x158, T::B),
    ("treeTessellationEnabled", 0x17c, T::B),
    ("sharpenEnabled", 0x160, T::B),
    ("fsrSharpen", 0xc0, T::F),
    ("vrsEnabled", 0x1c9, T::B),
    ("directionalShadowQuality", 0x50, T::I),
    ("localShadowQuality", 0x68, T::I),
    ("shadowGrassShadows", 0x154, T::I),
    ("reflectionQuality", 0x74, T::I),
    ("waterReflectionQuality", 0x1ac, T::I),
    ("volumetricsLightingQuality", 0x190, T::I),
    ("volumetricsRaymarchQuality", 0x194, T::I),
    ("treeQuality", 0x178, T::I),
    ("bvhQuality", 0xa8, T::I),
    ("scalingMode", 0x144, T::I),
    ("fsrQuality", 0x44, T::I),
    ("desiredFPS", 0x4c, T::I),
];

/// (name, image offset, type): globals the apply writes.
const GLOBALS: &[(&str, u64, T)] = &[
    ("g.lodScale", 0xa15e200, T::F),
    ("g.texLod", 0x7453e20, T::F),
    ("g.smallCull", 0x684984c, T::F),
    ("g.sharpen", 0xab467ff, T::B),
    ("g.particleShadows", 0x84dce34, T::B),
    ("g.treeTess", 0x876fea0, T::B),
    ("g.volMarch", 0x849ad38, T::I),
    ("g.volLight", 0x849ad3c, T::I),
    ("g.grassShadows", 0x8d7ab80, T::I),
    ("g.trees", 0x68bd13c, T::F),
    ("g.invSunRes", 0x84ddbd0, T::F),
    ("g.motionBlur", 0x92c766c, T::B),
    ("g.motionBlurScale", 0x92c7674, T::F),
    ("g.lodDistance", 0x6b520b0, T::F),
];

fn readable(at: usize, len: usize) -> bool {
    at != 0 && crate::texture::committed(at as *const u8, len)
}

fn show(at: usize, t: T) -> String {
    if !readable(at, 4) {
        return "?".into();
    }
    // SAFETY: committed memory of the title.
    unsafe {
        match t {
            T::F => format!("{}", std::ptr::read_volatile(at as *const f32)),
            T::I => format!("{}", std::ptr::read_volatile(at as *const i32)),
            T::B => format!("{}", std::ptr::read_volatile(at as *const u8)),
        }
    }
}

/// The settings manager, or 0.
pub(crate) fn manager() -> usize {
    let base = crate::TITLE_IMAGE.load(Relaxed);
    if base == 0 || !readable(base + 0xaad3ce0, 8) {
        return 0;
    }
    // SAFETY: committed memory of the title's image.
    let holder = unsafe { std::ptr::read_volatile((base + 0xaad3ce0) as *const usize) };
    if !readable(holder, 16) {
        return 0;
    }
    // SAFETY: as above (the holder's second word).
    let m = unsafe { std::ptr::read_volatile((holder + 8) as *const usize) };
    if readable(m, 0x2490) { m } else { 0 }
}

pub(crate) fn log() {
    let base = crate::TITLE_IMAGE.load(Relaxed);
    if base == 0 {
        return;
    }
    let m = manager();
    let coll = |at: usize| {
        FIELDS.iter().map(|&(n, o, t)| format!("{n}={}", if m == 0 { "?".into() } else { show(at + o, t) })).collect::<Vec<_>>().join(" ")
    };
    tracing::info!("titleaudit manager {m:#x} collection c98: {}", coll(m + 0xc98));
    let g = GLOBALS.iter().map(|&(n, r, t)| format!("{n}={}", show(base + r as usize, t))).collect::<Vec<_>>().join(" ");
    tracing::info!("titleaudit globals: {g}");
    poke();
}

/// `VICTORY_TKNOB_POKE`: collection fields written with each line, after
/// they are logged (`c8=f0.25,b4=i3,158=b1`: offset in hex, then `f` float,
/// `i` whole number or `b` byte): whether the title reads a field as it runs.
pub(crate) fn poke() {
    let Ok(list) = std::env::var("VICTORY_TKNOB_POKE") else { return };
    let m = manager();
    if m == 0 {
        return;
    }
    for item in list.split(',') {
        let Some((off, v)) = item.split_once('=') else { continue };
        let Ok(off) = usize::from_str_radix(off.trim().trim_start_matches("0x"), 16) else { continue };
        if off + 4 > 0x2a8 || v.len() < 2 {
            continue;
        }
        let at = m + 0xc98 + off;
        let (t, v) = v.split_at(1);
        // SAFETY: the manager's collection (committed, 0x2490 bytes checked).
        unsafe {
            match t {
                "f" => if let Ok(v) = v.parse::<f32>() { std::ptr::write_volatile(at as *mut f32, v) },
                "i" => if let Ok(v) = v.parse::<i32>() { std::ptr::write_volatile(at as *mut i32, v) },
                "b" => if let Ok(v) = v.parse::<u8>() { std::ptr::write_volatile(at as *mut u8, v) },
                _ => {}
            }
        }
    }
}
