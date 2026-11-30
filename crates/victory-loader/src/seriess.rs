//! The title's Series S code path, place by place (`VICTORY_SERIESS_<NAME>=x`;
//! each off without it): where the title asks "is this a Series S?" and
//! then overrides a quality setting, the question is answered "no" at that
//! place alone, so the setting there follows the menu as on a Series X.
//! Only on the Series S profile (`upscale_mode` `performance`); a Series X
//! takes these branches by itself.
//!
//! The title (GTA VI 1.0.2.1, image offsets) asks through one function,
//! +0x75140 (the device type, 6 for a Series S, kept in a byte at
//! +0x71b63b0): 68 calls and two jumps to it ([`CHECKS`], every one of them,
//! with what the title picks there; the map with values is
//! `seriess-map.md` beside the tunables notes). A place is changed at load
//! by writing `xor eax, eax` over its `call` (five bytes, compared first:
//! the call to +0x75140 from exactly there, or nothing is written). The
//! places that size memory (budgets, pools, reservations) and the ones that
//! pick data made for the console (`:xbss`, `_min`, stripped assets) are
//! never written, by any switch: [`Category::patchable`].
//!
//! One switch is not a console check itself: `VISUALSETTINGS` changes the
//! one caller of the title's platform number (+0x501ad20: 1 on a Series S,
//! 2 on a Series X) that picks the suffix its visual settings are looked up
//! with (`.xbs`, `.xbx`), and leaves that function's other 19 callers (data
//! tags, flags) alone.

/// The title's "is this a Series S?".
pub const IS_SERIES_S: usize = 0x75140;
/// Its platform number: 1 on a Series S, 2 on a Series X.
pub const PLATFORM_NUMBER: usize = 0x501ad20;

/// What a console check decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// A quality setting or a quality value of the title's.
    Quality,
    /// The render size, the upscaler, the display mode.
    Resolution,
    /// A part of the title switched on or off.
    Feature,
    /// A memory budget, a reservation.
    Memory,
    /// How many of something there is room for, or where a render target's
    /// memory comes from.
    Pool,
    /// Which assets are loaded (stripped, `_min`, mip levels).
    Streaming,
    /// Data and names made for the console (`:xbss`, `.xbs`, the platform's
    /// name).
    Platform,
    /// Something else (scripts, the interface), or not understood.
    Other,
    /// The answer is not used.
    Unused,
}

impl Category {
    /// Whether a switch may change such a place at all. Memory, pools,
    /// streaming and console data stay the Series S's: the Series X values
    /// are sized for a console with more memory, and nothing here shows
    /// they fit.
    pub const fn patchable(self) -> bool {
        matches!(self, Category::Quality | Category::Resolution | Category::Feature | Category::Other)
    }
}

/// A console check: the offset of its `call` (or `jmp`) to [`IS_SERIES_S`].
pub struct Check {
    pub at: usize,
    pub jump: bool,
    pub category: Category,
    /// What the title picks there: Series S / Series X.
    pub what: &'static str,
}

const fn c(at: usize, category: Category, what: &'static str) -> Check {
    Check { at, jump: false, category, what }
}

use Category::*;

