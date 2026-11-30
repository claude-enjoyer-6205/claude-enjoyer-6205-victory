//! Frames between at places other than the middle (`frame_generation` `3x`
//! and `4x`, dispatched by us: [`super::direct`]).
//!
//! **Why ours.** AMD's frame generation makes the frame halfway between two
//! of the title's and no other: FSR 3.1's interpolation moves along half
//! the motion (`fGameMotionVector * 0.5f`, `fOpticalFlowVector * 0.5f` and
//! `t = 0.5f` in its programs), its provider writes `outputs[0]` alone, and
//! the API has no place to say where between the two a frame stands (SDK
//! 2.3.0 and 2.4.0 alike; the frame generation that learns, FSR 4's, makes
//! one frame too and wants a Radeon RX 9000).
//!
//! **What.** A frame at `t` (0: the title's frame before, 1: its frame now)
//! is made from the two pictures nearest it in time of three: the title's
//! frame before, AMD's made frame (0.5) and the title's frame now. Each is
//! read where what stands at the pixel at `t` stood at that picture's time,
//! along the title's own motion vectors, and the two are mixed by how near
//! each is. So at `4x` the frames at a quarter and three quarters are each
//! a quarter of the motion from AMD's frame and from one of the title's;
//! at `3x`, a sixth from AMD's frame and a third from one of the title's.
//! AMD's frame carries what its optical flow and inpainting found; ours
//! adds a short move to it.
//!
//! **Only pictures that show the thing.** A picture is turned down for a
//! pixel where what stands at the pixel is not seen in it: where its place
//! then is held by something that clearly moves otherwise (the ground
//! beside a figure that stays mid-screen while the camera turns is, in one
//! of the two pictures, behind the figure). The other picture alone is
//! shown there, and a picture whose read passes within a few texels of
//! such a thing gives way to one that reads clear of it (the picture's
//! edge of the figure and the motion's are not quite one). (Before, the
//! nearer in time was taken wherever the two differed: beside the figure
//! that was the picture with the figure in it, and a second figure stood
//! next to the first.) Only clearly different motion counts, more than
//! four tenths apart: things that move nearly alike (a railing's balusters
//! and what is seen between them) are left to the mixing, or the two
//! pictures are ranked otherwise from pixel to pixel and the railing is
//! torn. Where the two rank alike they are mixed by how near each is, and
//! where they differ much (something that moves without motion vectors),
//! the nearer one in time is leaned to, not both shown at once.
//!
//! **Two passes.** [`record_flow`], once for each of the title's frames, in
//! its own list: the motion vectors as a move of the picture's width and
//! height (the title's scale applied) and how near the pixel is, each pixel
//! taking both from the nearest of its 3x3 neighbours in depth, so that an
//! edge moves with what is in front. [`record_warp`], once for each frame
//! of ours shown, in the presenting thread's list.
//!
//! The motion vectors are FSR's: a pixel of the frame now plus its vector
//! is where it stood in the frame before (as AMD's own programs read them:
//! "pixel position in current frame + Game Motion Vector -> pixel position
//! in previous frame").

use std::sync::atomic::Ordering;
use std::sync::{Once, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::upscale::{Pass, SLOTS, colour_view, make_from, writable};

/// The format of the texture [`record_flow`] writes: the move, how near
/// (larger: nearer), one unused.
pub(super) const FLOW_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

/// A picture a frame of ours is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Picture {
    /// The title's frame before.
    Before,
    /// AMD's made frame, halfway.
    Middle,
    /// The title's frame now.
    Now,
}

impl Picture {
    /// Its time: 0 the frame before, 1 the frame now.
    fn time(self) -> f32 {
        match self {
            Picture::Before => 0.0,
            Picture::Middle => 0.5,
            Picture::Now => 1.0,
        }
    }
}

/// What is shown at a tick between two of the title's frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Between {
    /// AMD's made frame as it is.
    Middle,
    /// A frame of ours at `t`, from `from` and `to`.
    Ours { from: Picture, to: Picture, t: f32 },
}

