//! A sampling profiler of the process's own threads, for hosts where no
//! outside tool may attach (`VICTORY_PROFILE=<start seconds>,<seconds>[,<samples a second>]`).
//!
//! A thread of ours stops each of the busiest threads for a moment, many
//! times a second, and notes where it stood: the instruction's module and,
//! in a system library, the nearest exported name below it. Under Wine a
//! thread that is inside a call into the host (a system call, a call into
//! the Vulkan driver) is seen at the thunk it went through, so the counts
//! under `ntdll.dll!Nt...` are the time the host's side and the kernel took
//! for that call, and those under `winevulkan.dll!...` the driver's.
//!
//! What it says: where threads *are*, not what they burn: a thread that
//! waits is counted at its wait (`NtWaitFor...`, `NtDelayExecution`), which
//! the report lists apart. Addresses in the runtime and the title are given
//! as offsets from their module, to be looked up outside.
//!
//! Who called: where a thread stands outside the runtime's own code, its
//! frames are walked and the return addresses into the runtime and the
//! title kept, the innermost first (the system's libraries are walked
//! through and left out). The walk is not the system's: while the thread
//! is stopped only its registers and the top of its stack are copied, into
//! memory made before (the stopped thread may hold the heap's lock or the
//! loader's, so nothing is allocated and the loader is not asked then);
//! the copy is walked once the thread runs again, by each image's own
//! unwind data ([`unwind`]). `VICTORY_PROFILE_WALK=0` looks through the
//! stack for addresses of the runtime's instead, as it was done at first:
//! cheaper, and it finds stale ones.
//!
//! `VICTORY_PROFILE_STACK=<KiB>` is how much of a stack is copied (32);
//! `VICTORY_PROFILE_GROUP=<frames>` how many frames a chain is grouped by
//! in the report (6).
//!
//! Cost while it runs, per thread and sample: the three calls that stop it,
//! ask its registers and let it go on (each a call to the host's server
//! under Wine), and one read of its stack, as deep as it is and no more
//! than what is copied; the 24 busiest threads at 200 samples a second by
//! default.

mod unwind;

use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, FreeLibrary, HANDLE, HMODULE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, CONTEXT_INTEGER_AMD64, GetThreadContext, ReadProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GetProcAddress,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, VirtualQuery,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, GetThreadTimes, OpenThread, ResumeThread,
    SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};

use unwind::{ENDS, End, Futex, Image, KEPT, Kind, NOT_SCANNED, Place, Registers, Space, Stack};

mod title;

/// The threads sampled at a time: the busiest ones.
const BUSIEST: usize = 24;

/// Lines of the report at most: calls at work with who made them, waits
/// with who waits, and for each kind of thread its waits and the addresses
/// waited on.
const UNDER: usize = 120;
const WAITING: usize = 160;
const WAITS_OF_A_KIND: usize = 16;
const ADDRESSES_OF_A_KIND: usize = 8;

struct Asked {
    start: Duration,
    length: Duration,
    rate: u32,
    /// Frames walked, or the stack only looked through.
    walk: bool,
    /// The bytes of a stack copied at most.
    stack: usize,
    /// The frames chains are grouped by in the report.
    group: usize,
}

fn asked() -> Option<Asked> {
    let text = std::env::var("VICTORY_PROFILE").ok()?;
    let mut parts = text.split(',').map(|p| p.trim().parse::<f64>().ok());
    let start = parts.next()??;
    let length = parts.next().flatten().unwrap_or(20.0);
    let rate = parts.next().flatten().unwrap_or(200.0);
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<usize>().ok());
    (start >= 0.0 && length > 0.0 && (1.0..=2000.0).contains(&rate)).then(|| Asked {
        start: Duration::from_secs_f64(start),
        length: Duration::from_secs_f64(length),
        rate: rate as u32,
        walk: number("VICTORY_PROFILE_WALK") != Some(0),
        stack: number("VICTORY_PROFILE_STACK").unwrap_or(32).clamp(4, 1024) * 1024,
        group: number("VICTORY_PROFILE_GROUP").unwrap_or(6).clamp(1, KEPT),
    })
}

/// Whether samples inside the runtime's own code have their frames walked
/// too (`VICTORY_PROFILE_OWN=1`; off by default: only the instruction is
/// noted), for the report's `inclusive` lines: each function of the
/// runtime's with the samples that stood in it or under it (by the return
/// addresses, which a symbol script can name; sum them by name). Each such sample
/// costs a copy of the stack more.
fn own_walked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PROFILE_OWN").is_some_and(|v| v == "1"))
}

/// Starts the profiler's thread, if one is asked for. Once.
pub(crate) fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(asked) = asked() else { return };
        tracing::info!(
            start_s = asked.start.as_secs_f64(),
            seconds = asked.length.as_secs_f64(),
            rate = asked.rate,
            walk = asked.walk,
            "profile: asked for (VICTORY_PROFILE)"
        );
        let _ = std::thread::Builder::new().name("victory-profile".into()).spawn(move || {
            std::thread::sleep(asked.start);
            run(&asked);
        });
    });
}

