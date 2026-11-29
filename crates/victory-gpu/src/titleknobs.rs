//! The title's graphics settings, written straight into the globals its
//! settings apply fills (GTA VI Series X 1.0.2.1 only: fixed image offsets).
//!
//! settings.xml does not reach these on this dump, so the "Game graphics"
//! settings write the globals themselves, as `lodknob` does for lodScale.
//! The title's settings manager is `*(*(image + 0xaad3ce0) + 8)`; its apply
//! (RVA 0x22434a0) reads the collection at manager + 0xc98 and derives each
//! global from one field ([`KNOBS`]: the field, and each global with the
//! rule the apply uses).
//!
//! Safety, per knob: before the first write each global must hold what the
//! title's apply makes of the collection's own value (otherwise this is not
//! the build the offsets are for: the knob is left alone and that is logged
//! once). A global is then written only while it holds the title's value or
//! ours; `game` gives each global back what the title makes of its own field.
//! The title reads these each frame: a change is live.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::Relaxed};

/// How a value is kept.
#[derive(Clone, Copy, PartialEq, Eq)]
enum W {
    F32,
    I32,
    U8,
}

/// How a global follows from the knob's level `q` (the collection field's
/// value, as a float), as the title's apply works it out.
#[derive(Clone, Copy)]
enum Rule {
    /// `q` itself.
    Same,
    /// `q > 0 ? 1 : q`.
    PositiveOne,
    /// `q > 0 ? 0 : 1`.
    NotPositive,
    /// The title's table of four floats at this image offset, at `q`.
    Table(u64),
    /// Byte `q` of this word.
    Bytes(u32),
    /// `lo + (hi - lo) * clamp(q, 0, 1)`, `lo` and `hi` the floats after the
    /// global; rounded down if `true`.
    Lerp(bool),
    /// `q >= 3`: the float at this image offset; else 1.0.
    Ultra(u64),
    /// The title's "changed" flag: 1 whenever the knob writes; never checked.
    Flag,
}

struct Out {
    rva: u64,
    w: W,
    rule: Rule,
}

/// How the setting's text reads.
#[derive(Clone, Copy)]
enum Parse {
    /// A number between the two.
    Number(f32, f32),
    /// `on`, `off`.
    OnOff,
    /// `low`, `medium`, `high`, `ultra`: 0-3.
    Level,
}

struct Knob {
    env: &'static str,
    /// The collection field (offset from the collection, and its width).
    field: usize,
    fw: W,
    parse: Parse,
    /// For a knob with no globals of the apply's: the field's value on this
    /// build (the check before the first write).
    expect: Option<f32>,
    outs: &'static [Out],
}

const fn k(env: &'static str, field: usize, fw: W, parse: Parse, outs: &'static [Out]) -> Knob {
    Knob { env, field, fw, parse, expect: None, outs }
}

/// A knob whose field the title reads from the collection itself.
const fn c(env: &'static str, field: usize, fw: W, parse: Parse, expect: f32, outs: &'static [Out]) -> Knob {
    Knob { env, field, fw, parse, expect: Some(expect), outs }
}

const fn o(rva: u64, w: W, rule: Rule) -> Out {
    Out { rva, w, rule }
}

use Rule::*;
use W::*;

/// The screen-space sun shadow parameters (RVA 0x5ad0b50): four groups of
/// three, the first of each rounded.
const SCREEN_SHADOWS: &[Out] = &[
    o(0x84de6b8, F32, Lerp(true)),
    o(0x84de6c4, F32, Lerp(false)),
    o(0x84de6d0, F32, Lerp(false)),
    o(0x84de6e4, F32, Lerp(true)),
    o(0x84de6f0, F32, Lerp(false)),
    o(0x84de6fc, F32, Lerp(false)),
    o(0x84de710, F32, Lerp(true)),
    o(0x84de71c, F32, Lerp(false)),
    o(0x84de728, F32, Lerp(false)),
    o(0x84de73c, F32, Lerp(true)),
    o(0x84de748, F32, Lerp(false)),
    o(0x84de754, F32, Lerp(false)),
];