/// What is shown at tick `i` of `shown` (1 to `shown - 1`; the title's
/// frame is the last), with the frame before at hand (`before`) and AMD's
/// frame made (`middle`): AMD's frame at the middle, else a frame of ours
/// from the two pictures nearest in time; without AMD's frame, from the
/// title's two; without the frame before (the first frame, or the library
/// started afresh), AMD's frame at every tick; with neither, nothing.
/// `ours_alone`: AMD's frame is left out of it.
pub(super) fn between(i: u32, shown: u32, before: bool, middle: bool, ours_alone: bool) -> Option<Between> {
    let t = i as f32 / shown.max(1) as f32;
    let whole = Between::Ours { from: Picture::Before, to: Picture::Now, t };
    if ours_alone && before {
        return Some(whole);
    }
    match (before, middle) {
        (_, true) if 2 * i == shown => Some(Between::Middle),
        (true, true) if 2 * i < shown => Some(Between::Ours { from: Picture::Before, to: Picture::Middle, t }),
        (true, true) => Some(Between::Ours { from: Picture::Middle, to: Picture::Now, t }),
        (true, false) => Some(whole),
        (false, true) => Some(Between::Middle),
        (false, false) => None,
    }
}

/// The numbers [`record_warp`]'s program works with for a frame at `t`
/// from pictures at `from` and `to`: the frame's time, the two pictures'
/// times and the second picture's share. Pure, for testing.
fn warp_numbers(from: Picture, to: Picture, t: f32) -> [f32; 4] {
    let (ta, tb) = (from.time(), to.time());
    let share = if tb > ta { ((t - ta) / (tb - ta)).clamp(0.0, 1.0) } else { 1.0 };
    [t, ta, tb, share]
}

/// `VICTORY_FRAME_GEN_WARP_LEAN`: how much a frame of ours leans to the
/// nearer picture where its two differ (0: always mixed by time; 1, the
/// default: the nearer alone where they differ much).
fn lean() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| {
        std::env::var("VICTORY_FRAME_GEN_WARP_LEAN").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).map_or(1.0, |v| v.clamp(0.0, 1.0))
    })
}

/// `VICTORY_FRAME_GEN_WARP_VIEW`: `1` shows the motion in place of the
/// picture in frames of ours (red and green: left and up; grey: still),
/// `2` where the two pictures differed (white) and where a picture did not
/// show the pixel's thing (red: the first; green: the second; yellow:
/// neither; dimmer: within a few texels of something that clearly moves
/// otherwise).
fn view() -> u32 {
    static SET: OnceLock<u32> = OnceLock::new();
    *SET.get_or_init(|| std::env::var("VICTORY_FRAME_GEN_WARP_VIEW").ok().and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0).min(2))
}

/// The motion vectors as moves of the picture and how near each pixel is,
/// each pixel with those of the nearest in depth of its 3x3 neighbours.
const FLOW_SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0, numDescriptors=2), UAV(u0))"
cbuffer Flow : register(b0) {
    uint2 render;      // the picture's part of the depth texture
    float2 to_uv;      // a motion vector times this: a move in shares of the picture
    float2 to_motion;  // a texel of the depth times this: its texel of the motion vectors
    uint inverted;     // nearer is larger
    uint unused;
};
Texture2D<float> depth : register(t0);
Texture2D<float2> motion : register(t1);
RWTexture2D<float4> dst : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= render)) return;
    int2 last = int2(render) - 1;
    int2 best = int2(id.xy);
    float nearest = depth[best];
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            int2 q = clamp(int2(id.xy) + int2(x, y), int2(0, 0), last);
            float d = depth[q];
            bool nearer = inverted != 0 ? d > nearest : d < nearest;
            if (nearer) { nearest = d; best = q; }
        }
    }
    uint mw, mh;
    motion.GetDimensions(mw, mh);
    int2 at = min(int2((float2(best) + 0.5) * to_motion), int2(mw, mh) - 1);
    float2 v = motion[at] * to_uv;
    // (Never a move of more than the picture, nor a number that is none.)
    if (any(isnan(v)) || any(isinf(v))) v = float2(0.0, 0.0);
    // (How near: larger is nearer, whichever way the title's depth runs.)
    float nearness = saturate(inverted != 0 ? nearest : 1.0 - nearest);
    dst[id.xy] = float4(clamp(v, -1.0, 1.0), nearness, 0.0);
}
"#;

