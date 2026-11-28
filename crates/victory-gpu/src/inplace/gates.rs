//! Stage 0 of `docs/in-place-plan.md`: the tests that decide the plan's
//! go/no-go gates, run once with `VICTORY_INPLACE_PROBE=1` after the
//! probe of [`super::probe`], on memory of their own, with the probe's own
//! queue (the title waits while they run: up to a minute). Each test is
//! on its own: a failure, a refusal or a panic in one is told and the next
//! runs; if the device is removed, no further GPU test runs and the
//! summary says so. The tile-mapping test (c) runs last of all, because
//! on the software adapter such mappings removed the device.
//!
//! - **a.** Submission cost with 1, 4 and 8 GB imported: section memory
//!   through a view of ours (`OpenExistingHeapFromAddress`, which the
//!   shim turns into udmabuf) against private memory (userptr).
//! - **b.** 200 small udmabuf imports against 2 large ones of the same total.
//! - **c.** A reserved buffer tile-mapped (`UpdateTileMappings`) onto an
//!   ordinary heap and onto a heap opened over a section view.
//! - **d.** GPU store, fence, CPU read with no barrier, 10^5 values.
//! - **e.** A GPU untile of `SW_64KB_D` (32 bpp and BC1) from a raw buffer
//!   in place, checked bit-exact against `Layout::detile`.
//!
//! `VICTORY_INPLACE_PROBE_SKIP`: letters of tests to leave out (`c` keeps
//! the tile mappings away from the device), or `all`.
//!
//! Every line goes to the log as `in-place probe: ...`; the summary block
//! comes last.

use std::ffi::c_void;
use std::time::Instant;

use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_SHADER_MACRO, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{Interface, PCSTR, s};
use windows_sys::Win32::System::Memory as mem;

use super::{From, K64, Rig, buffer_desc, fill, open, place, same, shim};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
/// One heap opened from an address stays at or under this (one host
/// allocation's most, as the page pool's windows: `uma::chunk`).
const PIECE: u64 = 2 * GIB;
/// The tile of tiled resources, and the console's page.
const TILE: u64 = K64 as u64;

/// Which tests to leave out (`VICTORY_INPLACE_PROBE_SKIP`).
fn skipped(test: char) -> bool {
    static SKIP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let skip = SKIP.get_or_init(|| std::env::var("VICTORY_INPLACE_PROBE_SKIP").unwrap_or_default().to_ascii_lowercase());
    skip.trim() == "all" || skip.contains(test)
}

/// Whether any test runs at all.
pub(crate) fn wanted() -> bool {
    !"abcde".chars().all(skipped)
}

#[derive(Default)]
struct Out {
    summary: Vec<String>,
    /// The device was removed: why.
    removed: Option<String>,
}

impl Out {
    fn say(&self, line: impl std::fmt::Display) {
        tracing::info!("in-place probe: {line}");
    }

    fn sum(&mut self, line: String) {
        self.summary.push(line);
    }
}

/// Mean and 95th percentile of a sample, in milliseconds.
#[derive(Clone, Copy, Default)]
struct Times {
    mean: f64,
    p95: f64,
}

impl Times {
    fn of(mut v: Vec<f64>) -> Times {
        if v.is_empty() {
            return Times::default();
        }
        v.sort_by(f64::total_cmp);
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let p95 = v[((v.len() * 95).div_ceil(100)).saturating_sub(1).min(v.len() - 1)];
        Times { mean, p95 }
    }
}

impl std::fmt::Display for Times {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.3}/{:.3} ms", self.mean, self.p95)
    }
}

fn err(e: &windows::core::Error) -> String {
    format!("{:#010x} {}", e.code().0, e.message().trim())
}

impl Rig {
    /// Why the device was removed, if it was.
    fn removed(&self) -> Option<String> {
        // SAFETY: a plain query.
        unsafe { self.device.GetDeviceRemovedReason() }.err().map(|e| err(&e))
    }

    /// Waits for what the queue has (ten seconds at most): the
    /// milliseconds from the call to the fence.
    fn settle(&mut self) -> windows::core::Result<f64> {
        let started = Instant::now();
        // SAFETY: our own queue, fence and event.
        unsafe {
            self.done += 1;
            self.queue.Signal(&self.fence, self.done)?;
            self.fence.SetEventOnCompletion(self.done, self.event)?;
            if WaitForSingleObject(self.event, 10_000).0 != 0 {
                return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
            }
            self.device.GetDeviceRemovedReason()?;
        }
        Ok(started.elapsed().as_secs_f64() * 1000.0)
    }

    /// Runs a closed list and waits for it: milliseconds from the call to
    /// the fence.
    fn submit(&mut self, list: &ID3D12CommandList) -> windows::core::Result<f64> {
        let started = Instant::now();
        // SAFETY: a closed list of ours, nothing else on the queue.
        unsafe { self.queue.ExecuteCommandLists(&[Some(list.clone())]) };
        self.settle()?;
        Ok(started.elapsed().as_secs_f64() * 1000.0)
    }

    /// A buffer of the card's memory that shaders may write.
    fn scratch(&self, size: u64) -> windows::core::Result<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &buffer_desc(size, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut buffer,
            )?
        };
        buffer.ok_or_else(windows::core::Error::empty)
    }
}

/// A list that copies 256 bytes between two small buffers of the card's,
/// recorded once: the submission whose cost (a) and (b) measure.
struct Ping {
    list: ID3D12CommandList,
    _allocator: ID3D12CommandAllocator,
    _buffers: [ID3D12Resource; 2],
}

fn ping(rig: &Rig) -> windows::core::Result<Ping> {
    let a = rig.committed(D3D12_HEAP_TYPE_DEFAULT, TILE, D3D12_RESOURCE_STATE_COMMON)?;
    let b = rig.committed(D3D12_HEAP_TYPE_DEFAULT, TILE, D3D12_RESOURCE_STATE_COMMON)?;
    // SAFETY: plain creation and recording of objects of our own.
    unsafe {
        let allocator: ID3D12CommandAllocator = rig.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList = rig.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        list.CopyBufferRegion(&b, 0, &a, 0, 256);
        list.Close()?;
        Ok(Ping { list: list.cast()?, _allocator: allocator, _buffers: [a, b] })
    }
}

/// `n` submissions of the ping, each waited for (after five not counted).
fn pings(rig: &mut Rig, ping: &Ping, n: usize) -> windows::core::Result<Times> {
    for _ in 0..5 {
        rig.submit(&ping.list)?;
    }
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(rig.submit(&ping.list)?);
    }
    Ok(Times::of(v))
}

