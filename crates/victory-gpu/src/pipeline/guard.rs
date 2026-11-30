//! A fault inside the host driver while it makes a pipeline costs that
//! pipeline, not the run.
//!
//! On Windows the driver's shader compiler runs in our process, under
//! `CreateComputePipelineState` and the like. A fault in it (a null read in
//! AMD's `amdxc64.dll` on one of the title's compute programs ended every
//! run of one user 1.6 s after the start, always at the same place) is an
//! exception nobody handles: the process ends. [`call`] runs such a call
//! inside a structured exception frame of ours, the same thing as C's
//! `__try { } __except (filter) { }`: the system unwinds the driver's and
//! D3D12's frames above it (so what they held is let go, as far as they
//! release it when unwound) and the call comes back as a [`Fault`]. The
//! pipeline is then a refused one: its draws and dispatches are dropped, the
//! worker goes on with the next.
//!
//! What crashed the driver is remembered ([`remember`]): the shaders are
//! saved beside the pipeline library (`driver-faults/`), and the pipeline is
//! listed in `driver-faults.txt` with the driver's version, so later runs do
//! not hand it to the driver again ([`known`]) until the driver changes or
//! the file is deleted. A driver that faulted once may not be in a state to
//! be trusted; the fewer faults a run survives, the better.
//!
//! Under Wine the driver runs behind a Unix call and its fault never reaches
//! a handler: see [`super::wine`].
//!
//! `VICTORY_DRIVER_GUARD=0`: no frame, no list; a fault ends the run as
//! before (its crash report names the pipeline, see [`doing`]).

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use super::Shader;

/// Whether the guard is on (`VICTORY_DRIVER_GUARD=0`: off).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DRIVER_GUARD").is_none_or(|v| v != "0"))
}

/// An exception the driver raised and nobody above us handled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fault {
    /// The exception's code (`0xc0000005`: an access violation).
    pub(crate) code: u32,
    /// Where it was raised: the module and the offset in it.
    pub(crate) place: String,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exception {:#010x} at {}", self.code, self.place)
    }
}

/// The exceptions taken for a fault of the driver: what ends a process and
/// says nothing of ours is wrong. Not breakpoints or C++ throws (a panic of
/// ours is one), which go on to whoever handles them.
const TAKEN: [u32; 7] = [
    0xC000_0005, // access violation
    0xC000_0006, // in-page error
    0xC000_001D, // illegal instruction
    0xC000_0096, // privileged instruction
    0xC000_0094, // integer division by zero
    0xC000_0095, // integer overflow
    STACK_OVERFLOW,
];
const STACK_OVERFLOW: u32 = 0xC000_00FD;

