//! A stand-in for the indirect light the title traces rays for.
//!
//! With the ray-tracing structure builder off (`crate::pipeline::builder_runs`)
//! the title's rays find nothing. Its program that resolves the diffuse light
//! of its screen probes (`CS_ScreenProbes_TemporalResolve_*`) then leaves the
//! sky's light outdoors, nothing indoors (walls are black where no lamp or
//! sun reaches) and, in blocks of the picture's tiles, what the probes'
//! memory held. Right after that program the light is raised to an estimate
//! and bounded by a multiple of it.
//!
//! That a stand-in can be put there, and in which of the program's images,
//! is beloooo's find (VIctory-Belobug-AMD, 06031237, 4f45ab88, cd9f78ce,
//! GPL-3.0-or-later), which puts a constant there, shaded in creases from the
//! scene's depth. The estimate here is worked out from the frame instead, so
//! it follows the hour, the room and its lamps by itself: the light the
//! visible surfaces send out (the title keeps it for its own screen traces:
//! `CS_CacheScreenSpaceRadiance`, the frame before) is averaged in 64x36
//! cells, and every point gets the mean of the cells weighted by the share of
//! its surroundings they cover, as a directional value (first-order harmonics
//! at 160x90 points, taken between them by depth).
//!
//! What it assumes: what is not on screen sends out what is (with a slow
//! mean of the last seconds, so that turning into a dark corner is not black
//! at once). No occlusion but the creases'.
//!
//! `VICTORY_AMBIENT` (the `ambient` setting):
//! - unset or `0`/`off`: the title's own output.
//! - a number, or `constant:<level>`: the constant, as beloooo's fork has it.
//! - `estimate:<share>`: that share of the estimate (1: all of it).
//!
//! `VICTORY_AMBIENT_SHADE=<strength>,<radius in metres>` sets the creases.
//!
//! The air of a room is lit by the same probes: without rays they hold the
//! sky's light indoors too, a brown veil at sunset. `VICTORY_AMBIENT_AIR`
//! bounds what the air scatters by a multiple of the light around.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host};

/// Programs of the title the stand-in follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Resolves the diffuse light.
    Resolve,
    /// Keeps the light visible surfaces send out.
    Radiance,
    /// Adds the lamps' light to what the air scatters (the last program
    /// that writes that volume before it is summed up along the view).
    Air,
    /// Writes the title's reflections for the last time in a frame.
    Reflected,
    /// Gives see-through surfaces the sky probe's light as their
    /// reflection where no ray answered (glass, a tank of water).
    ReflectedAlpha,
    /// Resolves the title's reflections where rays find nothing
    /// (`CS_ResolveScreenSpace`, three dispatches a frame in the first
    /// house): floors and table tops wear the open sky's glare indoors.
    /// Held as [`Role::Reflected`] is, right after it
    /// (`VICTORY_REFLECT_SCREEN=1`; after Trexies' Whiplash fork's
    /// floor-reflection patch for cool_fox f4b48ad, GPL-3.0-or-later).
    ReflectedScreen,
}

impl Role {
    /// Whether it is one of the reflections' holds.
    pub(crate) fn holds(self) -> bool {
        matches!(self, Role::Reflected | Role::ReflectedAlpha | Role::ReflectedScreen)
    }
}

/// `VICTORY_REFLECT_SCREEN`: the hold follows `CS_ResolveScreenSpace` too
/// (on unless `0`; with `VICTORY_AMBIENT_REFLECT` above 0).
fn reflect_screen() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_REFLECT_SCREEN").is_none_or(|v| v != "0"))
}

/// The most [`Role::ReflectedScreen`] holds, as a multiple of the light
/// around (`VICTORY_AMBIENT_REFLECT_SCREEN`, 0.5 as Whiplash has it).
fn reflect_screen_most() -> f32 {
    // (A setting, `reflect_floor_hold`: read again when it changes in a running title.)
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    f32::from_bits(SET.get("VICTORY_AMBIENT_REFLECT_SCREEN", |v| {
        u64::from(v.unwrap_or_default().trim().parse().ok().filter(|v: &f32| v.is_finite() && *v > 0.0).unwrap_or(0.5).to_bits())
    }) as u32)
}

/// The program's part in this, by its name in the container.
pub(crate) fn role(container: &[u8]) -> Option<Role> {
    role_when(container, reflect() > 0.0, reflect_screen(), see_through())
}

/// [`role`] with the reflection switches given (`held`: reflections are held
/// at all; without it no program has a part in that, and none is looked at).
fn role_when(container: &[u8], held: bool, screen: bool, see_through: bool) -> Option<Role> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    if has(b"CS_ScreenProbes_TemporalResolve") {
        Some(Role::Resolve)
    } else if has(b"CS_CacheScreenSpaceRadiance") {
        Some(Role::Radiance)
    } else if has(b"CS_AccumulateLocalLightInscatteringVolume") {
        Some(Role::Air)
    } else if held && see_through && has(b"CS_DeferredFallbacksAlpha_SkyProbe") {
        Some(Role::ReflectedAlpha)
    } else if held && screen && has(b"CS_ResolveScreenSpace") {
        Some(Role::ReflectedScreen)
    } else if held && has(b"CS_UpdateHistory") {
        Some(Role::Reflected)
    } else {
        None
    }
}