/// A frame at a time between two pictures, each read along the motion
/// where it shows the pixel's thing.
const WARP_SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=12, b0), DescriptorTable(SRV(t0, numDescriptors=3), UAV(u0)), StaticSampler(s0, filter=FILTER_MIN_MAG_LINEAR_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)"
cbuffer Warp : register(b0) {
    float2 out_size;
    float2 flow_size;  // the picture's part of the flow texture, in texels
    float at_t;        // the frame's time (0: the title's frame before, 1: its frame now)
    float time_a;      // the pictures' times
    float time_b;
    float share_b;     // the second picture's share
    float lean;
    uint view;
    float2 unused;
};
Texture2D<float4> first : register(t0);
Texture2D<float4> second : register(t1);
Texture2D<float4> flow : register(t2);
RWTexture2D<float4> dst : register(u0);
SamplerState lin : register(s0);
// The frame now's motion (xy) and nearness (z) at a place, unmixed.
float3 flow_at(float2 uv) {
    int2 p = clamp(int2(saturate(uv) * flow_size), int2(0, 0), int2(flow_size) - 1);
    return flow[p].xyz;
}
// Whether two motions are one thing's: within `loose` of a pixel and an
// eighth of the larger (0: half a pixel and a fiftieth).
bool same(float2 a, float2 b, bool loose) {
    float d = length((a - b) * out_size);
    float most = max(length(a * out_size), length(b * out_size));
    return loose ? d <= 1.5 + 0.125 * most : d <= 0.5 + 0.02 * most;
}
// Whether two motions are clearly two things': apart by more than four
// pixels and four tenths of the larger (a figure that stays against
// ground that moves; not the balusters of a railing against what is
// seen between them, which move nearly alike as the camera turns).
bool apart(float2 a, float2 b) {
    float d = length((a - b) * out_size);
    float most = max(length(a * out_size), length(b * out_size));
    return d > 4.0 + 0.4 * most;
}
// The motion of what is seen at place `q` at time `s`, from the frame
// now's: a thing that stands at `x` now with motion `m` stands at
// `x + (1 - s) * m` then, so `m` is sought with `flow(q - (1 - s) * m) = m`,
// from the motion at `q` itself. Where none settles, `q` is where two
// things with two motions pass each other and the nearer one is not there
// at `s` (it would have settled): the farther one's.
float2 seen(float2 q, float s) {
    float k = 1.0 - s;
    float3 f = flow_at(q);
    float3 g = f;
    bool settled = k <= 0.0;
    if (!settled) {
        f = g;
        g = flow_at(q - k * f.xy);
        settled = same(f.xy, g.xy, false);
    }
    if (!settled) {
        f = g;
        g = flow_at(q - k * f.xy);
        settled = same(f.xy, g.xy, false);
    }
    if (!settled) {
        f = g;
        g = flow_at(q - k * f.xy);
        settled = same(f.xy, g.xy, false);
    }
    if (!settled && !same(f.xy, g.xy, true) && f.z < g.z) g = f;
    return g.xy;
}
// How well the picture at time `s` shows the thing with motion `m` at
// place `u`. 0: not: off the picture, or what is seen there then is
// clearly another thing (the thing is behind it), or something nearer and
// clearly another thing that stands within a few texels now stood over
// the place then, by its own motion (a figure that stays mid-screen still
// moves a little: its edge in an earlier picture is not where it is now).
// 2: clear of anything clearly other. 1: seen, but with such a thing
// within a few texels: the picture's own edge of that (upscaled, a time
// apart) need not lie where the motion's does, and a read may graze it.
// Only what is clearly another thing counts: among things that move
// nearly alike (thin things before others a little farther) the two
// pictures would be ranked otherwise from pixel to pixel, and the frame
// torn between them.
static const float2 AROUND[8] = {
    float2(1.25, 1.25), float2(-1.25, -1.25), float2(1.25, -1.25), float2(-1.25, 1.25),
    float2(4.0, 0.0), float2(-4.0, 0.0), float2(0.0, 4.0), float2(0.0, -4.0),
};
int shows(float2 u, float s, float2 m) {
    if (any(u < 0.0) || any(u > 1.0)) return 0;
    if (apart(seen(u, s), m)) return 0;
    float k = 1.0 - s;
    float own = flow_at(u - k * m).z;
    int rank = 2;
    for (int i = 0; i < 8; i++) {
        if (rank != 0) {
            float2 other = flow_at(u + AROUND[i] / flow_size).xy;
            if (apart(other, m)) {
                rank = 1;
                float3 there = flow_at(u - k * other);
                if (same(there.xy, other, true) && there.z > own) rank = 0;
            }
        }
    }
    return rank;
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (any(float2(id.xy) >= out_size)) return;
    float2 uv = (float2(id.xy) + 0.5) / out_size;
    // The pixel's thing, by its motion, and where it stood at each
    // picture's time.
    float2 m = seen(uv, at_t);
    float2 ua = uv + (at_t - time_a) * m;
    float2 ub = uv + (at_t - time_b) * m;
    // The picture that shows it better alone; two that show it alike, as
    // they were always mixed.
    int ok_a = shows(ua, time_a, m);
    int ok_b = shows(ub, time_b, m);
    float differ = 0.0;
    float3 c;
    if (ok_a > ok_b) {
        c = first.SampleLevel(lin, ua, 0).rgb;
    } else if (ok_b > ok_a) {
        c = second.SampleLevel(lin, ub, 0).rgb;
    } else {
        // Alike (both, or neither): mixed by time; where they differ much,
        // the nearer in time (the second at a tie).
        float3 a = first.SampleLevel(lin, ua, 0).rgb;
        float3 b = second.SampleLevel(lin, ub, 0).rgb;
        bool in_a = all(ua >= 0.0) && all(ua <= 1.0);
        bool in_b = all(ub >= 0.0) && all(ub <= 1.0);
        float3 d = abs(a - b);
        float most = max(max(a.r, a.g), max(max(a.b, b.r), max(b.g, b.b)));
        differ = smoothstep(0.12, 0.45, max(d.r, max(d.g, d.b)) / (most + 0.08));
        float w = lerp(share_b, share_b >= 0.5 ? 1.0 : 0.0, differ * lean);
        if (in_a != in_b) w = in_b ? 1.0 : 0.0;
        c = lerp(a, b, w);
    }
    if (view == 1) c = float3(0.5 + m * 8.0, 0.5);
    else if (view == 2) c = lerp(c * 0.3, float3(1.0, 1.0, 1.0), differ) + float3(0.3 * (2 - ok_a), 0.3 * (2 - ok_b), 0.0);
    dst[id.xy] = float4(c, 1.0);
}
"#;