/// Bytes the probe may still pin: the free part of the card's budget of
/// the PC's shared memory, or of the PC's free memory if less; and where
/// the number comes from.
fn free_bytes(memory: &dyn Fn() -> Option<[u64; 4]>) -> (u64, String) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let shared = memory().map(|m| m[2].saturating_sub(m[3]));
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a sized structure.
    let phys = (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullAvailPhys);
    match (shared, phys) {
        (Some(s), Some(p)) if p < s => (p, format!("free physical memory (shared budget free: {} MB)", s >> 20)),
        (Some(s), _) => (s, "free shared budget".to_owned()),
        (None, Some(p)) => (p, "free physical memory (no shared budget)".to_owned()),
        (None, None) => (0, "nothing known".to_owned()),
    }
}

/// Memory of the probe's own, opened as host heaps by address, a buffer
/// placed over each piece; released (and the shim told) when dropped.
#[derive(Default)]
struct Imported {
    /// Heap, buffer over it, the CPU address of its first byte, bytes.
    pieces: Vec<(ID3D12Heap, ID3D12Resource, usize, u64)>,
    section: Option<usize>,
    views: Vec<usize>,
    allocations: Vec<usize>,
    /// What the shim did with the requests.
    way: String,
    opened_ms: f64,
}

impl Drop for Imported {
    fn drop(&mut self) {
        self.pieces.clear();
        // SAFETY: views, allocations and a section of our own, nothing
        // opened on them any more.
        unsafe {
            for &view in &self.views {
                mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut c_void });
            }
            for &at in &self.allocations {
                mem::VirtualFree(at as *mut c_void, 0, mem::MEM_RELEASE);
            }
            if let Some(handle) = self.section {
                windows_sys::Win32::Foundation::CloseHandle(handle as _);
            }
        }
        if self.section.is_some() {
            shim::nudge();
        }
    }
}

impl Imported {
    fn open_piece(&mut self, rig: &Rig, at: usize, len: u64) -> Result<(), String> {
        let heap = open(&rig.device, From::Region(at)).map_err(|e| format!("{} MB not opened: {}", len >> 20, err(&e)))?;
        let buffer = place(&rig.device, &heap, 0, len).map_err(|e| format!("no buffer placed over {} MB: {}", len >> 20, err(&e)))?;
        self.pieces.push((heap, buffer, at, len));
        Ok(())
    }

    fn told(&mut self, before: Option<shim::Counts>, started: Instant) {
        self.opened_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.way = match (before, shim::counts()) {
            (Some(b), Some(a)) => shim::way(&b.since(&a)),
            _ => "the shim's counters not visible".to_owned(),
        };
    }

    /// Whether the card sees what the CPU writes in every piece (at its
    /// start, middle and end) and the CPU what the card writes: a copy
    /// fallback of the host shows neither.
    fn seen(&self, rig: &mut Rig) -> bool {
        self.pieces.iter().enumerate().all(|(i, (_, buffer, at, len))| {
            let mut ok = true;
            for (k, offset) in [0, (len / 2) & !0xfff, len - 4096].into_iter().enumerate() {
                let cpu = (at + offset as usize) as *mut u8;
                fill(cpu, 256, (i * 3 + k) as u8 ^ 0x5c);
                // SAFETY: inside the piece.
                ok &= rig.fetch(buffer, offset, 256).is_ok_and(|got| same(cpu, &got));
            }
            let new: Vec<u8> = (0..256).map(|b| (b as u8) ^ 0xa3 ^ i as u8).collect();
            ok && rig.store(buffer, 8192, &new).is_ok() && same((at + 8192) as *const u8, &new)
        })
    }
}

/// Views of `section` of `len` bytes from each of `offsets`, each opened
/// by its address (the shim's way to a udmabuf).
fn views_import(rig: &Rig, section: usize, offsets: impl Iterator<Item = u64>, len: u64) -> Result<Imported, String> {
    let before = shim::counts();
    let started = Instant::now();
    let mut imported = Imported::default();
    for offset in offsets {
        // SAFETY: a section of ours, the range inside it.
        let view = unsafe { mem::MapViewOfFile(section as _, mem::FILE_MAP_WRITE, (offset >> 32) as u32, offset as u32, len as usize) }.Value as usize;
        if view == 0 {
            return Err(format!("no view of {} MB at {} MB: {}", len >> 20, offset >> 20, std::io::Error::last_os_error()));
        }
        imported.views.push(view);
        imported.open_piece(rig, view, len)?;
    }
    imported.told(before, started);
    Ok(imported)
}

fn new_section(bytes: u64) -> Result<usize, String> {
    // SAFETY: plain creation.
    let handle = unsafe {
        mem::CreateFileMappingW(
            windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            std::ptr::null(),
            mem::PAGE_READWRITE | mem::SEC_COMMIT,
            (bytes >> 32) as u32,
            bytes as u32,
            std::ptr::null(),
        )
    };
    if handle.is_null() {
        return Err(format!("no section of {} MB: {}", bytes >> 20, std::io::Error::last_os_error()));
    }
    Ok(handle as usize)
}

/// `total` bytes of a committed section (`xmem`'s page pool under Wine),
/// in views of `PIECE` at most, each opened by its address.
fn section_import(rig: &Rig, total: u64) -> Result<Imported, String> {
    let section = new_section(total)?;
    let n = total.div_ceil(PIECE);
    let piece = total / n;
    if !piece.is_multiple_of(TILE) {
        // SAFETY: our own section.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(section as _) };
        return Err(format!("{total} bytes do not cut into 64 KiB pieces"));
    }
    match views_import(rig, section, (0..n).map(|k| k * piece), piece) {
        Ok(mut imported) => {
            imported.section = Some(section);
            Ok(imported)
        }
        Err(e) => {
            // SAFETY: our own section (the views went with the error).
            unsafe { windows_sys::Win32::Foundation::CloseHandle(section as _) };
            shim::nudge();
            Err(e)
        }
    }
}

/// `total` bytes of private memory (`XMemVirtualAlloc`'s kind), in
/// allocations of `PIECE` at most, each opened whole by its address.
fn private_import(rig: &Rig, total: u64) -> Result<Imported, String> {
    let before = shim::counts();
    let started = Instant::now();
    let mut imported = Imported::default();
    let n = total.div_ceil(PIECE);
    for _ in 0..n {
        let len = total / n;
        // SAFETY: plain allocation.
        let at = unsafe { mem::VirtualAlloc(std::ptr::null(), len as usize, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) } as usize;
        if at == 0 {
            return Err(format!("no private memory of {} MB: {}", len >> 20, std::io::Error::last_os_error()));
        }
        imported.allocations.push(at);
        imported.open_piece(rig, at, len)?;
    }
    imported.told(before, started);
    Ok(imported)
}

