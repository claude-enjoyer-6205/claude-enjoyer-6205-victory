//! Upscaling: the title's own temporal upscaler run by the host's, and the
//! finished frame brought to the window's size.
//!
//! **The title's upscaler.** The title asks a FidelityFX loader library of
//! its own for an upscaler and hands it each frame's colour, depth and
//! motion at render size, with the camera's jitter (as an Xbox Series S
//! this title does; as a Series X it resolves and scales by itself). That
//! library's programs are the console's and do not run here. `victory-hle`
//! serves the loader instead and passes its four calls to [`title_create`],
//! [`title_destroy`], [`title_query`] and [`title_dispatch`], which run
//! AMD's own Direct3D 12 library on the host device with the title's
//! frame ([`crate::ffx`]): FSR 4 where the card and the libraries allow it,
//! else what the library offers (FSR 3.1), else a plain filter of ours so
//! that there is a picture. The title's upscaled frame is R9G9B9E5 where
//! the card writes that format: the filter stores to it as it is, or
//! packs the texels itself and copies them over ([`record_shared`]).
//!
//! **The frame to the window.** A frame that is not of the window's size is
//! scaled to it when it is shown ([`Scaler`]): FSR 1 (edge-adaptive
//! upsampling, then contrast-adaptive sharpening) or bilinear.
//!
//! Settings (`victory_settings`, all taken while running):
//! `VICTORY_UPSCALER` (`fsr4`, `fsr1`, `bilinear`), `VICTORY_SHARPNESS`
//! (0 to 1).
//!
//! The two FSR 1 passes follow AMD's `ffx_fsr1.h`:
//!
//! Copyright (C) 2026 Advanced Micro Devices, Inc.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to
//! permit persons to whom the Software is furnished to do so, subject to
//! the following conditions:
//!
//! The above copyright notice and this permission notice shall be included
//! in all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//! OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//! MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
//! IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
//! CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
//! TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
//! SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, s};

use crate::ffx::{self, DispatchUpscale, Resource, Size};
pub use crate::ffx::Header;
use crate::host::{HostList, host, transition};
use crate::object::This;

/// What scales.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Upscaler {
    /// AMD's library for the title's frames (FSR 4 if it offers it), FSR 1
    /// to the window.
    Fsr4,
    /// AMD's library asked for its FSR 3.1 for the title's frames (about
    /// 1 ms of the card's time less than 4.1.2 a frame here, a little
    /// softer), FSR 1 to the window.
    Fsr31,
    /// A plain filter for the title's frames, FSR 1 to the window.
    Fsr1,
    Bilinear,
}

impl Upscaler {
    /// Whether AMD's library upscales the title's frames.
    pub(crate) fn amd(self) -> bool {
        matches!(self, Upscaler::Fsr4 | Upscaler::Fsr31)
    }
}

/// The `upscaler` setting.
pub(crate) fn upscaler() -> Upscaler {
    // Diagnostics: named in `VICTORY_AB`, `VICTORY_FSR_ALT` turns to
    // `fsr3.1` in its phases, and `VICTORY_UPSCALER` changes between
    // `fsr4` (off) and `fsr1` (on), while the title runs.
    #[cfg(feature = "diagnostics")]
    if crate::ab::pick("VICTORY_FSR_ALT") == Some(true) {
        return Upscaler::Fsr31;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_UPSCALER") {
        return if on { Upscaler::Fsr1 } else { Upscaler::Fsr4 };
    }
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    match SET.get("VICTORY_UPSCALER", |v| match v.map(str::trim) {
        Some("fsr1") => 1,
        Some("bilinear") => 2,
        Some("fsr3.1") => 3,
        _ => 0,
    }) {
        1 => Upscaler::Fsr1,
        2 => Upscaler::Bilinear,
        3 => Upscaler::Fsr31,
        _ => Upscaler::Fsr4,
    }
}

/// The `sharpness` setting, 0 to 1.
pub(crate) fn sharpness() -> f32 {
    static SET: victory_settings::Cached = victory_settings::Cached::new();
    let thousandths = SET.get("VICTORY_SHARPNESS", |v| {
        let set = v.and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(DEFAULT_SHARPNESS);
        (set.clamp(0.0, 1.0) * 1000.0) as u64
    });
    thousandths as f32 / 1000.0
}

const DEFAULT_SHARPNESS: f32 = 0.3;

/// What scales now, for the settings menu: the title's frames, and the
/// frame to the window.
static STATUS: Mutex<[String; 2]> = Mutex::new([String::new(), String::new()]);

fn say(part: usize, text: String) {
    let mut status = STATUS.lock().unwrap_or_else(|e| e.into_inner());
    if status[part] != text {
        tracing::info!(part = ["the title's frames", "to the window"][part], "upscaling: {text}");
        status[part] = text;
        let both: Vec<&str> = status.iter().map(String::as_str).filter(|s| !s.is_empty()).collect();
        victory_settings::menu::set_status(&both.join("; "));
    }
}

/// The filters: `mode` 0 is bilinear, 1 FSR 1's upsampling, 2 its
/// sharpening (source and target of one size). With `PACKED` defined the
/// target is 32-bit integers and each texel written is R9G9B9E5's bits.
const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0), UAV(u0)), StaticSampler(s0, filter=FILTER_MIN_MAG_LINEAR_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)"
cbuffer Scale : register(b0) {
    float2 in_size;   // the part of the source that holds the picture
    float2 out_size;
    float2 offset;    // added to the place read, in source pixels
    float sharp;
    uint mode;
};
Texture2D<float4> src : register(t0);
#ifdef PACKED
RWTexture2D<uint> dst : register(u0);
#else
RWTexture2D<float4> dst : register(u0);
#endif
SamplerState lin : register(s0);

float3 ld(int2 p) { return src.Load(int3(clamp(p, int2(0, 0), int2(in_size) - 1), 0)).rgb; }
float luma2(float3 c) { return c.b * 0.5 + (c.r * 0.5 + c.g); }
float rcp_or_zero(float v) { return v > 0.0 ? 1.0 / v : 0.0; }