struct Thread {
    id: u32,
    handle: HANDLE,
    name: String,
    /// Processor time when last looked at, in 100 ns: user, kernel.
    times: (u64, u64),
    /// And what it used over the whole run.
    used: (u64, u64),
    /// In the last look's interval.
    lately: u64,
    /// Where the system keeps what it knows of the thread (the bounds of
    /// its stack among it), or 0.
    block: u64,
    /// The top of its stack when last asked, or 0.
    top: u64,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// What the system knows of a thread, `(thread, which, out, its length,
    /// length written out)`: an NTSTATUS.
    fn NtQueryInformationThread(thread: HANDLE, class: i32, out: *mut std::ffi::c_void, len: u32, returned: *mut u32) -> i32;
}

/// Where the system's block of a thread is, or 0.
fn block_of(handle: HANDLE) -> u64 {
    /// The basic information of a thread (class 0).
    #[repr(C)]
    struct Basic {
        _exit: i32,
        block: u64,
        _client: [u64; 2],
        _affinity: u64,
        _priority: [i32; 2],
    }
    let mut basic = Basic { _exit: 0, block: 0, _client: [0; 2], _affinity: 0, _priority: [0; 2] };
    // SAFETY: a thread handle that may be asked, and the structure the
    // system writes for this class, with its size.
    let status = unsafe {
        NtQueryInformationThread(handle, 0, (&raw mut basic).cast(), size_of::<Basic>() as u32, std::ptr::null_mut())
    };
    if status >= 0 { basic.block } else { 0 }
}

fn ticks(f: FILETIME) -> u64 {
    u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)
}

fn times(handle: HANDLE) -> Option<(u64, u64)> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: a thread handle of ours and four writable FILETIMEs.
    let ok = unsafe { GetThreadTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    (ok != 0).then(|| (ticks(user), ticks(kernel)))
}

fn name_of(handle: HANDLE, id: u32) -> String {
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: a thread handle; the system allocates the text, freed below.
    let named = unsafe { GetThreadDescription(handle, &mut text) } >= 0 && !text.is_null();
    if !named {
        return format!("thread {id}");
    }
    // SAFETY: a NUL-terminated text of the system's.
    let name = unsafe {
        let len = (0..256).take_while(|&i| *text.add(i) != 0).count();
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        name
    };
    if name.is_empty() { format!("thread {id}") } else { name }
}

/// Opens the process's threads not open yet (not this one).
fn threads(known: &mut Vec<Thread>) {
    // SAFETY: plain queries; the snapshot's handle is closed below.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return;
        }
        let (process, own) = (GetCurrentProcessId(), GetCurrentThreadId());
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            let id = entry.th32ThreadID;
            if entry.th32OwnerProcessID == process && id != own && !known.iter().any(|t| t.id == id) {
                let handle = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, id);
                if !handle.is_null() {
                    let name = name_of(handle, id);
                    let times = times(handle).unwrap_or_default();
                    known.push(Thread { id, handle, name, times, used: (0, 0), lately: 0, block: block_of(handle), top: 0 });
                }
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
}

/// The runtime's own code: where its image's first section (the code) lies.
fn own_code() -> (u64, u64) {
    static CODE: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    *CODE.get_or_init(|| {
        // SAFETY: the process's own image and its headers.
        unsafe {
            let base = GetModuleHandleW(std::ptr::null()) as u64;
            let dword = |at: u64| (at as *const u32).read_unaligned();
            let nt = base + u64::from(dword(base + 0x3C));
            let optional = u64::from((nt as *const u16).add(10).read_unaligned());
            let section = nt + 0x18 + optional;
            let (size, at) = (dword(section + 8), dword(section + 12));
            (base + u64::from(at), base + u64::from(at) + u64::from(size))
        }
    })
}

/// Where a thread was found: the instruction it stood at, and who called.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Seen {
    rip: u64,
    /// The return addresses into the runtime's code and the title's above
    /// it, the innermost first; 0 past the last.
    chain: [u64; KEPT],
    /// The first of them that a scan of the stack found where a frame
    /// could not be undone, or [`NOT_SCANNED`].
    scanned_from: u8,
    /// The address it waits on, where it waits on one and that was found.
    futex: u64,
}