/// Compiles a compute shader the way the runtime compiles its own helper
/// shaders (`D3DCompile`, `cs_5_1`, the root signature in the source).
fn compute(device: &ID3D12Device, source: &str, defines: &[(PCSTR, PCSTR)]) -> Result<(ID3D12RootSignature, ID3D12PipelineState), String> {
    let mut macros: Vec<D3D_SHADER_MACRO> = defines.iter().map(|&(n, d)| D3D_SHADER_MACRO { Name: n, Definition: d }).collect();
    macros.push(D3D_SHADER_MACRO { Name: PCSTR::null(), Definition: PCSTR::null() });
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; then the blob's
    // own bytes, which hold the root signature too.
    unsafe {
        let compiled =
            D3DCompile(source.as_ptr().cast(), source.len(), s!("in-place probe"), Some(macros.as_ptr()), None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = compiled {
            let text = errors
                .map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).into_owned())
                .unwrap_or_default();
            return Err(format!("not compiled: {} {text}", err(&e)));
        }
        let code = code.ok_or("no code")?;
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).map_err(|e| err(&e))?;
        let pso = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })
            .map_err(|e| err(&e))?;
        Ok((root, pso))
    }
}

/// Runs the tests not skipped and logs every line, the summary block last.
pub(crate) fn run(device: &ID3D12Device, memory: &dyn Fn() -> Option<[u64; 4]>) {
    run_some(device, memory, &|test| !skipped(test));
}

/// Runs the tests `wanted` takes; the summary lines.
pub(crate) fn run_some(device: &ID3D12Device, memory: &dyn Fn() -> Option<[u64; 4]>, wanted: &dyn Fn(char) -> bool) -> Vec<String> {
    let started = Instant::now();
    let mut out = Out::default();
    let mut rig = match Rig::new(device) {
        Ok(rig) => rig,
        Err(e) => {
            out.say(format_args!("Stage 0 tests: no queue of their own ({})", err(&e)));
            return Vec::new();
        }
    };
    let shim_seen = shim::counts();
    out.say(format_args!(
        "Stage 0 tests start (the title waits; up to a minute). The shim's counters: {}",
        match shim_seen {
            Some(c) => format!("visible ({c:?})"),
            None => "NOT visible (tools/uma-shim not loaded, or an older build): an import's way is told only by whether the card sees its pages".to_owned(),
        }
    ));
    out.sum(format!(
        "S0 setup: the shim's counters {}; {} MB of {} at the start",
        if shim_seen.is_some() { "visible (each import's way is known)" } else { "NOT visible (no tools/uma-shim, or an older build)" },
        free_bytes(memory).0 >> 20,
        free_bytes(memory).1
    ));
    type Test = fn(&mut Out, &mut Rig, &dyn Fn() -> Option<[u64; 4]>);
    let tests: [(char, Test); 5] = [('a', imports), ('b', objects), ('d', no_barrier), ('e', untile), ('c', tiles)];
    for (letter, test) in tests {
        if !wanted(letter) {
            out.sum(format!("S0{letter}: skipped (VICTORY_INPLACE_PROBE_SKIP)"));
            continue;
        }
        if let Some(why) = &out.removed {
            let line = format!("S0{letter}: NOT RUN: the device was removed earlier ({why})");
            out.sum(line);
            continue;
        }
        let took = Instant::now();
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&mut out, &mut rig, memory)));
        if let Err(panic) = done {
            let what = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_default();
            out.sum(format!("S0{letter}: FAILED: the test panicked ({what})"));
        }
        out.say(format_args!("[{letter}] took {:.1} s", took.elapsed().as_secs_f64()));
        if out.removed.is_none() {
            out.removed = rig.removed();
        }
        if let Some(why) = out.removed.clone() {
            out.sum(format!("S0{letter}: THE DEVICE WAS REMOVED during this test ({why}); no further GPU test runs, and the title's device is gone too"));
        }
    }
    if let (Some(before), Some(after)) = (shim_seen, shim::counts()) {
        let d = before.since(&after);
        out.sum(format!("S0 the shim during the tests: {}; {} kept memfds let go", shim::way(&d), d.dropped));
    }
    out.say("======== Stage 0 summary (docs/in-place-plan.md, section 5) ========");
    for line in &out.summary {
        out.say(line);
    }
    out.say(format_args!("======== end of the Stage 0 summary ({:.0} s) ========", started.elapsed().as_secs_f64()));
    out.summary
}

// ---------------------------------------------------------------- a