/// Where the resolve writes the diffuse light (R9G9B9E5 as 32-bit integers)
/// and reads the scene's depth, and where the other writes the light of
/// visible surfaces: root parameter and place in its table, in dwords.
pub(crate) const LIGHT: (u8, u32) = (1, 176);
pub(crate) const DEPTH: (u8, u32) = (0, 464);
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
/// Where the light the air scatters is.
pub(crate) const AIR: (u8, u32) = (1, 32);
/// Where the reflections are (R9G9B9E5 as 32-bit integers): beloooo's find
/// (VIctory-Belobug-AMD 44dcd43, GPL-3.0-or-later).
pub(crate) const REFLECTIONS: (u8, u32) = (1, 40);
/// Where the see-through surfaces' reflections are (R11G11B10_FLOAT,
/// 1280x720): read off the program's tables with breakwater's
/// `VICTORY_VIEWS_OF`, not ported here.
pub(crate) const REFLECTIONS_ALPHA: (u8, u32) = (1, 48);
/// Where `CS_ResolveScreenSpace` writes its reflections (R11G11B10_FLOAT, a
/// quarter of the resolve's pixels).
pub(crate) const REFLECTIONS_SCREEN: (u8, u32) = (1, 128);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Set {
    Off,
    Estimate(f32),
    Constant(f32),
}

fn parse(set: &str) -> Set {
    let set = set.trim();
    let number = |t: &str| t.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0);
    // A plain number is the constant (the `ambient` setting's level): under
    // vkd3d-proton the estimate's passes cost the picture its heads (skin
    // and hair were not drawn at all while it ran; 2026-11-26).
    match set.strip_prefix("estimate:") {
        Some(share) => number(share).map_or(Set::Off, Set::Estimate),
        None => number(set.strip_prefix("constant:").unwrap_or(set)).map_or(Set::Off, Set::Constant),
    }
}

fn set() -> Set {
    // (A setting: read again when it changes in a running title.)
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    let bits = SET.get("VICTORY_AMBIENT", |v| match parse(v.unwrap_or_default()) {
        Set::Off => 0,
        Set::Constant(level) => 1 << 32 | u64::from(level.to_bits()),
        Set::Estimate(level) => 2 << 32 | u64::from(level.to_bits()),
    });
    let level = f32::from_bits(bits as u32);
    match bits >> 32 {
        1 => Set::Constant(level),
        2 => Set::Estimate(level),
        _ => Set::Off,
    }
}

/// Whether the stand-in's pass for a program of `role` runs: set, and the
/// title's rays find nothing.
///
/// The raise of the indirect light runs only while the structure builder is
/// off. With the builder on and every node test a miss (`VICTORY_RT_MISS`,
/// the night sky's setting) the title's own probes take the sky's light and
/// light the scene by its lamps and the hour; a constant raise over that
/// flattened the night into one brown level (no lamp glow, no shadow; seen
/// side by side at the test scene). The reflection holds only clamp glare,
/// so they run with the builder on too while every ray misses, and with
/// them the keeping of the light around they are bounded by.
pub(crate) fn on_for(role: Role) -> bool {
    if set() == Set::Off {
        return false;
    }
    let held = holds_with_rt() && victory_shader::emit::rt_miss() && reflect() > 0.0;
    on_when(role, crate::pipeline::builder_runs(), with_rt() != 0, held)
}

/// [`on_for`] with the switches given: `builder`, the structure builder runs;
/// `raised`, the diffuse raise runs with it (`VICTORY_AMBIENT_WITH_RT`);
/// `held`, the reflection holds do (every ray a miss, a multiple set,
/// `VICTORY_REFLECT_WITH_RT`).
fn on_when(role: Role, builder: bool, raised: bool, held: bool) -> bool {
    if !builder {
        return true;
    }
    match role {
        Role::Resolve => raised,
        // Read only, into cells of ours. The holds do nothing until a frame's
        // light was kept ([`KEPT`]): since 32b16d2c the keeping stopped with
        // the builder on and the holds with it, without a word, so indoors
        // every glossy floor and pane of glass wore the open sky again
        // (2026-11-28: white specks on tiles, a blue-green star of bloom on a
        // glass table; no "held" line in thirty logs with the builder on).
        Role::Radiance => raised || held,
        Role::Air => false,
        Role::Reflected | Role::ReflectedAlpha | Role::ReflectedScreen => held,
    }
}

/// `VICTORY_REFLECT_WITH_RT` (the `reflect_with_rt` setting, live; on): the
/// reflection holds, and the keeping of the light around they need, run with
/// the structure builder on while every ray is a miss. Off: reflections are
/// the title's own there (the open sky's light indoors), to compare.
fn holds_with_rt() -> bool {
    static ON: victory_settings::Cached = victory_settings::Cached::new();
    ON.get("VICTORY_REFLECT_WITH_RT", |v| u64::from(!matches!(v.map(str::trim), Some("0" | "off" | "false" | "no")))) == 1
}