// FSR 1, edge-adaptive spatial upsampling: one of the four '+' shapes
// around the place adds its direction and the length of its edge.
void easu_set(inout float2 dir, inout float len, float w, float lA, float lB, float lC, float lD, float lE) {
    float dc = lD - lC, cb = lC - lB;
    float lenX = rcp_or_zero(max(abs(dc), abs(cb)));
    float dirX = lD - lB;
    dir.x += dirX * w;
    lenX = saturate(abs(dirX) * lenX);
    len += lenX * lenX * w;
    float ec = lE - lC, ca = lC - lA;
    float lenY = rcp_or_zero(max(abs(ec), abs(ca)));
    float dirY = lE - lA;
    dir.y += dirY * w;
    lenY = saturate(abs(dirY) * lenY);
    len += lenY * lenY * w;
}
// One of the twelve taps: a Lanczos-like kernel turned along the edge.
void easu_tap(inout float3 aC, inout float aW, float2 off, float2 dir, float2 len, float lob, float clp, float3 c) {
    float2 v = float2(off.x * dir.x + off.y * dir.y, off.x * -dir.y + off.y * dir.x) * len;
    float d2 = min(dot(v, v), clp);
    float wB = 2.0 / 5.0 * d2 - 1.0;
    float wA = lob * d2 - 1.0;
    wB *= wB;
    wA *= wA;
    wB = 25.0 / 16.0 * wB - (25.0 / 16.0 - 1.0);
    float w = wB * wA;
    aC += c * w;
    aW += w;
}
float3 easu(uint2 ip) {
    float2 pp = (float2(ip) + 0.5) * in_size / out_size - 0.5 + offset;
    float2 fp = floor(pp);
    pp -= fp;
    int2 f = int2(fp);
    //    b c
    //  e f g h
    //  i j k l
    //    n o
    float3 b = ld(f + int2(0, -1)), c = ld(f + int2(1, -1));
    float3 e = ld(f + int2(-1, 0)), F = ld(f), g = ld(f + int2(1, 0)), h = ld(f + int2(2, 0));
    float3 i = ld(f + int2(-1, 1)), j = ld(f + int2(0, 1)), k = ld(f + int2(1, 1)), l = ld(f + int2(2, 1));
    float3 n = ld(f + int2(0, 2)), o = ld(f + int2(1, 2));
    float bL = luma2(b), cL = luma2(c), eL = luma2(e), fL = luma2(F), gL = luma2(g), hL = luma2(h);
    float iL = luma2(i), jL = luma2(j), kL = luma2(k), lL = luma2(l), nL = luma2(n), oL = luma2(o);
    float2 dir = 0.0;
    float len = 0.0;
    easu_set(dir, len, (1.0 - pp.x) * (1.0 - pp.y), bL, eL, fL, gL, jL);
    easu_set(dir, len, pp.x * (1.0 - pp.y), cL, fL, gL, hL, kL);
    easu_set(dir, len, (1.0 - pp.x) * pp.y, fL, iL, jL, kL, nL);
    easu_set(dir, len, pp.x * pp.y, gL, jL, kL, lL, oL);
    float dirR = dot(dir, dir);
    bool zro = dirR < 1.0 / 32768.0;
    dirR = zro ? 1.0 : rsqrt(dirR);
    dir.x = zro ? 1.0 : dir.x;
    dir *= dirR;
    len = len * 0.5;
    len *= len;
    float stretch = dot(dir, dir) / max(abs(dir.x), abs(dir.y));
    float2 len2 = float2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    float clp = 1.0 / lob;
    float3 min4 = min(min(F, g), min(j, k));
    float3 max4 = max(max(F, g), max(j, k));
    float3 aC = 0.0;
    float aW = 0.0;
    easu_tap(aC, aW, float2(0.0, -1.0) - pp, dir, len2, lob, clp, b);
    easu_tap(aC, aW, float2(1.0, -1.0) - pp, dir, len2, lob, clp, c);
    easu_tap(aC, aW, float2(-1.0, 1.0) - pp, dir, len2, lob, clp, i);
    easu_tap(aC, aW, float2(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    easu_tap(aC, aW, float2(0.0, 0.0) - pp, dir, len2, lob, clp, F);
    easu_tap(aC, aW, float2(-1.0, 0.0) - pp, dir, len2, lob, clp, e);
    easu_tap(aC, aW, float2(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    easu_tap(aC, aW, float2(2.0, 1.0) - pp, dir, len2, lob, clp, l);
    easu_tap(aC, aW, float2(2.0, 0.0) - pp, dir, len2, lob, clp, h);
    easu_tap(aC, aW, float2(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    easu_tap(aC, aW, float2(1.0, 2.0) - pp, dir, len2, lob, clp, o);
    easu_tap(aC, aW, float2(0.0, 2.0) - pp, dir, len2, lob, clp, n);
    return min(max4, max(min4, aC / aW));
}
// FSR 1, robust contrast-adaptive sharpening.
float3 rcas(int2 sp) {
    //    b
    //  d e f
    //    h
    float3 b = saturate(ld(sp + int2(0, -1))), d = saturate(ld(sp + int2(-1, 0)));
    float3 e = saturate(ld(sp)), f = saturate(ld(sp + int2(1, 0))), h = saturate(ld(sp + int2(0, 1)));
    float bL = luma2(b), dL = luma2(d), eL = luma2(e), fL = luma2(f), hL = luma2(h);
    float nz = 0.25 * (bL + dL + fL + hL) - eL;
    nz = saturate(abs(nz) * rcp_or_zero(max(max(max(bL, dL), max(eL, fL)), hL) - min(min(min(bL, dL), min(eL, fL)), hL)));
    nz = -0.5 * nz + 1.0;
    float3 mn4 = min(min(b, d), min(f, h));
    float3 mx4 = max(max(b, d), max(f, h));
    float least = min(min(bL, dL), min(fL, hL));
    float lower = least > 0.0 ? saturate(eL / least) : 1.0;
    float3 hitMin = mn4 / max(4.0 * mx4, 1e-6) * lower;
    float3 hitMax = (1.0 - mx4) / (4.0 * mn4 - 4.0 - 1e-6);
    float3 lobeC = max(-hitMin, hitMax);
    float lobe = max(-(0.25 - 1.0 / 16.0), min(max(lobeC.r, max(lobeC.g, lobeC.b)), 0.0)) * sharp;
    lobe *= nz;
    return (lobe * (b + d + h + f) + e) / (4.0 * lobe + 1.0);
}
#ifdef PACKED
// A colour as R9G9B9E5: three 9-bit shares of one 5-bit power of two, the
// power the largest of the three needs.
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
#endif
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (any(float2(id.xy) >= out_size)) return;
    float3 c;
    if (mode == 1) c = easu(id.xy);
    else if (mode == 2) c = rcas(int2(id.xy));
    else {
        float2 at = ((float2(id.xy) + 0.5) * in_size / out_size + offset);
        uint w, h;
        src.GetDimensions(w, h);
        // Never past the picture's part of the source.
        at = clamp(at, 0.5, in_size - 0.5) / float2(w, h);
        c = src.SampleLevel(lin, at, 0).rgb;
    }
#ifdef PACKED
    dst[id.xy] = pack(c);
#else
    dst[id.xy] = float4(c, 1.0);
#endif
}
"#;

const BILINEAR: u32 = 0;
const EASU: u32 = 1;
const RCAS: u32 = 2;

/// Sets of views kept for passes still in the air.
pub(crate) const SLOTS: u32 = 256;

pub(crate) struct Pass {
    pub(crate) root: ID3D12RootSignature,
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) views: ID3D12DescriptorHeap,
    pub(crate) step: u32,
    pub(crate) next: AtomicU32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    make_from(device, SOURCE, 2)
}

/// A compute pass from `source`, with `views` views a recording.
pub(crate) fn make_from(device: &ID3D12Device, source: &str, per_slot: u32) -> windows::core::Result<Pass> {
    let code = crate::host::compile(source, s!("main"), s!("cs_5_1"))?;
    let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    // SAFETY: the root signature is inside the shader; plain creations.
    unsafe {
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })?;
        let views = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: kind,
            NumDescriptors: SLOTS * per_slot,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?;
        Ok(Pass { root, pso, views, step: device.GetDescriptorHandleIncrementSize(kind), next: AtomicU32::new(0) })
    }
}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| make(device).inspect_err(|e| tracing::warn!(error = %e, "no scaling filter of ours")).ok()).as_ref()
}

/// The filters with a target of 32-bit integers that hold R9G9B9E5.
fn packed_pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make_from(device, &format!("#define PACKED\n{SOURCE}"), 2)
            .inspect_err(|e| tracing::warn!(error = %e, "the title's frames are not upscaled and its picture stands still: no scaling filter of ours that packs R9G9B9E5"))
            .ok()
    })
    .as_ref()
}

/// The format to read or write a colour texture's pixels in; `None` for
/// what is no colour of a frame.
pub(crate) fn colour_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R32G32B32A32_TYPELESS | DXGI_FORMAT_R32G32B32A32_FLOAT => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R11G11B10_FLOAT => DXGI_FORMAT_R11G11B10_FLOAT,
        _ => return None,
    })
}

/// Whether a filter of ours can write a texture of `format` (the formats
/// the card writes from a compute program; never an sRGB or BGRA one).
pub(crate) fn writable(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R32G32B32A32_TYPELESS
            | DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R16G16B16A16_TYPELESS
            | DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R10G10B10A2_TYPELESS
            | DXGI_FORMAT_R10G10B10A2_UNORM
            | DXGI_FORMAT_R8G8B8A8_TYPELESS
            | DXGI_FORMAT_R8G8B8A8_UNORM
            | DXGI_FORMAT_R11G11B10_FLOAT
    )
}

/// One filter pass.
#[derive(Clone, Copy, Debug)]
struct Filter {
    mode: u32,
    /// The picture's part of the source, and the target's size.
    from: (u32, u32),
    to: (u32, u32),
    offset: [f32; 2],
    sharp: f32,
}

/// Records `filter` from `source` (readable by a compute program) into
/// `target` (in unordered access) in `list`, whose compute root signature,
/// pipeline and descriptor heaps are this module's afterwards. Whether it
/// was recorded.
fn record(device: &ID3D12Device, list: &ID3D12GraphicsCommandList, source: &ID3D12Resource, target: &ID3D12Resource, filter: Filter) -> bool {
    let Some(pass) = pass(device) else { return false };
    // SAFETY: live resources.
    let (from, to) = unsafe { (source.GetDesc().Format, target.GetDesc().Format) };
    let (Some(from), Some(to)) = (colour_view(from), colour_view(to).filter(|_| writable(to))) else {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::warn!(from = from.0, to = to.0, "no scaling filter for these formats"));
        return false;
    };
    record_as(pass, device, list, [(source, from), (target, to)], filter);
    true
}

/// [`record`] with `pass` (the filters, or the filters that pack), and the
/// source and the target each with the format its view names.
fn record_as(pass: &Pass, device: &ID3D12Device, list: &ID3D12GraphicsCommandList, views: [(&ID3D12Resource, DXGI_FORMAT); 2], filter: Filter) {
    let [(source, from), (target, to)] = views;
    let slot = pass.next.fetch_add(1, Ordering::Relaxed) % SLOTS * 2;
    let constants: [u32; 8] = [
        (filter.from.0 as f32).to_bits(),
        (filter.from.1 as f32).to_bits(),
        (filter.to.0 as f32).to_bits(),
        (filter.to.1 as f32).to_bits(),
        filter.offset[0].to_bits(),
        filter.offset[1].to_bits(),
        filter.sharp.to_bits(),
        filter.mode,
    ];
    // SAFETY: an open list; live textures in the states the caller put
    // them in; views in slots no list in flight reads.
    unsafe {
        let cpu = pass.views.GetCPUDescriptorHandleForHeapStart();
        let gpu = pass.views.GetGPUDescriptorHandleForHeapStart();
        let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + ((slot + i) * pass.step) as usize };
        let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: from,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
        };
        device.CreateShaderResourceView(source, Some(&view), at(0));
        let view = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: to, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
        device.CreateUnorderedAccessView(target, None::<&ID3D12Resource>, Some(&view), at(1));
        list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pso);
        list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + u64::from(slot * pass.step) });
        list.Dispatch(filter.to.0.div_ceil(8), filter.to.1.div_ceil(8), 1);
        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
    }
}