fn taken(code: u32) -> bool {
    TAKEN.contains(&code)
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod frame {
    use std::cell::Cell;
    use std::ffi::c_void;

    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS;

    // `victory_seh_call(f, arg)`: calls `f(arg)` inside a scope that
    // `__C_specific_handler` (the C runtime's handler for `__try`) knows:
    // one entry, from before the call to after it, with our filter and the
    // address to go on from when the filter takes the exception. Returns 0,
    // or 1 when the call was left through an exception.
    //
    // The scope's bounds are one past the labels, as compilers write them:
    // the address looked up for a frame that made a call is the one the
    // call returns to.
    core::arch::global_asm!(
        ".text",
        ".def victory_seh_call",
        ".scl 2",
        ".type 32",
        ".endef",
        ".globl victory_seh_call",
        ".p2align 4",
        "victory_seh_call:",
        ".seh_proc victory_seh_call",
        ".seh_handler __C_specific_handler, @except",
        "sub rsp, 40",
        ".seh_stackalloc 40",
        ".seh_endprologue",
        "mov rax, rcx",
        "mov rcx, rdx",
        "victory_seh_begin:",
        "call rax",
        "victory_seh_end:",
        "nop",
        "xor eax, eax",
        "victory_seh_leave:",
        "add rsp, 40",
        "ret",
        "victory_seh_caught:",
        "mov eax, 1",
        "jmp victory_seh_leave",
        ".seh_handlerdata",
        ".long 1",
        ".rva victory_seh_begin + 1",
        ".rva victory_seh_end + 1",
        ".rva victory_seh_filter",
        ".rva victory_seh_caught",
        ".text",
        ".seh_endproc",
    );

    unsafe extern "C-unwind" {
        fn victory_seh_call(f: unsafe extern "C-unwind" fn(*mut c_void), arg: *mut c_void) -> u32;
    }

    thread_local! {
        /// The exception the filter last took on this thread: code, address.
        static TOOK: Cell<(u32, usize)> = const { Cell::new((0, 0)) };
    }

    /// The scope's filter, called by `__C_specific_handler` on the faulting
    /// thread while the exception looks for a handler: 1 takes it (the
    /// frames above ours are unwound and `victory_seh_call` returns 1),
    /// 0 passes it on.
    ///
    /// # Safety
    /// Called by the system's handler with the exception being dispatched.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn victory_seh_filter(info: *const EXCEPTION_POINTERS, _frame: *mut c_void) -> i32 {
        // SAFETY: the exception being dispatched.
        let record = unsafe { &*(*info).ExceptionRecord };
        let code = record.ExceptionCode as u32;
        if !super::taken(code) {
            return 0;
        }
        TOOK.set((code, record.ExceptionAddress as usize));
        1
    }

    /// Calls `f(arg)`; `Err` with the exception's code and address if it
    /// was left through one the filter took.
    ///
    /// # Safety
    /// `f` may be called with `arg`. When it is left through an exception,
    /// what its frames held is dropped only as far as unwinding drops it.
    pub(super) unsafe fn call(f: unsafe extern "C-unwind" fn(*mut c_void), arg: *mut c_void) -> Result<(), (u32, usize)> {
        // SAFETY: forwarded from the caller.
        if unsafe { victory_seh_call(f, arg) } == 0 {
            return Ok(());
        }
        let took = TOOK.replace((0, 0));
        if took.0 == super::STACK_OVERFLOW {
            unsafe extern "C" {
                fn _resetstkoflw() -> i32;
            }
            // The stack's guard page was used up: put back, or the next
            // overflow of this thread is a plain fault with no stack left.
            // SAFETY: the C runtime's call for exactly this, after the
            // stack has been unwound.
            if unsafe { _resetstkoflw() } == 0 {
                tracing::warn!("the stack's guard page could not be put back after a stack overflow in the host driver");
            }
        }
        Err(took)
    }
}

/// `module+0xoffset` for an address in a loaded module, else the address.
#[cfg(windows)]
fn place(at: usize) -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    let mut module = std::ptr::null_mut();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: an address to look up; the module's reference count stays.
    if unsafe { GetModuleHandleExW(flags, at as *const u16, &mut module) } == 0 || module.is_null() {
        return format!("{at:#x}");
    }
    let mut path = [0u16; 512];
    // SAFETY: a buffer of the length given.
    let n = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    let path = String::from_utf16_lossy(&path[..n.min(path.len())]);
    let name = path.rsplit(['\\', '/']).next().unwrap_or("?");
    format!("{name}+{:#x}", at.wrapping_sub(module as usize))
}