/// Every reference to [`IS_SERIES_S`] in the title's code, in order.
pub static CHECKS: [Check; 70] = [
    c(0x75424, Memory, "a budget: 40 MB / 64 MB (4 callers)"),
    c(0x31fa58, Feature, "objects of type 1 refused / allowed (a virtual method; not understood)"),
    c(0x41bc6a, Streaming, "entries over 8 MB get level 2 / 3"),
    c(0x67e548, Memory, "a budget raised by 16 MB while under 90 % used / left as it is"),
    c(0x7e9406, Resolution, "renderer: the FidelityFX path (7, with a flag) / the title's own temporal pass (6)"),
    c(0x844b29, Other, "a 2D offset scaled by 9 / 14 (interface layout, by the look of it)"),
    c(0x89d902, Unused, "answer not used"),
    c(0x89d912, Other, "a list {2, 2, 3} / {2, 1, 3} (not understood)"),
    c(0x8dfe34, Feature, "a state from two counters' ratio, with hysteresis: never / kept (not understood)"),
    c(0x961800, Other, "a level handed on: 2 / 3 (not understood)"),
    c(0xcc3938, Pool, "shadow render targets: from the pool 0x820036 / flags 6, no pool"),
    c(0xcc3be9, Pool, "shadow render targets: from the pool 0x6e0036 / no pool"),
    c(0x1002fb1, Resolution, "pass flags with the FidelityFX renderer: 0x21b304 / 0x21b300"),
    c(0x13af7ee, Feature, "a load allowed only for kind 1 / for every kind (not understood)"),
    c(0x15efd6e, Quality, "terrain deep surface: a positive scale (+0xab4b9d4) forced to 1.0 / used as set"),
    c(0x19445e0, Quality, "a texture made at run time: both sizes capped at 1024 / as asked"),
    c(0x1a42f13, Platform, "data tag :xbss / :xbsx"),
    c(0x1a75ce5, Platform, "data tag :xbss / :xbsx"),
    c(0x1d488a5, Memory, "a heap: 297 MB / 710 MB"),
    c(0x1df5071, Quality, "level of detail distance multipliers: 0.8 0.3 0.6 0.4 0.7 0.5 0.4 0.5 / 0.9 0.5 0.8 0.8 0.8 0.6 0.5 0.8"),
    c(0x1e1ced4, Memory, "the row of memory pool sizes"),
    c(0x1e1cfb0, Memory, "address space reserved: 4 GB / 6 GB"),
    c(0x1e7453b, Streaming, "stripped assets (\"_Strippable\"): on / off"),
    c(0x1edc0df, Quality, "a render target's height: halved / whole"),
    c(0x1edc0e9, Quality, "the same render target's width: halved / whole"),
    c(0x1f6773e, Unused, "answer not used"),
    c(0x1fb4304, Resolution, "the own upscaler's largest render scale: 1.0 / 2/3"),
    c(0x220d7d5, Unused, "answer not used"),
    c(0x2216bf4, Memory, "shared pools: 220 MB / none"),
    c(0x22296b8, Platform, "one of two hidden names"),
    c(0x2241147, Memory, "shared pools on unless +disableSharedPools / only with +enableSharedPools"),
    c(0x2479694, Memory, "budgets: 1029 MB, 16 MB, 96 MB, 3977 MB, 100 MB / 1855 MB, 64 MB, 246 MB, 6236 MB, 200 MB"),
    c(0x247ad3e, Memory, "the back buffers' pool: 82 MB / 64 MB"),
    c(0x25a8754, Pool, "room for 255 / 455 (2 callers)"),
    c(0x25e18b5, Streaming, "per entry by size: up to 1024 wide 0 / 2, larger 0 / 1"),
    c(0x27cc8b7, Feature, "ped skin processing: off / on"),
    c(0x28ef695, Resolution, "the FidelityFX path's render scale: 2/3 / 1.0"),
    c(0x2bc2fb0, Other, "the second / first of two 16-byte entries (not understood)"),
    c(0x314e74f, Resolution, "the 3840-wide display mode: not looked for / looked for"),
    c(0x325d582, Feature, "kind 0x1e: refused / allowed (not understood)"),
    c(0x325e7da, Memory, "a budget: 250 MB / 500 MB"),
    c(0x3774642, Quality, "a value scaled by 0.5 / 1.0 (not understood)"),
    c(0x3e574ee, Quality, "level of detail: an extra multiplier left out in some states / applied"),
    Check { at: 0x3ea03b0, jump: true, category: Other, what: "a script command: is this a Series S" },
    c(0x402a777, Quality, "the AI timeslicing setting: always 1/30, 1/15, 1.5 / by its level (low, medium: 1/60, 1/30, 2.0)"),
    c(0x4879882, Streaming, "asset names with \"_min\" / plain"),
    c(0x4ee01b4, Pool, "room for 8192 / 16384 (22 callers)"),
    c(0x501ad24, Platform, "the platform number: 1 (lockhart) / 2 (anaconda) (20 callers)"),
    c(0x509949c, Other, "a flag of an object (not understood)"),
    c(0x53c7735, Feature, "a state from another's (3 callers; not understood)"),
    c(0x546d676, Feature, "per-entry flags: left / worked out (not understood)"),
    c(0x554f7c4, Pool, "room for 6144 / 32768 (3 callers)"),
    c(0x56f5d54, Pool, "room for 5000 / 10000"),
    c(0x56fe415, Pool, "room for 10 / 20"),
    c(0x56fe429, Pool, "room for 25 / 50"),
    c(0x57000f7, Pool, "room for 10 / 20"),
    c(0x570010b, Pool, "room for 25 / 50"),
    c(0x577afa4, Quality, "a visual setting read under another name: default 10 / 30; a table's 0.8 / 1.0 and 0 / 0.5 (2 callers; not understood)"),
    c(0x580f975, Platform, "data tag :xbss / :xbsx"),
    c(0x5821af3, Platform, "data tag :xbss / :xbsx"),
    c(0x5b286d4, Pool, "room for 5120 / 8192 (11 callers)"),
    c(0x5b5251f, Memory, "24 / 30 and 10 MB / 30 MB"),
    c(0x5b83207, Pool, "room for 100000 / 152000"),
    c(0x5b8321b, Unused, "answer not used"),
    Check { at: 0x5b93b80, jump: true, category: Unused, what: "answer not used" },
    c(0x5c0cb98, Platform, "a value named with \"_XB\": not looked up / looked up"),
    c(0x5c0cc15, Platform, "a value named with \"_XB\": not looked up / looked up"),
    c(0x5c0cc8b, Platform, "a value named with \"_XB\": not looked up / looked up"),
    c(0x5c8f634, Platform, "the name XboxSeriesS / XboxSeriesX"),
    c(0x5d425c4, Pool, "room for 3072 / 6144 (6 callers)"),
];

