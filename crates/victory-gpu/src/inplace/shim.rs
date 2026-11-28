//! What `tools/uma-shim` did with the host memory heaps opened from an
//! address: it counts each way a request went in a small file of its own,
//! `/dev/shm/victory-uma-shim-<pid>` (the process's Linux pid), which the
//! runtime reads with plain file reads (Wine shows the Linux file system as
//! `\\?\unix\` and as drive `Z:`).
//!
//! Not `/proc/self/...`: under Wine a file is opened by wineserver, so the
//! Windows side's `/proc/self` is wineserver's (version 1 of the counters,
//! a page found in `/proc/self/maps`, named wineserver's page, an address
//! with nothing mapped in this process). The Linux pid comes from Wine
//! itself (`ProcessWineUnixPid`), and the file says whose it is.
//!
//! Without the shim (or under Windows) there is no such file: [`counts`] is
//! `None`, and what a heap opened on is then told only by whether the card
//! sees the bytes (`super::uma::coherent`).

use std::sync::OnceLock;

const MAGIC: u64 = 0x5441_5453_414d_5556;
const VERSION: u64 = 2;
const WORDS: usize = 12;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// What the system knows of a process, `(process, which, out, its
    /// length, length written out)`: an NTSTATUS.
    fn NtQueryInformationProcess(process: windows_sys::Win32::Foundation::HANDLE, class: i32, out: *mut std::ffi::c_void, len: u32, returned: *mut u32) -> i32;
}

/// Wine's `ProcessWineUnixPid`: the Linux pid of a process.
const PROCESS_WINE_UNIX_PID: i32 = 1101;

/// This process's Linux pid under Wine; `None` elsewhere.
fn unix_pid() -> Option<u32> {
    let mut pid: i32 = 0;
    // SAFETY: `pid` is ours and as long as said; -1 is this process.
    let status = unsafe { NtQueryInformationProcess(-1isize as _, PROCESS_WINE_UNIX_PID, (&raw mut pid).cast(), 4, std::ptr::null_mut()) };
    (status >= 0 && pid > 0).then_some(pid as u32)
}

/// The words of the counters file at `path`, if it is the shim's file of
/// this version for `pid`.
fn words(path: &str, pid: u32) -> Option<[u64; WORDS]> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < WORDS * 8 {
        return None;
    }
    let mut w = [0u64; WORDS];
    for (i, word) in w.iter_mut().enumerate() {
        *word = u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().ok()?);
    }
    if w[0] != MAGIC {
        return None;
    }
    if w[1] != VERSION || w[11] != u64::from(pid) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!(path, version = w[1], pid = w[11], expected_pid = pid, "the uma shim's counters file is of another version or process (shim and runtime out of step?): counters not read"));
        return None;
    }
    Some(w)
}

/// The path of the shim's counters file and the pid it must name, looked
/// for once.
fn file() -> Option<&'static (String, u32)> {
    static AT: OnceLock<Option<(String, u32)>> = OnceLock::new();
    AT.get_or_init(|| {
        let pid = unix_pid()?;
        let found = [format!("\\\\?\\unix\\dev\\shm\\victory-uma-shim-{pid}"), format!("Z:\\dev\\shm\\victory-uma-shim-{pid}")]
            .into_iter()
            .find(|path| words(path, pid).is_some());
        match &found {
            Some(path) => tracing::info!(path, pid, "uma shim counters found"),
            None => tracing::info!(pid, "no uma shim counters file for this process (shim not preloaded, or VICTORY_UMA_SHIM=off)"),
        }
        Some((found?, pid))
    })
    .as_ref()
}

/// The shim's counters since the process started.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Requests the kernel took as asked (anonymous memory: private
    /// pages, walked again at every submission): count, bytes.
    pub(crate) anon: [u64; 2],
    /// Requests made a dma-buf of a section's pages (udmabuf: pinned once,
    /// nothing walked at a submission): count, bytes, pieces.
    pub(crate) udmabuf: [u64; 3],
    /// Requests taken as userptr without the anonymous-only flag (a
    /// section's pages, walked again at every submission): count, bytes.
    pub(crate) userptr: [u64; 2],
    /// Requests no way took (vkd3d-proton then gives a copy).
    pub(crate) refused: u64,
    /// Kept memfds let go because nothing mapped them any more.
    pub(crate) dropped: u64,
}

impl Counts {
    /// What happened between `self` (before) and `after`.
    pub(crate) fn since(&self, after: &Counts) -> Counts {
        let d = |a: u64, b: u64| b.saturating_sub(a);
        Counts {
            anon: [d(self.anon[0], after.anon[0]), d(self.anon[1], after.anon[1])],
            udmabuf: [d(self.udmabuf[0], after.udmabuf[0]), d(self.udmabuf[1], after.udmabuf[1]), d(self.udmabuf[2], after.udmabuf[2])],
            userptr: [d(self.userptr[0], after.userptr[0]), d(self.userptr[1], after.userptr[1])],
            refused: d(self.refused, after.refused),
            dropped: d(self.dropped, after.dropped),
        }
    }
}

/// The shim's counters now; `None` without the shim.
pub(crate) fn counts() -> Option<Counts> {
    let (path, pid) = file()?;
    let Some(w) = words(path, *pid) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!(path, "the uma shim's counters file could not be read again: counters not read"));
        return None;
    };
    Some(Counts {
        anon: [w[2], w[3]],
        udmabuf: [w[4], w[5], w[6]],
        userptr: [w[7], w[8]],
        refused: w[9],
        dropped: w[10],
    })
}

/// The way the requests of `d` (a [`Counts::since`]) went, in words.
pub(crate) fn way(d: &Counts) -> String {
    let mut ways = Vec::new();
    if d.udmabuf[0] > 0 {
        ways.push(format!("udmabuf x{} ({} MB, {} pieces)", d.udmabuf[0], d.udmabuf[1] >> 20, d.udmabuf[2]));
    }
    if d.userptr[0] > 0 {
        ways.push(format!("userptr on file pages x{} ({} MB)", d.userptr[0], d.userptr[1] >> 20));
    }
    if d.anon[0] > 0 {
        ways.push(format!("userptr on anonymous pages x{} ({} MB)", d.anon[0], d.anon[1] >> 20));
    }
    if d.refused > 0 {
        ways.push(format!("REFUSED x{} (a copy)", d.refused));
    }
    if ways.is_empty() {
        ways.push("no request seen by the shim".to_owned());
    }
    ways.join(", ")
}

/// Has the shim let go of the memfds that nothing maps any more: a new
/// sealable section mapped for a moment (the shim sweeps before it keeps a
/// new one). Call after freeing a big section of one's own, so that its
/// pages go back now rather than at the next section.
pub(crate) fn nudge() {
    use windows_sys::Win32::System::Memory as mem;
    if file().is_none() {
        return;
    }
    // SAFETY: a section and a view of our own, let go here.
    unsafe {
        let handle = mem::CreateFileMappingW(
            windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            std::ptr::null(),
            mem::PAGE_READWRITE | mem::SEC_COMMIT,
            0,
            64 << 10,
            std::ptr::null(),
        );
        if handle.is_null() {
            return;
        }
        let view = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, 0, 64 << 10);
        if !view.Value.is_null() {
            mem::UnmapViewOfFile(view);
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
    }
}