/// Where a thread stands now, if it can be stopped and asked; and, where
/// that is outside the runtime's own code, the nearest values on its stack
/// that point into it (the calls of ours it stands under, most likely: the
/// stack is not walked here, only looked through).
fn where_is(handle: HANDLE) -> Option<Seen> {
    let (from, to) = own_code();
    // SAFETY: a thread handle with the rights for both; the context is the
    // system's aligned structure, zeroed; the stack is read through the
    // system, which fails instead of faulting.
    unsafe {
        if SuspendThread(handle) == u32::MAX {
            return None;
        }
        let mut context = Aligned(std::mem::zeroed());
        context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
        let ok = GetThreadContext(handle, &mut context.0) != 0;
        let mut seen = Seen { rip: context.0.Rip, chain: [0; KEPT], scanned_from: NOT_SCANNED, futex: 0 };
        if ok && !(from..to).contains(&context.0.Rip) {
            let mut stack = [0u64; 384];
            let mut read = 0usize;
            ReadProcessMemory(
                GetCurrentProcess(),
                context.0.Rsp as *const _,
                stack.as_mut_ptr().cast(),
                size_of_val(&stack),
                &mut read,
            );
            // (The nearest four, one after the other: the first is often
            // a function of the standard library's.)
            let found = stack[..read / 8].iter().filter(|v| (from..to).contains(v));
            let mut k = 0;
            for &value in found {
                if k < 4 && (k == 0 || seen.chain[k - 1] != value) {
                    seen.chain[k] = value;
                    k += 1;
                }
            }
        }
        ResumeThread(handle);
        ok.then_some(seen)
    }
}

/// The registers of a thread as the system writes them, at the alignment
/// it asks for (the structure as declared has less).
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// What is copied of a thread while it is stopped. Made before any thread
/// is stopped: the stopped one may hold the heap's lock.
struct Copied {
    context: Box<Aligned>,
    stack: Vec<u8>,
    /// The bytes of `stack` that were read, from the stack pointer up.
    read: usize,
    /// Whether they reach the stack's top.
    whole: bool,
}

/// Reads memory of the process through the system, which fails where there
/// is none instead of faulting.
fn read(at: u64, into: &mut [u8]) -> bool {
    let mut done = 0usize;
    // SAFETY: the destination is writable for its length; the system checks
    // the source.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, into.as_mut_ptr().cast(), into.len(), &mut done) };
    ok != 0 && done == into.len()
}

/// Further above a stack pointer than this, a stack's top is another
/// stack's.
const FAR: u64 = 1 << 30;

/// Copies the top of a stopped thread's stack: from its stack pointer to
/// the stack's top as the system knows it, or as much as there is room for.
fn copy_stack(thread: &mut Thread, into: &mut Copied) {
    let rsp = into.context.0.Rsp;
    let room = into.stack.len() as u64;
    // The top is asked once and kept: it changes only where a thread goes
    // from one stack to another (a fiber), which shows in the stack pointer
    // or in a read that fails.
    let mut asked = false;
    loop {
        if rsp < thread.top && thread.top - rsp <= FAR {
            let n = (thread.top - rsp).min(room);
            if read(rsp, &mut into.stack[..n as usize]) {
                (into.read, into.whole) = (n as usize, n == thread.top - rsp);
                return;
            }
        }
        if asked {
            break;
        }
        let mut top = [0u8; 8];
        thread.top = if thread.block != 0 && read(thread.block + 8, &mut top) { u64::from_le_bytes(top) } else { 0 };
        asked = true;
    }
    // A stack the system does not know of: what is left of its page.
    let n = (rsp | 0xFFF).wrapping_add(1).wrapping_sub(rsp).min(room) as usize;
    if read(rsp, &mut into.stack[..n]) {
        into.read = n;
    }
}

/// Stops a thread for as long as it takes to copy its registers and, where
/// it stands outside the runtime's own code, the top of its stack. Between
/// the stop and the go nothing is allocated and no lock of the process's
/// is taken: the thread may hold any.
fn copy_of(thread: &mut Thread, into: &mut Copied) -> bool {
    let (from, to) = if own_walked() { (0, 0) } else { own_code() };
    // SAFETY: a thread handle with the rights for all three; the context is
    // the system's structure at its alignment; the stack is read through
    // the system.
    unsafe {
        if SuspendThread(thread.handle) == u32::MAX {
            return false;
        }
        into.context.0.ContextFlags = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64;
        let ok = GetThreadContext(thread.handle, &mut into.context.0) != 0;
        (into.read, into.whole) = (0, false);
        if ok && !(from..to).contains(&into.context.0.Rip) {
            copy_stack(thread, into);
        }
        ResumeThread(thread.handle);
        ok
    }
}

/// Where a thread stands now, with its frames walked on a copy of its
/// stack once it runs again. `ends` counts how the walks ended.
fn walked(
    thread: &mut Thread,
    copy: &mut Copied,
    images: &mut Images,
    wait: Option<&Range<u64>>,
    ends: &mut [u64; ENDS],
) -> Option<Seen> {
    if !copy_of(thread, copy) {
        return None;
    }
    let c = &copy.context.0;
    let mut seen = Seen { rip: c.Rip, chain: [0; KEPT], scanned_from: NOT_SCANNED, futex: 0 };
    let (from, to) = own_code();
    if (from..to).contains(&c.Rip) && !own_walked() {
        return Some(seen);
    }
    let registers = Registers::new(
        c.Rip,
        [c.Rax, c.Rcx, c.Rdx, c.Rbx, c.Rsp, c.Rbp, c.Rsi, c.Rdi, c.R8, c.R9, c.R10, c.R11, c.R12, c.R13, c.R14, c.R15],
    );
    let stack = Stack { from: c.Rsp, bytes: &copy.stack[..copy.read] };
    let futex = wait.map(|code| Futex { code: code.clone(), thread: thread.id });
    let found = unwind::walk(images, registers, &stack, copy.whole, futex.as_ref());
    ends[found.end as usize] += 1;
    (seen.chain, seen.scanned_from, seen.futex) = (found.frames, found.scanned_from, found.futex);
    Some(seen)
}

