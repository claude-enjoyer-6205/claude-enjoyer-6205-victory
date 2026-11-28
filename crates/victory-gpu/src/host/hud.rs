//! The figures of the performance overlay (`perf_graph`,
//! `victory_settings::graph`), measured on the presenting thread four times
//! a second while it is on, and nothing while it is off.
//!
//! The per-frame figures are the frame-rate line's counters ([`Meter`]):
//! they grow between lines and the line takes them back to 0, once a
//! second, right after [`Hud::frame`]; what came before that is kept and
//! added to what comes after. The rest is asked of the system: the card's
//! name and memory (DXGI), the processor's name (CPUID) and the use of
//! each of its logical cores (`NtQuerySystemInformation`), the memory of
//! the run and of the PC.
//!
//! The processor and memory parts follow a fork's diagnostics HUD.
//!
//! [`Meter`]: super::Meter

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use victory_settings::graph::{self, FrameGen, Machine};

use super::{CARD_CLOCK_ON, CARD_CLOCK_US, COPY_BACK, Host, PREPARING, SUBMISSION_US};

/// How often the figures change.
const EVERY: Duration = Duration::from_millis(250);

/// The counters read: preparing, waiting for the card, title memory
/// copies, textures, copying back (microseconds), the card idle
/// (microseconds), draws dropped, draws run.
#[derive(Clone, Copy, Default)]
struct Counters([u64; COUNTERS]);

const COUNTERS: usize = 8;
/// The one that the frame line does not take back to 0.
const DRAWN: usize = 7;

impl Counters {
    fn now() -> Counters {
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Counters([
            get(&SUBMISSION_US[0]),
            get(&SUBMISSION_US[1]),
            get(&PREPARING[0]),
            get(&PREPARING[2]),
            get(&COPY_BACK[0]),
            get(&CARD_CLOCK_US[0]),
            crate::draw::dropped_now(),
            crate::draw::drawn(),
        ])
    }

    /// As they are right after the frame line takes them back to 0.
    fn after_line(mut self) -> Counters {
        for (i, c) in self.0.iter_mut().enumerate() {
            if i != DRAWN {
                *c = 0;
            }
        }
        self
    }

    /// Adds what came from `before` to `self`.
    fn since(self, before: Counters, into: &mut [u64; COUNTERS]) {
        for (i, into) in into.iter_mut().enumerate() {
            let (was, is) = (before.0[i], self.0[i]);
            // (Taken back to 0 behind us: what is there came since.)
            *into += if is >= was { is - was } else { is };
        }
    }
}

/// The overlay's measuring, of a presenter.
pub(super) struct Hud {
    /// Since when the figures are gathered, and the counters then; `None`
    /// while the overlay is off.
    since: Option<(Instant, Counters)>,
    /// Frames since then, and what the counters gained (up to the last
    /// frame line, if one came).
    frames: u32,
    gained: [u64; COUNTERS],
    /// Frames shown to the screen counted so far, at the start of the
    /// figures ([`crate::fgstat`]).
    shown_before: u64,
    cpu: CpuMeter,
}

impl Hud {
    pub(super) fn new() -> Hud {
        Hud { since: None, frames: 0, gained: [0; COUNTERS], shown_before: 0, cpu: CpuMeter::default() }
    }

    /// A frame was presented: `output` the swap chain's size, `frame` that
    /// of the title's frame. `line`: the frame line takes the counters back
    /// to 0 right behind this call.
    pub(super) fn frame(&mut self, host: &Host, line: bool, output: (u32, u32), frame: (u32, u32)) {
        if !graph::enabled() {
            if self.since.take().is_some() {
                graph::clear();
            }
            return;
        }
        let now = Instant::now();
        let Some((since, before)) = self.since else {
            let counters = Counters::now();
            self.since = Some((now, if line { counters.after_line() } else { counters }));
            (self.frames, self.gained) = (0, [0; COUNTERS]);
            self.shown_before = crate::fgstat::shown();
            self.cpu.sample();
            return;
        };
        self.frames += 1;
        let due = now - since >= EVERY;
        if !due && !line {
            return;
        }
        let counters = Counters::now();
        counters.since(before, &mut self.gained);
        let after = if line { counters.after_line() } else { counters };
        if !due {
            self.since = Some((since, after));
            return;
        }
        self.since = Some((now, after));
        let frames = f64::from(std::mem::take(&mut self.frames).max(1));
        let c = std::mem::take(&mut self.gained).map(|v| v as f64 / frames);
        let seconds = (now - since).as_secs_f64();
        let ms = seconds * 1e3 / frames;
        // Frames shown over the same time, once their presenter counted any.
        let shown = crate::fgstat::shown();
        let shown_fps = (shown > 0 && seconds > 0.0).then(|| shown.saturating_sub(self.shown_before) as f64 / seconds);
        self.shown_before = shown;
        self.cpu.sample();
        let video = host.video_memory();
        let machine = Machine {
            output: Some(output),
            render: Some(crate::upscale::title_render().unwrap_or(frame)),
            draws: Some(c[7]),
            dropped: Some(c[6]),
            prepare_ms: Some(c[0] / 1e3),
            gpu_ms: Some(c[1] / 1e3),
            // As the frame line's "the card about N% busy".
            gpu_busy: CARD_CLOCK_ON
                .load(Ordering::Relaxed)
                .then(|| (100.0 * (1.0 - c[5] / 1e3 / ms.max(0.001))).clamp(0.0, 100.0)),
            copies_ms: Some(c[2] / 1e3),
            textures_ms: Some(c[3] / 1e3),
            back_ms: Some(c[4] / 1e3),
            gpu_name: gpu_name(host).map(str::to_owned),
            vram: video.map(|[budget, used, _, shared]| [used, budget, shared]),
            cpu_name: cpu_name().map(str::to_owned),
            cpu_busy: self.cpu.total,
            cores: self.cpu.cores.clone(),
            process: process_memory(),
            ram: system_memory(),
            frame_gen: Some(FrameGen { multiplier: crate::fgstat::multiplier(), shown_fps }),
        };
        graph::refresh(&machine, output.0 as usize);
    }
}