/// `VICTORY_AMBIENT_WITH_RT` (the `ambient_with_rt` setting, live; on): the
/// raise of the diffuse light (`Role::Resolve` only) runs with the structure
/// builder on too. With every ray a miss the title's probes light outdoors by
/// the sky and its lamps, but indoors people and props were left near black
/// (2026-11-28, a shop at night; a silhouette in the first house). 0: off.
/// 1: the title's light is raised to `ambient_level` times the light around
/// where it is less. 2 (`constant`, to compare): the constant in its place,
/// as it was at first; that is far more than a night's light in the title's
/// measure, so its exposure fell and the night sky, the water that mirrors it
/// and the lamps' glow went black, the rest one flat level.
/// Only the diffuse resolve: with the radiance and air raises too, bright
/// surfaces indoors bloomed into a blue-green glare (the same evening, a
/// kitchen).
fn with_rt() -> u8 {
    static ON: victory_settings::Cached = victory_settings::Cached::new();
    ON.get("VICTORY_AMBIENT_WITH_RT", |v| u64::from(parse_with_rt(v))) as u8
}

fn parse_with_rt(set: Option<&str>) -> u8 {
    match set.map(str::trim) {
        Some("0" | "off" | "false" | "no") => 0,
        Some("constant") => 2,
        _ => 1,
    }
}

/// Which light the title left counts as none besides the magenta the raise
/// pass always drops (`VICTORY_AMBIENT_MAGENTA`, off by default; the shader's
/// filter is `is_garbage`, the number its mode): `1` magenta (Belobug
/// e9428969: "magenta garbage probes left by uninitialized/corrupted memory
/// on AMD"; the raise pass here drops it with no mode too, the passes that
/// filter by the mode alone do not), `2` magenta and green alone (breakwater
/// 874af5e56), `3` magenta and the bluer kind (Fayberr's 01fe60053).
fn magenta_filter() -> u8 {
    static ON: OnceLock<u8> = OnceLock::new();
    // (Unset: 3, magenta and the bluer kind dropped.)
    *ON.get_or_init(|| parse_magenta(&std::env::var("VICTORY_AMBIENT_MAGENTA").unwrap_or_else(|_| "3".into())))
}

fn parse_magenta(set: &str) -> u8 {
    match set.trim() {
        "1" => 1,
        "2" => 2,
        "3" => 3,
        _ => 0,
    }
}

/// The most the air scatters, as a multiple of the light around
/// (`VICTORY_AMBIENT_AIR=<multiple>`; unset or 0: what the title has).
fn air() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| {
        let set = std::env::var("VICTORY_AMBIENT_AIR").unwrap_or_default();
        set.trim().parse().ok().filter(|v: &f32| v.is_finite() && *v > 0.0).unwrap_or(0.0)
    })
}

/// The most a reflection holds, as a multiple of the light around
/// (`VICTORY_AMBIENT_REFLECT=<multiple>`; unset: 2; 0: what the title has).
/// Without rays the reflections are the open sky's wherever a surface is
/// glossy, indoors too: a wooden floor wears a white glaze (beloooo's finding
/// and remedy, VIctory-Belobug-AMD 44dcd43; there held to a part of a
/// constant, here to the slow mean of what the room sends out, which is kept
/// whichever way `VICTORY_AMBIENT` is set).
fn reflect() -> f32 {
    // (A setting, `reflect_hold`: read again when it changes in a running title.
    // Whether the holds run at all is decided as programs are made, so a 0 set
    // while the title runs leaves them running at the smallest multiple.)
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    f32::from_bits(SET.get("VICTORY_AMBIENT_REFLECT", |v| {
        let multiple = match v {
            Some(set) => set.trim().parse().ok().filter(|v: &f32| v.is_finite() && *v > 0.0).unwrap_or(0.0),
            None => 2.0,
        };
        u64::from(multiple.to_bits())
    }) as u32)
}

/// Whether the see-through surfaces' reflections are held too
/// (`VICTORY_REFLECT_SEE_THROUGH`, on unless `0`; with
/// `VICTORY_AMBIENT_REFLECT`, whose multiple it takes). Breakwater held them
/// under VICTORY_AMBIENT_REFLECT alone; here they have their own switch, so
/// the two can be compared apart.
fn see_through() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_REFLECT_SEE_THROUGH").is_none_or(|v| v != "0"))
}

/// How the slow mean of the light around follows the frames
/// (`VICTORY_AMBIENT_SETTLE=<time constant in ms>[,<jump factor>[,<fresh
/// seconds>]]`; unset: 250,3; 0: 0.04 of the way a frame, as before, which
/// is 25 frames: 0.8 s at the console's 30 frames a second, 2-4 s at 7-13).
/// Set, it is the same share of the way a second whatever the frame rate,
/// and a change by more than the jump factor (default 3; 0: none) is taken
/// at once. Fresh seconds (default 0: none): for that long after such a
/// jump the light the title's own resolve left is bounded by the estimate,
/// not four times it, rising back to four times by the end. (After
/// avatarmanz/VIctory-7900XTX b4ba4bb, 9576c45: rooms stop being too
/// bright or dark for seconds after walking in.)
#[derive(Clone, Copy)]
struct Settle {
    ms: f32,
    jump: f32,
    fresh: f32,
}

