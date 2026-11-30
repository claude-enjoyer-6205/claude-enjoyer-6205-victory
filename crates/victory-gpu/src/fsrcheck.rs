//! `victory upscaler-check`: AMD's FidelityFX libraries tried on this PC
//! without the title (docs/upscaler-check.md).
//!
//! Always: the folder the libraries are looked for in ([`crate::ffx`]),
//! which of them are there, and whether the loader loads. With `device`:
//! the host device made (the runtime's own, `crate::host`), the upscaler
//! versions the library offers on it, the library's first choice (FSR 4
//! where it is offered) run three times on stand-in frames
//! ([`crate::ffx::StandIn`]), and a frame-generation context made and let
//! go. With `present`: three seconds of stand-in frames, upscaled and then
//! presented in a window of ours through the presenter the title's frames
//! go through (`Host::present_planes`), with frame generation dispatched
//! by us ([`crate::framegen::Direct`]) or, with `swap_chain`, AMD's
//! frame-generation swap chain; the stand-in depth and motion go to frame
//! generation as the title's would ([`crate::framegen::stand_in_frame`]).

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::ffx::{self, Size, StandIn, Timed};

/// What the check tries.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The upscaled frame's size, and the window's; frames are rendered at
    /// two thirds of it (FSR's quality ratio).
    pub output: (u32, u32),
    /// Make the host device and run the upscaler on it.
    pub device: bool,
    /// Present for three seconds with frame generation (implies `device`).
    pub present: bool,
    /// With `present`: AMD's frame-generation swap chain presents, in place
    /// of the system's swap chain and frame generation dispatched by us.
    pub swap_chain: bool,
}

/// How long `present` presents, and the stand-in frames' interval.
const PRESENT_FOR: Duration = Duration::from_secs(3);
const FRAME_MS: f32 = 1000.0 / 30.0;

/// How many times `device` runs the upscaler.
const RUNS: u32 = 3;

/// The size frames are rendered at for an output of `output`: two thirds,
/// even.
fn render_size(output: (u32, u32)) -> Size {
    let third = |v: u32| ((v * 2 / 3) & !1).max(2);
    Size { width: third(output.0), height: third(output.1) }
}

/// Runs the check, each finding said to `say` as it is made. Whether all
/// that was asked for worked.
///
/// With `present`, the frame-generation settings are set for this process
/// first (`VICTORY_UPSCALER=fsr4`, `VICTORY_FRAME_GENERATION=2x`, or the
/// environment's `3x` or `4x` without AMD's swap chain,
/// `VICTORY_FRAME_GEN_MODE`), so call it before anything else of the
/// runtime's runs; the user's other frame-generation settings (from the
/// environment) are kept.
pub fn check(options: Options, say: &mut dyn FnMut(String)) -> bool {
    let present = options.present;
    let device = options.device || present;
    if present {
        let mode = if options.swap_chain { "swapchain" } else { "direct" };
        // (`3x` or `4x` from the environment is kept for the check of
        // frame generation dispatched by us: frames of ours between.)
        let asked = std::env::var("VICTORY_FRAME_GENERATION").ok().filter(|v| !options.swap_chain && matches!(v.as_str(), "3x" | "4x"));
        let asked = asked.as_deref().unwrap_or("2x");
        for (name, value) in [("VICTORY_UPSCALER", "fsr4"), ("VICTORY_FRAME_GENERATION", asked), ("VICTORY_FRAME_GEN_MODE", mode)] {
            // SAFETY: no other thread of ours reads the environment yet:
            // the check runs first, before the host device and its threads.
            unsafe { std::env::set_var(name, value) };
        }
    }
    let Some(api) = libraries(say) else { return false };
    if !device {
        return true;
    }
    let Some(host) = crate::host::host() else {
        say("host D3D12 device: not made (see the log)".to_owned());
        return false;
    };
    say(format!("host D3D12 device: {}", adapter_name(&host.device).unwrap_or_else(|| "made (adapter not named)".to_owned())));
    let output = options.output;
    let Some((mut stand_in, mut upscaler, mut ok)) = upscale(api, host, output, say) else {
        return false;
    };
    if present {
        ok &= present_frames(host, &mut stand_in, &mut upscaler, options.swap_chain, say);
    }
    ok
}