static KNOBS: [Knob; N] = [
    // Copied into globals by the apply (RVA 0x22434a0) and its helpers.
    k("VICTORY_GAME_TEXTURE_LOD", 0xd8, F32, Parse::Number(0.25, 4.0), &[o(0x7453e20, F32, Same)]),
    k("VICTORY_GAME_SHARPEN", 0x160, U8, Parse::OnOff, &[o(0xab467ff, U8, Same)]),
    k("VICTORY_GAME_PARTICLE_SHADOWS", 0x159, U8, Parse::OnOff, &[o(0x84dce34, U8, Same)]),
    k("VICTORY_GAME_TREE_TESSELLATION", 0x17c, U8, Parse::OnOff, &[o(0x876fea0, U8, Same)]),
    k("VICTORY_GAME_VOLUMETRIC_MARCH", 0x194, I32, Parse::Level, &[o(0x849ad38, I32, Same)]),
    k("VICTORY_GAME_VOLUMETRIC_LIGHT", 0x190, I32, Parse::Level, &[o(0x849ad3c, I32, Same)]),
    k(
        "VICTORY_GAME_GRASS_SHADOWS",
        0x154,
        I32,
        Parse::Level,
        &[o(0x8d7ab80, I32, PositiveOne), o(0x84dd418, U8, NotPositive), o(0x97df8b0, U8, Flag)],
    ),
    // (0x68bd13c, a fourth table's, is changed by the title as it runs.)
    k(
        "VICTORY_GAME_TREES",
        0x178,
        I32,
        Parse::Level,
        &[
            o(0x68bd138, F32, Table(0x62034b8)),
            o(0x7676558, F32, Table(0x62034c8)),
            o(0x8770148, U8, Bytes(0x0101_0100)),
            o(0x6ba7c08, F32, Table(0x62e7c90)),
        ],
    ),
    k("VICTORY_GAME_RT_QUALITY", 0xa8, I32, Parse::Level, &[o(0x6ade5bc, I32, Same)]),
    k("VICTORY_GAME_SCREEN_SHADOWS", 0xbc, F32, Parse::Number(0.0, 1.0), SCREEN_SHADOWS),
    k("VICTORY_GAME_LOCAL_SHADOWS", 0x68, I32, Parse::Level, &[o(0x6b520b8, F32, Ultra(0x6159cc0))]),
    // Read from the collection as the title runs (through RVA 0x504c1b0).
    c("VICTORY_GAME_MOTION_BLUR", 0x11c, U8, Parse::OnOff, 1.0, &[o(0x92c766c, U8, Same)]),
    c("VICTORY_GAME_MOTION_BLUR_SCALE", 0x124, F32, Parse::Number(0.0, 1.0), 1.0, &[o(0x92c7674, F32, Same)]),
    c("VICTORY_GAME_MIP_BIAS", 0x1d0, F32, Parse::Number(-3.0, 3.0), -1.5, &[]),
    c("VICTORY_GAME_VRS", 0x1c9, U8, Parse::OnOff, 0.0, &[]),
    c("VICTORY_GAME_SUN_SHADOWS", 0x50, I32, Parse::Level, 1.0, &[]),
];

const N: usize = 16;
const OUTS: usize = 64;

/// Per knob: 0 not checked, 1 fine, 2 not this build.
static CHECKED: [AtomicU8; N] = [const { AtomicU8::new(0) }; N];
static TOUCHED: [AtomicBool; N] = [const { AtomicBool::new(false) }; N];
static SETTING: [victory_settings::Cached; N] = [const { victory_settings::Cached::new() }; N];
/// Per global (in the knobs' order): what we wrote, plus 1 << 32 (0: nothing).
static WROTE: [AtomicU64; OUTS] = [const { AtomicU64::new(0) }; OUTS];
static MANAGER: AtomicUsize = AtomicUsize::new(0);
/// Per knob: the title's own field (bits, plus 1 << 32 once read), and what
/// we wrote to the field (as [`WROTE`]).
static TITLE: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static FIELD_WROTE: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