/// Whether a compute program stores to R9G9B9E5 on this card, which
/// Direct3D 12 leaves to the card (under vkd3d-proton: whether Vulkan has
/// the format as a storage image). Asked once.
fn stores_shared_exponent(device: &ID3D12Device) -> bool {
    static STORES: OnceLock<bool> = OnceLock::new();
    *STORES.get_or_init(|| {
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: DXGI_FORMAT_R9G9B9E5_SHAREDEXP, ..Default::default() };
        // SAFETY: a plain query into our own structure.
        let asked = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32) };
        asked.is_ok()
            && support.Support1.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0
            && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0
    })
}

/// Whether the filter packs R9G9B9E5 itself even where the card stores to
/// the format (`VICTORY_UPSCALE_PACKED=1`): the way of a card that does
/// not, to try it, or for a card whose own stores come out wrong.
fn packs_always() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UPSCALE_PACKED").is_some_and(|v| v == "1"))
}

/// What the filter writes an R9G9B9E5 texture through where it cannot
/// store to it: a texture of 32-bit integers of the picture's size, and a
/// buffer as big that the texels are copied through as they are (the host
/// copies between two formats of one texel width in no other way; so does
/// `crate::texture::alias`).
struct Packed {
    /// Rests in unordered access.
    texture: ID3D12Resource,
    /// Rests in the common state.
    buffer: ID3D12Resource,
    /// The texture's one level in the buffer.
    rows: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
}

impl Packed {
    fn new(host: &crate::host::Host, size: (u32, u32)) -> Option<Packed> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size.0),
            Height: size.1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_UINT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut texture: Option<ID3D12Resource> = None;
        let mut rows = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut bytes = 0u64;
        // SAFETY: plain creation; a plain query into our own structures.
        let made = unsafe {
            host.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut rows), None, None, Some(&mut bytes));
            host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, None, &mut texture)
        };
        let buffer = if made.is_ok() && bytes != 0 { host.uav_buffer(bytes) } else { None };
        let (Some(texture), Some(buffer)) = (texture, buffer) else {
            tracing::warn!(
                error = ?made.err(),
                width = size.0,
                height = size.1,
                "the title's frames are not upscaled and its picture stands still: nothing to pack R9G9B9E5 in (a texture and a buffer of this size were not made)"
            );
            return None;
        };
        Some(Packed { texture, buffer, rows })
    }
}

/// Records `filter` from `source` into `target`, the host copy of title
/// texture `output`, in R9G9B9E5: the title's upscaled frame where the
/// host has the format as the console does
/// ([`crate::resource::target_format`]; elsewhere 16-bit floats stand in
/// and [`record`] writes them). [`record`] took no such target, so the
/// title went on showing the last frame it had there. A compute program
/// stores to the format on some cards only, and only to a texture made for
/// unordered access. Where it does, the filter writes `target` (in
/// unordered access) as any other. Where not, it writes R9G9B9E5's bits to
/// a texture of 32-bit integers of ours (in `kept`, with the size it is
/// for) and they are copied into `target` through a buffer, which no card
/// refuses. Whether it was recorded.
fn record_shared(
    host: &crate::host::Host,
    list: &HostList,
    source: &ID3D12Resource,
    output: This,
    target: &ID3D12Resource,
    kept: &mut Option<((u32, u32), Option<Packed>)>,
    filter: Filter,
) -> bool {
    // SAFETY: live resources.
    let (from, of) = unsafe { (source.GetDesc().Format, target.GetDesc()) };
    let Some(from) = colour_view(from) else {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::warn!(from = from.0, to = of.Format.0, "no scaling filter for these formats"));
        return false;
    };
    let unordered = of.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0;
    let stores = stores_shared_exponent(&host.device);
    if unordered && stores && !packs_always() {
        let Some(pass) = pass(&host.device) else { return false };
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::info!("the plain filter stores the title's R9G9B9E5 frames as they are"));
        record_as(pass, &host.device, &list.list, [(source, from), (target, DXGI_FORMAT_R9G9B9E5_SHAREDEXP)], filter);
        return true;
    }
    let Some(pass) = packed_pass(&host.device) else { return false };
    // No more than the picture, and no more than the target holds.
    let size = (filter.to.0.min(of.Width as u32), filter.to.1.min(of.Height));
    if kept.as_ref().is_none_or(|(made_for, _)| *made_for != size) {
        // (Tried once a size; a list in the air holds what was there.)
        *kept = Some((size, Packed::new(host, size)));
    }
    let Some((_, Some(packed))) = kept else { return false };
    static PACKS: Once = Once::new();
    PACKS.call_once(|| {
        tracing::info!(
            card_stores = stores,
            made_for_unordered_access = unordered,
            "the plain filter packs the title's R9G9B9E5 frames itself (32-bit integers, copied over through a buffer)"
        );
    });
    record_as(pass, &host.device, &list.list, [(source, from), (&packed.texture, DXGI_FORMAT_R32_UINT)], filter);
    const COPY_DEST: u32 = 0x400;
    crate::list::ensure_state(list, output, COPY_DEST);
    let whole = |texture: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    // The same rows read as the target's format: both are 32 bits a texel.
    let rows = |format: DXGI_FORMAT| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(&packed.buffer) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, ..packed.rows.Footprint }, ..packed.rows },
        },
    };
    let (common, read, written, rests) =
        (D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    // SAFETY: an open list and live resources; the buffer holds the rows
    // of the texture, which is no larger than the target; our two rest in
    // the states they are taken from and are left in them.
    unsafe {
        list.list.ResourceBarrier(&[transition(&packed.texture, rests, read), transition(&packed.buffer, common, written)]);
        list.list.CopyTextureRegion(&rows(DXGI_FORMAT_R32_UINT), 0, 0, 0, &whole(&packed.texture), None);
        list.list.ResourceBarrier(&[transition(&packed.buffer, written, read)]);
        list.list.CopyTextureRegion(&whole(target), 0, 0, 0, &rows(DXGI_FORMAT_R9G9B9E5_SHAREDEXP), None);
        list.list.ResourceBarrier(&[transition(&packed.buffer, read, common), transition(&packed.texture, read, rests)]);
    }
    list.keep(&packed.texture);
    list.keep(&packed.buffer);
    true
}

/// A resource of a present plane that goes over the frame: the title's
/// interface (menus, the HUD, the loading screen), which as a Series S it
/// presents as a plane of its own over its game image.
pub(crate) struct Overlay {
    pub(crate) texture: ID3D12Resource,
    /// Its host state, which it stays in.
    pub(crate) state: u32,
    /// The texels shown (left, top, right, bottom); `None`: all of them.
    pub(crate) source: Option<[i32; 4]>,
}

/// The plane over the frame: `over` laid over `base` with premultiplied
/// alpha (`straight` 1: straight alpha), scaled from its source rectangle
/// to the whole target.
const OVER_SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0, numDescriptors=2), UAV(u0)), StaticSampler(s0, filter=FILTER_MIN_MAG_LINEAR_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)"
cbuffer Over : register(b0) {
    float2 out_size;
    float2 origin;    // the source rectangle, in texels of the overlay
    float2 extent;
    uint straight;
    uint unused;
};
Texture2D<float4> base : register(t0);
Texture2D<float4> over : register(t1);
RWTexture2D<float4> dst : register(u0);
SamplerState lin : register(s0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (any(float2(id.xy) >= out_size)) return;
    float3 b = base.Load(int3(id.xy, 0)).rgb;
    uint w, h;
    over.GetDimensions(w, h);
    float2 at = (origin + (float2(id.xy) + 0.5) / out_size * extent) / float2(w, h);
    float4 o = over.SampleLevel(lin, at, 0);
    float3 c = straight != 0 ? lerp(b, o.rgb, o.a) : o.rgb + b * (1.0 - o.a);
    dst[id.xy] = float4(c, 1.0);
}
"#;

fn over_pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make_from(device, OVER_SOURCE, 3).inspect_err(|e| tracing::warn!(error = %e, "no filter to lay planes over the frame")).ok()
    })
    .as_ref()
}

/// Whether the planes over the first are laid over it with straight alpha
/// (`VICTORY_PRESENT_STRAIGHT=1`); premultiplied otherwise.
pub(crate) fn straight_alpha() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PRESENT_STRAIGHT").is_some_and(|v| v == "1"))
}

