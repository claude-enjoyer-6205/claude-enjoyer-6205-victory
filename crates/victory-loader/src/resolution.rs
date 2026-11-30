//! The title's output size and render scale (`VICTORY_OUTPUT`,
//! `VICTORY_RENDER_SCALE`; each off without it, and off as the settings'
//! `native` and `title`): places in the title's code changed at load, each
//! compared byte for byte first and left alone, said so, if it differs
//! (another build of the title).
//!
//! After avatarmanz/VIctory-7900XTX e151e71f, 45cad4c5 and 4d7185ed (its
//! FidelityFX scale, said there not to be safe, and its upscaler picker,
//! whose switch name is our `upscaler` setting's, are left out).
//!
//! What the title does (its 1.0.2.1 executable, image offsets):
//!
//! - **Output size.** Its settings (`settings.xml` in its storage,
//!   `video/resolutionFullscreen`, 3840x2160 as a Series X wrote it; read
//!   into the live settings at +0x204/+0x208, the defaults' 1920x1080 at
//!   +0x5b37a20 overwritten) are applied by +0x22434a0: from +0x224352b it
//!   hands them to +0x2478130, the one writer of the screen size
//!   (+0xa9438cc/+0xa9438d0), and when the height changes calls +0xd8c3a0.
//!   The back buffers (+0x247ad10, by +0x501f4a0 and +0xcc2780) take that
//!   size through the copy +0x5eb24f0 makes (+0x75e6fe0). The display mode
//!   list it matches against is its own (+0x5a38910: 1280x720, 1664x936,
//!   1920x1080, 2560x1440, 3840x2160 at 60 Hz, table +0x615c0c0), not the
//!   DXGI output's, which is why `VICTORY_DISPLAY_MODE` changes nothing.
//!   Here that block becomes: write the size asked for into the settings
//!   (+0x204/+0x208), then the title's own else-path (screen size set,
//!   +0xd8c3a0 if the height changed). Everything that reads the settings
//!   after it (the device parameters +0x1e0fb30, the render size +0x7b4e10)
//!   sees the same size. The back buffers' pool (64 MB on Series X) is
//!   checked to be used up but for 2 MB (+0x247af25, an `int3`); for another
//!   size that check is jumped over.
//! - **Render scale.** The upscaler the title picks (+0x7e93f0: 6, its own,
//!   except on Series S with a flag, 7, AMD FidelityFX) gives the render
//!   size from the output size (+0x7e92f0 → the upscaler's +0x50 method):
//!   its own (+0x7e9440) multiplies by a scale at +0x90 of it, set to 2/3 at
//!   +0x28f1e78 (so 2560x1440 for 4K, 1280x720 for 1080p);
//!   `VICTORY_RENDER_SCALE` replaces that constant (Series X; tested at
//!   1.0).
//! - **The FidelityFX path on Series X** (`VICTORY_SERIES_X_UPSCALER=1`,
//!   the settings' `series_x_upscaler`; Series X only). Series X never
//!   takes the FidelityFX path by itself: the selection at +0x7e9421
//!   (`mov eax, 6; cmovne eax, ecx`) gives 7 only on a Series S (+0x75140
//!   tests the device type). Patched to 7, the title calls its FidelityFX
//!   loader, which is ours (`victory-hle` `ffx`, host FSR 4), and frame
//!   generation gets the depth and motion it needs. That path sizes its
//!   scene itself at +0x28ef69a: the console check's result is noted as the
//!   FidelityFX quality mode (+0x90 of it) and picks the scaled branch,
//!   whose scale (2/3 at +0x615d95c, shared) multiplies the output size.
//!   Here the quality mode becomes the one nearest the scale and the branch
//!   is always the scaled one; for a scale other than 2/3 the native
//!   branch's load (unreached now) holds the scale and the scaled load
//!   reads it. The scale is `VICTORY_RENDER_SCALE`'s (2/3 without it), so
//!   the title's own upscaler's scale (+0x28f1e78, the immediate at
//!   +0x28f1e7e) is the same one and is written once, by
//!   [`OWN_SCALE`] alone. The five places are compared first, all of them:
//!   if one differs none is written. After readmet3xt-lab/foxhound 9a79132,
//!   d11233a and 4fcaebd (`prepare_upscaler`, from DexNom/VIctory's
//!   `prepare_fsr_4k`; GPL-3.0-or-later); its 1440p display patch is left
//!   out, `VICTORY_OUTPUT` sets the output size here, and its context
//!   clamp for the title's shipping FSR 4 is not needed, the title's
//!   upscaler being ours.

/// What became of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    Done,
    /// Its bytes are not the ones expected: left alone.
    Differs,
    Failed(&'static str),
}