/// An image whose unwind data the walks read.
struct Loaded {
    image: Image,
    kind: Kind,
    /// The loader's count on it, held until the profile ends so that its
    /// tables stay mapped.
    held: HMODULE,
}

/// The images walks have come through, looked up as they are met (never
/// while a thread is stopped: the loader is asked).
struct Images {
    own: u64,
    loaded: Vec<Loaded>,
    /// Memory that is no image's: from, to, and whether code may run there.
    /// Forgotten every second, since such memory comes and goes.
    bare: Vec<(u64, u64, bool)>,
}

/// The path of a loaded module's file, in lower case.
fn path_of(module: HMODULE) -> String {
    let mut path = [0u16; 520];
    // SAFETY: a module's handle and a buffer of the length given.
    let n = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    String::from_utf16_lossy(&path[..n.min(path.len())]).to_ascii_lowercase()
}

impl Images {
    fn new() -> Images {
        // SAFETY: the process's own image.
        let own = unsafe { GetModuleHandleW(std::ptr::null()) } as u64;
        let mut images = Images { own, loaded: Vec::new(), bare: Vec::new() };
        images.look(own);
        images
    }

    /// Looks at the memory at `address`: an image the loader knows is taken
    /// in, and its place among `loaded` returned; other memory is noted.
    fn look(&mut self, address: u64) -> Option<usize> {
        // SAFETY: plain queries of the address space and of the loader; an
        // image's memory stays mapped while the loader's count on it, taken
        // here, is held.
        unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            if VirtualQuery(address as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) == 0 {
                return None;
            }
            let committed = info.State == MEM_COMMIT;
            if committed && info.Type == MEM_IMAGE && !info.AllocationBase.is_null() {
                let base = info.AllocationBase;
                let mut held: HMODULE = std::ptr::null_mut();
                if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, base.cast(), &mut held) != 0 && !held.is_null() {
                    if held == base
                        && let Some(image) = Image::mapped(base.cast::<u8>()).filter(|i| i.contains(address))
                    {
                        let kind = if base as u64 == self.own {
                            Kind::Own
                        } else if path_of(held).contains("\\windows\\") {
                            Kind::System
                        } else {
                            Kind::Other
                        };
                        self.loaded.push(Loaded { image, kind, held });
                        return Some(self.loaded.len() - 1);
                    }
                    FreeLibrary(held);
                }
            }
            let runs = committed
                && info.Protect & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) != 0;
            let from = info.BaseAddress as u64;
            if self.bare.len() >= 64 {
                self.bare.clear();
            }
            self.bare.push((from, from + info.RegionSize as u64, runs));
            None
        }
    }

    /// Gives the images back to the loader.
    fn release(self) {
        for loaded in self.loaded {
            // SAFETY: a count taken in `look`, given back once; the image is
            // dropped with it.
            unsafe { FreeLibrary(loaded.held) };
        }
    }
}

impl Space for Images {
    fn place(&mut self, address: u64) -> Place<'_> {
        // (No address of the process's at all: nothing to ask the system.)
        if !(0x1_0000..0x7FFF_FFFF_0000).contains(&address) {
            return Place::Nothing;
        }
        let within = |bare: &&(u64, u64, bool)| (bare.0..bare.1).contains(&address);
        let known = self.loaded.iter().position(|l| l.image.contains(address));
        if known.is_none()
            && let Some(bare) = self.bare.iter().find(within)
        {
            return if bare.2 { Place::Code } else { Place::Nothing };
        }
        match known.or_else(|| self.look(address)) {
            Some(i) => Place::Image(&self.loaded[i].image, self.loaded[i].kind),
            None if self.bare.last().filter(within).is_some_and(|bare| bare.2) => Place::Code,
            None => Place::Nothing,
        }
    }

    fn own(&self) -> Option<&Image> {
        self.loaded.iter().find(|l| l.kind == Kind::Own).map(|l| &l.image)
    }
}