/// Records `over` laid over `base` (both readable by a compute program)
/// into `target` (in unordered access, of `size`). Whether it was recorded.
fn record_over(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    base: &ID3D12Resource,
    over: &Overlay,
    target: &ID3D12Resource,
    size: (u32, u32),
) -> bool {
    let Some(pass) = over_pass(device) else { return false };
    // SAFETY: live resources.
    let (b, o, t) = unsafe { (base.GetDesc(), over.texture.GetDesc(), target.GetDesc()) };
    let (Some(bf), Some(of), Some(tf)) = (colour_view(b.Format), colour_view(o.Format), colour_view(t.Format).filter(|_| writable(t.Format))) else {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::warn!(base = b.Format.0, over = o.Format.0, "a present plane is not laid over the frame: no filter for these formats"));
        return false;
    };
    let (ow, oh) = (o.Width as f32, o.Height as f32);
    let [l, tp, r, bt] = match over.source {
        Some([l, t, r, b]) if r > l && b > t => [l as f32, t as f32, (r as f32).min(ow), (b as f32).min(oh)],
        _ => [0.0, 0.0, ow, oh],
    };
    let slot = pass.next.fetch_add(1, Ordering::Relaxed) % SLOTS * 3;
    let constants: [u32; 8] = [
        (size.0 as f32).to_bits(),
        (size.1 as f32).to_bits(),
        l.to_bits(),
        tp.to_bits(),
        (r - l).to_bits(),
        (bt - tp).to_bits(),
        u32::from(straight_alpha()),
        0,
    ];
    // SAFETY: an open list; live textures in the states the caller put
    // them in; views in slots no list in flight reads.
    unsafe {
        let cpu = pass.views.GetCPUDescriptorHandleForHeapStart();
        let gpu = pass.views.GetGPUDescriptorHandleForHeapStart();
        let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + ((slot + i) * pass.step) as usize };
        for (i, (texture, format)) in [(base, bf), (&over.texture, of)].into_iter().enumerate() {
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
            };
            device.CreateShaderResourceView(texture, Some(&view), at(i as u32));
        }
        let view = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: tf, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
        device.CreateUnorderedAccessView(target, None::<&ID3D12Resource>, Some(&view), at(2));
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

/// Records `over` (the interface's own texture, readable by a compute
/// program) laid over `base` (readable too) into `target` (in unordered
/// access, of `size`): for frame generation that presents its frames
/// itself (`crate::framegen::Direct`). Whether it was recorded.
pub(crate) fn lay_over(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    base: &ID3D12Resource,
    over: &Overlay,
    target: &ID3D12Resource,
    size: (u32, u32),
) -> bool {
    record_over(device, list, base, over, target, size)
}

/// The interface on a texture of its own for frame generation
/// (`crate::framegen`): the plane over the frame scaled from its source
/// rectangle to the whole target, alpha and all; with no plane, nothing
/// (transparent black). The frame-generation swap chain lays it over the
/// title's frames and over the frames it makes, so that it is not moved
/// with the picture.
const UI_SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0), UAV(u0)), StaticSampler(s0, filter=FILTER_MIN_MAG_LINEAR_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)"
cbuffer Ui : register(b0) {
    float2 out_size;
    float2 origin;    // the source rectangle, in texels of the plane
    float2 extent;
    uint has_over;
    uint unused;
};
Texture2D<float4> over : register(t0);
RWTexture2D<float4> dst : register(u0);
SamplerState lin : register(s0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (any(float2(id.xy) >= out_size)) return;
    float4 o = float4(0.0, 0.0, 0.0, 0.0);
    if (has_over != 0) {
        uint w, h;
        over.GetDimensions(w, h);
        float2 at = (origin + (float2(id.xy) + 0.5) / out_size * extent) / float2(w, h);
        o = over.SampleLevel(lin, at, 0);
    }
    dst[id.xy] = o;
}
"#;

fn ui_pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make_from(device, UI_SOURCE, 2).inspect_err(|e| tracing::warn!(error = %e, "no filter to put the interface on a texture of its own")).ok()
    })
    .as_ref()
}

/// Whether [`record_ui`] can write a texture of `format`.
pub(crate) fn ui_writable(format: DXGI_FORMAT) -> bool {
    writable(format)
}

/// Records the plane `over` (readable by a compute program; `None`: no
/// plane) scaled into `target` (in unordered access, of `size`, of a
/// format [`ui_writable`] takes). Whether it was recorded.
pub(crate) fn record_ui(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    over: Option<&Overlay>,
    target: &ID3D12Resource,
    size: (u32, u32),
) -> bool {
    let Some(pass) = ui_pass(device) else { return false };
    // SAFETY: live resources.
    let t = unsafe { target.GetDesc() };
    let Some(tf) = colour_view(t.Format).filter(|_| writable(t.Format)) else { return false };
    let (view, rect) = match over {
        Some(over) => {
            // SAFETY: as above.
            let o = unsafe { over.texture.GetDesc() };
            let Some(of) = colour_view(o.Format) else {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| tracing::warn!(over = o.Format.0, "the interface plane is not put on its own texture: no filter reads its format"));
                return false;
            };
            let (ow, oh) = (o.Width as f32, o.Height as f32);
            let rect = match over.source {
                Some([l, t, r, b]) if r > l && b > t => [l as f32, t as f32, (r as f32).min(ow), (b as f32).min(oh)],
                _ => [0.0, 0.0, ow, oh],
            };
            (Some((&over.texture, of)), rect)
        }
        None => (None, [0.0, 0.0, 1.0, 1.0]),
    };
    let [l, tp, r, bt] = rect;
    let slot = pass.next.fetch_add(1, Ordering::Relaxed) % SLOTS * 2;
    let constants: [u32; 8] = [
        (size.0 as f32).to_bits(),
        (size.1 as f32).to_bits(),
        l.to_bits(),
        tp.to_bits(),
        (r - l).to_bits(),
        (bt - tp).to_bits(),
        u32::from(view.is_some()),
        0,
    ];
    // SAFETY: an open list; live textures in the states the caller put
    // them in; views in slots no list in flight reads (a null view where
    // there is no plane: it is not read).
    unsafe {
        let cpu = pass.views.GetCPUDescriptorHandleForHeapStart();
        let gpu = pass.views.GetGPUDescriptorHandleForHeapStart();
        let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + ((slot + i) * pass.step) as usize };
        let (texture, format) = match view {
            Some((texture, format)) => (Some(texture), format),
            None => (None, DXGI_FORMAT_R8G8B8A8_UNORM),
        };
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
        };
        device.CreateShaderResourceView(texture, Some(&desc), at(0));
        let view = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: tf, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
        device.CreateUnorderedAccessView(target, None::<&ID3D12Resource>, Some(&view), at(1));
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

/// Whether a frame in swap chain format `format` can be scaled here.
pub(crate) fn scalable(format: DXGI_FORMAT) -> bool {
    writable(format)
}

/// Scales frames to a window: two textures of the window's size.
pub(crate) struct Scaler {
    first: ID3D12Resource,
    second: ID3D12Resource,
    pub(crate) size: (u32, u32),
    pub(crate) format: DXGI_FORMAT,
}

impl Scaler {
    pub(crate) fn new(device: &ID3D12Device, size: (u32, u32), format: DXGI_FORMAT) -> windows::core::Result<Scaler> {
        let make = || -> windows::core::Result<ID3D12Resource> {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(size.0),
                Height: size.1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            unsafe {
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, None, &mut made)?;
            }
            made.ok_or_else(windows::core::Error::empty)
        };
        Ok(Scaler { first: make()?, second: make()?, size, format })
    }

    /// The two textures frames are scaled in (a list sent ahead holds them
    /// until it has run).
    pub(crate) fn first(&self) -> &ID3D12Resource {
        &self.first
    }

    pub(crate) fn second(&self) -> &ID3D12Resource {
        &self.second
    }

    /// Records the frame `texture` (a copy source in `list`, its picture
    /// `from` pixels) scaled onto `back` (a copy destination of this
    /// scaler's size and format). Whether it was; if not, nothing was
    /// recorded.
    pub(crate) fn show(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        texture: &ID3D12Resource,
        from: (u32, u32),
        back: &ID3D12Resource,
        overlays: &[Overlay],
    ) -> bool {
        let set = upscaler();
        let up = self.size.0 > from.0 || self.size.1 > from.1;
        let mode = if set != Upscaler::Bilinear && up { EASU } else { BILINEAR };
        let sharp = if mode == EASU { sharpness() } else { 0.0 };
        const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        const WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        const SOURCE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_SOURCE;
        // SAFETY: an open list and live resources, each in the state named.
        unsafe { list.ResourceBarrier(&[transition(texture, SOURCE, READ)]) };
        let filter = Filter { mode, from, to: self.size, offset: [0.0; 2], sharp: 0.0 };
        if !record(device, list, texture, &self.first, filter) {
            // SAFETY: as above.
            unsafe { list.ResourceBarrier(&[transition(texture, READ, SOURCE)]) };
            return false;
        }
        let mut last = &self.first;
        if sharp > 0.0 {
            // From 0 to 1 as two stops of sharpening down to none, as the
            // later FSR versions count it.
            let filter = Filter { mode: RCAS, from: self.size, to: self.size, offset: [0.0; 2], sharp: (-2.0 * (1.0 - sharp)).exp2() };
            // SAFETY: as above.
            unsafe { list.ResourceBarrier(&[transition(&self.first, WRITE, READ)]) };
            if record(device, list, &self.first, &self.second, filter) {
                last = &self.second;
            }
            // SAFETY: as above.
            unsafe { list.ResourceBarrier(&[transition(&self.first, READ, WRITE)]) };
        }
        // The planes over the frame, one after the other: each from the
        // texture that holds the picture so far into the other one.
        for over in overlays {
            let target = if std::ptr::eq(last, &self.first) { &self.second } else { &self.first };
            let before = D3D12_RESOURCE_STATES(over.state as i32);
            // SAFETY: as above; the overlay is in `before` and returns to it.
            unsafe {
                list.ResourceBarrier(&[transition(last, WRITE, READ)]);
                if before != READ {
                    list.ResourceBarrier(&[transition(&over.texture, before, READ)]);
                }
                let laid = record_over(device, list, last, over, target, self.size);
                if before != READ {
                    list.ResourceBarrier(&[transition(&over.texture, READ, before)]);
                }
                list.ResourceBarrier(&[transition(last, READ, WRITE)]);
                if laid {
                    last = target;
                }
            }
        }
        // SAFETY: as above; the textures are of one size and format.
        unsafe {
            list.ResourceBarrier(&[transition(texture, READ, SOURCE), transition(last, WRITE, SOURCE)]);
            list.CopyResource(back, last);
            list.ResourceBarrier(&[transition(last, SOURCE, WRITE)]);
        }
        let name = match (mode, sharp > 0.0) {
            (EASU, true) => "FSR 1",
            (EASU, false) => "FSR 1 (no sharpening)",
            _ => "bilinear",
        };
        say(1, format!("{name} {}x{} to {}x{}", from.0, from.1, self.size.0, self.size.1));
        true
    }
}