/// The folder, the files in it, and the loader: the loader's functions if
/// it loads.
fn libraries(say: &mut dyn FnMut(String)) -> Option<&'static ffx::Api> {
    let Some(dir) = ffx::folder() else {
        say("FidelityFX folder: none (no VICTORY_FSR_DIR, and the program's own folder is not known)".to_owned());
        return None;
    };
    let from = if std::env::var_os("VICTORY_FSR_DIR").is_some_and(|d| !d.is_empty()) { "VICTORY_FSR_DIR" } else { "`fsr` next to victory.exe" };
    say(format!("FidelityFX folder: {} ({from})", dir.display()));
    for (i, name) in ffx::LIBRARIES.iter().enumerate() {
        let what = match std::fs::metadata(dir.join(name)) {
            Ok(m) if m.is_file() => format!("there ({} KB)", m.len() / 1024),
            _ if i == 2 => "missing (no frame generation)".to_owned(),
            _ => "missing (needed)".to_owned(),
        };
        say(format!("  {name}: {what}"));
    }
    if victory_shader::emit::on_wine() {
        let upgrade = std::env::var("FSR4_UPGRADE").unwrap_or_default();
        say(format!(
            "under Wine: FSR4_UPGRADE={} (Proton offers FSR 4 on an integrated Radeon only with 1)",
            if upgrade.is_empty() { "(not set)" } else { upgrade.as_str() }
        ));
    }
    match ffx::api() {
        Some(api) => {
            say(format!("loader: loaded; frame-generation library: {}", if api.framegen { "loaded" } else { "not there or not loaded" }));
            Some(api)
        }
        None => {
            say("loader: not loaded (the log says why)".to_owned());
            None
        }
    }
}

/// The adapter `device` is on: its name, ids and own memory.
fn adapter_name(device: &ID3D12Device) -> Option<String> {
    // SAFETY: plain queries.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).ok()?;
        let desc = adapter.GetDesc1().ok()?;
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        Some(format!(
            "{} (vendor {:#06x}, device {:#06x}, {} MB of its own memory, {} MB shared)",
            String::from_utf16_lossy(&desc.Description[..len]),
            desc.VendorId,
            desc.DeviceId,
            desc.DedicatedVideoMemory >> 20,
            desc.SharedSystemMemory >> 20
        ))
    }
}

/// The versions offered, the upscaler made and run [`RUNS`] times, and a
/// frame-generation context: the stand-in frames and the upscaler for
/// what follows, and whether all of it worked; `None` if there is no
/// upscaler to go on with.
fn upscale(
    api: &'static ffx::Api,
    host: &'static crate::host::Host,
    output: (u32, u32),
    say: &mut dyn FnMut(String),
) -> Option<(StandIn, ffx::Upscaler, bool)> {
    let device = &host.device;
    let mut ok = true;
    let versions = api.versions(device);
    if versions.is_empty() {
        say("upscaler versions: none offered on this device".to_owned());
        ok = false;
    } else {
        let list: Vec<String> = versions.iter().map(|(id, name)| format!("{name} ({id:#x})")).collect();
        say(format!("upscaler versions offered (first: the library's choice): {}", list.join(", ")));
        let fsr4 = versions.iter().any(|(_, name)| name.trim_start_matches(|c: char| !c.is_ascii_digit()).starts_with('4'));
        if !fsr4 {
            let hint = if victory_shader::emit::on_wine() && std::env::var("FSR4_UPGRADE").as_deref() != Ok("1") {
                " (under Proton set FSR4_UPGRADE=1)"
            } else {
                ""
            };
            say(format!("  FSR 4 is not among them: the title's frames would get FSR 3.1{hint}"));
        }
    }
    let (render, display) = (render_size(output), Size { width: output.0, height: output.1 });
    // On the host's queue: in order with the presents that follow.
    let mut stand_in = match StandIn::new(device, Some(host.queue()), render, display) {
        Ok(made) => made,
        Err(e) => {
            say(format!("stand-in textures: not made ({e})"));
            return None;
        }
    };
    let mut upscaler = match stand_in.upscaler(api, None) {
        Ok((upscaler, runs)) => {
            say(format!("upscaler: made, runs as {runs}, {}x{} to {}x{}", render.width, render.height, display.width, display.height));
            upscaler
        }
        Err(code) => {
            say(format!("upscaler: not made (code {code})"));
            return None;
        }
    };
    for n in 0..RUNS {
        let first = if n == 0 { " (the first one builds its pipelines)" } else { "" };
        match stand_in.frame(&mut upscaler, n, false) {
            Ok(timed) => say(format!("  run {}: ok, {}{first}", n + 1, times(&timed))),
            Err(e) => {
                say(format!("  run {}: failed, {e}", n + 1));
                return None;
            }
        }
    }
    match stand_in.middle() {
        Ok(pixels) if ffx::still_grey(&pixels) => say("  output: the grey that went in".to_owned()),
        Ok(pixels) => {
            say(format!("  output: not the grey that went in (the middle's bytes: {pixels:?})"));
            ok = false;
        }
        Err(e) => {
            say(format!("  output: not read back ({e})"));
            ok = false;
        }
    }
    if api.framegen {
        match crate::framegen::try_context(api, device, output, DXGI_FORMAT_R8G8B8A8_UNORM, render) {
            Ok(name) => say(format!("frame generation: a context made, FSR frame generation {name}")),
            Err(code) => {
                say(format!("frame generation: no context (code {code})"));
                ok = false;
            }
        }
    }
    Some((stand_in, upscaler, ok))
}