/// The code of the host's function that waits on an address (what the
/// standard library's locks and its parked threads wait in), for
/// [`unwind::walk`] to look for the address in its frame.
fn waits_on_address(images: &mut Images) -> Option<Range<u64>> {
    let library: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    // SAFETY: names that end in a NUL; the library is never unloaded.
    let function = unsafe { GetProcAddress(GetModuleHandleW(library.as_ptr()), c"RtlWaitOnAddress".as_ptr().cast()) }?;
    let function = function as usize as u64;
    match images.place(function) {
        Place::Image(image, _) => image.function_at(function),
        _ => None,
    }
}

/// A loaded module: where it is, its file's name, and its exported names
/// by their place.
struct Module {
    base: u64,
    name: String,
    exports: Vec<(u32, String)>,
}

fn module_at(address: u64) -> Option<Module> {
    // SAFETY: a plain query of the address space; the headers of an image
    // mapping are there to read.
    unsafe {
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        if VirtualQuery(address as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) == 0
            || info.Type != MEM_IMAGE
            || info.AllocationBase.is_null()
        {
            return None;
        }
        let base = info.AllocationBase as u64;
        let path = path_of(info.AllocationBase.cast());
        let name = path.rsplit(['\\', '/']).next().unwrap_or("").to_owned();
        let name = if name.is_empty() { format!("image {base:#x}") } else { name };
        Some(Module { base, name, exports: exports(base).unwrap_or_default() })
    }
}

/// The named exports of the image at `base`, by their place.
///
/// # Safety
/// `base` is a mapped image's.
unsafe fn exports(base: u64) -> Option<Vec<(u32, String)>> {
    // SAFETY: the caller's; every offset read lies in the image's headers
    // or its export directory.
    unsafe {
        let at = |rva: u32| (base + u64::from(rva)) as *const u8;
        let dword = |rva: u32| at(rva).cast::<u32>().read_unaligned();
        if at(0).cast::<u16>().read_unaligned() != 0x5A4D {
            return None;
        }
        let nt = dword(0x3C);
        if dword(nt) != 0x4550 || at(nt + 0x18).cast::<u16>().read_unaligned() != 0x20B {
            return None;
        }
        let (directory, size) = (dword(nt + 0x18 + 0x70), dword(nt + 0x18 + 0x74));
        if directory == 0 || size < 40 {
            return None;
        }
        let names = dword(directory + 0x18).min(65536);
        let (functions, name_rvas, ordinals) = (dword(directory + 0x1C), dword(directory + 0x20), dword(directory + 0x24));
        let mut found = Vec::with_capacity(names as usize);
        for i in 0..names {
            let ordinal = u32::from(at(ordinals + i * 2).cast::<u16>().read_unaligned());
            let place = dword(functions + ordinal * 4);
            // (A forwarder points into the directory itself.)
            if place == 0 || (directory..directory + size).contains(&place) {
                continue;
            }
            let text = at(dword(name_rvas + i * 4));
            let len = (0..128).take_while(|&k| *text.add(k) != 0).count();
            found.push((place, String::from_utf8_lossy(std::slice::from_raw_parts(text, len)).into_owned()));
        }
        found.sort_unstable();
        Some(found)
    }
}

/// Calls a thread stands in while it waits or sleeps.
fn waits(symbol: &str) -> bool {
    ["WaitFor", "DelayExecution", "RemoveIoCompletion", "SignalAndWait", "YieldExecution", "UserGetMessage", "UserMsgWait", "RtlWaitOnAddress"]
        .iter()
        .any(|w| symbol.contains(w))
}

fn run(asked: &Asked) {
    let period = Duration::from_secs_f64(1.0 / f64::from(asked.rate));
    let mut known: Vec<Thread> = Vec::new();
    // (thread's place in `known`, where it was found) -> samples
    let mut samples: HashMap<(usize, Seen), u32> = HashMap::new();
    let mut busiest: Vec<usize> = Vec::new();
    let mut images = asked.walk.then(Images::new);
    let wait = images.as_mut().and_then(waits_on_address);
    // SAFETY: all zeroes are registers like any.
    let mut copy = Copied { context: Box::new(Aligned(unsafe { std::mem::zeroed() })), stack: vec![0; asked.stack], read: 0, whole: false };
    let mut ends = [0u64; ENDS];
    let began = Instant::now();
    let mut looked = None::<Instant>;
    let (mut taken, mut missed) = (0u64, 0u64);
    tracing::info!("profile: begins");
    while began.elapsed() < asked.length {
        let tick = Instant::now();
        // Once a second: the threads there are, and which were busy.
        if looked.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            threads(&mut known);
            for t in &mut known {
                if let Some(now) = times(t.handle) {
                    let (user, kernel) = (now.0.saturating_sub(t.times.0), now.1.saturating_sub(t.times.1));
                    t.lately = user + kernel;
                    if looked.is_some() {
                        t.used = (t.used.0 + user, t.used.1 + kernel);
                    }
                    t.times = now;
                }
            }
            let mut order: Vec<usize> = (0..known.len()).collect();
            order.sort_unstable_by_key(|&i| std::cmp::Reverse(known[i].lately));
            order.truncate(BUSIEST);
            busiest = order;
            if let Some(images) = &mut images {
                images.bare.clear();
            }
            looked = Some(Instant::now());
        }
        for &i in &busiest {
            let seen = match &mut images {
                Some(images) => walked(&mut known[i], &mut copy, images, wait.as_ref(), &mut ends),
                None => where_is(known[i].handle),
            };
            match seen {
                Some(seen) => {
                    *samples.entry((i, seen)).or_default() += 1;
                    taken += 1;
                }
                None => missed += 1,
            }
        }
        if let Some(left) = period.checked_sub(tick.elapsed()) {
            std::thread::sleep(left);
        }
    }
    let seconds = began.elapsed().as_secs_f64();
    report(&known, &samples, seconds, (taken, missed), asked, &ends);
    if let Some(images) = images {
        images.release();
    }
    for t in &known {
        // SAFETY: handles opened above, closed once.
        unsafe { CloseHandle(t.handle) };
    }
}