/// (a) What a big import costs every submission: sections through views of
/// ours (udmabuf with the shim) against private memory (userptr).
fn imports(out: &mut Out, rig: &mut Rig, memory: &dyn Fn() -> Option<[u64; 4]>) {
    let ping = match ping(rig) {
        Ok(p) => p,
        Err(e) => return out.sum(format!("S0a: FAILED: no list to submit ({})", err(&e))),
    };
    let none = match pings(rig, &ping, 100) {
        Ok(t) => t,
        Err(e) => return out.sum(format!("S0a: FAILED: the submissions failed with nothing imported ({})", err(&e))),
    };
    out.say(format_args!("[a] nothing imported: submit+wait {none} (mean/p95 of 100)"));
    let (mut sections, mut privates) = (Vec::new(), Vec::new());
    // The biggest section import measured: GB, the mean and p95 added, the way, whether in place.
    let mut gate: Option<(u64, f64, f64, String, bool)> = None;
    let mut private_gate: Option<(u64, f64)> = None;
    for gb in [1u64, 4, 8] {
        let size = gb * GIB;
        let (free, from) = free_bytes(memory);
        if size as f64 > free as f64 * 0.6 {
            let line = format!("{gb} GB skipped ({:.0}% of the {} MB of {from}, over 60%)", size as f64 * 100.0 / free.max(1) as f64, free >> 20);
            out.say(format_args!("[a] {line}"));
            sections.push(line.clone());
            privates.push(line);
            continue;
        }
        for private in [false, true] {
            let what = if private { "private memory" } else { "a section" };
            let imported = if private { private_import(rig, size) } else { section_import(rig, size) };
            let line = match imported {
                Err(e) => format!("{gb} GB not imported ({e})"),
                Ok(imported) => {
                    let seen = imported.seen(rig);
                    match pings(rig, &ping, 100) {
                        Ok(t) => {
                            if private {
                                private_gate = Some((gb, t.mean - none.mean));
                            } else {
                                gate = Some((gb, t.mean - none.mean, t.p95 - none.p95, imported.way.clone(), seen));
                            }
                            format!(
                                "{gb} GB {t} (+{:.3} ms) [{} heap(s) opened in {:.0} ms; {}; the card {}]",
                                t.mean - none.mean,
                                imported.pieces.len(),
                                imported.opened_ms,
                                imported.way,
                                if seen { "sees the pages" } else { "does NOT see the pages: a COPY" }
                            )
                        }
                        Err(e) => format!("{gb} GB: the submissions failed ({})", err(&e)),
                    }
                }
            };
            out.say(format_args!("[a] {what}: {line}"));
            if private { privates.push(line) } else { sections.push(line) }
            if let Some(why) = rig.removed() {
                out.removed = Some(why);
                break;
            }
        }
        if out.removed.is_some() {
            break;
        }
    }
    let end = pings(rig, &ping, 100).map_or_else(|e| err(&e), |t| t.to_string());
    out.sum(format!("S0a submit+wait (mean/p95 of 100, one tiny copy each): nothing imported {none}, again at the end {end}"));
    out.sum(format!("S0a   sections through views of ours (the shim's udmabuf): {}", sections.join("; ")));
    out.sum(format!("S0a   private memory (userptr): {}", privates.join("; ")));
    if let Some((gb, ms)) = private_gate {
        out.sum(format!("S0a   private {gb} GB adds {ms:+.3} ms a submission ({:.2} ms per GB; the plan's estimate of the userptr walk: about 1.8 ms per GB)", ms / gb as f64));
    }
    out.sum(match gate {
        None => "S0a GATE (S2 needs < 0.1 ms added per submission with >= 8 GB through udmabuf): UNKNOWN, no section import measured".to_owned(),
        Some((gb, mean, p95, way, seen)) => {
            let udmabuf = seen && way.contains("udmabuf") && !way.contains("userptr");
            let verdict = if !udmabuf {
                format!("INCONCLUSIVE: the sections did not go through udmabuf ({way}{})", if seen { "" } else { "; the card saw a copy" })
            } else if mean < 0.1 && gb >= 8 {
                "PASS".to_owned()
            } else if mean < 0.1 {
                format!("PASS at {gb} GB only (8 GB not measured: the budget; {:+.3} ms at 8 GB if it grows in step)", mean * 8.0 / gb as f64)
            } else {
                "FAIL".to_owned()
            };
            format!("S0a GATE (S2 needs < 0.1 ms added per submission with >= 8 GB through udmabuf): {gb} GB of sections add {mean:+.3} ms mean, {p95:+.3} ms p95 -> {verdict}")
        }
    });
}

// ---------------------------------------------------------------- b

/// (b) Whether a submission costs more with more imported objects: 200
/// small udmabuf imports against 2 large ones of the same bytes.
fn objects(out: &mut Out, rig: &mut Rig, memory: &dyn Fn() -> Option<[u64; 4]>) {
    let (free, from) = free_bytes(memory);
    let small = ((3200 * MIB).min((free as f64 * 0.4) as u64) / 200) & !(TILE - 1);
    if small < TILE {
        return out.sum(format!("S0b: skipped: {} MB of {from} is too little", free >> 20));
    }
    let total = small * 200;
    let ping = match ping(rig) {
        Ok(p) => p,
        Err(e) => return out.sum(format!("S0b: FAILED: no list to submit ({})", err(&e))),
    };
    let none = match pings(rig, &ping, 100) {
        Ok(t) => t,
        Err(e) => return out.sum(format!("S0b: FAILED: the submissions failed ({})", err(&e))),
    };
    let section = match new_section(total) {
        Ok(s) => s,
        Err(e) => return out.sum(format!("S0b: FAILED: {e}")),
    };
    let mut results = Vec::new();
    for (n, len) in [(200u64, small), (2, total / 2)] {
        let line = match views_import(rig, section, (0..n).map(|k| k * len), len) {
            Err(e) => {
                results.push(None);
                format!("{n} x {} MiB not imported ({e})", len >> 20)
            }
            Ok(imported) => {
                let seen = imported.seen(rig);
                let t = pings(rig, &ping, 100);
                results.push(t.as_ref().ok().copied());
                format!(
                    "{n} x {} MiB: {} [opened in {:.0} ms; {}; the card {}]",
                    len >> 20,
                    t.map_or_else(|e| err(&e), |t| t.to_string()),
                    imported.opened_ms,
                    imported.way,
                    if seen { "sees the pages" } else { "does NOT see them: a COPY" }
                )
            }
        };
        out.say(format_args!("[b] {line}"));
        out.sum(format!("S0b   {line}"));
        if let Some(why) = rig.removed() {
            out.removed = Some(why);
            break;
        }
    }
    // SAFETY: our own section, every view of it gone.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(section as _) };
    shim::nudge();
    out.sum(match results.as_slice() {
        [Some(many), Some(few)] => {
            let each = (many.mean - few.mean) / 198.0 * 1000.0;
            format!(
                "S0b RESULT (R3): nothing imported {none}; 200 objects cost {:+.3} ms a submission over 2 objects of the same bytes: {each:.2} us per extra object -> {}",
                many.mean - few.mean,
                if each > 1.0 { "submission cost GROWS with the number of imports: keep imports few and large" } else { "no real growth with the number of imports" }
            )
        }
        _ => "S0b RESULT (R3): UNKNOWN, a side was not measured".to_owned(),
    });
}

// ---------------------------------------------------------------- d

/// The stride between the values of a round: past a page and a cache line.
const STRIDE: u32 = 4096 + 64;