/// Sizes the title has a display mode for (its own list, +0x615c0c0).
pub const MODES: [(u32, u32); 5] = [(1280, 720), (1664, 936), (1920, 1080), (2560, 1440), (3840, 2160)];

/// `VICTORY_OUTPUT=<w>x<h>`: one of [`MODES`]. `None` if unset, empty or
/// `native` (the settings' default: the title's own), or not one (said why).
pub fn asked_output() -> Option<(u32, u32)> {
    let spec = std::env::var("VICTORY_OUTPUT").ok()?;
    if is_off(&spec, "native") {
        return None;
    }
    let size = parse_output(&spec);
    if size.is_none() {
        eprintln!("VIctory: VICTORY_OUTPUT={spec}: expected one of the title's modes: 1920x1080, 2560x1440, 1280x720, 1664x936, 3840x2160");
    }
    size
}

pub fn parse_output(spec: &str) -> Option<(u32, u32)> {
    let (w, h) = spec.trim().split_once(['x', 'X'])?;
    let size = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    MODES.contains(&size).then_some(size)
}

/// `VICTORY_RENDER_SCALE=<s>`, 0.5 to 1.0 (0.5: half the output's width and
/// height): the title's own upscaler's scale (Series X; 2/3 without it).
/// Tested at 1.0 (run res-4); below 2/3 the title's largest render size
/// (+0x94, max(2/3, scale)) stays at 2/3. `None` if unset or out of range
/// (said why); also if empty or `title` (the settings' default).
pub fn asked_render_scale() -> Option<f32> {
    let spec = std::env::var("VICTORY_RENDER_SCALE").ok()?;
    if is_off(&spec, "title") {
        return None;
    }
    let scale = parse_render_scale(&spec);
    if scale.is_none() {
        eprintln!("VIctory: VICTORY_RENDER_SCALE={spec}: expected 0.5 to 1.0");
    }
    scale
}

/// Whether a switch's value says "as the title has it": empty, `off`, `0`
/// or `name`.
fn is_off(spec: &str, name: &str) -> bool {
    let spec = spec.trim();
    spec.is_empty() || spec == "0" || spec.eq_ignore_ascii_case("off") || spec.eq_ignore_ascii_case(name)
}

pub fn parse_render_scale(spec: &str) -> Option<f32> {
    spec.trim().parse::<f32>().ok().filter(|s| (0.5..=1.0).contains(s))
}

/// A place to change: its offset in the image and the bytes there
/// (compared first; the replacement is at most as long).
pub struct Site {
    pub at: usize,
    pub what: &'static str,
    pub bytes: &'static [u8],
}

/// The screen size setter, its screen height, and what +0x22434a0 calls when
/// the height changed.
pub const SET_SCREEN_SIZE: usize = 0x2478130;
pub const SCREEN_HEIGHT: usize = 0xa9438d0;
pub const HEIGHT_CHANGED: usize = 0xd8c3a0;

/// +0x22434a0 from +0x224352b to +0x2243568: the settings' size handed to
/// the screen size.
pub const OUTPUT: Site = Site {
    at: 0x224352b,
    what: "settings' output size applied",
    bytes: &[
        0x8b, 0x0d, 0x9b, 0x03, 0x70, 0x08, // mov ecx, [+0xa9438cc]
        0x8b, 0x86, 0x04, 0x02, 0x00, 0x00, // mov eax, [rsi+204h]
        0x39, 0xc1, 0x75, 0x0d, // cmp ecx, eax ; jne
        0x8b, 0x96, 0x08, 0x02, 0x00, 0x00, // mov edx, [rsi+208h]
        0xe8, 0xea, 0x4b, 0x23, 0x00, 0xeb, 0x20, // call +0x2478130 ; jmp +0x2243568
        0x8b, 0xbe, 0x08, 0x02, 0x00, 0x00, // mov edi, [rsi+208h]
        0x8b, 0x2d, 0x7c, 0x03, 0x70, 0x08, // mov ebp, [+0xa9438d0]
        0x89, 0xc1, 0x89, 0xfa, // mov ecx, eax ; mov edx, edi
        0xe8, 0xd3, 0x4b, 0x23, 0x00, // call +0x2478130
        0x39, 0xfd, 0x74, 0x07, 0xb1, 0x01, // cmp ebp, edi ; je ; mov cl, 1
        0xe8, 0x38, 0x8e, 0xb4, 0xfe, // call +0xd8c3a0
    ],
};