/// Runs `f`, a call into the host driver; a fault in it comes back as
/// `Err` instead of ending the process. Without the guard
/// (`VICTORY_DRIVER_GUARD=0`): `f` as it is.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn call<F: FnOnce() -> R, R>(f: F) -> Result<R, Fault> {
    if !on() {
        return Ok(f());
    }
    struct Slot<F, R> {
        f: Option<F>,
        r: Option<R>,
    }
    unsafe extern "C-unwind" fn run<F: FnOnce() -> R, R>(slot: *mut c_void) {
        // SAFETY: the slot `call` passes, alive for the call.
        let slot = unsafe { &mut *slot.cast::<Slot<F, R>>() };
        if let Some(f) = slot.f.take() {
            slot.r = Some(f());
        }
    }
    let mut slot = Slot { f: Some(f), r: None };
    // SAFETY: `run` takes the slot it is given, which outlives the call; a
    // closure left through an exception holds borrowed descriptions and COM
    // pointers, which unwinding drops or which leak.
    let called = unsafe { frame::call(run::<F, R>, (&raw mut slot).cast()) };
    match (called, slot.r.take()) {
        (Ok(()), Some(r)) => Ok(r),
        (Err((code, at)), _) => Err(Fault { code, place: place(at) }),
        (Ok(()), None) => Err(Fault { code: 0, place: "the call did not run".into() }),
    }
}

/// As above where there is no such frame: `f` as it is.
#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn call<F: FnOnce() -> R, R>(f: F) -> Result<R, Fault> {
    Ok(f())
}

/// `VICTORY_DRIVER_GUARD_TEST=<shader hash>,...`: the compute pipelines of
/// those shaders are handed to the host with their code at an address
/// nothing is mapped at, so the host faults reading it, inside its own
/// frames: what a driver's compiler crash looks like to us, to try the guard
/// where no driver crashes (the fault is then in D3D12, not in the driver).
pub(crate) fn test_code(
    shaders: &[Arc<Shader>],
    code: windows::Win32::Graphics::Direct3D12::D3D12_SHADER_BYTECODE,
) -> windows::Win32::Graphics::Direct3D12::D3D12_SHADER_BYTECODE {
    static NAMED: OnceLock<Vec<String>> = OnceLock::new();
    let named = NAMED.get_or_init(|| {
        let named = std::env::var("VICTORY_DRIVER_GUARD_TEST").unwrap_or_default();
        named.split(',').map(|h| h.trim().to_lowercase()).filter(|h| !h.is_empty()).collect()
    });
    if named.is_empty() || !shaders.iter().any(|s| named.iter().any(|n| s.hash.starts_with(n.as_str()))) {
        return code;
    }
    tracing::warn!(?shaders, "VICTORY_DRIVER_GUARD_TEST: this pipeline's code is handed to the host at an unmapped address");
    windows::Win32::Graphics::Direct3D12::D3D12_SHADER_BYTECODE {
        pShaderBytecode: 8 as *const c_void,
        BytecodeLength: code.BytecodeLength,
    }
}

thread_local! {
    /// The fault this thread's last guarded call ended with, until the
    /// pipeline's maker takes it ([`take`]).
    static LAST: std::cell::Cell<Option<Fault>> = const { std::cell::Cell::new(None) };
}

/// Keeps `fault` for this thread's [`take`], and gives the error the call
/// fails with (`E_FAIL`).
pub(crate) fn note(fault: Fault) -> windows::core::Error {
    let text = format!("the host driver faulted: {fault}");
    LAST.set(Some(fault));
    windows::core::Error::new(windows::core::HRESULT(0x8000_4005_u32 as i32), text)
}

/// The fault the pipeline this thread just tried to make ended with.
pub(crate) fn take() -> Option<Fault> {
    LAST.take()
}

/// The pipelines of [`FILE`], as (driver version, pipeline key) lines.
static KNOWN: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// The list of pipelines the driver crashed on, in the pipeline library's
/// folder: one line each, `<driver version> <pipeline key> <what happened>
/// <shaders>`.
const FILE: &str = "driver-faults.txt";

fn entry(key: &str) -> String {
    let driver = crate::host::host().map_or(0, |h| h.driver());
    format!("{driver:#x} {key}")
}