/// The graphics card's name, as DXGI gives it.
fn gpu_name(host: &Host) -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        // SAFETY: a plain query.
        let desc = unsafe { host.adapter.as_ref()?.GetDesc1() }.ok()?;
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]);
        tidy(&name)
    })
    .as_deref()
}

/// The processor's name from CPUID (`0x80000002` to `0x80000004`).
fn cpu_name() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::__cpuid;
            if __cpuid(0x8000_0000).eax < 0x8000_0004 {
                return None;
            }
            let mut raw = Vec::with_capacity(48);
            for leaf in 0x8000_0002u32..=0x8000_0004 {
                let r = __cpuid(leaf);
                for word in [r.eax, r.ebx, r.ecx, r.edx] {
                    raw.extend_from_slice(&word.to_le_bytes());
                }
            }
            tidy(&String::from_utf8_lossy(&raw))
        }
        #[cfg(not(target_arch = "x86_64"))]
        None
    })
    .as_deref()
}

/// A device's name made short: without trademarks, "Processor", the core
/// count and what follows " w/ ", in single spaces; `None` if nothing is left.
fn tidy(name: &str) -> Option<String> {
    let name = name.split(" w/ ").next().unwrap_or_default().replace("(R)", "").replace("(TM)", "").replace("(tm)", "");
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '\0')
        .filter(|w| !w.is_empty() && *w != "Processor" && !w.ends_with("-Core"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The run's memory in bytes: committed privately, and in physical memory.
fn process_memory() -> Option<[u64; 2]> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } == 0 {
        return None;
    }
    Some([c.PagefileUsage as u64, c.WorkingSetSize as u64])
}

/// The PC's memory in bytes: physical in use, physical in all, committed.
fn system_memory() -> Option<[u64; 3]> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 || m.ullTotalPhys == 0 {
        return None;
    }
    Some([
        m.ullTotalPhys.saturating_sub(m.ullAvailPhys),
        m.ullTotalPhys,
        m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile),
    ])
}

/// `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION`: times in 100 ns, the
/// kernel's including the idle.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorTimes {
    idle: i64,
    kernel: i64,
    user: i64,
    _dpc: i64,
    _interrupt: i64,
    _interrupts: u32,
    _pad: u32,
}

/// The use of each logical core since the last sample, from
/// `NtQuerySystemInformation(SystemProcessorPerformanceInformation)`.
#[derive(Default)]
struct CpuMeter {
    /// Each core's idle and busy-or-idle time at the last sample.
    before: Vec<(i64, i64)>,
    buffer: Vec<ProcessorTimes>,
    total: Option<f64>,
    cores: Vec<f64>,
}

impl CpuMeter {
    fn sample(&mut self) {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        type Query = unsafe extern "system" fn(u32, *mut u8, u32, *mut u32) -> i32;
        static QUERY: OnceLock<Option<Query>> = OnceLock::new();
        // SAFETY: ntdll is in every process; the function has this signature.
        let query = *QUERY.get_or_init(|| unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            if ntdll.is_null() {
                return None;
            }
            let found = GetProcAddress(ntdll, c"NtQuerySystemInformation".as_ptr().cast())?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(found))
        });
        let Some(query) = query else { return };
        if self.buffer.is_empty() {
            let n = std::thread::available_parallelism().map_or(64, |n| n.get()).clamp(1, 256);
            self.buffer = vec![ProcessorTimes::default(); n];
        }
        let mut returned = 0u32;
        let size = (self.buffer.len() * size_of::<ProcessorTimes>()) as u32;
        // SAFETY: room for `size` bytes. 8: SystemProcessorPerformanceInformation.
        if unsafe { query(8, self.buffer.as_mut_ptr().cast(), size, &mut returned) } < 0 {
            return;
        }
        let count = (returned as usize / size_of::<ProcessorTimes>()).min(self.buffer.len());
        let now: Vec<(i64, i64)> = self.buffer[..count].iter().map(|p| (p.idle, p.kernel + p.user)).collect();
        if count > 0 && self.before.len() == count {
            self.cores.clear();
            for (&(idle_was, all_was), &(idle, all)) in self.before.iter().zip(&now) {
                let all = (all - all_was).max(1);
                let idle = (idle - idle_was).clamp(0, all);
                self.cores.push((100.0 * (1.0 - idle as f64 / all as f64)).clamp(0.0, 100.0));
            }
            self.total = Some(self.cores.iter().sum::<f64>() / count as f64);
        }
        self.before = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_short() {
        assert_eq!(tidy("Maker Chip 7 1234X 8-Core Processor           ").as_deref(), Some("Maker Chip 7 1234X"));
        assert_eq!(tidy("Some(R) Chip(TM) 9 w/ Built-in Graphics\0\0").as_deref(), Some("Some Chip 9"));
        assert_eq!(tidy("  \0\0"), None);
    }

    #[test]
    fn counters_taken_back_to_nothing_count_from_there() {
        let (mut a, mut b) = (Counters::default(), Counters::default());
        (a.0[0], b.0[0]) = (10, 30);
        (a.0[1], b.0[1]) = (50, 20);
        let mut gained = [0; COUNTERS];
        b.since(a, &mut gained);
        assert_eq!((gained[0], gained[1]), (20, 20));
        let after = b.after_line();
        assert_eq!((after.0[0], after.0[DRAWN]), (0, b.0[DRAWN]));
    }
}