fn readable(at: usize, len: usize) -> bool {
    at != 0 && crate::texture::committed(at as *const u8, len)
}

/// The title's settings manager (0 until it exists).
fn manager() -> usize {
    let m = MANAGER.load(Relaxed);
    if m != 0 {
        return m;
    }
    let base = crate::TITLE_IMAGE.load(Relaxed);
    if base == 0 || !readable(base + 0xaad3ce0, 8) {
        return 0;
    }
    // SAFETY: committed memory of the title's image.
    let holder = unsafe { std::ptr::read_volatile((base + 0xaad3ce0) as *const usize) };
    if !readable(holder, 16) {
        return 0;
    }
    // SAFETY: committed (the holder's second word: the manager).
    let m = unsafe { std::ptr::read_volatile((holder + 8) as *const usize) };
    if !readable(m, 0x2490) {
        return 0;
    }
    MANAGER.store(m, Relaxed);
    m
}

/// Reads a `w` at `at` as bits (committed memory, checked by the caller).
fn get(at: usize, w: W) -> u32 {
    // SAFETY: the caller checked `at` is committed memory of the title.
    unsafe {
        match w {
            F32 | I32 => std::ptr::read_volatile(at as *const u32),
            U8 => u32::from(std::ptr::read_volatile(at as *const u8)),
        }
    }
}

fn put(at: usize, w: W, bits: u32) {
    // SAFETY: committed memory of the title's data section (checked once).
    unsafe {
        match w {
            F32 | I32 => std::ptr::write_volatile(at as *mut u32, bits),
            U8 => std::ptr::write_volatile(at as *mut u8, bits as u8),
        }
    }
}

/// The field's bits as the knob's level.
fn level(bits: u32, w: W) -> f32 {
    match w {
        F32 => f32::from_bits(bits),
        I32 => bits as i32 as f32,
        U8 => (bits & 0xff) as f32,
    }
}

/// What the title's apply writes to `out` for level `q` (None: not for this
/// level: the title's apply leaves it as it is).
fn value(base: usize, out: &Out, q: f32) -> Option<u32> {
    let float = |v: f32| match out.w {
        F32 => v.to_bits(),
        I32 => v as i32 as u32,
        U8 => u32::from(v as u8),
    };
    let index = || (0.0..=3.0).contains(&q).then_some(q as usize);
    Some(match out.rule {
        Same => float(q),
        PositiveOne => float(if q > 0.0 { 1.0 } else { q }),
        NotPositive => float(if q > 0.0 { 0.0 } else { 1.0 }),
        Table(rva) => {
            let at = base + rva as usize + 4 * index()?;
            readable(at, 4).then(|| get(at, F32))?
        }
        Bytes(word) => (word >> (8 * index()?)) & 0xff,
        Lerp(round) => {
            let at = base + out.rva as usize;
            let (lo, hi) = (f32::from_bits(get(at + 4, F32)), f32::from_bits(get(at + 8, F32)));
            let t = if q < 0.0 { 0.0 } else { q.min(1.0) };
            let v = (hi - lo).mul_add(t, lo);
            (if round { v.floor() } else { v }).to_bits()
        }
        Ultra(rva) => {
            if q >= 3.0 {
                let at = base + rva as usize;
                readable(at, 4).then(|| get(at, F32))?
            } else {
                1.0f32.to_bits()
            }
        }
        Flag => 1,
    })
}