fn with_known<R>(f: impl FnOnce(&mut HashSet<String>) -> R) -> R {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let known = known.get_or_insert_with(|| {
        let listed = super::library::folder().and_then(|dir| std::fs::read_to_string(dir.join(FILE)).ok());
        let known: HashSet<String> = listed
            .iter()
            .flat_map(|text| text.lines())
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                Some(format!("{} {}", words.next()?, words.next()?))
            })
            .collect();
        if !known.is_empty() {
            tracing::warn!(
                pipelines = known.len(),
                file = FILE,
                "pipelines the host driver crashed on in earlier runs are not made again with the same driver (their draws and dispatches are dropped); a new driver version tries them again, as does deleting the file"
            );
        }
        known
    });
    f(known)
}

/// Whether the driver (this version of it) crashed on the pipeline `key`
/// before, in this run or an earlier one: it is not handed to it again.
pub(crate) fn known(key: &str) -> bool {
    // (An empty list is not worth asking the host for its driver.)
    on() && with_known(|known| !known.is_empty() && known.contains(&entry(key)))
}

/// The driver crashed making the pipeline `key` of `shaders` (`what`: how):
/// said loudly, the shaders saved as the title has them (`.cdxil`) and as
/// translated (`.dxil`) in `driver-faults/` beside the pipeline library, and
/// the pipeline listed so that it is not made again ([`known`]).
pub(crate) fn remember(key: &str, shaders: &[Arc<Shader>], what: &str) {
    let dir = super::library::folder();
    let saved = dir.as_ref().map(|dir| dir.join("driver-faults"));
    tracing::error!(
        ?shaders,
        key,
        what,
        saved = ?saved.as_ref().map(|d| d.display().to_string()),
        "THE HOST GPU DRIVER CRASHED MAKING A PIPELINE: the run goes on without it (its draws or dispatches are dropped, so something may be missing from the picture); it is not tried again with this driver version. Please report it with this log and the saved shaders"
    );
    if !with_known(|known| known.insert(entry(key))) {
        return;
    }
    let Some(dir) = dir else { return };
    if let Some(saved) = saved
        && std::fs::create_dir_all(&saved).is_ok()
    {
        for s in shaders {
            let stem = format!("{}.{}", s.hash, s.stage);
            let _ = std::fs::write(saved.join(format!("{stem}.cdxil")), &s.container);
            if let Some(t) = s.translated.get().and_then(|t| t.as_ref()) {
                let _ = std::fs::write(saved.join(format!("{stem}.dxil")), &t.host.dxil);
            }
        }
    }
    use std::io::Write;
    let names: Vec<String> = shaders.iter().map(|s| format!("{}:{}", s.stage, s.hash)).collect();
    let line = format!("{} {} [{}]\n", entry(key), what.replace(char::is_whitespace, "_"), names.join(","));
    let file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(FILE));
    if let Ok(mut file) = file {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_that_returns_gives_its_value() {
        assert_eq!(call(|| 7), Ok(7));
    }

    /// The reason for all of this: a null read under the call comes back as
    /// a fault, and the thread goes on (twice, to see the frame is whole
    /// after the first).
    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn a_fault_under_the_call_comes_back_as_an_error() {
        if !on() {
            return;
        }
        for _ in 0..2 {
            let null = std::hint::black_box(8usize) as *const u32;
            // SAFETY: none: the read faults, which is the test.
            let fault = call(|| unsafe { null.read_volatile() }).unwrap_err();
            assert_eq!(fault.code, 0xC000_0005);
            assert!(fault.place.contains("+0x"), "{fault}");
        }
        assert_eq!(call(|| 3), Ok(3));
    }

    /// A panic of ours is not the driver's fault: it passes through the
    /// frame to whoever catches it.
    #[test]
    fn a_panic_passes_through() {
        let caught = std::panic::catch_unwind(|| call(|| -> u32 { panic!("ours") }));
        assert!(caught.is_err());
    }

    #[test]
    fn breakpoints_and_throws_are_not_taken() {
        assert!(taken(0xC000_0005) && taken(STACK_OVERFLOW));
        assert!(!taken(0x8000_0003) && !taken(0xE06D_7363));
    }
}