fn flow_pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make_from(device, FLOW_SOURCE, 3).inspect_err(|e| tracing::warn!(error = %e, "frame generation (direct): no program for the motion of frames of ours; 3x and 4x show AMD's frame alone")).ok()
    })
    .as_ref()
}

fn warp_pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make_from(device, WARP_SOURCE, 4).inspect_err(|e| tracing::warn!(error = %e, "frame generation (direct): no program for frames of ours; 3x and 4x show AMD's frame alone")).ok()
    })
    .as_ref()
}

/// Whether both programs are there (made at the first ask).
pub(super) fn available(device: &ID3D12Device) -> bool {
    flow_pass(device).is_some() && warp_pass(device).is_some()
}

/// The format a depth texture's depth is read in by a program; `None`: not
/// one we know.
fn depth_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24_UNORM_X8_TYPELESS => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_UNORM => DXGI_FORMAT_R16_UNORM,
        DXGI_FORMAT_R16_FLOAT => DXGI_FORMAT_R16_FLOAT,
        _ => return None,
    })
}

/// The format motion vectors are read in; `None`: not one we know.
fn motion_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32B32A32_TYPELESS | DXGI_FORMAT_R32G32B32A32_FLOAT => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R16G16_SNORM => DXGI_FORMAT_R16G16_SNORM,
        DXGI_FORMAT_R8G8_SNORM => DXGI_FORMAT_R8G8_SNORM,
        _ => return None,
    })
}