/// The one caller of [`PLATFORM_NUMBER`] that picks the visual settings'
/// suffix (+0x501acf0: `.xbx` for 2, else `.xbs`).
pub const VISUAL_SETTINGS_SUFFIX: usize = 0x501acf4;

/// A switch: the places it changes.
pub struct Override {
    /// `VICTORY_SERIESS_<name>`.
    pub name: &'static str,
    pub checks: &'static [usize],
    /// The caller of [`PLATFORM_NUMBER`] at [`VISUAL_SETTINGS_SUFFIX`] too.
    pub visual_settings: bool,
    pub what: &'static str,
}

/// The switches, each for one thing the Series S path lowers.
pub static OVERRIDES: [Override; 9] = [
    Override { name: "LOD", checks: &[0x1df5071, 0x3e574ee], visual_settings: false, what: "level of detail distances" },
    Override { name: "AI_TIMESLICING", checks: &[0x402a777], visual_settings: false, what: "the AI timeslicing setting" },
    Override { name: "PED_SKIN", checks: &[0x27cc8b7], visual_settings: false, what: "ped skin processing" },
    Override { name: "DEEP_SURFACE", checks: &[0x15efd6e], visual_settings: false, what: "terrain deep surface scale" },
    Override { name: "HALF_RES", checks: &[0x1edc0df, 0x1edc0e9], visual_settings: false, what: "a half-size render target" },
    Override { name: "TEXTURE_CAP", checks: &[0x19445e0], visual_settings: false, what: "the 1024 cap of textures made at run time" },
    Override { name: "HALF_SCALE", checks: &[0x3774642], visual_settings: false, what: "a value halved" },
    Override { name: "VISUAL_KEYS", checks: &[0x577afa4], visual_settings: false, what: "visual settings read under the Series S names" },
    Override { name: "VISUALSETTINGS", checks: &[], visual_settings: true, what: "the visual settings' .xbs values" },
];

/// What goes over a `call`: `xor eax, eax` and a three-byte `nop`.
pub const NOT_SERIES_S: [u8; 5] = [0x31, 0xc0, 0x0f, 0x1f, 0x00];
/// What goes over a `jmp` to the check: `xor eax, eax; ret` and two `int3`.
pub const NOT_SERIES_S_RETURN: [u8; 5] = [0x31, 0xc0, 0xc3, 0xcc, 0xcc];
/// What goes over the call at [`VISUAL_SETTINGS_SUFFIX`]: `mov eax, 2`.
pub const SERIES_X_NUMBER: [u8; 5] = [0xb8, 0x02, 0x00, 0x00, 0x00];