/// A frame's times as said.
fn times(timed: &Timed) -> String {
    let wall = timed.wall_us as f64 / 1e3;
    match timed.gpu_us {
        Some(us) => format!("{:.2} ms on the card, {wall:.2} ms until done", us as f64 / 1e3),
        None => format!("{wall:.2} ms until done (no timestamps)"),
    }
}

/// [`PRESENT_FOR`] of stand-in frames at 30 a second, each upscaled and
/// presented with frame generation; whether frames were made.
fn present_frames(
    host: &'static crate::host::Host,
    stand_in: &mut StandIn,
    upscaler: &mut ffx::Upscaler,
    swap_chain: bool,
    say: &mut dyn FnMut(String),
) -> bool {
    let mode = if swap_chain { "AMD's frame-generation swap chain" } else { "frame generation dispatched by us (direct)" };
    let (width, height) = (stand_in.display.width, stand_in.display.height);
    say(format!(
        "presenting {} s of stand-in frames at {:.0} a second in a {width}x{height} window: {mode}",
        PRESENT_FOR.as_secs(),
        1000.0 / FRAME_MS
    ));
    let made_before = crate::framegen::made_since_start();
    let before = crate::framegen::direct_totals();
    let state = ffx::STAND_IN_WRITE.0 as u32;
    let began = Instant::now();
    let (mut n, mut shown, mut upscale_us, mut upscale_timed) = (0u32, 0u64, 0u64, 0u64);
    while began.elapsed() < PRESENT_FOR {
        let due = began + Duration::from_secs_f32(n as f32 * FRAME_MS / 1000.0);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        match stand_in.frame(upscaler, n, true) {
            Ok(timed) => {
                if let Some(us) = timed.gpu_us {
                    upscale_us += us;
                    upscale_timed += 1;
                }
            }
            Err(e) => {
                say(format!("  frame {n}: the upscaler failed, {e}"));
                return false;
            }
        }
        crate::framegen::stand_in_frame(&stand_in.depth, &stand_in.motion, stand_in.render, StandIn::jitter(n), FRAME_MS, n == 0);
        if host.present_planes(&stand_in.output, state, None, u64::from(n) + 1).is_some() {
            shown += 1;
        }
        n += 1;
    }
    // What frame generation still holds is presented meanwhile.
    std::thread::sleep(Duration::from_millis(500));
    let seconds = began.elapsed().as_secs_f64();
    say(format!("  the title's stand-in frames: {n} upscaled, {shown} handed to the presenter"));
    if upscale_timed > 0 {
        say(format!("  upscaling: {:.2} ms on the card per frame", upscale_us as f64 / 1e3 / upscale_timed as f64));
    }
    let made = if swap_chain {
        let made = crate::framegen::made_since_start() - made_before;
        say(format!("  frames made by frame generation and shown by AMD's swap chain: {made} ({:.1} a second)", made as f64 / seconds));
        made
    } else {
        let after = crate::framegen::direct_totals();
        let (real, made, dropped) = (after.real - before.real, after.made - before.made, after.dropped - before.dropped);
        let (timed, timed_us) = (after.timed - before.timed, after.timed_us - before.timed_us);
        say(format!(
            "  presented by our presenting thread: {real} of the title's frames and {made} made frames ({:.1} a second in all); {dropped} made frames dropped",
            (real + made) as f64 / seconds
        ));
        if timed > 0 {
            say(format!("  frame generation: {:.2} ms on the card per made frame ({timed} timed)", timed_us as f64 / 1e3 / timed as f64));
        } else {
            say("  frame generation: not timed on the card".to_owned());
        }
        made
    };
    if made == 0 {
        say("  no frames were made: the log's \"frame generation\" lines say why".to_owned());
    }
    made > 0
}

#[cfg(test)]
mod tests {
    #[test]
    fn frames_are_rendered_at_two_thirds_even() {
        let size = super::render_size((1920, 1080));
        assert_eq!((size.width, size.height), (1280, 720));
        let size = super::render_size((2560, 1441));
        assert_eq!((size.width, size.height), (1706, 960));
    }
}