fn view_2d(format: DXGI_FORMAT) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
    }
}

/// What [`record_flow`] is told of a frame's motion vectors.
#[derive(Clone, Copy, Debug)]
pub(super) struct Motion {
    /// The picture's part of the depth texture.
    pub(super) render: (u32, u32),
    /// The title's scale of its vectors (to pixels).
    pub(super) scale: [f32; 2],
    /// The vectors are of the display's size, not the render size.
    pub(super) display_size: bool,
    /// Nearer is the larger depth.
    pub(super) inverted: bool,
}

/// Records the motion of a frame into `flow` (in unordered access, of
/// [`FLOW_FORMAT`], at least of `motion_of.render`'s size) from the
/// frame's `depth` and `motion` vectors (both readable by a compute
/// program). Whether it was recorded.
pub(super) fn record_flow(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    depth: &ID3D12Resource,
    motion: &ID3D12Resource,
    flow: &ID3D12Resource,
    motion_of: Motion,
) -> bool {
    let Some(pass) = flow_pass(device) else { return false };
    // SAFETY: live resources.
    let (d, m, f) = unsafe { (depth.GetDesc(), motion.GetDesc(), flow.GetDesc()) };
    let (Some(df), Some(mf)) = (depth_view(d.Format), motion_view(m.Format)) else {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::warn!(depth = d.Format.0, motion = m.Format.0, "frame generation (direct): no program reads these depth and motion formats; 3x and 4x show AMD's frame alone"));
        return false;
    };
    let render = (motion_of.render.0.min(d.Width as u32).min(f.Width as u32), motion_of.render.1.min(d.Height).min(f.Height));
    if render.0 == 0 || render.1 == 0 {
        return false;
    }
    // The vectors' own grid: the render size, or (display-size vectors)
    // their whole texture.
    let grid = if motion_of.display_size { (m.Width as f32, m.Height as f32) } else { (render.0 as f32, render.1 as f32) };
    let constants: [u32; 8] = [
        render.0,
        render.1,
        (motion_of.scale[0] / grid.0).to_bits(),
        (motion_of.scale[1] / grid.1).to_bits(),
        (grid.0 / render.0 as f32).to_bits(),
        (grid.1 / render.1 as f32).to_bits(),
        u32::from(motion_of.inverted),
        0,
    ];
    let slot = pass.next.fetch_add(1, Ordering::Relaxed) % SLOTS * 3;
    // SAFETY: an open list; live textures in the states the caller put
    // them in; views in slots no list in flight reads.
    unsafe {
        let cpu = pass.views.GetCPUDescriptorHandleForHeapStart();
        let gpu = pass.views.GetGPUDescriptorHandleForHeapStart();
        let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + ((slot + i) * pass.step) as usize };
        device.CreateShaderResourceView(depth, Some(&view_2d(df)), at(0));
        device.CreateShaderResourceView(motion, Some(&view_2d(mf)), at(1));
        let view = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: FLOW_FORMAT, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
        device.CreateUnorderedAccessView(flow, None::<&ID3D12Resource>, Some(&view), at(2));
        list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pso);
        list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + u64::from(slot * pass.step) });
        list.Dispatch(render.0.div_ceil(8), render.1.div_ceil(8), 1);
        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
    }
    true
}