/// (d) GPU store, fence, CPU read with no barrier, on section memory in
/// place: 1000 submissions of 100 values each. The CPU writes each slot
/// first (its cache holds the line dirty), the card overwrites it, the CPU
/// reads it after the fence.
fn no_barrier(out: &mut Out, rig: &mut Rig, _: &dyn Fn() -> Option<[u64; 4]>) {
    const SOURCE: &str = "#define RS \"RootConstants(num32BitConstants=1, b0), UAV(u0)\"\n\
        cbuffer C : register(b0) { uint iteration; };\n\
        RWByteAddressBuffer b : register(u0);\n\
        [RootSignature(RS)]\n[numthreads(100, 1, 1)]\n\
        void main(uint i : SV_GroupThreadID) { b.Store(i * 4160u, iteration * 100u + i + 1u); }\n";
    let imported = match section_import(rig, 64 * MIB) {
        Ok(i) => i,
        Err(e) => return out.sum(format!("S0d: FAILED: {e}")),
    };
    let seen = imported.seen(rig);
    let (root, pso) = match compute(&rig.device, SOURCE, &[]) {
        Ok(p) => p,
        Err(e) => return out.sum(format!("S0d: FAILED: the shader: {e}")),
    };
    let (_, buffer, cpu, _) = &imported.pieces[0];
    let cpu = *cpu;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    let (mut wrong, mut first, mut failed) = (0u64, None, None);
    let started = Instant::now();
    let rounds = 1000u32;
    for round in 0..rounds {
        let slot = |i: u32| (cpu + (i * STRIDE) as usize) as *mut u32;
        for i in 0..100 {
            // SAFETY: inside the view.
            unsafe { slot(i).write_volatile(0xdead_0000 | i) };
        }
        // SAFETY: an open list of ours; the view names a live buffer.
        let ran = rig.run(|list| unsafe {
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRoot32BitConstant(0, round, 0);
            list.SetComputeRootUnorderedAccessView(1, gpu);
            list.Dispatch(1, 1, 1);
        });
        if let Err(e) = ran {
            failed = Some(format!("round {round}: {}", err(&e)));
            break;
        }
        for i in 0..100 {
            // SAFETY: inside the view.
            let got = unsafe { slot(i).read_volatile() };
            let want = round * 100 + i + 1;
            if got != want {
                wrong += 1;
                first.get_or_insert(format!("round {round} value {i}: {got:#x} for {want:#x}"));
            }
        }
    }
    let per = started.elapsed().as_secs_f64() * 1000.0 / rounds as f64;
    let line = format!(
        "S0d RESULT (R5): GPU store -> fence -> CPU read, no barrier, on section memory in place [{}; the card {}]: {} values, {wrong} wrong{}{}; {per:.3} ms a round -> {}",
        imported.way,
        if seen { "sees the pages" } else { "does NOT see them: a COPY" },
        u64::from(rounds) * 100,
        first.map(|f| format!(" (first: {f})")).unwrap_or_default(),
        failed.as_ref().map(|f| format!("; STOPPED at {f}")).unwrap_or_default(),
        if !seen {
            "INCONCLUSIVE (not in place)"
        } else if failed.is_some() {
            "INCOMPLETE"
        } else if wrong == 0 {
            "PASS: the card's writes are visible at the fence"
        } else {
            "FAIL: stale reads; an end-of-list release barrier is needed"
        }
    );
    out.say(&line);
    out.sum(line);
}

// ---------------------------------------------------------------- e

/// The untile: one thread per element; the element's byte in the tiled
/// source is the sum of a column part and a row part, which
/// `Layout::offset` gives (`column` and `row`, mip offset and tail
/// position included), so one shader per element size serves every
/// non-XOR mode and every mip. `EB` is the element's bytes.
const UNTILE: &str = "#define RS \"RootConstants(num32BitConstants=6, b0), SRV(t0), SRV(t1), UAV(u0)\"\n\
    cbuffer C : register(b0) { uint width; uint height; uint srcBase; uint rowPitch; uint rowTable; uint dstBase; };\n\
    ByteAddressBuffer src : register(t0);\n\
    ByteAddressBuffer table : register(t1);\n\
    RWByteAddressBuffer dst : register(u0);\n\
    [RootSignature(RS)]\n[numthreads(8, 8, 1)]\n\
    void main(uint3 id : SV_DispatchThreadID) {\n\
      if (id.x >= width || id.y >= height) return;\n\
      uint at = srcBase + table.Load(id.x * 4u) + table.Load(rowTable + id.y * 4u);\n\
      uint to = dstBase + id.y * rowPitch + id.x * EB;\n\
    #if EB == 4\n  dst.Store(to, src.Load(at));\n\
    #elif EB == 8\n  dst.Store2(to, src.Load2(at));\n\
    #else\n  dst.Store4(to, src.Load4(at));\n#endif\n\
    }\n";