/// A frame is shown as it is.
pub(crate) fn shown_unscaled(size: (u32, u32)) {
    say(1, format!("the frame as it is, {}x{}", size.0, size.1));
}

// The title's upscaler.

const OK: u32 = 0;
const ERROR: u32 = 1;
const UNKNOWN_DESC_TYPE: u32 = 2;
const ERROR_PARAMETER: u32 = 6;

const QUERY_GET_VERSIONS: u64 = 4;
const QUERY_GET_PROVIDER_VERSION: u64 = 6;
const EFFECT_MASK: u64 = 0x00ff_0000;
const UPSCALE: u64 = 0x0001_0000;
const CREATE_UPSCALE: u64 = UPSCALE;
const DISPATCH_UPSCALE: u64 = UPSCALE | 0x01;
const QUERY_RATIO: u64 = UPSCALE | 0x02;
const QUERY_RENDER_RESOLUTION: u64 = UPSCALE | 0x03;
const QUERY_JITTER_PHASE_COUNT: u64 = UPSCALE | 0x04;
const QUERY_JITTER_OFFSET: u64 = UPSCALE | 0x05;
const DISPATCH_REACTIVE_MASK: u64 = UPSCALE | 0x06;
const CONFIGURE_KEY_VALUE: u64 = UPSCALE | 0x07;
const QUERY_MEMORY: u64 = UPSCALE | 0x08;
const QUERY_MEMORY_V2: u64 = UPSCALE | 0x09;
const QUERY_RESOURCE_REQUIREMENTS: u64 = UPSCALE | 0x0a;

/// The title's `ffxCreateContextDescUpscale`, up to its sizes.
#[repr(C)]
struct TitleCreate {
    header: Header,
    flags: u32,
    max_render_size: Size,
    max_upscale_size: Size,
}

/// Raw things handed to the thread that makes a list's calls
/// (`crate::list::own_pass`).
struct Sent<T>(T);
// SAFETY: plain data and pointers; what receives them checks that the
// context they name is alive, under [`contexts`].
unsafe impl<T> Send for Sent<T> {}

/// The contexts alive. Held for as long as one is used: by the title's
/// thread, and, where a list's calls are only written down first, by the
/// thread that makes them later (which may find the context gone).
fn contexts() -> std::sync::MutexGuard<'static, Vec<usize>> {
    static ALIVE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    ALIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// An upscaler the title made.
struct Context {
    /// AMD's for `fsr4`, if it runs. Made by [`title_create`] if the
    /// setting is `fsr4` then, else by the first frame that wants it after
    /// the setting turns to `fsr4` (under [`contexts`], one at a time).
    amd: Option<ffx::Upscaler>,
    /// AMD's FSR 3.1 for `fsr3.1`, made the same way. Each has a history
    /// of its own; a change between them starts a new one.
    amd31: Option<ffx::Upscaler>,
    /// Whether each was asked for once already (made or not): a failure
    /// is not tried again every frame.
    tried: bool,
    tried31: bool,
    /// Whether the last frame of AMD's was FSR 3.1's.
    ran31: bool,
    /// The title's create description, kept for that: the largest
    /// render size and the size shown.
    render: Size,
    display: Size,
    /// The title's flags for it (`FfxApiCreateContextUpscaleFlags`): how
    /// its depth and motion vectors are written, which frame generation
    /// is told as well.
    flags: u32,
    frames: u64,
    /// Whether the last frame went through the filter of ours although
    /// AMD's upscaler is there (the setting says so): its history is then
    /// of no use to the next frame it gets.
    plain: bool,
    /// What the filter of ours packs an R9G9B9E5 frame in where it cannot
    /// store to the title's texture ([`record_shared`]): the size it is
    /// for, and nothing if it could not be made.
    packed: Option<((u32, u32), Option<Packed>)>,
}

/// The id and name of the filter of ours that stands in.
const OURS: (u64, &std::ffi::CStr) = (1, c"spatial");

/// The per-dimension ratio of a quality mode (`FfxApiUpscaleQualityMode`).
fn ratio(mode: u32) -> f32 {
    match mode {
        0 => 1.0,
        1 => 1.5,
        2 => 1.7,
        4 => 3.0,
        _ => 2.0,
    }
}

/// The `n`th number of the Halton sequence to `base`.
fn halton(mut n: i32, base: i32) -> f32 {
    let (mut f, mut out) = (1.0f32, 0.0f32);
    while n > 0 {
        f /= base as f32;
        out += f * (n % base) as f32;
        n /= base;
    }
    out
}

/// The jitter sequence's length for a render and a display width.
fn jitter_phases(render: u32, display: u32) -> i32 {
    let scale = display as f32 / render.max(1) as f32;
    (8.0 * scale * scale) as i32
}

/// The jitter of frame `index` of a sequence of `phases`.
fn jitter(index: i32, phases: i32) -> [f32; 2] {
    let n = index.rem_euclid(phases.max(1)) + 1;
    [halton(n, 2) - 0.5, halton(n, 3) - 0.5]
}

/// AMD's upscaler for the sizes and flags of the title's create
/// description, with the name of the version that runs; nothing (said in
/// the log) if there is no library or it does not make one.
/// The version is the setting's: `fsr3.1` asks for FSR 3.1; `fsr4` for
/// the library's first choice, or `VICTORY_FSR_VERSION`'s.
fn make_amd(render: Size, shown: Size, flags: u32, which: Upscaler) -> Option<(ffx::Upscaler, String)> {
    let version = if which == Upscaler::Fsr31 { Some("3.1".to_owned()) } else { fsr_version() };
    make_amd_of(render, shown, flags, version.as_deref())
}