/// The setting as a level (None: `game`).
fn setting(i: usize, k: &Knob) -> Option<f32> {
    let v = SETTING[i].get(k.env, |v| {
        let v = v.map(str::trim).unwrap_or("game");
        let q = match k.parse {
            Parse::Number(lo, hi) => v.parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(lo, hi)),
            Parse::OnOff => match v {
                "on" | "true" | "1" => Some(1.0),
                "off" | "false" | "0" => Some(0.0),
                _ => None,
            },
            Parse::Level => match v.to_ascii_lowercase().as_str() {
                "low" => Some(0.0),
                "medium" => Some(1.0),
                "high" => Some(2.0),
                "ultra" => Some(3.0),
                _ => None,
            },
        };
        q.map_or(u64::MAX, |q| u64::from(q.to_bits()))
    });
    (v != u64::MAX).then(|| f32::from_bits(v as u32))
}

/// Each presented frame: every knob's globals as its setting wants them.
pub(crate) fn frame() {
    let mut first = 0;
    for (i, k) in KNOBS.iter().enumerate() {
        let slots = first..first + k.outs.len();
        first = slots.end;
        let want = setting(i, k);
        if want.is_none() && !TOUCHED[i].load(Relaxed) {
            continue;
        }
        if CHECKED[i].load(Relaxed) == 2 {
            continue;
        }
        let base = crate::TITLE_IMAGE.load(Relaxed);
        let m = manager();
        if base == 0 || m == 0 {
            continue;
        }
        let field = m + 0xc98 + k.field;
        if CHECKED[i].load(Relaxed) == 0 {
            let own = get(field, k.fw);
            let title = level(own, k.fw);
            let fine = k.expect.is_none_or(|e| e == title)
                && k.outs.iter().all(|out| {
                    let at = base + out.rva as usize;
                    readable(at, if matches!(out.rule, Lerp(_)) { 12 } else { 4 })
                        && (matches!(out.rule, Flag) || value(base, out, title).is_none_or(|v| v == get(at, out.w)))
                });
            CHECKED[i].store(if fine { 1 } else { 2 }, Relaxed);
            if !fine {
                tracing::warn!("{}: the title's settings are not where this build has them; left alone", k.env);
                continue;
            }
            TITLE[i].store(u64::from(own) | 1 << 32, Relaxed);
            tracing::info!("{}: the title's settings found (its own value {title})", k.env);
        }
        let own = TITLE[i].load(Relaxed) as u32;
        let title = level(own, k.fw);
        TOUCHED[i].store(true, Relaxed);
        let q = want.unwrap_or(title);
        let mut changed = false;
        // The collection's field, for the title's readers of it.
        let bits = match k.fw {
            F32 => q.to_bits(),
            I32 => q as i32 as u32,
            U8 => u32::from(q as u8),
        };
        let now = get(field, k.fw);
        let wrote = FIELD_WROTE[i].load(Relaxed);
        if now != bits && (now == own || (wrote != 0 && u64::from(now) | 1 << 32 == wrote)) {
            put(field, k.fw, bits);
            FIELD_WROTE[i].store(if bits == own { 0 } else { u64::from(bits) | 1 << 32 }, Relaxed);
        }
        for (out, slot) in k.outs.iter().zip(slots.clone()) {
            if matches!(out.rule, Flag) {
                continue;
            }
            let (Some(want), Some(own)) = (value(base, out, q), value(base, out, title)) else { continue };
            let at = base + out.rva as usize;
            let now = get(at, out.w);
            if now == want {
                continue;
            }
            let wrote = WROTE[slot].load(Relaxed);
            if now != own && (wrote == 0 || u64::from(now) | 1 << 32 != wrote) {
                continue;
            }
            put(at, out.w, want);
            WROTE[slot].store(if want == own { 0 } else { u64::from(want) | 1 << 32 }, Relaxed);
            changed = true;
        }
        if changed {
            for out in k.outs.iter().filter(|o| matches!(o.rule, Flag)) {
                put(base + out.rva as usize, out.w, 1);
            }
        }
    }
}