fn settle() -> Option<Settle> {
    static SET: OnceLock<Option<Settle>> = OnceLock::new();
    *SET.get_or_init(|| {
        let set = std::env::var("VICTORY_AMBIENT_SETTLE").unwrap_or_else(|_| "250,3".to_owned());
        let mut parts = set.split(',').map(|p| p.trim().parse::<f32>().ok());
        let ms = parts.next().flatten().filter(|v| v.is_finite() && *v > 0.0)?;
        let jump = parts.next().flatten().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(3.0);
        let fresh = parts.next().flatten().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0);
        tracing::info!(
            ms,
            jump,
            fresh,
            "the stand-in's mean of the light around settles by the clock (VICTORY_AMBIENT_SETTLE)"
        );
        Some(Settle { ms, jump, fresh })
    })
}

/// The share of the way the slow mean goes at this frame's keeping
/// ([`Role::Radiance`]; the other passes do not read it), `dt` ms after
/// the last.
fn follow(role: Role, dt: f32) -> f32 {
    match settle() {
        Some(settle) if role == Role::Radiance => 1.0 - (-dt / settle.ms).exp(),
        _ => 0.04,
    }
}

/// Milliseconds since the last keeping ([`Role::Radiance`], once a frame);
/// the first, and after a pause of over a second, as a frame of 30. Other
/// roles: the last answer.
fn frame_ms(role: Role) -> f32 {
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    static DT: AtomicU32 = AtomicU32::new(0x4204_0000); // 33.0
    if role != Role::Radiance {
        return f32::from_bits(DT.load(Relaxed));
    }
    let now = crate::host::now_ms();
    let last = LAST.swap(now, Relaxed);
    let dt = match now.checked_sub(last) {
        Some(0) => 1.0,
        Some(dt) if dt <= 1000 => dt as f32,
        _ => 33.0,
    };
    DT.store(dt.to_bits(), Relaxed);
    dt
}

/// Strength and radius of the creases' shade (the `ambient_shade` setting
/// is the strength).
fn shade() -> [f32; 2] {
    // (A setting: read again when it changes in a running title.)
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    let bits = SET.get("VICTORY_AMBIENT_SHADE", |set| {
        let mut shade = [1.0f32, 0.6];
        for (to, v) in shade.iter_mut().zip(set.unwrap_or_default().split(',')) {
            if let Ok(v) = v.trim().parse() {
                *to = v;
            }
        }
        u64::from(shade[0].to_bits()) << 32 | u64::from(shade[1].to_bits())
    });
    [f32::from_bits((bits >> 32) as u32), f32::from_bits(bits as u32)]
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=15, b0), DescriptorTable(SRV(t0)), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2)"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
cbuffer Set : register(b0) {
    float level; float constant; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float most; float air; float rays;
    float jump; float fresh; float dt;
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are.
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

#ifdef MAGENTA_FILTER
// Light the title left that is not light: green below half the lesser of
// red and blue, and not black (magenta).
bool is_garbage(float3 c) {
    if (c.g < 0.5 * min(c.r, c.b) && max(c.r, c.b) > 0.02) return true;
#if MAGENTA_FILTER == 2
    // Green alone, as magenta alone: red, orange and blue light is left
    // (taking every nearly pure colour made knuckles and elbows black: the
    // light in creases of skin is red).
    if (c.g > 4.0 * max(c.r, c.b) && c.g > 0.02) return true;
#elif MAGENTA_FILTER == 3
    // And the bluer kind of it (blue over 2.5x green and over red): left as
    // a faint violet by the line above. The sky's light keeps green above
    // 0.4x blue, sunsets keep blue low, so neither is touched.
    if (c.b > 2.5 * c.g && c.b > c.r && c.b > 0.02) return true;
#endif
    return false;
}
#endif

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void keep(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    radiance.GetDimensions(w, h);
    float3 sum = 0;
    for (uint y = 0; y < 5; y++) for (uint x = 0; x < 5; x++) {
        uint2 p = uint2((float2(at.xy) + (float2(x, y) + 0.5) / 5.0) * float2(w, h) / float2(CX, CY));
        float3 c = max(radiance[p], 0.0);
        c = any(isnan(c)) || any(isinf(c)) ? 0.0 : c;
        // Lamps and glints count, but not for everything.
        sum += c / max(1.0, dot(c, LUMA) / 20.0);
    }
    cells[at.y * CX + at.x] = float4(sum / 25.0, 1.0);
}
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void mean() {
    float3 sum = 0;
    for (uint i = 0; i < CELLS; i++) sum += cells[i].rgb;
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    // (`jump` > 0: a change of more than that factor either way is
    // followed at once, as a new room is.)
    float a = max(dot(now, LUMA), 1e-5), b = max(dot(was.rgb, LUMA), 1e-5);
    bool jumped = jump > 0.0 && max(a / b, b / a) > jump;
    // Its fourth part: seconds since the light around last jumped (from
    // 0.001; 0: nothing kept yet).
    float age = was.a > 0.0 && !jumped ? was.a + dt : 0.001;
    cells[CELLS] = float4(was.a > 0.0 ? lerp(was.rgb, now, jumped ? 1.0 : follow) : now, age);
}
#endif

#ifdef PLACE
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(CX, CY)), size);
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, p.z * p.z);
}
#endif