/// The tables of mip `mip` of `layout`: the column part of each element of
/// a row, then the row part of each row.
fn tables(layout: &Layout, mip: u32) -> Result<(Vec<u32>, u32, u32), String> {
    let m = layout.mips.get(mip as usize).ok_or("no such mip")?;
    let at = |x: u32, y: u32| layout.offset(mip, x, y, 0).map_err(|e| format!("{e:?}"));
    let origin = at(0, 0)?;
    let mut t = Vec::with_capacity((m.width + m.height) as usize);
    for x in 0..m.width {
        t.push(u32::try_from(at(x, 0)?).map_err(|_| "over 4 GiB")?);
    }
    for y in 0..m.height {
        t.push(u32::try_from(at(0, y)? - origin).map_err(|_| "over 4 GiB")?);
    }
    Ok((t, m.width, m.height))
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// What (e) needs: the source in place, the scratch it writes, the tables'
/// upload buffer, a pipeline per element size.
struct Untile {
    source: (ID3D12Resource, usize, u64),
    target: ID3D12Resource,
    table: ID3D12Resource,
    table_cpu: *mut u32,
    pipelines: Vec<(u32, ID3D12RootSignature, ID3D12PipelineState)>,
}

impl Untile {
    /// Records `times` untiles of `(width, height)` elements of `eb` bytes
    /// with the tables already in place.
    fn record(&self, list: &ID3D12GraphicsCommandList, eb: u32, width: u32, height: u32, times: u32) {
        let Some((_, root, pso)) = self.pipelines.iter().find(|p| p.0 == eb) else { return };
        let constants = [width, height, 0, width * eb, width * 4, 0];
        // SAFETY: an open list of ours; the views name live buffers.
        unsafe {
            list.SetComputeRootSignature(root);
            list.SetPipelineState(pso);
            list.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            list.SetComputeRootShaderResourceView(1, self.source.0.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(2, self.table.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(3, self.target.GetGPUVirtualAddress());
            for _ in 0..times {
                list.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            }
        }
    }

    fn set_tables(&self, t: &[u32]) {
        // SAFETY: the mapped upload buffer holds `TABLE_MOST` words; no
        // submission reads it while the CPU writes (each is waited for).
        unsafe { std::ptr::copy_nonoverlapping(t.as_ptr(), self.table_cpu, t.len().min(TABLE_MOST)) };
    }
}

const TABLE_MOST: usize = 16384;

fn desc(width: u32, height: u32, mips: u32, element_bytes: u32, block: u32) -> Desc {
    Desc { dimension: Dimension::Tex2d, width, height, depth: 1, mips, element_bytes, block, samples: 1, swizzle: Swizzle::SW_64KB_D }
}

/// (e) The GPU untile prototype against `Layout::detile`, and its speed.
fn untile(out: &mut Out, rig: &mut Rig, _: &dyn Fn() -> Option<[u64; 4]>) {
    const SOURCE_BYTES: u64 = 64 * MIB;
    let imported = match section_import(rig, SOURCE_BYTES) {
        Ok(i) => i,
        Err(e) => return out.sum(format!("S0e: FAILED: {e}")),
    };
    let seen = imported.seen(rig);
    let mut pipelines = Vec::new();
    for (eb, text) in [(4u32, s!("4")), (8, s!("8"))] {
        match compute(&rig.device, UNTILE, &[(s!("EB"), text)]) {
            Ok((root, pso)) => pipelines.push((eb, root, pso)),
            Err(e) => out.say(format_args!("[e] the {eb}-byte shader: {e}")),
        }
    }
    if pipelines.is_empty() {
        return out.sum("S0e: FAILED: no shader compiled".to_owned());
    }
    let made = (|| -> windows::core::Result<(ID3D12Resource, ID3D12Resource, *mut u32)> {
        let target = rig.scratch(SOURCE_BYTES)?;
        let table = rig.committed(D3D12_HEAP_TYPE_UPLOAD, (TABLE_MOST * 4) as u64, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let mut cpu = std::ptr::null_mut();
        // SAFETY: an upload buffer of ours, mapped for its life.
        unsafe { table.Map(0, None, Some(&mut cpu))? };
        Ok((target, table, cpu.cast()))
    })();
    let (target, table, table_cpu) = match made {
        Ok(m) => m,
        Err(e) => return out.sum(format!("S0e: FAILED: no buffers ({})", err(&e))),
    };
    let (_, buffer, cpu, len) = &imported.pieces[0];
    let u = Untile { source: (buffer.clone(), *cpu, *len), target, table, table_cpu, pipelines };
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    // Bit-exactness: (name, width, height, mips, element bytes, texels per element side).
    let cases = [
        ("32 bpp 1000x600", 1000, 600, 1, 4, 1),
        ("32 bpp 256x256, 9 mips", 256, 256, 9, 4, 1),
        ("32 bpp 4096x4096", 4096, 4096, 1, 4, 1),
        ("BC1 500x300", 500, 300, 1, 8, 4),
        ("BC1 1024x1024, 11 mips", 1024, 1024, 11, 8, 4),
    ];
    let mut exact = [(0u32, 0u32); 2];
    for (name, w, h, mips, eb, block) in cases {
        let kind = usize::from(eb == 8);
        let result = untile_case(rig, &u, &mut seed, &desc(w, h, mips, eb, block));
        exact[kind].1 += 1;
        let line = match result {
            Ok(None) => {
                exact[kind].0 += 1;
                format!("{name}: bit-exact")
            }
            Ok(Some(diff)) => format!("{name}: MISMATCH ({diff})"),
            Err(e) => format!("{name}: FAILED ({e})"),
        };
        out.say(format_args!("[e] {line}"));
        if rig.removed().is_some() {
            out.removed = rig.removed();
            return;
        }
    }
    // Throughput: ten untiles in one submission, less a submission's own cost.
    let mut speed = [None, None];
    let empty = ping(rig).and_then(|p| pings(rig, &p, 20)).map_or(0.0, |t| t.mean);
    for (kind, d) in [(0, desc(4096, 4096, 1, 4, 1)), (1, desc(8192, 8192, 1, 8, 4))] {
        let Ok(layout) = Layout::new(&d) else { continue };
        let Ok((t, width, height)) = tables(&layout, 0) else { continue };
        if layout.size > u.source.2 || t.len() > TABLE_MOST {
            continue;
        }
        u.set_tables(&t);
        let eb = d.element_bytes;
        let mut best = f64::MAX;
        for _ in 0..3 {
            let started = Instant::now();
            if rig.run(|list| u.record(list, eb, width, height, 10)).is_err() {
                break;
            }
            best = best.min(started.elapsed().as_secs_f64() * 1000.0 - empty);
        }
        if best < f64::MAX {
            let bytes = u64::from(width) * u64::from(height) * u64::from(eb) * 10;
            speed[kind] = Some((bytes as f64 / (best.max(1e-3) / 1000.0) / 1e9, bytes / 10 >> 20));
        }
    }
    let rate = |s: Option<(f64, u64)>| s.map_or("not measured".to_owned(), |(gbs, mb)| format!("{gbs:.1} GB/s ({mb} MB a pass)"));
    let all_exact = exact.iter().all(|e| e.0 == e.1 && e.1 > 0);
    let slowest = speed.iter().flatten().map(|s| s.0).fold(f64::MAX, f64::min);
    out.sum(format!(
        "S0e GPU untile, SW_64KB_D (compute, D3DCompile cs_5_1, one thread per element, offsets from Layout::offset's row and column parts), source read in place from section memory [{}; the card {}]: \
         32 bpp {}/{} cases bit-exact, BC1 {}/{} bit-exact (cases and mips in the [e] lines); throughput 32 bpp {}, BC1 {}",
        imported.way,
        if seen { "sees the pages" } else { "does NOT see them: a COPY" },
        exact[0].0,
        exact[0].1,
        exact[1].0,
        exact[1].1,
        rate(speed[0]),
        rate(speed[1])
    ));
    out.sum(format!(
        "S0e GATE (S3 needs bit-exact and >= 20 GB/s): {}",
        if !all_exact {
            "FAIL (not bit-exact)".to_owned()
        } else if slowest == f64::MAX {
            "UNKNOWN (no speed measured)".to_owned()
        } else if slowest >= 20.0 {
            format!("PASS (slowest {slowest:.1} GB/s)")
        } else {
            format!("FAIL (slowest {slowest:.1} GB/s)")
        }
    ));
    drop(u);
    drop(imported);
}

/// One texture: random bytes in place, every mip untiled on the card and
/// compared with `Layout::detile` of the same bytes. `None`: all equal.
fn untile_case(rig: &mut Rig, u: &Untile, seed: &mut u64, d: &Desc) -> Result<Option<String>, String> {
    let layout = Layout::new(d).map_err(|e| format!("{e:?}"))?;
    if layout.size > u.source.2 {
        return Err(format!("{} bytes, over the source", layout.size));
    }
    let size = layout.size as usize;
    let mut tiled = vec![0u8; size];
    for chunk in tiled.chunks_mut(8) {
        let r = xorshift(seed).to_le_bytes();
        chunk.copy_from_slice(&r[..chunk.len()]);
    }
    // SAFETY: the source view holds `layout.size` bytes and more.
    unsafe { std::ptr::copy_nonoverlapping(tiled.as_ptr(), u.source.1 as *mut u8, size) };
    let eb = d.element_bytes;
    for mip in 0..d.mips {
        let (t, width, height) = tables(&layout, mip)?;
        if t.len() > TABLE_MOST {
            return Err("tables too long".to_owned());
        }
        u.set_tables(&t);
        let pitch = (width * eb) as usize;
        rig.run(|list| u.record(list, eb, width, height, 1)).map_err(|e| err(&e))?;
        let got = rig.fetch(&u.target, 0, pitch * height as usize).map_err(|e| err(&e))?;
        let mut want = vec![0u8; pitch * height as usize];
        layout.detile(&tiled, mip, 0, &mut want, pitch, 0).map_err(|e| format!("detile: {e:?}"))?;
        if let Some(i) = (0..want.len()).find(|&i| got[i] != want[i]) {
            let (y, x) = (i / pitch, i % pitch / eb as usize);
            let wrong = (0..want.len()).filter(|&i| got[i] != want[i]).count();
            return Ok(Some(format!("mip {mip} ({width}x{height} elements): {wrong} bytes differ, the first at element ({x}, {y})")));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------- c

/// How the test reaches a heap's tiles besides the reserved buffer.
enum Side<'a> {
    /// The CPU address of the heap's first byte (a heap opened over a view).
    Cpu(usize),
    /// A buffer placed over the whole heap (the card's memory).
    Gpu(&'a ID3D12Resource),
}

impl Side<'_> {
    fn write(&self, rig: &mut Rig, offset: u64, bytes: &[u8]) -> bool {
        match self {
            // SAFETY: inside the heap's view.
            Side::Cpu(at) => unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), (*at + offset as usize) as *mut u8, bytes.len());
                true
            },
            Side::Gpu(buffer) => rig.store(buffer, offset, bytes).is_ok(),
        }
    }

    fn holds(&self, rig: &mut Rig, offset: u64, bytes: &[u8]) -> bool {
        match self {
            Side::Cpu(at) => same((*at + offset as usize) as *const u8, bytes),
            Side::Gpu(buffer) => rig.fetch(buffer, offset, bytes.len()).is_ok_and(|got| got == bytes),
        }
    }
}

/// What one heap's tile mappings did.
#[derive(Default)]
struct Mapped {
    created: String,
    reads: bool,
    writes: bool,
    /// Microseconds a single-tile call takes on the CPU, and a tile until
    /// the fence.
    per_call: f64,
    per_tile: f64,
    /// One call of 10^4 tiles: milliseconds on the CPU and until the fence.
    batch: (f64, f64),
    /// What stopped it.
    stopped: Option<String>,
}

const HEAP_TILES: u32 = 1024;
const RESERVED_TILES: u32 = 10_240;

/// Maps a reserved buffer's tiles onto `heap` and tries both ways through
/// them, then what a call costs.
fn map_tiles(rig: &mut Rig, heap: &ID3D12Heap, side: &Side<'_>, flags: D3D12_RESOURCE_FLAGS) -> Mapped {
    let mut m = Mapped::default();
    let mut reserved: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    let made = unsafe {
        rig.device.CreateReservedResource(&buffer_desc(u64::from(RESERVED_TILES) * TILE, flags), D3D12_RESOURCE_STATE_COMMON, None, &mut reserved)
    };
    let reserved = match (made, reserved) {
        (Ok(()), Some(r)) => r,
        (Err(e), _) => {
            m.created = format!("reserved buffer REFUSED ({})", err(&e));
            m.stopped = Some("no reserved buffer".to_owned());
            return m;
        }
        _ => {
            m.stopped = Some("no reserved buffer".to_owned());
            return m;
        }
    };
    m.created = "reserved buffer made".to_owned();
    let region = D3D12_TILE_REGION_SIZE { NumTiles: 1, ..Default::default() };
    let map = |q: &ID3D12CommandQueue, tiles: &[(u32, u32)]| {
        let coords: Vec<D3D12_TILED_RESOURCE_COORDINATE> = tiles.iter().map(|&(x, _)| D3D12_TILED_RESOURCE_COORDINATE { X: x, ..Default::default() }).collect();
        let sizes = vec![region; tiles.len()];
        let starts: Vec<u32> = tiles.iter().map(|t| t.1).collect();
        let counts = vec![1u32; tiles.len()];
        // SAFETY: arrays of `tiles.len()` entries each, a live heap and buffer.
        unsafe {
            q.UpdateTileMappings(
                &reserved,
                tiles.len() as u32,
                Some(coords.as_ptr()),
                Some(sizes.as_ptr()),
                heap,
                tiles.len() as u32,
                None,
                Some(starts.as_ptr()),
                Some(counts.as_ptr()),
                D3D12_TILE_MAPPING_FLAG_NONE,
            )
        };
    };
    let queue = rig.queue.clone();
    // 1. buffer tiles 0..8 onto heap tiles 7..0
    let first: Vec<(u32, u32)> = (0..8).map(|k| (k, 7 - k)).collect();
    map(&queue, &first);
    if let Err(e) = rig.settle() {
        m.stopped = Some(format!("the first mapping: {}", err(&e)));
        return m;
    }
    // 2. bytes put in heap tiles on the side show through the reserved buffer
    let pattern = |k: u32| -> Vec<u8> { (0..4096u32).map(|i| (i.wrapping_mul(13) ^ k.wrapping_mul(101)) as u8).collect() };
    let mut reads = true;
    for k in 0..8u32 {
        reads &= side.write(rig, u64::from(7 - k) * TILE, &pattern(k));
    }
    for k in 0..8u32 {
        reads &= rig.fetch(&reserved, u64::from(k) * TILE, 4096).is_ok_and(|got| got == pattern(k));
    }
    m.reads = reads;
    if let Some(why) = rig.removed() {
        m.stopped = Some(format!("reading through the mapping: {why}"));
        return m;
    }
    // 3. the card's write through the reserved buffer shows in the heap
    let new = pattern(99);
    m.writes = rig.store(&reserved, 2 * TILE + 256, &new).is_ok() && side.holds(rig, 5 * TILE + 256, &new);
    if let Some(why) = rig.removed() {
        m.stopped = Some(format!("writing through the mapping: {why}"));
        return m;
    }
    // 4. single-tile calls
    let started = Instant::now();
    for i in 0..1000u32 {
        map(&queue, &[(100 + i, (8 + i) % HEAP_TILES)]);
    }
    let cpu = started.elapsed().as_secs_f64() * 1000.0;
    match rig.settle() {
        Ok(fence) => {
            m.per_call = cpu;
            m.per_tile = cpu + fence;
        }
        Err(e) => {
            m.stopped = Some(format!("1000 single-tile calls: {}", err(&e)));
            return m;
        }
    }
    // 5. one call of 10^4 tiles, each its own region and range
    let many: Vec<(u32, u32)> = (0..10_000u32).map(|k| (k, k % HEAP_TILES)).collect();
    let started = Instant::now();
    map(&queue, &many);
    let cpu = started.elapsed().as_secs_f64() * 1000.0;
    match rig.settle() {
        Ok(fence) => m.batch = (cpu, cpu + fence),
        Err(e) => {
            m.stopped = Some(format!("a call of 10^4 tiles: {}", err(&e)));
            return m;
        }
    }
    // 6. every tile back to none
    let whole = D3D12_TILE_REGION_SIZE { NumTiles: RESERVED_TILES, ..Default::default() };
    let flag = D3D12_TILE_RANGE_FLAG_NULL;
    // SAFETY: one region and one range of ours.
    unsafe {
        queue.UpdateTileMappings(
            &reserved,
            1,
            Some(&D3D12_TILED_RESOURCE_COORDINATE::default()),
            Some(&whole),
            None,
            1,
            Some(&flag),
            None,
            Some(&RESERVED_TILES),
            D3D12_TILE_MAPPING_FLAG_NONE,
        )
    };
    if let Err(e) = rig.settle() {
        m.stopped = Some(format!("unmapping: {}", err(&e)));
    }
    m
}

fn mapped_line(what: &str, m: &Mapped) -> String {
    format!(
        "{what}: {}; the card reads the heap's bytes through the mapping {}, the heap holds the card's write through it {}; \
         1000 single-tile calls {:.1} us a call on the CPU, {:.1} us a tile until the fence; one call of 10^4 tiles {:.1} ms on the CPU, {:.1} ms until the fence{}",
        m.created,
        m.reads,
        m.writes,
        m.per_call,
        m.per_tile,
        m.batch.0,
        m.batch.1,
        m.stopped.as_ref().map(|s| format!("; STOPPED at {s}")).unwrap_or_default()
    )
}

/// (c) Tile mappings onto an ordinary heap, then onto a heap opened over a
/// section view (what the address mirror of stage 5 needs).
fn tiles(out: &mut Out, rig: &mut Rig, _: &dyn Fn() -> Option<[u64; 4]>) {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query that fills our structure.
    let _ = unsafe { rig.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) };
    if options.TiledResourcesTier.0 == 0 {
        return out.sum("S0c RESULT: the device has no tiled resources (tier 0): path B (page list) for S5".to_owned());
    }
    out.say(format_args!("[c] tiled resources tier {}", options.TiledResourcesTier.0));
    // (ii) an ordinary heap first: what a heap of the card's own does.
    let bytes = u64::from(HEAP_TILES) * TILE;
    let ordinary = (|| -> windows::core::Result<(ID3D12Heap, ID3D12Resource)> {
        let mut heap: Option<ID3D12Heap> = None;
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: bytes,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        // SAFETY: plain creation.
        unsafe { rig.device.CreateHeap(&desc, &mut heap)? };
        let heap = heap.ok_or_else(windows::core::Error::empty)?;
        let mut placed: Option<ID3D12Resource> = None;
        // SAFETY: plain creation in a live heap.
        unsafe { rig.device.CreatePlacedResource(&heap, 0, &buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut placed)? };
        Ok((heap, placed.ok_or_else(windows::core::Error::empty)?))
    })();
    let ordinary_line = match &ordinary {
        Ok((heap, placed)) => {
            let m = map_tiles(rig, heap, &Side::Gpu(placed), D3D12_RESOURCE_FLAG_NONE);
            mapped_line("an ordinary heap (the card's memory)", &m)
        }
        Err(e) => format!("an ordinary heap: none made ({})", err(e)),
    };
    out.say(format_args!("[c] {ordinary_line}"));
    out.sum(format!("S0c   {ordinary_line}"));
    drop(ordinary);
    if let Some(why) = rig.removed() {
        out.removed = Some(why.clone());
        return out.sum(format!("S0c RESULT: the device was removed by tile mappings onto an ORDINARY heap ({why}): tile mappings are unusable here; path B (page list) for S5"));
    }
    // (i) a heap opened over a view of a section: the mirror's case.
    let imported = match section_import(rig, bytes) {
        Ok(i) => i,
        Err(e) => return out.sum(format!("S0c RESULT: no heap opened over a section view ({e}): UNKNOWN")),
    };
    let seen = imported.seen(rig);
    out.say(format_args!("[c] about to map tiles onto a heap opened from an address ({}); this may remove the device", imported.way));
    let (heap, _, cpu, _) = &imported.pieces[0];
    let mut results = Vec::new();
    for (flags, name) in [(D3D12_RESOURCE_FLAG_NONE, "plain"), (D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER, "cross-adapter")] {
        let m = map_tiles(rig, heap, &Side::Cpu(*cpu), flags);
        let line = mapped_line(&format!("a heap opened over a section view [{}], {name} reserved buffer", imported.way), &m);
        out.say(format_args!("[c] {line}"));
        out.sum(format!("S0c   {line}"));
        let works = m.reads && m.writes && m.stopped.is_none();
        results.push((name, works, m));
        if works || rig.removed().is_some() {
            break;
        }
    }
    let removed = rig.removed();
    let works = results.iter().find(|r| r.1);
    out.sum(match (&removed, works) {
        (Some(why), _) => format!("S0c RESULT (R4): tile mappings onto a heap opened from an address REMOVED THE DEVICE ({why}) -> path B (page list) for S5, or a vkd3d-proton patch"),
        (None, Some((name, _, m))) => format!(
            "S0c RESULT (R4): tile mappings onto a heap opened from an address WORK ({name} reserved buffer{}): {:.1} us a tile until the fence, 10^4 tiles in one call {:.1} ms -> path A (the address mirror) is open for S5",
            if seen { "" } else { "; but the card did NOT see the section's pages: a copy" },
            m.per_tile,
            m.batch.1
        ),
        (None, None) => "S0c RESULT (R4): tile mappings onto a heap opened from an address did NOT take effect (no device removal) -> path B (page list) for S5, or a vkd3d-proton patch".to_owned(),
    });
    if let Some(why) = removed {
        out.removed = Some(why);
        // The heap and its view are left as they are: the device is gone.
        std::mem::forget(imported);
    }
}

#[cfg(test)]
mod tests {
    use windows::core::Interface;

    /// (d) and (e) on the software adapter: the card's writes are seen at
    /// the fence, and the GPU untile matches `Layout::detile` bit for bit
    /// (its speed there says nothing).
    #[test]
    fn warp_stage0_no_barrier_reads_and_the_gpu_untile_are_exact() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        if device.cast::<windows::Win32::Graphics::Direct3D12::ID3D12Device3>().is_err() {
            return;
        }
        let summary = super::run_some(&device, &|| None, &|t| matches!(t, 'd' | 'e'));
        let text = summary.join("\n");
        eprintln!("{text}");
        assert!(text.contains("0 wrong") && text.contains("PASS: the card's writes"), "{text}");
        assert!(text.contains("32 bpp 3/3 cases bit-exact, BC1 2/2 bit-exact"), "{text}");
    }
}