/// +0x247ad10, after the back buffers are made in their pool (64 MB on
/// Series X, 82 MB on Series S, from +0x247ad45): `int3` unless less than
/// 2 MB of the pool is left over. Sized for 3840x2160; at 1920x1080 49 MB
/// are left (run res-1 stopped here). With another output size the check
/// becomes a jump over the `int3`; the pool stays as large.
pub const POOL_CHECK: Site = Site {
    at: 0x247af25,
    what: "back buffer pool's left-over check",
    bytes: &[0x48, 0x3d, 0xff, 0xff, 0x1f, 0x00, 0x76, 0x01, 0xcc], // cmp rax, 1FFFFFh ; jbe +1 ; int3
};

/// What goes at [`POOL_CHECK`]: `jmp +1` in place of `jbe +1`.
pub fn pool_check_code() -> Vec<u8> {
    let mut c = POOL_CHECK.bytes[..8].to_vec();
    c[6] = 0xeb;
    c
}

/// The title's own upscaler, its method +0x28f1e70: `mov dword [rcx+90h],
/// 2/3` (the scale +0x7e9440 renders at).
pub const OWN_SCALE: Site = Site {
    at: 0x28f1e78,
    what: "the title's own upscaler's render scale",
    bytes: &[0xc7, 0x81, 0x90, 0x00, 0x00, 0x00, 0xab, 0xaa, 0x2a, 0x3f],
};

/// The title's own scale, 2/3, as it is in its code and data.
pub const TITLE_SCALE: f32 = 2.0 / 3.0;

/// +0x7e93f0's renderer selection: `mov eax, 6; cmovne eax, ecx` (6, the
/// title's own temporal pass; 7, the FidelityFX path, on a Series S).
pub const RENDERER: Site = Site {
    at: 0x7e9421,
    what: "renderer selection (FidelityFX path)",
    bytes: &[0xb8, 0x06, 0x00, 0x00, 0x00, 0x0f, 0x45, 0xc1],
};

/// What goes at [`RENDERER`]: `mov eax, 7` and three `nop`s.
pub const RENDERER_CODE: [u8; 8] = [0xb8, 0x07, 0x00, 0x00, 0x00, 0x90, 0x90, 0x90];

/// The FidelityFX path's render size: `movzx eax, al; mov [r14+90h], eax;
/// test al, al; jne` the scaled branch ([`FFX_SCALED_LOAD`]).
pub const FFX_SIZING: Site = Site {
    at: 0x28ef69a,
    what: "FidelityFX path's quality mode and branch",
    bytes: &[0x0f, 0xb6, 0xc0, 0x41, 0x89, 0x86, 0x90, 0x00, 0x00, 0x00, 0x84, 0xc0, 0x75, 0x0a],
};

/// The native branch: `vmovss xmm0, [1.0]; jmp` past the scaled one.
pub const FFX_NATIVE_LOAD: Site = Site {
    at: 0x28ef6a8,
    what: "FidelityFX path's native scale load",
    bytes: &[0xc5, 0xfa, 0x10, 0x05, 0x28, 0x78, 0x6d, 0x03, 0xeb, 0x08],
};

/// The scaled branch: `vmovss xmm0, [`[`FFX_SCALE`]`]`.
pub const FFX_SCALED_LOAD: Site = Site {
    at: 0x28ef6b2,
    what: "FidelityFX path's scaled load",
    bytes: &[0xc5, 0xfa, 0x10, 0x05, 0xa2, 0xe2, 0x86, 0x03],
};

/// The 2/3 the scaled branch loads; other code reads it too, so it is only
/// compared, never written.
pub const FFX_SCALE: Site = Site { at: 0x615d95c, what: "FidelityFX path's scale (compared only)", bytes: &[0xab, 0xaa, 0x2a, 0x3f] };

/// The FidelityFX quality mode (`FfxApiUpscaleQualityMode`) whose scale
/// (1, 1/1.5, 1/1.7, 1/2, 1/3) is nearest `scale`: what the title notes for
/// its upscaler.
pub fn ffx_mode(scale: f32) -> u8 {
    const SCALES: [(u8, f32); 5] = [(0, 1.0), (1, 1.0 / 1.5), (2, 1.0 / 1.7), (3, 0.5), (4, 1.0 / 3.0)];
    let mut best = SCALES[0];
    for candidate in SCALES {
        if (candidate.1 - scale).abs() < (best.1 - scale).abs() {
            best = candidate;
        }
    }
    best.0
}

/// What goes at [`FFX_SIZING`]: `mov eax, mode; mov [r14+90h], eax; jmp`
/// the scaled branch.
pub fn ffx_sizing_code(mode: u8) -> Vec<u8> {
    let mut c = vec![0xb8, mode, 0x00, 0x00, 0x00];
    c.extend_from_slice(&FFX_SIZING.bytes[3..10]);
    c.extend([0xeb, 0x0a]);
    c
}