/// The five bytes of a `call` (or `jmp`) at `at` to `to`.
pub fn branch(at: usize, to: usize, jump: bool) -> [u8; 5] {
    let rel = ((to as i64 - (at as i64 + 5)) as i32).to_le_bytes();
    [if jump { 0xe9 } else { 0xe8 }, rel[0], rel[1], rel[2], rel[3]]
}

pub fn check(at: usize) -> Option<&'static Check> {
    CHECKS.iter().find(|c| c.at == at)
}

/// Whether a switch's value asks for the Series X branch.
fn on(value: &str) -> bool {
    let v = value.trim();
    v.eq_ignore_ascii_case("x") || v == "1" || v.eq_ignore_ascii_case("on")
}

/// The switches that are on (`VICTORY_SERIESS_<NAME>=x`; `1` and `on` too).
pub fn asked() -> Vec<&'static Override> {
    OVERRIDES.iter().filter(|o| std::env::var(format!("VICTORY_SERIESS_{}", o.name)).is_ok_and(|v| on(&v))).collect()
}

/// `VICTORY_SERIESS_SITES=<offset>,<offset>`: single checks by their offset
/// (hexadecimal, as in [`CHECKS`]), for trying one out. An offset that is
/// not a check, or one of a kind that is never written, is said and left.
pub fn asked_sites() -> Vec<usize> {
    let Ok(spec) = std::env::var("VICTORY_SERIESS_SITES") else {
        return Vec::new();
    };
    let mut sites = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let at = usize::from_str_radix(part.trim_start_matches("0x"), 16).ok();
        match at.and_then(check) {
            Some(c) if c.category.patchable() => sites.push(c.at),
            Some(c) => println!("seriess: title+{:#x} left alone: {:?} ({})", c.at, c.category, c.what),
            None => println!("seriess: VICTORY_SERIESS_SITES: {part} is not one of the title's console checks"),
        }
    }
    sites
}

/// A switch's places with what goes there.
pub fn places(o: &Override) -> Vec<(usize, [u8; 5], [u8; 5])> {
    let mut places: Vec<(usize, [u8; 5], [u8; 5])> = o.checks.iter().map(|&at| place(at)).collect();
    if o.visual_settings {
        places.push((VISUAL_SETTINGS_SUFFIX, branch(VISUAL_SETTINGS_SUFFIX, PLATFORM_NUMBER, false), SERIES_X_NUMBER));
    }
    places
}

/// A check's offset, the bytes expected there, and what goes there.
fn place(at: usize) -> (usize, [u8; 5], [u8; 5]) {
    let jump = check(at).is_some_and(|c| c.jump);
    (at, branch(at, IS_SERIES_S, jump), if jump { NOT_SERIES_S_RETURN } else { NOT_SERIES_S })
}

/// A place as [`crate::resolution`] compares and writes it. The bytes
/// expected are worked out, not kept in the program, and a place is made
/// once at load: they stay for the program's life.
#[cfg(windows)]
fn site(at: usize, expected: &[u8; 5]) -> crate::resolution::Site {
    crate::resolution::Site { at, what: "console check", bytes: Box::leak(Box::new(*expected)) }
}