/// The modules the report's addresses lie in, looked up as they come.
struct Modules {
    list: Vec<Module>,
    /// The runtime's own image.
    own: u64,
    /// The frames named already.
    frames: HashMap<u64, String>,
}

impl Modules {
    fn at(&mut self, address: u64) -> Option<&Module> {
        let base = module_base(address)?;
        let found = match self.list.iter().position(|m| m.base == base) {
            Some(found) => found,
            None => {
                self.list.push(module_at(address)?);
                self.list.len() - 1
            }
        };
        Some(&self.list[found])
    }

    /// The module an instruction lies in, its name there, and whether that
    /// is an exported name (else an offset).
    fn place(&mut self, rip: u64) -> (String, String, bool) {
        let Some(m) = self.at(rip) else {
            return ("(no image)".to_owned(), String::new(), false);
        };
        let rva = (rip - m.base) as u32;
        // A name only where the library has many and one is near.
        let near = (m.exports.len() >= 64)
            .then(|| m.exports.partition_point(|e| e.0 <= rva).checked_sub(1).map(|i| &m.exports[i]))
            .flatten()
            .filter(|e| rva - e.0 < 0x4000);
        match near {
            Some(e) => (m.name.clone(), e.1.clone(), true),
            None => (m.name.clone(), format!("+{rva:#x}"), false),
        }
    }

    /// An address of a chain, as an offset from its module: the runtime's
    /// under the name the report always gave it, which is looked up outside.
    fn frame(&mut self, address: u64) -> String {
        if let Some(text) = self.frames.get(&address) {
            return text.clone();
        }
        let own = self.own;
        let text = match self.at(address) {
            Some(m) if m.base == own => format!("victory.exe!+{:#x}", address - m.base),
            Some(m) => format!("{}!+{:#x}", m.name, address - m.base),
            None => format!("{address:#x}"),
        };
        self.frames.insert(address, text.clone());
        text
    }
}

/// The frames of a chain from the `first` on, the innermost first, with a
/// mark before the one from which they are a scan's and not a walk's.
fn joined(frames: &[String], first: usize, scanned_from: usize) -> String {
    let mut text = String::new();
    for (i, frame) in frames.iter().enumerate() {
        if i > 0 {
            text.push_str(" <- ");
        }
        if first + i == scanned_from {
            text.push_str("(scan) <- ");
        }
        text.push_str(frame);
    }
    text
}

/// A chain as the report counts it: by its first frames.
#[derive(Default)]
struct Site {
    samples: u64,
    /// How the chain goes on past the frames it is counted by.
    rests: HashMap<String, u64>,
    /// The threads found there.
    threads: Vec<usize>,
}

impl Site {
    fn add(&mut self, samples: u64, rest: &str, thread: usize) {
        self.samples += samples;
        *self.rests.entry(rest.to_owned()).or_default() += samples;
        if !self.threads.contains(&thread) {
            self.threads.push(thread);
        }
    }

    /// The commonest way the chain goes on, in brackets, with its share
    /// where there are others.
    fn rest(&self) -> String {
        let Some((rest, n)) = self.rests.iter().max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))) else {
            return String::new();
        };
        if rest.is_empty() {
            String::new()
        } else if *n == self.samples {
            format!(" <- [{rest}]")
        } else {
            format!(" <- [{rest} in {:.0}%]", *n as f64 * 100.0 / self.samples.max(1) as f64)
        }
    }
}

/// The commonest first.
fn sites(map: HashMap<String, Site>) -> Vec<(String, Site)> {
    let mut v: Vec<(String, Site)> = map.into_iter().collect();
    v.sort_unstable_by(|a, b| b.1.samples.cmp(&a.1.samples).then_with(|| a.0.cmp(&b.0)));
    v
}

/// The threads of one kind: of one name but for the digits it ends in.
#[derive(Default)]
struct OfAKind {
    samples: u64,
    waiting: u64,
    threads: Vec<usize>,
    /// Its waits, by the call waited in and the chain above it.
    waits: HashMap<String, Site>,
    /// The addresses its waits on an address wait on, each with its wait.
    addresses: HashMap<String, Site>,
}