/// What goes at [`FFX_NATIVE_LOAD`] and [`FFX_SCALED_LOAD`] for `scale`, if
/// it is not the title's 2/3: the native load's operand (unreached behind
/// the jump of [`ffx_sizing_code`]) becomes the scale, which the scaled
/// load then reads.
pub fn ffx_scale_codes(scale: f32) -> Option<(Vec<u8>, Vec<u8>)> {
    if scale == TITLE_SCALE {
        return None;
    }
    let mut native = FFX_NATIVE_LOAD.bytes.to_vec();
    native[4..8].copy_from_slice(&scale.to_le_bytes());
    let mut scaled = FFX_SCALED_LOAD.bytes[..4].to_vec();
    scaled.extend(rel(FFX_NATIVE_LOAD.at + 4, FFX_SCALED_LOAD.at + 8));
    Some((native, scaled))
}

/// The places the FidelityFX path on Series X changes, with what goes
/// there, for the render scale `scale` ([`FFX_SCALE`] is compared apart).
pub fn series_x_upscaler_sites(scale: f32) -> Vec<(&'static Site, Vec<u8>)> {
    let mut sites = vec![(&RENDERER, RENDERER_CODE.to_vec()), (&FFX_SIZING, ffx_sizing_code(ffx_mode(scale)))];
    if let Some((native, scaled)) = ffx_scale_codes(scale) {
        sites.push((&FFX_NATIVE_LOAD, native));
        sites.push((&FFX_SCALED_LOAD, scaled));
    }
    sites
}

/// `rel32` from the end of an instruction at image offset `next` to `to`.
fn rel(to: usize, next: usize) -> [u8; 4] {
    ((to as i64 - next as i64) as i32).to_le_bytes()
}

/// What goes at [`OUTPUT`] for `width` x `height` (the same length).
pub fn output_code(width: u32, height: u32) -> Vec<u8> {
    let at = OUTPUT.at;
    let mut c = Vec::with_capacity(OUTPUT.bytes.len());
    c.push(0xb8); // mov eax, width
    c.extend(width.to_le_bytes());
    c.extend([0x89, 0x86, 0x04, 0x02, 0x00, 0x00]); // mov [rsi+204h], eax
    c.push(0xbf); // mov edi, height
    c.extend(height.to_le_bytes());
    c.extend([0x89, 0xbe, 0x08, 0x02, 0x00, 0x00]); // mov [rsi+208h], edi
    c.extend([0x8b, 0x2d]); // mov ebp, [screen height]
    c.extend(rel(SCREEN_HEIGHT, at + c.len() + 4));
    c.extend([0x89, 0xc1, 0x89, 0xfa]); // mov ecx, eax ; mov edx, edi
    c.push(0xe8); // call the setter
    c.extend(rel(SET_SCREEN_SIZE, at + c.len() + 4));
    let end = OUTPUT.bytes.len();
    c.extend([0x39, 0xfd, 0x74, (end - (c.len() + 4)) as u8]); // cmp ebp, edi ; je end
    c.extend([0xb1, 0x01, 0xe8]); // mov cl, 1 ; call
    c.extend(rel(HEIGHT_CHANGED, at + c.len() + 4));
    c.extend([0xeb, (end - (c.len() + 2)) as u8]); // jmp end
    c.resize(end, 0xcc);
    c
}

/// What goes at [`OWN_SCALE`] for `scale`.
pub fn own_scale_code(scale: f32) -> Vec<u8> {
    let mut c = OWN_SCALE.bytes[..6].to_vec();
    c.extend(scale.to_le_bytes());
    c
}

/// Compares `site`'s bytes in the image of `size` bytes at `base`.
///
/// # Safety
/// The image is mapped.
pub unsafe fn matches(base: usize, size: usize, site: &Site) -> Patched {
    if site.at.checked_add(site.bytes.len()).is_none_or(|end| end > size) {
        return Patched::Failed("outside the image");
    }
    // SAFETY: inside the mapped image (checked above).
    let there = unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) };
    if there == site.bytes { Patched::Done } else { Patched::Differs }
}

/// Writes `code` over `site` if its bytes are the expected ones.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn write(base: usize, size: usize, site: &Site, code: &[u8]) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if code.len() > site.bytes.len() {
        return Patched::Failed("replacement longer than the bytes compared");
    }
    // SAFETY: the caller's promise.
    let found = unsafe { matches(base, size, site) };
    if found != Patched::Done {
        return found;
    }
    let at = base + site.at;
    let mut old = 0;
    // SAFETY: inside the image (checked); made writable for this and put
    // back; nothing runs it yet.
    unsafe {
        if VirtualProtect(at as *const _, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Patched::Failed("Windows would not make it writable");
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        VirtualProtect(at as *const _, code.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, code.len());
    }
    Patched::Done
}