#ifdef GATHER
[RootSignature(RS)]
[numthreads(8, 2, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 L = cells[i].rgb;
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        whole += w;
        toward += w * dir;
        light += w * L;
        red += w * L.r * dir;
        green += w * L.g * dir;
        blue += w * L.b * dir;
    }
    whole = max(whole, 1e-6);
    light /= whole;
    toward /= whole;
    uint at0 = (at.y * PX + at.x) * 3;
    points[at0] = float4(red / whole - light.r * toward, light.r);
    points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
    points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
}
#endif

#ifdef AIR
RWTexture3D<float3> scattered : register(u0);
// No more than a multiple of the light around: of the room as the last
// seconds showed it, and of the surface seen in this direction (towards a
// window the air outside may be as bright as the sky is).
[RootSignature(RS)]
[numthreads(8, 8, 2)]
void clear_air(uint3 at : SV_DispatchThreadID) {
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    float far = float(at.z) / float(d);
    float cap = air * lerp(dot(cells[CELLS].rgb, LUMA), dot(seen_there, LUMA), far);
    float3 c = scattered[at];
    float has = dot(c, LUMA);
    if (has > cap) scattered[at] = c * (cap / has);
}
#endif

#ifdef ZEROF
RWTexture2D<float4> image_f : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void zero_f(uint3 at : SV_DispatchThreadID) {
    if (at.x < width && at.y < height) image_f[at.xy] = 0.0;
}
#endif

#ifdef ZEROU
RWTexture2D<uint4> image_u : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void zero_u(uint3 at : SV_DispatchThreadID) {
    if (at.x < width && at.y < height) image_u[at.xy] = 0;
}
#endif

#ifdef HOLD
RWTexture2D<uint> reflected : register(u0);
float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
// Reflections: bounded softly by a multiple (`air` carries it for this
// pass) of the light around, as the last seconds showed it.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void hold(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    float cap = max(air * dot(cells[CELLS].rgb, LUMA), 1e-6);
    float3 c = unpack(reflected[at.xy]);
#ifdef MAGENTA_FILTER
    // What the rays' memory held where nothing was traced: single pixels
    // of magenta, bright enough to throw a star of bloom over the picture.
    if (is_garbage(c)) c = 0.0;
#endif
    float has = dot(c, LUMA);
    // A soft bound, not a cut: has / (1 + has / cap) nears the cap and
    // never reaches it, so what is reflected keeps its shape (a cut left
    // every glossy surface one flat value: no sheen on a wooden floor).
    reflected[at.xy] = pack(c / (1.0 + has / cap));
}
#endif

#ifdef HOLDF
RWTexture2D<float3> reflected_f : register(u0);
// As `hold`, for an image of floats: glass indoors took the open sky's
// light from the sky probe (a tank of water shone white).
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void hold_f(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    float cap = max(air * dot(cells[CELLS].rgb, LUMA), 1e-6);
    float3 c = reflected_f[at.xy];
    float has = dot(c, LUMA);
    reflected_f[at.xy] = c / (1.0 + has / cap);
}
#endif