/// Records a frame of ours at `t` into `target` (in unordered access, of
/// `size`) from the pictures `first` (at `from`) and `second` (at `to`)
/// and the frame now's `flow` ([`record_flow`]'s, whose picture is
/// `render` of it); all three readable by a compute program. Whether it
/// was recorded.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_warp(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    (first, from): (&ID3D12Resource, Picture),
    (second, to): (&ID3D12Resource, Picture),
    t: f32,
    (flow, render): (&ID3D12Resource, (u32, u32)),
    target: &ID3D12Resource,
    size: (u32, u32),
) -> bool {
    let Some(pass) = warp_pass(device) else { return false };
    // SAFETY: live resources.
    let (a, b, f, o) = unsafe { (first.GetDesc(), second.GetDesc(), flow.GetDesc(), target.GetDesc()) };
    let (Some(af), Some(bf), Some(of)) = (colour_view(a.Format), colour_view(b.Format), colour_view(o.Format).filter(|_| writable(o.Format))) else {
        return false;
    };
    let [at_t, time_a, time_b, share_b] = warp_numbers(from, to, t);
    let constants: [u32; 12] = [
        (size.0 as f32).to_bits(),
        (size.1 as f32).to_bits(),
        (render.0.min(f.Width as u32).max(1) as f32).to_bits(),
        (render.1.min(f.Height).max(1) as f32).to_bits(),
        at_t.to_bits(),
        time_a.to_bits(),
        time_b.to_bits(),
        share_b.to_bits(),
        lean().to_bits(),
        view(),
        0,
        0,
    ];
    let slot = pass.next.fetch_add(1, Ordering::Relaxed) % SLOTS * 4;
    // SAFETY: as in `record_flow`.
    unsafe {
        let cpu = pass.views.GetCPUDescriptorHandleForHeapStart();
        let gpu = pass.views.GetGPUDescriptorHandleForHeapStart();
        let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + ((slot + i) * pass.step) as usize };
        device.CreateShaderResourceView(first, Some(&view_2d(af)), at(0));
        device.CreateShaderResourceView(second, Some(&view_2d(bf)), at(1));
        device.CreateShaderResourceView(flow, Some(&view_2d(FLOW_FORMAT)), at(2));
        let view = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: of, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
        device.CreateUnorderedAccessView(target, None::<&ID3D12Resource>, Some(&view), at(3));
        list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pso);
        list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + u64::from(slot * pass.step) });
        list.Dispatch(size.0.div_ceil(8), size.1.div_ceil(8), 1);
        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{Between, Picture, between, warp_numbers};

    #[test]
    fn four_shown_are_ours_amds_and_ours() {
        let ours = |from, to, t| Some(Between::Ours { from, to, t });
        assert_eq!(between(1, 4, true, true, false), ours(Picture::Before, Picture::Middle, 0.25));
        assert_eq!(between(2, 4, true, true, false), Some(Between::Middle));
        assert_eq!(between(3, 4, true, true, false), ours(Picture::Middle, Picture::Now, 0.75));
    }

    #[test]
    fn three_shown_are_two_of_ours_about_amds() {
        assert_eq!(between(1, 3, true, true, false), Some(Between::Ours { from: Picture::Before, to: Picture::Middle, t: 1.0 / 3.0 }));
        assert_eq!(between(2, 3, true, true, false), Some(Between::Ours { from: Picture::Middle, to: Picture::Now, t: 2.0 / 3.0 }));
    }

    #[test]
    fn what_is_missing_is_done_without() {
        // AMD's frame not made in time: the title's two frames alone.
        assert_eq!(between(2, 4, true, false, false), Some(Between::Ours { from: Picture::Before, to: Picture::Now, t: 0.5 }));
        // No frame before: AMD's frame at every tick.
        assert_eq!(between(1, 4, false, true, false), Some(Between::Middle));
        assert_eq!(between(3, 4, false, true, false), Some(Between::Middle));
        assert_eq!(between(1, 3, false, false, false), None);
        // AMD's frame left out.
        assert_eq!(between(2, 4, true, true, true), Some(Between::Ours { from: Picture::Before, to: Picture::Now, t: 0.5 }));
        assert_eq!(between(2, 4, false, true, true), Some(Between::Middle));
    }

    /// Both programs compile with the system's compiler.
    #[test]
    fn the_programs_compile() {
        use windows::core::s;
        crate::host::compile(super::FLOW_SOURCE, s!("main"), s!("cs_5_1")).expect("the motion's");
        crate::host::compile(super::WARP_SOURCE, s!("main"), s!("cs_5_1")).expect("the frame's");
    }

    #[test]
    fn the_numbers_are_the_times_and_the_second_pictures_share() {
        assert_eq!(warp_numbers(Picture::Before, Picture::Middle, 0.25), [0.25, 0.0, 0.5, 0.5]);
        let [t, ta, tb, share_b] = warp_numbers(Picture::Middle, Picture::Now, 2.0 / 3.0);
        assert_eq!((t, ta, tb), (2.0 / 3.0, 0.5, 1.0));
        assert!((share_b - 1.0 / 3.0).abs() < 1e-6);
    }

    /// The program's reckoning on one line of `W` pixels (as `WARP_SOURCE`
    /// has it; pictures and flow read unmixed): `flow` is the frame now's
    /// (move in pixels, nearness), `picture(time, x)` a picture's pixel.
    /// What each pixel shows, and how many pictures showed its thing.
    const W: i32 = 400;
    fn model(flow: &dyn Fn(i32) -> (f32, f32), picture: &dyn Fn(f32, i32) -> u32, [t, ta, tb, share_b]: [f32; 4]) -> Vec<(u32, u32)> {
        let at = |x: f32| flow((x.floor() as i32).clamp(0, W - 1));
        let same = |a: f32, b: f32, loose: bool| {
            let (d, most) = ((a - b).abs(), a.abs().max(b.abs()));
            if loose { d <= 1.5 + 0.125 * most } else { d <= 0.5 + 0.02 * most }
        };
        let seen = |q: f32, s: f32| {
            let k = 1.0 - s;
            let mut f = at(q);
            let mut g = f;
            let mut settled = k <= 0.0;
            for _ in 0..3 {
                if !settled {
                    f = g;
                    g = at(q - k * f.0);
                    settled = same(f.0, g.0, false);
                }
            }
            if !settled && !same(f.0, g.0, true) && f.1 < g.1 {
                g = f;
            }
            g.0
        };
        (0..W)
            .map(|x| {
                let q = x as f32 + 0.5;
                let m = seen(q, t);
                let (ua, ub) = (q + (t - ta) * m, q + (t - tb) * m);
                let inside = |u: f32| (0.0..W as f32).contains(&u);
                let apart = |a: f32, b: f32| (a - b).abs() > 4.0 + 0.4 * a.abs().max(b.abs());
                let shows = |u: f32, s: f32| {
                    if !inside(u) || apart(seen(u, s), m) {
                        return 0;
                    }
                    let k = 1.0 - s;
                    let own = at(u - k * m).1;
                    let mut rank = 2;
                    for around in [1.25, -1.25, 4.0, -4.0] {
                        let other = at(u + around).0;
                        if rank != 0 && apart(other, m) {
                            rank = 1;
                            let there = at(u - k * other);
                            if same(there.0, other, true) && there.1 > own {
                                rank = 0;
                            }
                        }
                    }
                    rank
                };
                let (ok_a, ok_b) = (shows(ua, ta), shows(ub, tb));
                let read = |time: f32, u: f32| picture(time, u.floor() as i32);
                if ok_a > ok_b {
                    (read(ta, ua), 1)
                } else if ok_b > ok_a {
                    (read(tb, ub), 1)
                } else if !inside(ua) || (share_b >= 0.5 && inside(ub)) {
                    // (Alike: the nearer, as where the two differ much.)
                    (read(tb, ub), if ok_a == 0 { 0 } else { 2 })
                } else {
                    (read(ta, ua), if ok_a == 0 { 0 } else { 2 })
                }
            })
            .collect()
    }

    /// A figure that stays mid-screen while the ground behind it moves 80
    /// pixels a frame (the camera turned about the player): every frame of
    /// ours has the figure once, where it stands, and the ground beside it
    /// from the picture that shows it.
    #[test]
    fn a_figure_that_stays_while_the_ground_moves_is_shown_once() {
        const FIGURE: u32 = u32::MAX;
        let figure = |x: i32| (180..220).contains(&x);
        for moved in [80.0f32, -80.0, 23.0] {
            let flow = |x: i32| if figure(x) { (0.0, 0.9) } else { (moved, 0.1) };
            // The ground at `x` now stood at `x + moved` before; each of its
            // points has its own value.
            let picture = |time: f32, x: i32| if figure(x) { FIGURE } else { (1000.0 + x as f32 - (1.0 - time) * moved).round() as u32 };
            let frames = [
                (Picture::Before, Picture::Middle, 0.25),
                (Picture::Middle, Picture::Now, 0.75),
                (Picture::Before, Picture::Middle, 1.0 / 3.0),
                (Picture::Middle, Picture::Now, 2.0 / 3.0),
                (Picture::Before, Picture::Now, 0.5),
            ];
            for (from, to, t) in frames {
                let shown = model(&flow, &picture, warp_numbers(from, to, t));
                for x in 0..W {
                    let (value, pictures) = shown[x as usize];
                    assert_eq!(value == FIGURE, figure(x), "the figure where it stands and nowhere else (x {x}, t {t}, moved {moved})");
                    // (Off the picture's edge in both: nothing to show.)
                    if !figure(x) && pictures > 0 {
                        let ground = (1000.5 + x as f32 - (1.0 - t) * moved).floor();
                        assert!((value as f32 - ground).abs() <= 1.0, "the ground that stands there then (x {x}, t {t}, moved {moved})");
                    }
                }
                assert!(shown.iter().filter(|s| s.1 == 0).count() <= moved.abs() as usize, "few pixels with no picture (t {t}, moved {moved})");
            }
        }
    }

    /// The figure moves a little itself (3 pixels a frame) while the ground
    /// moves 80: its edge in the earlier pictures is not where the frame
    /// now has it, and no frame of ours shows a strip of it beside it.
    #[test]
    fn a_figure_that_moves_a_little_leaves_no_strip_of_itself() {
        const FIGURE: u32 = u32::MAX;
        for (moved, own) in [(80.0f32, 3.0f32), (80.0, -3.0), (-80.0, 3.0), (-80.0, -3.0)] {
            let figure_at = |time: f32, x: i32| (180..220).contains(&((x as f32 - (1.0 - time) * own).round() as i32));
            let flow = |x: i32| if figure_at(1.0, x) { (own, 0.9) } else { (moved, 0.1) };
            let picture = |time: f32, x: i32| if figure_at(time, x) { FIGURE } else { (1000.0 + x as f32 - (1.0 - time) * moved).round() as u32 };
            for (from, to, t) in [(Picture::Before, Picture::Middle, 0.25), (Picture::Middle, Picture::Now, 0.75), (Picture::Before, Picture::Middle, 1.0 / 3.0)] {
                let shown = model(&flow, &picture, warp_numbers(from, to, t));
                for x in 0..W {
                    // (Within its own move of where it stands then, either.)
                    let near = (-4..=4).any(|d| figure_at(t, x + d));
                    assert!(shown[x as usize].0 != FIGURE || near, "the figure away from where it stands (x {x}, t {t}, moved {moved}, own {own})");
                }
            }
        }
    }

    /// Something that moves over still ground: the ground it has left by
    /// the frame now is not shown where it still stood at the frame's time
    /// as the thing's own picture moved (the farther of two motions that
    /// do not settle), and the thing is shown whole where it stands.
    #[test]
    fn ground_behind_a_moving_thing_is_the_grounds() {
        const THING: u32 = u32::MAX;
        // The thing stands at 180..220 now and stood 60 to the right before.
        let moved = 60.0f32;
        let thing_at = |time: f32, x: i32| (180..220).contains(&((x as f32 - (1.0 - time) * moved).round() as i32));
        let flow = |x: i32| if thing_at(1.0, x) { (moved, 0.9) } else { (0.0, 0.1) };
        let picture = |time: f32, x: i32| if thing_at(time, x) { THING } else { x as u32 };
        let shown = model(&flow, &picture, warp_numbers(Picture::Middle, Picture::Now, 0.75));
        // Where it stands now and at 0.75 both: the thing.
        for x in 196..219 {
            assert_eq!(shown[x as usize].0, THING, "x {x}");
        }
        // Left of where it stands at 0.75 (194.5..): ground, its own.
        for x in 0..193 {
            assert_eq!(shown[x as usize].0, x as u32, "x {x}");
        }
    }
}