/// `VICTORY_SERIES_X_UPSCALER=1`: the FidelityFX path on Series X (the
/// caller looks at the console).
pub fn asked_series_x_upscaler() -> bool {
    std::env::var("VICTORY_SERIES_X_UPSCALER").is_ok_and(|v| v.trim() == "1")
}

/// `VICTORY_SERIESS_RENDER_SCALE=x` (`1` and `on` too): on a Series S the
/// FidelityFX path's render size follows `VICTORY_RENDER_SCALE` (the caller
/// looks at the console). A Series S takes that path by itself and sizes
/// its scene at a fixed 2/3 of the output there ([`FFX_SIZING`]: 1280x720
/// for 1920x1080), whatever the render scale setting says.
pub fn asked_series_s_render_scale() -> bool {
    std::env::var("VICTORY_SERIESS_RENDER_SCALE").is_ok_and(|v| {
        let v = v.trim();
        v.eq_ignore_ascii_case("x") || v == "1" || v.eq_ignore_ascii_case("on")
    })
}

/// Whose FidelityFX path is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfxPath {
    /// Nobody's.
    Untouched,
    /// A Series X is made to take it (`series_x_upscaler`): the renderer
    /// selection and the path's render size.
    SeriesX,
    /// A Series S, which takes it by itself: the path's render size alone,
    /// and only for a render scale other than its 2/3.
    SeriesS,
}

/// The largest scene a Series S's render targets have room for: the size
/// it renders at by itself for a 1920x1080 output. Its render targets come
/// from a heap of 297 MB (710 MB on a Series X; +0x1d488a0 picks by the
/// console, +0x5b056b0 keeps it), and the title stops on an `int3`
/// (+0x2473e88) when they need more: seen at 1440x810 (scale 0.75 of
/// 1920x1080), while 960x540 ran.
pub const SERIES_S_SCENE: (u32, u32) = (1280, 720);

/// Whether a Series S has room for a scene of `scale` of the output
/// `output` (`None`: the title's own, not known here). A scale up to the
/// title's 2/3 of any output it has by itself fits; a larger one only when
/// the output is known, is no larger than 1920x1080, and the scene comes
/// out no larger than [`SERIES_S_SCENE`] (every target is then no larger
/// than its counterpart of the size that is known to fit).
pub fn series_s_scene_fits(scale: f32, output: Option<(u32, u32)>) -> bool {
    if scale <= TITLE_SCALE {
        return true;
    }
    output.is_some_and(|(w, h)| {
        w <= 1920 && h <= 1080 && (w as f32 * scale).ceil() as u32 <= SERIES_S_SCENE.0 && (h as f32 * scale).ceil() as u32 <= SERIES_S_SCENE.1
    })
}

/// The places changed for `path` at the render scale asked for (`None`:
/// the title's 2/3), with what goes there. `output`: the output size asked
/// for (`None`: the title's own).
pub fn ffx_path_sites(path: FfxPath, render_scale: Option<f32>, output: Option<(u32, u32)>) -> Vec<(&'static Site, Vec<u8>)> {
    match (path, render_scale) {
        (FfxPath::SeriesX, scale) => series_x_upscaler_sites(scale.unwrap_or(TITLE_SCALE)),
        // (The renderer selection stays the title's: a Series S picks the path by itself.)
        (FfxPath::SeriesS, Some(scale)) if scale != TITLE_SCALE && series_s_scene_fits(scale, output) => {
            series_x_upscaler_sites(scale).into_iter().filter(|(site, _)| site.at != RENDERER.at).collect()
        }
        _ => Vec::new(),
    }
}