fn report(
    known: &[Thread],
    samples: &HashMap<(usize, Seen), u32>,
    seconds: f64,
    (taken, missed): (u64, u64),
    asked: &Asked,
    ends: &[u64; ENDS],
) {
    // SAFETY: the process's own image.
    let own = unsafe { GetModuleHandleW(std::ptr::null()) } as u64;
    let mut modules = Modules { list: Vec::new(), own, frames: HashMap::new() };
    let mut by_module: HashMap<String, (u64, u64)> = HashMap::new();
    let mut by_symbol: HashMap<String, u64> = HashMap::new();
    let mut by_offset: HashMap<String, u64> = HashMap::new();
    let mut by_thread: HashMap<usize, (u64, HashMap<String, u64>)> = HashMap::new();
    // A named call, the kind of thread, and the calls of ours it was made
    // under: at work, and in waits.
    let mut by_caller: [HashMap<String, Site>; 2] = [HashMap::new(), HashMap::new()];
    let mut by_kind: HashMap<String, OfAKind> = HashMap::new();
    // Waits on an address: all, and those whose address was found.
    let mut on_an_address = (0u64, 0u64);
    // With `VICTORY_PROFILE_OWN=1`: per place of the runtime's (the
    // instruction, or a return address into it), the samples at work that
    // stood in it or under it, once each; by kind of thread.
    let mut inclusive: HashMap<(String, u64), u64> = HashMap::new();
    for (&(thread, seen), &n) in samples {
        let n = u64::from(n);
        if own_walked() && (own..own.saturating_add(0x1000_0000)).contains(&seen.rip) && module_base(seen.rip) == Some(own) {
            let kind = known[thread].name.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
            let mut places: Vec<u64> = std::iter::once(seen.rip).chain(seen.chain.iter().copied().take_while(|a| *a != 0)).collect();
            places.sort_unstable();
            places.dedup();
            for place in places.into_iter().filter(|&a| module_base(a) == Some(own)) {
                *inclusive.entry((kind.clone(), place)).or_default() += n;
            }
        }
        let (module, symbol, named) = modules.place(seen.rip);
        let waiting = named && waits(&symbol);
        let entry = by_module.entry(module.clone()).or_default();
        if waiting {
            entry.1 += n;
        } else {
            entry.0 += n;
        }
        let kind = known[thread].name.trim_end_matches(|c: char| c.is_ascii_digit());
        let of_kind = by_kind.entry(kind.to_owned()).or_default();
        of_kind.samples += n;
        if !of_kind.threads.contains(&thread) {
            of_kind.threads.push(thread);
        }
        let key = format!("{module}!{symbol}");
        if named {
            *by_symbol.entry(key.clone()).or_default() += n;
            let frames: Vec<String> = seen.chain.iter().take_while(|a| **a != 0).map(|a| modules.frame(*a)).collect();
            let cut = asked.group.min(frames.len());
            let scanned_from = usize::from(seen.scanned_from);
            let (site, rest) = (joined(&frames[..cut], 0, scanned_from), joined(&frames[cut..], cut, scanned_from));
            if !frames.is_empty() {
                let caller = format!("{symbol} [{kind}] <- {site}");
                by_caller[usize::from(waiting)].entry(caller).or_default().add(n, &rest, thread);
            }
            if waiting {
                of_kind.waiting += n;
                let wait = if frames.is_empty() { format!("{symbol} <- (no frame of ours)") } else { format!("{symbol} <- {site}") };
                if symbol.contains("WaitForAlertByThreadId") {
                    on_an_address.0 += n;
                }
                if seen.futex != 0 {
                    on_an_address.1 += n;
                    let address = format!("{} under {wait}", modules.frame(seen.futex));
                    of_kind.addresses.entry(address).or_default().add(n, "", thread);
                }
                of_kind.waits.entry(wait).or_default().add(n, &rest, thread);
            }
        } else {
            *by_offset.entry(key.clone()).or_default() += n;
        }
        let of = by_thread.entry(thread).or_default();
        of.0 += n;
        // (Per thread: the module alone where there is no name.)
        *of.1.entry(if named { key } else { module }).or_default() += n;
    }
    let all = taken.max(1) as f64;
    tracing::info!(
        "profile: {seconds:.1} s, {taken} samples of the {BUSIEST} busiest threads ({missed} not taken); a sample is one thread found at one place"
    );
    if asked.walk {
        let walks = ends.iter().sum::<u64>();
        let share = |end: End| ends[end as usize] as f64 * 100.0 / walks.max(1) as f64;
        tracing::info!(
            "profile: walked {walks} stacks, each on a copy of {} KiB at most: {:.1}% to the thread's first frame, {:.1}% to {KEPT} frames kept, {:.1}% to the copy's end, {:.1}% to a frame that could not be undone and by a scan from there (the frames after `(scan)`), {:.1}% lost there; chains are counted by their first {} frames, with the commonest way on in brackets",
            asked.stack / 1024,
            share(End::Start),
            share(End::Full),
            share(End::Copied),
            share(End::Scanned),
            share(End::Lost),
            asked.group
        );
        tracing::info!(
            "profile: waits on an address: {} samples, the address found for {} of them",
            on_an_address.0,
            on_an_address.1
        );
    } else {
        tracing::info!("profile: stacks looked through for the runtime's addresses, not walked (VICTORY_PROFILE_WALK=0)");
    }
    let sorted = |map: HashMap<String, u64>| {
        let mut v: Vec<(String, u64)> = map.into_iter().collect();
        v.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    };
    let mut modules_sorted: Vec<(String, (u64, u64))> = by_module.into_iter().collect();
    modules_sorted.sort_unstable_by_key(|m| std::cmp::Reverse(m.1.0 + m.1.1));
    for (module, (working, waiting)) in modules_sorted.iter().take(24) {
        tracing::info!(
            "profile: module {module}: {:.1}% at work, {:.1}% in waits",
            *working as f64 * 100.0 / all,
            *waiting as f64 * 100.0 / all
        );
    }
    for (symbol, n) in sorted(by_symbol).into_iter().take(40) {
        tracing::info!("profile: call {symbol}: {:.2}%", n as f64 * 100.0 / all);
    }
    let [working, waiting] = by_caller;
    for (caller, site) in sites(working).into_iter().take(UNDER) {
        tracing::info!("profile: under {caller}{}: {:.2}%", site.rest(), site.samples as f64 * 100.0 / all);
    }
    for (caller, site) in sites(waiting).into_iter().take(WAITING) {
        tracing::info!("profile: waiting {caller}{}: {:.2}%", site.rest(), site.samples as f64 * 100.0 / all);
    }
    for (offset, n) in sorted(by_offset).into_iter().take(60) {
        tracing::info!("profile: place {offset}: {:.2}%", n as f64 * 100.0 / all);
    }
    if own_walked() {
        let mut places: Vec<((String, u64), u64)> = inclusive.into_iter().collect();
        places.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        for ((kind, place), n) in places.into_iter().take(400) {
            tracing::info!("profile: inclusive [{kind}] {}: {:.3}%", modules.frame(place), n as f64 * 100.0 / all);
        }
    }
    // Each kind of thread: what it waits in, as shares of its own samples.
    let mut kinds: Vec<(String, OfAKind)> = by_kind.into_iter().collect();
    kinds.sort_unstable_by(|a, b| b.1.samples.cmp(&a.1.samples).then_with(|| a.0.cmp(&b.0)));
    for (kind, of_kind) in kinds {
        let its = of_kind.samples.max(1) as f64;
        tracing::info!(
            "profile: kind [{kind}]: {} threads, {} samples, {:.1}% of them in waits",
            of_kind.threads.len(),
            of_kind.samples,
            of_kind.waiting as f64 * 100.0 / its
        );
        for (wait, site) in sites(of_kind.waits).into_iter().take(WAITS_OF_A_KIND) {
            tracing::info!(
                "profile: wait [{kind}] {wait}{}: {:.2}% ({} threads)",
                site.rest(),
                site.samples as f64 * 100.0 / its,
                site.threads.len()
            );
        }
        for (address, site) in sites(of_kind.addresses).into_iter().take(ADDRESSES_OF_A_KIND) {
            tracing::info!(
                "profile: futex [{kind}] {address}: {:.2}% ({} threads)",
                site.samples as f64 * 100.0 / its,
                site.threads.len()
            );
        }
    }
    let mut threads: Vec<(usize, (u64, HashMap<String, u64>))> = by_thread.into_iter().collect();
    threads.sort_unstable_by_key(|t| std::cmp::Reverse(t.1.0));
    for (i, (n, places)) in threads.into_iter().take(BUSIEST) {
        let t = &known[i];
        let top: Vec<String> = sorted(places)
            .into_iter()
            .take(8)
            .map(|(place, k)| format!("{place} {:.0}%", k as f64 * 100.0 / n.max(1) as f64))
            .collect();
        tracing::info!(
            "profile: thread {} ({}): {n} samples; processor {:.0}% user {:.0}% kernel of one core; {}",
            t.name,
            t.id,
            t.used.0 as f64 / 1e5 / seconds,
            t.used.1 as f64 / 1e5 / seconds,
            top.join(", ")
        );
    }
    title::report(known, samples, seconds, &mut modules);
    tracing::info!("profile: ends");
}

/// The base of the image `address` lies in, if it lies in one.
fn module_base(address: u64) -> Option<u64> {
    // SAFETY: a plain query of the address space.
    unsafe {
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        (VirtualQuery(address as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) != 0 && info.Type == MEM_IMAGE)
            .then_some(info.AllocationBase as u64)
    }
}