/// `VICTORY_FSR_VERSION=<start of a version's name>` (`3.1`, `2.3`): the
/// upscaler version of AMD's library that runs for the `fsr4` setting,
/// not the library's first choice (FSR 4 where the card allows it). Read
/// when an upscaler is made. Unset: the library's choice.
fn fsr_version() -> Option<String> {
    std::env::var("VICTORY_FSR_VERSION").ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// [`make_amd`] with the version whose name starts with `version`, if the
/// library offers one (else its first choice, said in the log).
fn make_amd_of(render: Size, shown: Size, flags: u32, version: Option<&str>) -> Option<(ffx::Upscaler, String)> {
    let (api, host) = (ffx::api()?, host()?);
    let picked = version.and_then(|want| {
        let offered = api.versions(&host.device);
        let found = offered.iter().find(|(_, name)| name.starts_with(want)).map(|(id, _)| *id);
        tracing::info!(want, offered = ?offered.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(), found = found.is_some(), "an upscaler version asked for by name");
        found
    });
    // The flags are the SDK's on every console and card; its checking of
    // them is for a developer's build.
    match api.upscaler(&host.device, render, shown, flags & 0x37f, picked) {
        Ok(made) => Some(made),
        Err(code) => {
            tracing::warn!(code, "AMD's upscaler was not made; a filter of ours stands in");
            None
        }
    }
}

/// `ffxCreateContext` of the title's loader.
///
/// # Safety
/// `context` and `desc` are the title's, as the API takes them.
pub unsafe fn title_create(context: *mut *mut c_void, desc: *mut Header) -> u32 {
    if context.is_null() || desc.is_null() {
        return ERROR_PARAMETER;
    }
    let mut create: Option<&TitleCreate> = None;
    let mut chain = Vec::new();
    let mut at = desc;
    // SAFETY: the title's chain of structures, each led by a header.
    unsafe {
        while !at.is_null() && chain.len() < 16 {
            chain.push((*at).ty);
            if (*at).ty == CREATE_UPSCALE {
                create = Some(&*at.cast::<TitleCreate>());
            }
            at = (*at).next;
        }
    }
    let Some(create) = create else {
        tracing::warn!(chain = ?chain.iter().map(|t| format!("{t:#x}")).collect::<Vec<_>>(), "the title asks its FidelityFX loader for something that is no upscaler");
        return UNKNOWN_DESC_TYPE;
    };
    let (render, shown, flags) = (create.max_render_size, create.max_upscale_size, create.flags);
    let wanted = upscaler();
    let amd = wanted.amd().then(|| make_amd(render, shown, flags, wanted)).flatten();
    let name = match &amd {
        Some((_, name)) => format!("FSR {name}"),
        None if wanted == Upscaler::Bilinear => "bilinear".to_owned(),
        None => "a plain filter (no FSR library)".to_owned(),
    };
    tracing::info!(
        chain = ?chain.iter().map(|t| format!("{t:#x}")).collect::<Vec<_>>(),
        flags = format_args!("{flags:#x}"),
        render = ?render,
        to = ?shown,
        runs = name,
        "the title's upscaler"
    );
    say(0, format!("{name} {}x{} to {}x{}", render.width, render.height, shown.width, shown.height));
    let is31 = wanted == Upscaler::Fsr31;
    let amd = amd.map(|(u, _)| u);
    let (amd, amd31) = if is31 { (None, amd) } else { (amd, None) };
    let made = Box::new(Context {
        amd,
        amd31,
        tried: wanted == Upscaler::Fsr4,
        tried31: is31,
        ran31: is31,
        render,
        display: shown,
        flags,
        frames: 0,
        plain: false,
        packed: None,
    });
    let made = Box::into_raw(made);
    contexts().push(made as usize);
    // SAFETY: the title's out pointer.
    unsafe { *context = made.cast() };
    OK
}

/// `ffxDestroyContext`.
///
/// # Safety
/// `context` is the title's, holding what [`title_create`] gave.
pub unsafe fn title_destroy(context: *mut *mut c_void) -> u32 {
    // SAFETY: the pointer `title_create` gave, taken back once.
    unsafe {
        if context.is_null() || (*context).is_null() {
            return ERROR_PARAMETER;
        }
        // Lists in the air may still hold a frame of it, and with the line
        // of submissions some of them are not sent yet: those first.
        crate::queue::before_sync();
        crate::host::settle_now(crate::host::WHY_SYNC);
        let mut alive = contexts();
        alive.retain(|c| *c != *context as usize);
        drop(Box::from_raw((*context).cast::<Context>()));
        drop(alive);
        *context = std::ptr::null_mut();
    }
    tracing::info!("the title's upscaler was let go");
    OK
}

#[repr(C)]
struct QueryVersions {
    header: Header,
    create_desc_type: u64,
    device: *mut c_void,
    output_count: *mut u64,
    version_ids: *mut u64,
    version_names: *mut *const c_char,
}

#[repr(C)]
struct QueryProvider {
    header: Header,
    version_id: u64,
    version_name: *const c_char,
}

#[repr(C)]
struct QueryRatio {
    header: Header,
    quality_mode: u32,
    out: *mut f32,
}

#[repr(C)]
struct QueryRenderResolution {
    header: Header,
    display_width: u32,
    display_height: u32,
    quality_mode: u32,
    out_width: *mut u32,
    out_height: *mut u32,
}

#[repr(C)]
struct QueryPhaseCount {
    header: Header,
    render_width: u32,
    display_width: u32,
    out: *mut i32,
}

#[repr(C)]
struct QueryJitterOffset {
    header: Header,
    index: i32,
    phase_count: i32,
    out_x: *mut f32,
    out_y: *mut f32,
}

#[repr(C)]
struct QueryMemory {
    header: Header,
    usage: *mut [u64; 2],
}

#[repr(C)]
struct QueryMemoryV2 {
    header: Header,
    device: *mut c_void,
    max_render_size: Size,
    max_upscale_size: Size,
    flags: u32,
    usage: *mut [u64; 2],
}

#[repr(C)]
struct QueryRequirements {
    header: Header,
    required: u64,
    optional: u64,
}

/// `ffxQuery`.
///
/// # Safety
/// `context` (null, or holding what [`title_create`] gave) and `desc` are
/// the title's.
pub unsafe fn title_query(context: *mut *mut c_void, desc: *mut Header) -> u32 {
    if desc.is_null() {
        return ERROR_PARAMETER;
    }
    // SAFETY: the title's structure of the type its header names, and its
    // out pointers; the context is ours.
    unsafe {
        // A pass of ours made later on another thread may be using the
        // context (`title_dispatch`): held while it is looked at here.
        let _alive = contexts();
        let ours = (!context.is_null() && !(*context).is_null()).then(|| &mut *(*context).cast::<Context>());
        let ty = (*desc).ty;
        static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        {
            let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            if !seen.contains(&ty) {
                seen.push(ty);
                tracing::info!(kind = format_args!("{ty:#x}"), "the title asks its upscaler (first of this kind)");
            }
        }
        match ty {
            QUERY_GET_VERSIONS => {
                let q = &mut *desc.cast::<QueryVersions>();
                if q.output_count.is_null() {
                    return ERROR_PARAMETER;
                }
                if q.create_desc_type & EFFECT_MASK != UPSCALE {
                    *q.output_count = 0;
                    return OK;
                }
                let amd = upscaler()
                    .amd()
                    .then(|| Some(ffx::api()?.versions(&host()?.device)))
                    .flatten()
                    .unwrap_or_default();
                // What AMD's library offers here, then the filter of ours.
                static NAMES: OnceLock<Vec<(u64, std::ffi::CString)>> = OnceLock::new();
                let all = NAMES.get_or_init(|| {
                    let mut all: Vec<_> =
                        amd.into_iter().filter_map(|(id, name)| Some((id, std::ffi::CString::new(name).ok()?))).collect();
                    all.push((OURS.0, OURS.1.to_owned()));
                    all
                });
                let room = *q.output_count as usize;
                if q.version_ids.is_null() && q.version_names.is_null() {
                    *q.output_count = all.len() as u64;
                    return OK;
                }
                let n = room.min(all.len());
                for (i, (id, name)) in all.iter().take(n).enumerate() {
                    if !q.version_ids.is_null() {
                        *q.version_ids.add(i) = *id;
                    }
                    if !q.version_names.is_null() {
                        *q.version_names.add(i) = name.as_ptr();
                    }
                }
                *q.output_count = n as u64;
                OK
            }
            QUERY_GET_PROVIDER_VERSION => {
                let q = &mut *desc.cast::<QueryProvider>();
                match ours.and_then(|c| c.amd.as_mut()) {
                    Some(amd) => amd.query(desc),
                    None => {
                        (q.version_id, q.version_name) = (OURS.0, OURS.1.as_ptr());
                        OK
                    }
                }
            }
            QUERY_RATIO => {
                let q = &*desc.cast::<QueryRatio>();
                if q.out.is_null() {
                    return ERROR_PARAMETER;
                }
                *q.out = ratio(q.quality_mode);
                OK
            }
            QUERY_RENDER_RESOLUTION => {
                let q = &*desc.cast::<QueryRenderResolution>();
                if q.out_width.is_null() || q.out_height.is_null() {
                    return ERROR_PARAMETER;
                }
                let by = ratio(q.quality_mode);
                (*q.out_width, *q.out_height) = ((q.display_width as f32 / by) as u32, (q.display_height as f32 / by) as u32);
                tracing::info!(mode = q.quality_mode, shown = ?(q.display_width, q.display_height), render = ?(*q.out_width, *q.out_height), "the title asks the render size of a quality mode");
                OK
            }
            QUERY_JITTER_PHASE_COUNT => {
                let q = &*desc.cast::<QueryPhaseCount>();
                if q.out.is_null() {
                    return ERROR_PARAMETER;
                }
                *q.out = jitter_phases(q.render_width, q.display_width);
                OK
            }
            QUERY_JITTER_OFFSET => {
                let q = &*desc.cast::<QueryJitterOffset>();
                if q.out_x.is_null() || q.out_y.is_null() {
                    return ERROR_PARAMETER;
                }
                [*q.out_x, *q.out_y] = jitter(q.index, q.phase_count);
                OK
            }
            QUERY_MEMORY => {
                let q = &*desc.cast::<QueryMemory>();
                match ours.and_then(|c| c.amd.as_mut()) {
                    Some(amd) => amd.query(desc),
                    None if q.usage.is_null() => ERROR_PARAMETER,
                    None => {
                        *q.usage = [0; 2];
                        OK
                    }
                }
            }
            QUERY_MEMORY_V2 => {
                let q = &mut *desc.cast::<QueryMemoryV2>();
                if q.usage.is_null() {
                    return ERROR_PARAMETER;
                }
                // What the title sets aside for it is the console's
                // business; the host's upscaler has the host's memory.
                *q.usage = [0; 2];
                OK
            }
            QUERY_RESOURCE_REQUIREMENTS => {
                let q = &mut *desc.cast::<QueryRequirements>();
                match ours.and_then(|c| c.amd.as_mut()) {
                    Some(amd) => amd.query(desc),
                    None => {
                        // Colour, depth, motion; of ours only the colour is read.
                        (q.required, q.optional) = (0b111, 0);
                        OK
                    }
                }
            }
            _ => {
                tracing::warn!(kind = format_args!("{ty:#x}"), "a question to the title's upscaler that is not answered");
                UNKNOWN_DESC_TYPE
            }
        }
    }
}

/// The title's `ffxDispatchDescUpscaleGenerateReactiveMask`.
#[repr(C)]
struct ReactiveMask {
    header: Header,
    command_list: *mut c_void,
    color_opaque_only: Resource,
    color_pre_upscale: Resource,
    out_reactive: Resource,
    render_size: Size,
    scale: f32,
    cutoff_threshold: f32,
    binary_value: f32,
    flags: u32,
}

/// Host states: read by a compute program; written by one.
const READ: u32 = 0x40;
const WRITE: u32 = 0x8;

/// The host's copy of the title texture a resource of a dispatch names,
/// put in `state` in `list`, as the library takes it. An empty resource
/// stays empty; `None` if the texture has no host copy.
fn handed(list: &HostList, title: &Resource, state: u32) -> Option<Resource> {
    let this = title.raw() as This;
    if this.is_null() {
        return Some(Resource::NONE);
    }
    let texture = crate::resource::host_resource(this)?;
    crate::list::ensure_state(list, this, state);
    Some(Resource::of(texture, if state == WRITE { ffx::STATE_UNORDERED_ACCESS } else { ffx::STATE_COMPUTE_READ }))
}

/// The size the title rendered its latest frame through its upscaler at
/// (width in the high half, height in the low), and when
/// ([`crate::host::now_us`]): for the performance overlay.
static TITLE_RENDER: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

fn note_render((width, height): (u32, u32)) {
    TITLE_RENDER[0].store(u64::from(width) << 32 | u64::from(height), Ordering::Relaxed);
    TITLE_RENDER[1].store(crate::host::now_us(), Ordering::Relaxed);
}

/// The size the title renders at before its upscaler, if it ran one in
/// the last two seconds.
pub(crate) fn title_render() -> Option<(u32, u32)> {
    let at = TITLE_RENDER[1].load(Ordering::Relaxed);
    if at == 0 || crate::host::now_us().saturating_sub(at) > 2_000_000 {
        return None;
    }
    let size = TITLE_RENDER[0].load(Ordering::Relaxed);
    let (width, height) = ((size >> 32) as u32, size as u32);
    (width > 0 && height > 0).then_some((width, height))
}

/// `ffxDispatch`.
///
/// # Safety
/// `context` (holding what [`title_create`] gave) and `desc` are the title's.
pub unsafe fn title_dispatch(context: *mut *mut c_void, desc: *const Header) -> u32 {
    // SAFETY: the title's structure of the type its header names; the
    // context is ours, used by the title's one rendering thread at a time.
    unsafe {
        if desc.is_null() || context.is_null() || (*context).is_null() {
            return ERROR_PARAMETER;
        }
        let ours = &mut *(*context).cast::<Context>();
        match (*desc).ty {
            DISPATCH_UPSCALE => {
                let sent = Sent((std::ptr::read(desc.cast::<DispatchUpscale>()), *context as usize));
                let frame = &sent.0.0;
                let first = {
                    let _alive = contexts();
                    ours.frames += 1;
                    ours.frames == 1
                };
                if first {
                    tracing::info!(
                        render = ?frame.render_size,
                        upscale = ?frame.upscale_size,
                        jitter = ?frame.jitter_offset,
                        motion_scale = ?frame.motion_vector_scale,
                        sharpening = frame.enable_sharpening,
                        sharpness = frame.sharpness,
                        frame_ms = frame.frame_time_delta,
                        pre_exposure = frame.pre_exposure,
                        near = frame.camera_near,
                        far = frame.camera_far,
                        fov = frame.camera_fov_angle_vertical,
                        flags = format_args!("{:#x}", frame.flags),
                        has = ?[&frame.color, &frame.depth, &frame.motion_vectors, &frame.exposure, &frame.reactive, &frame.transparency_and_composition, &frame.output].map(|r| !r.raw().is_null()),
                        "the title's first frame to its upscaler"
                    );
                }
                if upscaler().amd() {
                    // AMD's library loaded here on the title's thread, if it
                    // may be made below (once; a library already there or
                    // missing costs nothing).
                    let _ = ffx::api();
                }
                let code = std::sync::Arc::new(AtomicU32::new(ERROR));
                let told = code.clone();
                let of = frame.command_list as This;
                let recorded = crate::list::own_pass(of, Box::new(move |list| {
                    let sent = sent;
                    let (frame, at) = (&sent.0.0, sent.0.1);
                    let alive = contexts();
                    if !alive.contains(&at) {
                        return false;
                    }
                    // SAFETY: a context alive, used by one thread at a
                    // time (under `contexts`).
                    let ours = &mut *(at as *mut Context);
                    let (Some(color), Some(output)) = (handed(list, &frame.color, READ), handed(list, &frame.output, WRITE)) else {
                        return false;
                    };
                    let wanted = upscaler();
                    let sizes = format!("{}x{} to {}x{}", ours.render.width, ours.render.height, ours.display.width, ours.display.height);
                    let is31 = wanted == Upscaler::Fsr31;
                    let (slot, tried) =
                        if is31 { (&mut ours.amd31, &mut ours.tried31) } else { (&mut ours.amd, &mut ours.tried) };
                    if wanted.amd() && slot.is_none() && !std::mem::replace(tried, true) {
                        // The setting turned to `fsr4` or `fsr3.1` after the
                        // title made its upscaler: AMD's made now, as the
                        // title's create would have, under `contexts` (no
                        // two at once). Its first frame starts a new history.
                        match make_amd(ours.render, ours.display, ours.flags, wanted) {
                            Some((made, name)) => {
                                tracing::info!(runs = name, render = ?ours.render, to = ?ours.display, "AMD's upscaler made while the game runs");
                                *slot = Some(made);
                                ours.plain = true;
                            }
                            None => tracing::warn!("AMD's upscaler could not be made while the game runs; the plain filter stays"),
                        }
                    }
                    if wanted.amd() && std::mem::replace(&mut ours.ran31, is31) != is31 {
                        // A change between FSR 4 and FSR 3.1: each has a
                        // history of its own, stale by now.
                        ours.plain = true;
                    }
                    let amd = if is31 { ours.amd31.as_mut() } else { ours.amd.as_mut() };
                    if let Some(amd) = amd.filter(|_| wanted.amd()) {
                        let (Some(depth), Some(motion)) = (handed(list, &frame.depth, READ), handed(list, &frame.motion_vectors, READ)) else {
                            return false;
                        };
                        let mut host: DispatchUpscale = std::ptr::read(frame);
                        host.header.next = std::ptr::null_mut();
                        host.command_list = list.list.as_raw();
                        host.color = color;
                        host.depth = depth;
                        host.motion_vectors = motion;
                        host.output = output;
                        host.exposure = handed(list, &frame.exposure, READ).unwrap_or(Resource::NONE);
                        host.reactive = handed(list, &frame.reactive, READ).unwrap_or(Resource::NONE);
                        host.transparency_and_composition =
                            handed(list, &frame.transparency_and_composition, READ).unwrap_or(Resource::NONE);
                        if host.upscale_size == Size::default() {
                            host.upscale_size = ours.display;
                        }
                        if std::mem::take(&mut ours.plain) {
                            host.reset = true;
                            if let Some(name) = amd.provider() {
                                say(0, format!("FSR {name} {sizes}"));
                            }
                        }
                        // The sharpening is the setting's, not the title's.
                        let sharp = sharpness();
                        (host.enable_sharpening, host.sharpness) = (sharp > 0.0, sharp);
                        match amd.dispatch(&host) {
                            Ok(()) => {
                                told.store(OK, Ordering::Relaxed);
                                // What frame generation needs of the frame,
                                // taken here, at its place in the list.
                                crate::framegen::capture(list, frame, ours.render, ours.flags);
                            }
                            Err(e) => {
                                static ONCE: Once = Once::new();
                                ONCE.call_once(|| tracing::warn!(code = e, "AMD's upscaler did not take a frame"));
                                told.store(e, Ordering::Relaxed);
                            }
                        }
                        // Recorded or not, the library may have set the
                        // list's heaps and pipeline.
                        return true;
                    }
                    let Some(host) = host() else { return false };
                    let render = if frame.render_size == Size::default() { ours.render } else { frame.render_size };
                    let display = if frame.upscale_size == Size::default() { ours.display } else { frame.upscale_size };
                    note_render((render.width, render.height));
                    // The camera's jitter taken back out, so that the
                    // picture stands still.
                    let filter = Filter {
                        mode: BILINEAR,
                        from: (render.width, render.height),
                        to: (display.width, display.height),
                        offset: frame.jitter_offset,
                        sharp: 0.0,
                    };
                    let from = crate::resource::host_resource(frame.color.raw() as This);
                    let to = crate::resource::host_resource(frame.output.raw() as This);
                    let (Some(from), Some(to)) = (from, to) else { return false };
                    // The frame in the console's own format is written in
                    // a way of its own.
                    let recorded = if to.GetDesc().Format == DXGI_FORMAT_R9G9B9E5_SHAREDEXP {
                        record_shared(host, list, from, frame.output.raw() as This, to, &mut ours.packed, filter)
                    } else {
                        record(&host.device, &list.list, from, to, filter)
                    };
                    if recorded {
                        if (ours.amd.is_some() || ours.amd31.is_some()) && !std::mem::replace(&mut ours.plain, true) {
                            say(0, format!("a plain filter {sizes}"));
                        }
                        told.store(OK, Ordering::Relaxed);
                        true
                    } else {
                        false
                    }
                }));
                if recorded == Some(false) && first {
                    tracing::warn!("the title's frame was not upscaled: its list or its textures are not there");
                }
                // (Made later with the list's calls: taken as done.)
                if recorded.is_none() { OK } else { code.load(Ordering::Relaxed) }
            }
            DISPATCH_REACTIVE_MASK => {
                let sent = Sent((std::ptr::read(desc.cast::<ReactiveMask>()), *context as usize));
                let of = sent.0.0.command_list as This;
                let code = std::sync::Arc::new(AtomicU32::new(OK));
                let told = code.clone();
                let recorded = crate::list::own_pass(of, Box::new(move |list| {
                    let sent = sent;
                    let (mask, at) = (&sent.0.0, sent.0.1);
                    let alive = contexts();
                    if !alive.contains(&at) {
                        return false;
                    }
                    // SAFETY: a context alive, used by one thread at a
                    // time (under `contexts`).
                    let ours = &mut *(at as *mut Context);
                    // (The one the frames go to: FSR 3.1's with `fsr3.1`.)
                    let amd = if ours.ran31 { ours.amd31.as_mut() } else { ours.amd.as_mut() };
                    let Some(amd) = amd else { return false };
                    let (Some(opaque), Some(pre), Some(out)) = (
                        handed(list, &mask.color_opaque_only, READ),
                        handed(list, &mask.color_pre_upscale, READ),
                        handed(list, &mask.out_reactive, WRITE),
                    ) else {
                        told.store(ERROR, Ordering::Relaxed);
                        return false;
                    };
                    let mut host: ReactiveMask = std::ptr::read(mask);
                    host.header.next = std::ptr::null_mut();
                    host.command_list = list.list.as_raw();
                    (host.color_opaque_only, host.color_pre_upscale, host.out_reactive) = (opaque, pre, out);
                    told.store(amd.dispatch_raw(&host.header), Ordering::Relaxed);
                    true
                }));
                if recorded.is_none() { OK } else { code.load(Ordering::Relaxed) }
            }
            CONFIGURE_KEY_VALUE => OK,
            ty => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| tracing::warn!(kind = format_args!("{ty:#x}"), "a dispatch to the title's upscaler that is not run"));
                UNKNOWN_DESC_TYPE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_modes_and_jitter_are_the_sdks() {
        assert_eq!([0, 1, 2, 3, 4].map(ratio), [1.0, 1.5, 1.7, 2.0, 3.0]);
        assert_eq!(jitter_phases(1920, 3840), 32);
        assert_eq!(jitter_phases(2560, 3840), 18);
        assert_eq!(jitter_phases(1280, 1920), 18);
        // The first of the sequence: Halton(1) to bases 2 and 3, about zero.
        let [x, y] = jitter(0, 32);
        assert!((x - 0.0).abs() < 1e-6 && (y - (1.0 / 3.0 - 0.5)).abs() < 1e-6);
        assert_eq!(jitter(32, 32), jitter(0, 32), "the sequence goes round");
        for i in 0..64 {
            let [x, y] = jitter(i, 32);
            assert!((-0.5..=0.5).contains(&x) && (-0.5..=0.5).contains(&y));
        }
    }

    #[test]
    fn frame_formats_are_read_and_written_typed() {
        assert_eq!(colour_view(DXGI_FORMAT_R16G16B16A16_TYPELESS), Some(DXGI_FORMAT_R16G16B16A16_FLOAT));
        assert_eq!(colour_view(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB), Some(DXGI_FORMAT_R8G8B8A8_UNORM));
        assert_eq!(colour_view(DXGI_FORMAT_D32_FLOAT), None);
        assert!(scalable(DXGI_FORMAT_R8G8B8A8_UNORM) && scalable(DXGI_FORMAT_R10G10B10A2_UNORM));
        assert!(!scalable(DXGI_FORMAT_B8G8R8A8_UNORM), "not written by a compute program");
    }

    /// The filters build, and scale a picture on the card: a frame of two
    /// halves, dark and light, comes out as two halves at twice the size.
    #[test]
    fn the_filters_scale_a_frame() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("no device: nothing tested");
            return;
        }
        let device = device.unwrap();
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let (from, to) = ((64u32, 32u32), (128u32, 64u32));
        // SAFETY: plain object creation and use on our own device.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let committed = |heap, desc: &D3D12_RESOURCE_DESC, state| {
                let mut made: Option<ID3D12Resource> = None;
                device
                    .CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() }, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made)
                    .unwrap();
                made.unwrap()
            };
            let texture = |size: (u32, u32), flags, state| {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(size.0),
                    Height: size.1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: flags,
                    ..Default::default()
                };
                committed(D3D12_HEAP_TYPE_DEFAULT, &desc, state)
            };
            let buffer = |heap, bytes: u64, state| {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                };
                committed(heap, &desc, state)
            };
            let frame = texture(from, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            let back = texture(to, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            // The frame: left half 40, right half 200.
            let pitch = 256u64;
            let upload = buffer(D3D12_HEAP_TYPE_UPLOAD, pitch * u64::from(from.1), D3D12_RESOURCE_STATE_GENERIC_READ);
            let mut data = std::ptr::null_mut();
            upload.Map(0, None, Some(&mut data)).unwrap();
            let bytes = std::slice::from_raw_parts_mut(data.cast::<u8>(), (pitch * u64::from(from.1)) as usize);
            for (y, row) in bytes.chunks_exact_mut(pitch as usize).enumerate() {
                for (x, p) in row.chunks_exact_mut(4).enumerate() {
                    let v = if x < 32 { 40 } else { 200 };
                    p.copy_from_slice(&[v, v, (y as u8) * 4, 255]);
                }
            }
            let borrow = |r: &ID3D12Resource| std::mem::transmute_copy::<ID3D12Resource, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(r);
            let placed = |r: &ID3D12Resource, size: (u32, u32)| D3D12_TEXTURE_COPY_LOCATION {
                pResource: borrow(r),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: size.0, Height: size.1, Depth: 1, RowPitch: (size.0 * 4).next_multiple_of(256) },
                    },
                },
            };
            let whole = |r: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
                pResource: borrow(r),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&whole(&frame), 0, 0, 0, &placed(&upload, from), None);
            list.ResourceBarrier(&[transition(&frame, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let scaler = Scaler::new(&device, to, format).unwrap();
            assert!(scaler.show(&device, &list, &frame, from, &back, &[]), "the filters record");
            list.ResourceBarrier(&[transition(&back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let out_pitch = u64::from((to.0 * 4).next_multiple_of(256));
            let read = buffer(D3D12_HEAP_TYPE_READBACK, out_pitch * u64::from(to.1), D3D12_RESOURCE_STATE_COPY_DEST);
            list.CopyTextureRegion(&placed(&read, to), 0, 0, 0, &whole(&back), None);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(device.GetDeviceRemovedReason().is_ok());
            let mut data = std::ptr::null_mut();
            read.Map(0, None, Some(&mut data)).unwrap();
            let out = std::slice::from_raw_parts(data.cast::<u8>(), (out_pitch * u64::from(to.1)) as usize);
            let at = |x: usize, y: usize| out[y * out_pitch as usize + x * 4];
            // Well inside each half the level holds; the edge between them
            // is at the middle and no wider than a few pixels.
            for y in [4, 32, 60] {
                assert!((36..=44).contains(&at(20, y)), "dark half: {}", at(20, y));
                assert!((196..=204).contains(&at(108, y)), "light half: {}", at(108, y));
                assert!(at(60, y) < 60 && at(68, y) > 180, "the edge: {} {}", at(60, y), at(68, y));
            }
        }
    }
}