/// Applies what the switches ask for; a line each in the log and on
/// standard output. `ffx`: whose FidelityFX path is changed (asked for,
/// and the title is told it is that console).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, ffx: FfxPath) {
    let mut asked: Vec<(&Site, Vec<u8>, String)> = Vec::new();
    let output = asked_output();
    if let Some((w, h)) = output {
        asked.push((&OUTPUT, output_code(w, h), format!("{w}x{h}")));
        if (w, h) != (3840, 2160) {
            asked.push((&POOL_CHECK, pool_check_code(), format!("{w}x{h}")));
        }
    }
    let render_scale = asked_render_scale();
    if let (FfxPath::SeriesS, Some(scale)) = (ffx, render_scale) {
        if !series_s_scene_fits(scale, output) {
            tracing::warn!(scale, ?output, "render scale on a Series S left at the title's 2/3: its render targets have no room for a larger scene (a heap of 297 MB there; the Series X profile has 710 MB)");
            println!("resolution: render scale {scale} left out on a Series S: no room for a scene larger than {}x{} (the title's 2/3 stays; the Series X profile renders larger)", SERIES_S_SCENE.0, SERIES_S_SCENE.1);
        }
    }
    let sites = ffx_path_sites(ffx, render_scale, output);
    if !sites.is_empty() {
        // All its places as expected, or none written. Its scale is the
        // render scale's; the title's own upscaler's (+0x28f1e7e, inside
        // [`OWN_SCALE`]) is written below, once.
        let scale = render_scale.unwrap_or(TITLE_SCALE);
        let mut differ: Vec<String> = Vec::new();
        for site in std::iter::once(&FFX_SCALE).chain(sites.iter().map(|(site, _)| *site)) {
            // SAFETY: the caller's promise.
            let found = unsafe { matches(base, size, site) };
            if found != Patched::Done {
                differ.push(format!("{} at title+{:#x} ({found:?})", site.what, site.at));
            }
        }
        if differ.is_empty() {
            let value = format!("scale {scale}, quality mode {}", ffx_mode(scale));
            asked.extend(sites.into_iter().map(|(site, code)| (site, code, value.clone())));
        } else {
            let differ = differ.join(", ");
            tracing::warn!(differ, ?ffx, "the FidelityFX path: not patched, the title's bytes are not the ones expected (another build?); the title's own sizes stay");
            println!("resolution: the FidelityFX path ({ffx:?}) not patched: not as expected: {differ}");
        }
    }
    if let Some(s) = render_scale {
        asked.push((&OWN_SCALE, own_scale_code(s), format!("{s}")));
    }
    for (site, code, value) in asked {
        // SAFETY: the caller's promise.
        let done = unsafe { write(base, size, site, &code) };
        let offset = format!("{:#x}", site.at);
        match done {
            Patched::Done => tracing::info!(site = %offset, what = site.what, value, "resolution: patched"),
            Patched::Differs => tracing::warn!(site = %offset, what = site.what, "resolution: not patched, the title's bytes there are not the ones expected (another build?)"),
            Patched::Failed(why) => tracing::warn!(site = %offset, what = site.what, why, "resolution: not patched"),
        }
        println!("resolution: {} ({value}) at title+{offset}: {done:?}", site.what);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_parse() {
        assert_eq!(parse_output("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_output(" 2560X1440 "), Some((2560, 1440)));
        assert_eq!(parse_output("1600x900"), None);
        assert_eq!(parse_output("1080p"), None);
        assert_eq!(parse_render_scale("0.67"), Some(0.67));
        assert_eq!(parse_render_scale("0.5"), Some(0.5));
        assert_eq!(parse_render_scale("1"), Some(1.0));
        assert_eq!(parse_render_scale("0.4"), None);
        assert_eq!(parse_render_scale("1.5"), None);
    }

    /// The calls and loads in the bytes compared are the ones the
    /// replacement keeps.
    #[test]
    fn the_output_block_is_the_titles() {
        let b = OUTPUT.bytes;
        assert_eq!(b.len(), 61);
        let target = |op_end: usize| (OUTPUT.at + op_end) as i64 + i64::from(i32::from_le_bytes(b[op_end - 4..op_end].try_into().unwrap()));
        assert_eq!(target(27), SET_SCREEN_SIZE as i64);
        assert_eq!(target(50), SET_SCREEN_SIZE as i64);
        assert_eq!(target(61), HEIGHT_CHANGED as i64);
        assert_eq!(target(41), SCREEN_HEIGHT as i64);
        assert_eq!(target(6), (SCREEN_HEIGHT - 4) as i64, "the width before it");
        // jne to the else path at 29; jmp +0x20 and je +7 both land at the end.
        assert_eq!((b[14], 16 + b[15] as usize), (0x75, 29));
        assert_eq!((b[27], 29 + b[28] as usize), (0xeb, 61));
        assert_eq!((b[52], 54 + b[53] as usize), (0x74, 61));
    }

    #[test]
    fn the_output_code_keeps_the_titles_else_path() {
        let c = output_code(1920, 1080);
        assert_eq!(c.len(), OUTPUT.bytes.len());
        assert_eq!(c[0], 0xb8);
        assert_eq!(c[1..5], 1920u32.to_le_bytes());
        assert_eq!(c[5..11], [0x89, 0x86, 0x04, 0x02, 0x00, 0x00]);
        assert_eq!(c[12..16], 1080u32.to_le_bytes());
        assert_eq!(c[16..22], [0x89, 0xbe, 0x08, 0x02, 0x00, 0x00]);
        let target = |op_end: usize| (OUTPUT.at + op_end) as i64 + i64::from(i32::from_le_bytes(c[op_end - 4..op_end].try_into().unwrap()));
        assert_eq!(c[22..24], [0x8b, 0x2d]);
        assert_eq!(target(28), SCREEN_HEIGHT as i64);
        assert_eq!(c[32], 0xe8);
        assert_eq!(target(37), SET_SCREEN_SIZE as i64);
        assert_eq!(c[37..40], [0x39, 0xfd, 0x74]);
        assert_eq!(41 + c[40] as usize, 61, "je lands at the end");
        assert_eq!(c[43], 0xe8);
        assert_eq!(target(48), HEIGHT_CHANGED as i64);
        assert_eq!(c[48], 0xeb);
        assert_eq!(50 + c[49] as usize, 61, "jmp lands at the end");
        assert!(c[50..].iter().all(|&x| x == 0xcc));
    }

    #[test]
    fn the_scale_codes() {
        let own = own_scale_code(0.5);
        assert_eq!(own[..6], OWN_SCALE.bytes[..6]);
        assert_eq!(own[6..], 0.5f32.to_le_bytes());
        assert_eq!(OWN_SCALE.bytes[6..], (2.0f32 / 3.0).to_le_bytes());
        assert_eq!(pool_check_code(), [0x48, 0x3d, 0xff, 0xff, 0x1f, 0x00, 0xeb, 0x01]);
    }

    /// The FidelityFX path's places: the jump lands on the scaled load, the
    /// loads read what they are said to, and nothing overlaps another
    /// place (the title's own upscaler's scale is [`OWN_SCALE`]'s alone).
    #[test]
    fn the_fidelityfx_path_sites() {
        let disp = |b: &[u8]| i32::from_le_bytes(b[4..8].try_into().unwrap());
        let sizing = FFX_SIZING.bytes;
        assert_eq!((sizing[12], FFX_SIZING.at + 14 + sizing[13] as usize), (0x75, FFX_SCALED_LOAD.at));
        assert_eq!(FFX_SIZING.at + sizing.len(), FFX_NATIVE_LOAD.at);
        assert_eq!(FFX_NATIVE_LOAD.at + 10 + FFX_NATIVE_LOAD.bytes[9] as usize, FFX_SCALED_LOAD.at + 8, "native jumps past the scaled load");
        assert_eq!((FFX_SCALED_LOAD.at + 8).wrapping_add_signed(disp(FFX_SCALED_LOAD.bytes) as isize), FFX_SCALE.at);
        assert_eq!(FFX_SCALE.bytes, TITLE_SCALE.to_le_bytes());
        let code = ffx_sizing_code(3);
        assert_eq!(code.len(), sizing.len());
        assert_eq!(code[..5], [0xb8, 3, 0, 0, 0]);
        assert_eq!(code[5..12], [0x41, 0x89, 0x86, 0x90, 0x00, 0x00, 0x00]);
        assert_eq!(code[12..], [0xeb, 0x0a]);
        assert_eq!(RENDERER_CODE.len(), RENDERER.bytes.len());
        // A scale of its own: the scaled load reads it from the native one.
        assert!(ffx_scale_codes(TITLE_SCALE).is_none());
        let (native, scaled) = ffx_scale_codes(0.5).unwrap();
        assert_eq!(native.len(), FFX_NATIVE_LOAD.bytes.len());
        assert_eq!(native[4..8], 0.5f32.to_le_bytes());
        assert_eq!(native[8..], FFX_NATIVE_LOAD.bytes[8..]);
        assert_eq!(scaled.len(), FFX_SCALED_LOAD.bytes.len());
        assert_eq!(scaled[..4], FFX_SCALED_LOAD.bytes[..4]);
        assert_eq!((FFX_SCALED_LOAD.at + 8).wrapping_add_signed(disp(&scaled[..]) as isize), FFX_NATIVE_LOAD.at + 4);
        assert_eq!(series_x_upscaler_sites(TITLE_SCALE).len(), 2);
        assert_eq!(series_x_upscaler_sites(1.0).len(), 4);
        // No place is written twice.
        let mut all: Vec<&Site> = series_x_upscaler_sites(0.5).into_iter().map(|(s, _)| s).collect();
        all.extend([&OUTPUT, &POOL_CHECK, &OWN_SCALE, &FFX_SCALE]);
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!(a.at + a.bytes.len() <= b.at || b.at + b.bytes.len() <= a.at, "{} overlaps {}", a.what, b.what);
            }
        }
    }

    /// A Series S keeps its renderer selection: only the path's sizing is
    /// changed, and only for a scale that is not its own.
    #[test]
    fn the_fidelityfx_path_of_a_series_s() {
        let hd = Some((1920, 1080));
        assert!(ffx_path_sites(FfxPath::Untouched, Some(0.5), hd).is_empty());
        assert!(ffx_path_sites(FfxPath::SeriesS, None, hd).is_empty());
        assert!(ffx_path_sites(FfxPath::SeriesS, Some(TITLE_SCALE), hd).is_empty());
        let s = ffx_path_sites(FfxPath::SeriesS, Some(0.5), hd);
        assert_eq!(s.len(), 3);
        assert!(s.iter().all(|(site, _)| site.at != RENDERER.at));
        assert_eq!(s[0].1, ffx_sizing_code(3));
        assert_eq!(ffx_path_sites(FfxPath::SeriesS, Some(0.6), None).len(), 3, "below 2/3 fits any output");
        // A larger scene than its own 1280x720 has no room in a Series S's render target heap.
        assert!(ffx_path_sites(FfxPath::SeriesS, Some(0.75), hd).is_empty());
        assert!(ffx_path_sites(FfxPath::SeriesS, Some(1.0), hd).is_empty());
        assert!(ffx_path_sites(FfxPath::SeriesS, Some(1.0), None).is_empty(), "the title's own output is not known here");
        let small = ffx_path_sites(FfxPath::SeriesS, Some(1.0), Some((1280, 720)));
        assert_eq!(small[0].1, ffx_sizing_code(0));
        assert_eq!(ffx_path_sites(FfxPath::SeriesS, Some(0.75), Some((1664, 936))).len(), 3);
        assert!(ffx_path_sites(FfxPath::SeriesS, Some(0.85), Some((1664, 936))).is_empty());
        assert!(!series_s_scene_fits(0.75, Some((2560, 1440))) && series_s_scene_fits(0.5, Some((2560, 1440))));
        // A Series X has the room.
        assert_eq!(ffx_path_sites(FfxPath::SeriesX, None, hd).len(), 2);
        assert_eq!(ffx_path_sites(FfxPath::SeriesX, Some(0.5), hd).len(), 4);
        assert_eq!(ffx_path_sites(FfxPath::SeriesX, Some(1.0), None).len(), 4);
    }

    #[test]
    fn quality_modes_by_scale() {
        assert_eq!(ffx_mode(1.0), 0);
        assert_eq!(ffx_mode(0.85), 0);
        assert_eq!(ffx_mode(TITLE_SCALE), 1);
        assert_eq!(ffx_mode(0.75), 1);
        assert_eq!(ffx_mode(0.6), 2);
        assert_eq!(ffx_mode(0.5), 3);
        assert_eq!(ffx_mode(0.34), 4);
    }

    #[test]
    fn the_settings_defaults_patch_nothing() {
        assert!(is_off("native", "native"));
        assert!(is_off(" Title ", "title"));
        assert!(is_off("", "title"));
        assert!(!is_off("1920x1080", "native"));
        assert!(!is_off("0.75", "title"));
    }

    #[cfg(windows)]
    #[test]
    fn a_site_is_written_only_over_its_bytes() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, VirtualAlloc, VirtualFree};
        // SAFETY: fresh memory of our own, read-only to code as the image's is.
        unsafe {
            let place = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, 0x40) as *mut u8;
            assert!(!place.is_null());
            let site = Site { at: 0x100, what: "test", bytes: OWN_SCALE.bytes };
            std::ptr::copy_nonoverlapping(site.bytes.as_ptr(), place.add(0x100), site.bytes.len());
            let mut old = 0;
            windows_sys::Win32::System::Memory::VirtualProtect(place.cast(), 0x1000, PAGE_EXECUTE_READ, &mut old);
            assert_eq!(write(place as usize, 0x1000, &site, &own_scale_code(0.5)), Patched::Done);
            assert_eq!(std::slice::from_raw_parts(place.add(0x106), 4), 0.5f32.to_le_bytes());
            // Already changed: its bytes differ now, nothing is written again.
            assert_eq!(write(place as usize, 0x1000, &site, &own_scale_code(0.75)), Patched::Differs);
            assert_eq!(std::slice::from_raw_parts(place.add(0x106), 4), 0.5f32.to_le_bytes());
            let far = Site { at: 0xffa, what: "test", bytes: OWN_SCALE.bytes };
            assert!(matches!(write(place as usize, 0x1000, &far, &own_scale_code(0.5)), Patched::Failed(_)));
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