/// Applies the switches that are on; a line each in the log and on standard
/// output. A switch's places are all as expected, or none of them is
/// written. `series_s`: the title is told it is a Series S.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, series_s: bool) {
    use crate::resolution::{Patched, matches};
    let asked = asked();
    let sites = asked_sites();
    if asked.is_empty() && sites.is_empty() {
        return;
    }
    if !series_s {
        let names: Vec<&str> = asked.iter().map(|o| o.name).collect();
        println!("seriess: left out ({}{}): a Series X takes these branches by itself", names.join(", "), if sites.is_empty() { "" } else { " and VICTORY_SERIESS_SITES" });
        return;
    }
    let mut groups: Vec<(String, &str, Vec<(usize, [u8; 5], [u8; 5])>)> = asked.iter().map(|o| (o.name.to_string(), o.what, places(o))).collect();
    groups.extend(sites.iter().map(|&at| (format!("SITES {at:#x}"), check(at).map_or("", |c| c.what), vec![place(at)])));
    let mut written: Vec<usize> = Vec::new();
    for (name, what, places) in groups {
        // A place two switches name is written once.
        let places: Vec<_> = places.into_iter().filter(|(at, ..)| !written.contains(at)).collect();
        let differ: Vec<String> = places
            .iter()
            .filter_map(|(at, expected, _)| {
                let site = site(*at, expected);
                // SAFETY: the caller's promise.
                let found = unsafe { matches(base, size, &site) };
                (found != Patched::Done).then(|| format!("title+{at:#x} ({found:?})"))
            })
            .collect();
        if !differ.is_empty() {
            let differ = differ.join(", ");
            tracing::warn!(switch = %name, differ, "seriess: not patched, the title's bytes are not the ones expected (another build?)");
            println!("seriess: {name} ({what}) not patched: not as expected: {differ}");
            continue;
        }
        for (at, expected, code) in places {
            let site = site(at, &expected);
            // SAFETY: the caller's promise.
            let done = unsafe { crate::resolution::write(base, size, &site, &code) };
            let offset = format!("{at:#x}");
            match done {
                Patched::Done => tracing::info!(switch = %name, site = %offset, what, "seriess: the Series X branch"),
                other => tracing::warn!(switch = %name, site = %offset, what, ?other, "seriess: not patched"),
            }
            println!("seriess: {name} ({what}) at title+{offset}: {done:?}");
            written.push(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checks_are_in_order_and_apart() {
        for pair in CHECKS.windows(2) {
            assert!(pair[0].at + 5 <= pair[1].at, "{:#x} and {:#x}", pair[0].at, pair[1].at);
        }
        assert_eq!(CHECKS.iter().filter(|c| c.jump).count(), 2);
    }

    #[test]
    fn a_switch_names_checks_that_may_be_written() {
        for o in &OVERRIDES {
            assert!(!o.checks.is_empty() || o.visual_settings, "{}", o.name);
            for &at in o.checks {
                let c = check(at).unwrap_or_else(|| panic!("{}: {at:#x} is not a check", o.name));
                assert!(c.category.patchable(), "{}: {at:#x} is {:?}", o.name, c.category);
                assert!(!c.jump);
            }
            assert!(o.name.chars().all(|ch| ch.is_ascii_uppercase() || ch == '_'));
        }
        // No place belongs to two switches.
        let mut all: Vec<usize> = OVERRIDES.iter().flat_map(|o| o.checks.iter().copied()).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), OVERRIDES.iter().map(|o| o.checks.len()).sum::<usize>());
    }

    #[test]
    fn memory_is_never_written() {
        for category in [Memory, Pool, Streaming, Platform, Unused] {
            assert!(!category.patchable());
        }
        assert_eq!(CHECKS.iter().filter(|c| c.category == Memory).count(), 11);
        assert_eq!(CHECKS.iter().filter(|c| c.category == Pool).count(), 13);
        // The platform number's own check stays: only one caller of it is a switch's.
        assert_eq!(check(0x501ad24).unwrap().category, Platform);
    }

    #[test]
    fn what_is_expected_and_written() {
        // call +0x75140 from +0x75424: e8, then 0x75140 - 0x75429.
        assert_eq!(branch(0x75424, IS_SERIES_S, false), [0xe8, 0x17, 0xfd, 0xff, 0xff]);
        assert_eq!(branch(0x3ea03b0, IS_SERIES_S, true)[0], 0xe9);
        let (at, expected, code) = place(0x402a777);
        assert_eq!((at, expected[0], code), (0x402a777, 0xe8, NOT_SERIES_S));
        assert_eq!(place(0x3ea03b0).2, NOT_SERIES_S_RETURN);
        let visual = OVERRIDES.iter().find(|o| o.name == "VISUALSETTINGS").unwrap();
        let places = places(visual);
        assert_eq!(places.len(), 1);
        // call +0x501ad20 from +0x501acf4: 0x27 on.
        assert_eq!((places[0].0, places[0].1, places[0].2), (0x501acf4, [0xe8, 0x27, 0x00, 0x00, 0x00], SERIES_X_NUMBER));
    }

    #[test]
    fn switch_values() {
        assert!(on("x") && on(" X ") && on("1") && on("on"));
        assert!(!on("") && !on("0") && !on("s") && !on("off"));
    }
}