#ifdef RAISE
RWTexture2D<uint> light : register(u0);
float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is (as in beloooo's cd9f78ce).
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    float3 found;
    if (constant > 0.0) {
        found = float3(1.0, 0.98, 0.94) * constant * open;
        // `rays` (the structure builder runs, every ray a miss): the title's
        // probes hold the sky's and the lamps' light then, and its exposure
        // follows them. A level of ours in their place, or over them where
        // it is the greater, is hundreds of times a night's light: the
        // exposure fell to it, and the sky, its water and every lamp's glow
        // went black (2026-11-28). So the floor is `constant` times the
        // light around instead (the slow mean of what the visible surfaces
        // send out, the title's own measure), and only where the title's
        // light is less: indoors, where no ray brings any.
        if (rays > 0.5) {
            float4 around = cells[CELLS];
            if (around.a <= 0.0) return;
            float3 own = unpack(light[p]);
            if (own.g < 0.5 * min(own.r, own.b) && max(own.r, own.b) > 0.02) own = 0.0;
#ifdef MAGENTA_FILTER
            if (is_garbage(own)) own = 0.0;
#endif
            found = max(own, around.rgb * constant * open);
        }
        light[p] = pack(found);
        return;
    }
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
    found = clamp(found, 0.2 * all, 2.5 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level * open;
    float3 was = unpack(light[p]);
    // Magenta probes left by memory never written (seen on AMD): none.
    if (was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
#ifdef MAGENTA_FILTER
    // (`VICTORY_AMBIENT_MAGENTA`: what its mode adds to the line above.)
    if (is_garbage(was)) was = 0.0;
#endif
    // What the program left counts as far as it can be true: the sky's light
    // outdoors, not the blocks of other memory.
    // For `fresh` seconds after the light around jumped (a new room) the
    // title's leftover counts for no more than the estimate, then up to
    // `most` times it again: its history holds the place before.
    float bound = fresh > 0.0 ? lerp(1.0, most, saturate(cells[CELLS].a / fresh)) : most;
    float top = max(dot(found, LUMA) * bound, 1e-6);
    float has = dot(was, LUMA);
    was *= min(1.0, top / max(has, 1e-6));
    light[p] = pack(max(was, found));
}
#endif
"#;

/// Bytes of the cells' buffer and of the points'.
const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 1) * 16;
const POINT_BYTES: u64 = 160 * 90 * 48;

struct Pass {
    root: ID3D12RootSignature,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    place: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    raise: ID3D12PipelineState,
    air: ID3D12PipelineState,
    /// The passes behind switches of their own: each made only when its
    /// switch is set, and none if it could not be (the passes above do not
    /// depend on them). `VICTORY_AMBIENT_REFLECT`'s:
    hold: Option<ID3D12PipelineState>,
    /// `VICTORY_REFLECT_SEE_THROUGH`'s and `VICTORY_REFLECT_SCREEN`'s, for
    /// images of floats.
    hold_f: Option<ID3D12PipelineState>,
    /// `VICTORY_CLEAR_AFTER`'s two.
    zero_f: Option<ID3D12PipelineState>,
    zero_u: Option<ID3D12PipelineState>,
    cells: ID3D12Resource,
    points: ID3D12Resource,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// The source of one part of the passes, and the magenta filter's mode.
fn source(part: &str, magenta: u8) -> String {
    let filter = if magenta > 0 { format!("#define MAGENTA_FILTER {magenta}\n") } else { String::new() };
    format!("#define {part}\n{filter}{SOURCE}")
}

/// Whether `VICTORY_CLEAR_AFTER` names anything.
fn clears() -> bool {
    std::env::var_os("VICTORY_CLEAR_AFTER").is_some_and(|v| !v.is_empty())
}

/// The passes. Those behind a switch of their own are made only when it is
/// set (`all`: every one of them, for the test); one of those that the
/// compiler or the host refuses is said and left out, and what it does stays
/// off: the others are made as before.
fn make(
    device: &ID3D12Device,
    buffer: impl Fn(u64) -> Option<ID3D12Resource>,
    all: bool,
) -> windows::core::Result<Pass> {
    let mut root: Option<ID3D12RootSignature> = None;
    let magenta = magenta_filter();
    let mut pipeline = |part: &str, entry| -> windows::core::Result<ID3D12PipelineState> {
        let code = crate::host::compile(&source(part, magenta), entry, s!("cs_5_1"))?;
        // SAFETY: the root signature is inside the shader; plain creations.
        unsafe {
            if root.is_none() {
                root = Some(device.CreateRootSignature(0, &code)?);
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let keep = pipeline("KEEP", s!("keep"))?;
    let mean = pipeline("KEEP", s!("mean"))?;
    let place = pipeline("PLACE", s!("place"))?;
    let gather = pipeline("GATHER", s!("gather"))?;
    let raise = pipeline("RAISE", s!("raise"))?;
    let air = pipeline("AIR", s!("clear_air"))?;
    let mut extra = |wanted: bool, part: &str, entry| -> Option<ID3D12PipelineState> {
        if !wanted {
            return None;
        }
        pipeline(part, entry)
            .inspect_err(|e| tracing::warn!(error = %e, part, "a pass behind a switch was not made: what it does stays off"))
            .ok()
    };
    let hold = extra(all || reflect() > 0.0, "HOLD", s!("hold"));
    let hold_f = extra(all || (reflect() > 0.0 && (see_through() || reflect_screen())), "HOLDF", s!("hold_f"));
    let zero_f = extra(all || clears(), "ZEROF", s!("zero_f"));
    let zero_u = extra(all || clears(), "ZEROU", s!("zero_u"));
    let made = |bytes| buffer(bytes).ok_or_else(windows::core::Error::empty);
    Ok(Pass {
        root: root.ok_or_else(windows::core::Error::empty)?,
        keep,
        mean,
        place,
        gather,
        raise,
        air,
        hold,
        hold_f,
        zero_f,
        zero_u,
        cells: made(CELL_BYTES)?,
        points: made(POINT_BYTES)?,
    })
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        make(&host.device, |bytes| host.uav_buffer(bytes), false)
            .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for the indirect light"))
            .ok()
    })
    .as_ref()
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// Whether the light of a frame has been kept: the estimate has something
/// to begin with.
static KEPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the passes read and write, as views in the heap the list has set.
pub(crate) struct Views {
    /// The image the title's program just wrote.
    pub(crate) image: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The scene's depth, for [`Role::Resolve`].
    pub(crate) depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The size of the image, and how many slices it has.
    pub(crate) size: [u32; 2],
    pub(crate) slices: u32,
}

/// `VICTORY_CLEAR_AFTER`'s work: the 2D image at `image` (a view in the heap
/// the list has set) is set to zero. Replaces the list's compute root
/// signature and pipeline; false if it recorded nothing.
pub(crate) fn zero(list: &HostList, image: D3D12_GPU_DESCRIPTOR_HANDLE, size: [u32; 2], integer: bool) -> bool {
    let Some(pass) = pass() else {
        return false;
    };
    let Some(pso) = (if integer { &pass.zero_u } else { &pass.zero_f }) else {
        return false;
    };
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| tracing::info!(?size, integer, "an image is set to zero after a program (VICTORY_CLEAR_AFTER)"));
    list.keep(&pass.cells);
    list.keep(&pass.points);
    let mut words = [0u32; 15];
    words[6] = size[0];
    words[7] = size[1];
    let l = &list.list;
    // SAFETY: as in [`after`]: an open list with the heap of the view set,
    // the image in the state the program just used it in.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 15, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, image);
        l.SetComputeRootDescriptorTable(2, image);
        l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
        l.SetPipelineState(pso);
        l.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
        uav_barrier(l);
    }
    true
}

/// After the title's program of that role, in `list` with the program's view
/// heap set. Replaces the list's compute root signature and pipeline; false
/// if it recorded nothing.
pub(crate) fn after(list: &HostList, role: Role, views: &Views) -> bool {
    use std::sync::atomic::Ordering;
    let Some(pass) = pass() else {
        return false;
    };
    let (level, constant) = match set() {
        Set::Off => return false,
        Set::Estimate(level) => (level, 0.0f32),
        Set::Constant(level) => (0.0, level),
    };
    // The reflections' hold reads the slow mean of the light around alone,
    // which the keeping makes with the constant too: it needs a frame kept
    // either way, and its pass (none: not made, as was said then).
    let held = role.holds();
    if role != Role::Radiance && (constant == 0.0 || held) && !KEPT.load(Ordering::Relaxed) {
        return false;
    }
    let hold = match role {
        Role::Reflected if reflect() > 0.0 => pass.hold.as_ref(),
        Role::ReflectedAlpha | Role::ReflectedScreen if reflect() > 0.0 => pass.hold_f.as_ref(),
        _ => None,
    };
    if held && hold.is_none() {
        return false;
    }
    if role == Role::Air && (constant > 0.0 || air() == 0.0) {
        return false;
    }
    static SAID: Mutex<u32> = Mutex::new(0);
    {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if *said < 4 {
            *said += 1;
            tracing::info!(?role, size = ?views.size, level, constant, "a stand-in for the indirect light");
        }
    }
    if role == Role::ReflectedScreen {
        static HELD: std::sync::Once = std::sync::Once::new();
        HELD.call_once(|| {
            tracing::info!(
                size = ?views.size,
                multiple = reflect_screen_most(),
                "reflections held after their screen-space resolve (VICTORY_REFLECT_SCREEN)"
            )
        });
    }
    if role == Role::ReflectedAlpha {
        static HELD: std::sync::Once = std::sync::Once::new();
        HELD.call_once(|| {
            tracing::info!(size = ?views.size, multiple = reflect(), "see-through surfaces' reflections held to the light around")
        });
    }
    if role == Role::Reflected {
        static HELD: std::sync::Once = std::sync::Once::new();
        HELD.call_once(|| {
            tracing::info!(size = ?views.size, multiple = reflect(), "reflections held to the light around (VICTORY_AMBIENT_REFLECT)")
        });
    }
    list.keep(&pass.cells);
    list.keep(&pass.points);
    let [strength, radius] = shade();
    let floats = [level, constant, strength, radius, 0.1, 0.45];
    let mut words = [0u32; 15];
    for (to, v) in words.iter_mut().zip(floats) {
        *to = v.to_bits();
    }
    words[6] = views.size[0];
    words[7] = views.size[1];
    let dt = frame_ms(role);
    words[8] = follow(role, dt).to_bits();
    words[9] = 4.0f32.to_bits();
    words[10] = match role {
        Role::Reflected | Role::ReflectedAlpha => reflect(),
        Role::ReflectedScreen => reflect_screen_most(),
        _ => air(),
    }
    .to_bits();
    // (The floor by the light around, not the constant itself, with the
    // builder on; `VICTORY_AMBIENT_WITH_RT=constant`: the constant, to compare.)
    words[11] = f32::from(u8::from(crate::pipeline::builder_runs() && with_rt() == 1)).to_bits();
    words[12] = settle().map_or(0.0, |s| s.jump).to_bits();
    words[13] = settle().map_or(0.0, |s| s.fresh).to_bits();
    words[14] = (dt / 1000.0).to_bits();
    let l = &list.list;
    // SAFETY: an open list with the heap of the views set; the title's
    // program has just used both views, so their textures are in the states
    // these views need; buffers the list keeps.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 15, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, views.depth);
        l.SetComputeRootDescriptorTable(2, views.image);
        l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
        let run = |pso: &ID3D12PipelineState, x, y, z| {
            l.SetPipelineState(pso);
            l.Dispatch(x, y, z);
            uav_barrier(l);
        };
        match role {
            Role::Radiance => {
                run(&pass.keep, 8, 9, 1);
                run(&pass.mean, 1, 1, 1);
                KEPT.store(true, Ordering::Relaxed);
            }
            Role::Reflected | Role::ReflectedAlpha | Role::ReflectedScreen => {
                if let Some(hold) = hold {
                    run(hold, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
                }
            }
            Role::Air => run(&pass.air, views.size[0].div_ceil(8), views.size[1].div_ceil(8), views.slices.div_ceil(2)),
            Role::Resolve => {
                if constant == 0.0 {
                    run(&pass.place, 8, 9, 1);
                    run(&pass.gather, 20, 45, 1);
                }
                run(&pass.raise, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(parse(""), Set::Off);
        assert_eq!(parse("off"), Set::Off);
        assert_eq!(parse("0"), Set::Off);
        assert_eq!(parse("0.8"), Set::Constant(0.8));
        assert_eq!(parse("estimate:0.8"), Set::Estimate(0.8));
        assert_eq!(parse("constant:0.3"), Set::Constant(0.3));
        assert_eq!(parse("constant:nan"), Set::Off);
    }

    /// With the structure builder on the holds run only with the keeping
    /// they read, and the keeping with them.
    #[test]
    fn holds_keep_their_light_with_the_builder() {
        use Role::*;
        for role in [Resolve, Radiance, Air, Reflected, ReflectedAlpha, ReflectedScreen] {
            assert!(on_when(role, false, false, false), "{role:?} without the builder");
            assert!(!on_when(role, true, false, false), "{role:?} with it and nothing else");
            assert_eq!(on_when(role, true, false, true), role.holds() || role == Radiance, "{role:?} held");
            assert_eq!(on_when(role, true, true, false), matches!(role, Resolve | Radiance), "{role:?} raised");
        }
    }

    #[test]
    fn with_rt_by_value() {
        assert_eq!(parse_with_rt(None), 1);
        assert_eq!(parse_with_rt(Some(" on ")), 1);
        assert_eq!(parse_with_rt(Some("1")), 1);
        assert_eq!(parse_with_rt(Some("off")), 0);
        assert_eq!(parse_with_rt(Some("0")), 0);
        assert_eq!(parse_with_rt(Some("constant")), 2);
    }

    #[test]
    fn roles_by_name() {
        let role = |name: &[u8]| role_when(name, false, false, false);
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_a911b49c_Wrapped.."), Some(Role::Resolve));
        assert_eq!(role(b"..CS_CacheScreenSpaceRadiance_eed2fc35.."), Some(Role::Radiance));
        assert_eq!(role(b"CS_AccumulateLocalLightInscatteringVolume_7e2f5eef"), Some(Role::Air));
        assert_eq!(role(b"CS_TemporalResolve"), None);
        // The reflections' program has a part only when they are held.
        assert_eq!(role(b"..CS_UpdateHistory_0badf00d.."), None);
        assert_eq!(role_when(b"..CS_UpdateHistory_0badf00d..", true, false, false), Some(Role::Reflected));
    }

    #[test]
    fn see_through_is_a_role_by_its_switch() {
        let name = b"CS_DeferredFallbacksAlpha_SkyProbe";
        assert_eq!(role_when(name, true, false, true), Some(Role::ReflectedAlpha));
        assert_eq!(role_when(name, true, false, false), None);
        // (Not without the multiple it takes.)
        assert_eq!(role_when(name, false, false, true), None);
    }

    #[test]
    fn screen_is_a_role_by_its_switch() {
        let name = b"CS_ResolveScreenSpace";
        assert_eq!(role_when(name, true, true, false), Some(Role::ReflectedScreen));
        assert_eq!(role_when(name, true, false, false), None);
        // (Not without the opaque hold.)
        assert_eq!(role_when(name, false, true, false), None);
    }

    #[test]
    fn magenta_modes_by_value() {
        assert_eq!(parse_magenta(""), 0);
        assert_eq!(parse_magenta("0"), 0);
        assert_eq!(parse_magenta("1"), 1);
        assert_eq!(parse_magenta(" 2 "), 2);
        assert_eq!(parse_magenta("3"), 3);
        assert_eq!(parse_magenta("4"), 0);
    }

    /// No mode leaves the source as it was; a mode compiles the same way
    /// twice, and modes 2 and 3 are other programs than mode 1 and each other.
    #[test]
    fn magenta_modes_compile_apart() {
        assert_eq!(source("RAISE", 0), format!("#define RAISE\n{SOURCE}"));
        let raise = |m| crate::host::compile(&source("RAISE", m), s!("raise"), s!("cs_5_1")).expect("raise");
        let one = raise(1);
        assert_eq!(raise(1), one);
        assert_ne!(raise(2), one);
        assert_ne!(raise(3), one);
        assert_ne!(raise(3), raise(2));
    }

    /// The reflection hold takes the filter of the mode, and only of a mode.
    #[test]
    fn magenta_reaches_the_hold() {
        let hold = |m| crate::host::compile(&source("HOLD", m), s!("hold"), s!("cs_5_1")).expect("hold");
        assert_ne!(hold(1), hold(0));
        assert_ne!(hold(2), hold(1));
    }

    /// The passes compile with the system's compiler and the host takes them.
    #[test]
    fn the_passes_build() {
        let Some(host) = host() else {
            return;
        };
        let pass = make(&host.device, |bytes| host.uav_buffer(bytes), true).expect("the passes");
        assert!(pass.zero_f.is_some() && pass.zero_u.is_some(), "VICTORY_CLEAR_AFTER's passes");
        assert!(pass.hold.is_some(), "VICTORY_AMBIENT_REFLECT's pass");
        assert!(pass.hold_f.is_some(), "the hold of images of floats");
    }
}
