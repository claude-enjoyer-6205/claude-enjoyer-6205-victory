//! Stage 5 path B of `docs/in-place-plan.md`: a **page list** of title
//! memory in place (`VICTORY_PAGE_LIST=1`, with `VICTORY_UMA` and
//! `tools/uma-shim`; off by default).
//!
//! Path A (the title's address space mirrored to the card with tile
//! mappings onto imported heaps) is untested: its probe can remove the
//! device. This path keeps the page pool's windows (`super::uma`) and
//! ranges (`uma::range_for`) and adds three things:
//!
//! - **The table.** One entry per 64 KiB title page that is in place: the
//!   number of the card's buffer that holds the page (an *import*, 0: none)
//!   and the page's byte offset in it, two dwords, as the ray-tracing
//!   directory has them (`crate::memory`). The runtime's map and unmap
//!   events (`super::title_memory_view`, `super::views_gone`, in the order
//!   `xmem` makes them, also for the queue's `CopyPageMappings`) only mark
//!   pages *pending*; the submitting thread resolves them at each
//!   submission ([`submit`]), so the table changes between submissions,
//!   never under one being prepared. Rust callers ask [`lookup`] (one
//!   atomic load a page; a pending page is resolved from the views at
//!   once), [`reach`] for a range (`super::reach::card_range`, the GPU
//!   untile) and [`contiguous`] (`crate::host::diet::in_place_at`).
//! - **Versions for the card.** The table's GPU copies are a ring of
//!   [`flights`] buffers. A submission is given the most up to date copy no
//!   flight in the air uses, brought up to date by replaying the changes
//!   since it was last used; it stays that submission's until the
//!   submission has run (`crate::host::finished`). So a page remapped while
//!   a submission still runs keeps its old entry in the copy that
//!   submission reads, and the old entry still shows the old page: an
//!   import holds a section's *pages* (udmabuf), not the title's mapping.
//!   Nothing in this tree reads the GPU copies yet ([`table_for`] is there
//!   for shaders that will).
//! - **Fewer imports.** Small sections (`XMemAllocatePhysicalPages` makes
//!   one per call) are packed side by side in a *group*: a placeholder
//!   region of ours where each joins as a view, and one import over all of
//!   the group's views. A section that joins extends the group's import (a
//!   new heap over the longer stretch, once per submission at most; the
//!   number stays, and so does every offset in it) instead of making an
//!   import of its own. `uma::window_for` answers from the group for its
//!   members. Ranges (`uma::range_for`) are kept by the pages they hold
//!   ([`range_cached`]): when the title maps the same pages in the same
//!   order again, no new import is made.
//!
//! Limits kept: a group has at most [`group_members`] sections (the shim
//! keeps 16 memfds, and must still have each member's when the group is
//! imported) and its import stays under 4 GiB, far under 1024 pieces. Each
//! group import is checked with the shim's counters: anything but a clean
//! dma-buf leaves the group as it was (a group never imported closes, and
//! its members go back to windows of their own).
//!
//! shortcut: a section that goes leaves its slot in the group as a hole
//! (zeroes) until the group is imported again; slots are never reused.
//! shortcut: the table covers the ray-tracing directory's span of title
//! addresses ([`PAGES`] pages, 128 GiB); pages above it are misses.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{ID3D12Heap, ID3D12Resource};
use windows_sys::Win32::System::Memory as mem;

use super::reach::{Away, Reach};
use super::{From, K64, Placed, shim, uma};

/// Title pages the table has: the ray-tracing directory's span.
pub(crate) const PAGES: u32 = victory_shader::emit::MEMORY_PAGES;
/// Numbers an import can have (0 is none).
const NUMBERS: u32 = (1 << 12) - 1;
/// In the CPU's entries only: the page changed since the last submission.
const PENDING: u64 = 1 << 30;
/// Changes kept for copies that are behind; older ones make a copy whole.
const LOG_MOST: usize = 1 << 18;
const MIB: u64 = 1 << 20;

/// An entry: the import's number in the first dword, the page's offset in
/// it in the second.
pub(crate) const fn pack(number: u32, offset: u32) -> u64 {
    number as u64 | (offset as u64) << 32
}

/// (number, offset) of an entry, without the CPU's marks.
pub(crate) const fn unpack(entry: u64) -> (u32, u32) {
    ((entry as u32) & !(PENDING as u32), (entry >> 32) as u32)
}

/// `VICTORY_PAGE_LIST=1`, honoured with `VICTORY_UMA` on (said once when
/// asked for but not possible).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if std::env::var("VICTORY_PAGE_LIST").map_or(true, |v| v.trim() != "1") {
            return false;
        }
        if uma::level() == 0 {
            tracing::warn!("page list (VICTORY_PAGE_LIST=1) stays off: VICTORY_UMA is not set");
            return false;
        }
        tracing::info!(
            flights = flights(),
            group_mb = group_bytes() >> 20,
            group_members = group_members(),
            group_section_mb = group_section_most() >> 20,
            "page list on (VICTORY_PAGE_LIST=1): title pages in place by number and offset, versioned per flight"
        );
        true
    })
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// GPU copies of the table (`VICTORY_PAGE_LIST_FLIGHTS`, 3; 2 to 8).
pub(crate) fn flights() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| env_u64("VICTORY_PAGE_LIST_FLIGHTS", 3).clamp(2, 8) as usize)
}

/// A group's region (`VICTORY_PAGE_LIST_GROUP_MB`, 1024; 64 to 3584).
fn group_bytes() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| (env_u64("VICTORY_PAGE_LIST_GROUP_MB", 1024).clamp(64, 3584) * MIB) & !(K64 as u64 - 1))
}

/// Sections a group holds at most (`VICTORY_PAGE_LIST_GROUP_MEMBERS`, 8;
/// 1 to 14: the shim keeps 16 memfds).
pub(crate) fn group_members() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| env_u64("VICTORY_PAGE_LIST_GROUP_MEMBERS", 8).clamp(1, 14) as usize)
}

/// The biggest section that joins a group
/// (`VICTORY_PAGE_LIST_GROUP_SECTION_MB`, 256; 0: no groups).
fn group_section_most() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| (env_u64("VICTORY_PAGE_LIST_GROUP_SECTION_MB", 256) * MIB).min(group_bytes() / 2))
}

// ---------------------------------------------------------------- counters

/// Why a page or range is not served from the page list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Miss {
    /// Above the table's span.
    Beyond = 0,
    /// No view of the page pool shows it (private memory, nothing mapped).
    Unmapped = 1,
    /// Its section has no import: a window refused, a section not
    /// committed, the card not seeing our views.
    NoImport = 2,
    /// Its pages lie in more than one import.
    Spread = 3,
    /// In one import, but not one run (for callers that need one).
    NotRun = 4,
    /// Not on a 64 KiB page where it must be.
    Unaligned = 5,
    /// Every GPU copy of the table was in use by a flight at a submission.
    NoVersion = 6,
}
const MISSES: usize = 7;
const MISS_NAMES: [&str; MISSES] = ["beyond the table", "not mapped", "no import", "in several imports", "not one run", "unaligned", "no free copy"];

/// Counted since the last frame line, then since the start.
static MISSED: [AtomicU64; MISSES] = [const { AtomicU64::new(0) }; MISSES];

fn missed(why: Miss) -> Miss {
    MISSED[why as usize].fetch_add(1, Relaxed);
    why
}

/// Counters, per frame line (swapped) unless said: 0 pages marked by map
/// and unmap events, 1 entries applied at submissions, 2 submissions that
/// applied any, 3 lookups served from the table, 4 lookups resolved from
/// the views (pending pages), 5 ranges served (`reach`), 6 contiguous ranges
/// served, 7 GPU copies brought up to date, 8 entries replayed into them, 9
/// whole copies, 10 window imports the table asked for, 11 group imports
/// (first and grown), 12 group imports refused, 13 window asks answered by
/// a group (an import avoided), 14 ranges found already imported (avoided),
/// 15 ranges imported and kept, 16 sections joined to groups.
static COUNT: [AtomicU64; 17] = [const { AtomicU64::new(0) }; 17];

fn count(i: usize, n: u64) {
    COUNT[i].fetch_add(n, Relaxed);
}

/// Since the start: imports made through the page list and avoided by it.
static MADE_ALL: AtomicU64 = AtomicU64::new(0);
static AVOIDED_ALL: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------- state

/// The CPU's entries, one per title page, read without a lock.
fn table() -> &'static [AtomicU64] {
    static TABLE: OnceLock<Box<[AtomicU64]>> = OnceLock::new();
    TABLE.get_or_init(|| (0..PAGES).map(|_| AtomicU64::new(0)).collect())
}

/// Pages with an entry.
static FILLED: AtomicU64 = AtomicU64::new(0);

/// A card buffer over title pages that the table names by number.
#[derive(Clone)]
struct Import {
    buffer: ID3D12Resource,
    heap: ID3D12Heap,
    /// The buffer's GPU address: the base entry offsets count from.
    gpu: u64,
}

/// What a number stands for.
struct Numbered {
    import: Import,
    /// Entries that name it.
    refs: u64,
    /// Its section went: freed once no entry names it.
    orphan: bool,
}

/// A GPU copy of the table.
struct Version {
    /// Held for its mapping and its GPU address.
    #[allow(dead_code)]
    buffer: ID3D12Resource,
    data: *mut u64,
    gpu: u64,
    /// The changes it holds: up to this place in the log.
    applied: u64,
    /// The last submission given it (it is in use until that one ran).
    busy_until: u64,
}

/// Small sections side by side in a region of ours, imported as one.
struct Group {
    base: usize,
    len: u64,
    /// Where the next member goes.
    filled: u64,
    /// Members: section, offset in the region, bytes, still there.
    members: Vec<(usize, u64, u64, bool)>,
    number: u32,
    /// How far the current import goes (0: none yet).
    covered: u64,
    /// A member joined or went since the last import.
    dirty: bool,
    /// Takes no more members (full, or an import refused).
    closed: bool,
}

struct State {
    /// Number `n` is `numbers[n - 1]`.
    numbers: Vec<Option<Numbered>>,
    free: Vec<u32>,
    /// The page pool's windows by (section, chunk) and their numbers.
    windows: HashMap<(usize, u64), u32>,
    /// Sections in groups: the group and the member's offset in its region.
    members: HashMap<usize, (usize, u64)>,
    groups: Vec<Group>,
    /// Sections tried for a group and left out.
    loners: HashSet<usize>,
    /// Window asks a group answered, by (section, chunk): counted once.
    answered: HashSet<(usize, u64)>,
    /// Pages marked by events since the last submission: what they show
    /// now (section and offset; `None`: nothing).
    pending: HashMap<u32, Option<(usize, u64)>>,
    /// Entries applied, in order, from place `log_base` on.
    log: VecDeque<(u32, u64)>,
    log_base: u64,
    versions: Vec<Version>,
    /// Submissions and the copy each was given, the latest few.
    given: VecDeque<(u64, usize)>,
}

// SAFETY: the versions' mappings are of buffers the state owns; D3D12
// objects are free-threaded; all access is under the mutex.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = state();
    let s = g.get_or_insert_with(|| State {
        numbers: Vec::new(),
        free: Vec::new(),
        windows: HashMap::new(),
        members: HashMap::new(),
        groups: Vec::new(),
        loners: HashSet::new(),
        answered: HashSet::new(),
        pending: HashMap::new(),
        log: VecDeque::new(),
        log_base: 0,
        versions: Vec::new(),
        given: VecDeque::new(),
    });
    f(s)
}

impl State {
    fn number(&mut self, import: Import) -> Option<u32> {
        let n = match self.free.pop() {
            Some(n) => n,
            None if (self.numbers.len() as u32) < NUMBERS => {
                self.numbers.push(None);
                self.numbers.len() as u32
            }
            None => {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| tracing::warn!(NUMBERS, "page list: no number left for another import; its pages are misses"));
                return None;
            }
        };
        self.numbers[n as usize - 1] = Some(Numbered { import, refs: 0, orphan: false });
        Some(n)
    }

    fn import(&self, n: u32) -> Option<&Import> {
        self.numbers.get((n as usize).checked_sub(1)?)?.as_ref().map(|s| &s.import)
    }

    /// Lets go of number `n` once no entry names it (else when the last does).
    fn orphan(&mut self, n: u32) {
        if let Some(Some(slot)) = self.numbers.get_mut(n as usize - 1) {
            slot.orphan = true;
            if slot.refs == 0 {
                self.numbers[n as usize - 1] = None;
                self.free.push(n);
            }
        }
    }

    fn refs(&mut self, n: u32, up: bool) {
        if n == 0 {
            return;
        }
        let Some(Some(slot)) = self.numbers.get_mut(n as usize - 1) else { return };
        if up {
            slot.refs += 1;
        } else {
            slot.refs = slot.refs.saturating_sub(1);
            if slot.refs == 0 && slot.orphan {
                self.numbers[n as usize - 1] = None;
                self.free.push(n);
            }
        }
    }

    /// The import and offset of byte `offset` of `section`'s page, making
    /// the window that holds it if there is none (`make`).
    fn resolve(&mut self, section: usize, offset: u64, make: bool) -> Result<(u32, u32), Miss> {
        if let Some(&(g, at)) = self.members.get(&section) {
            let group = &self.groups[g];
            if group.number != 0 && at + offset + K64 as u64 <= group.covered {
                return u32::try_from(at + offset).map(|o| (group.number, o)).map_err(|_| Miss::NoImport);
            }
        }
        let chunk = uma::chunk();
        let n = offset / chunk;
        let within = u32::try_from(offset - n * chunk).map_err(|_| Miss::NoImport)?;
        if let Some(&number) = self.windows.get(&(section, n)) {
            return Ok((number, within));
        }
        if !make {
            return Err(Miss::NoImport);
        }
        let placed = uma::window_own(section, n * chunk, K64 as u64).ok_or(Miss::NoImport)?;
        count(10, 1);
        let number = self.number(Import { buffer: placed.buffer, heap: placed.heap, gpu: placed.gpu - placed.bias }).ok_or(Miss::NoImport)?;
        self.windows.insert((section, n), number);
        Ok((number, within))
    }

    /// Puts `section` in a group if it is small and none holds it yet.
    fn join(&mut self, section: usize) {
        if self.members.contains_key(&section) || self.loners.contains(&section) {
            return;
        }
        let most = group_section_most();
        let size = super::views().sections.iter().find(|s| s.0 == section).filter(|s| s.2).map(|s| s.1);
        let Some(bytes) = size.filter(|&b| b > 0 && b <= most && b % K64 as u64 == 0) else {
            self.loners.insert(section);
            return;
        };
        if !uma::coherent() {
            self.loners.insert(section);
            return;
        }
        let members = group_members();
        let g = match self.groups.iter().position(|g| !g.closed && fits(g.filled, g.len, bytes, g.members.len(), members)) {
            Some(g) => g,
            None => {
                let Some(group) = Group::reserve() else {
                    self.loners.insert(section);
                    return;
                };
                self.groups.push(group);
                self.groups.len() - 1
            }
        };
        let group = &mut self.groups[g];
        let at = group.filled;
        let last = at + bytes == group.len;
        // SAFETY: the region is a placeholder of ours from `filled` on; the
        // section is the runtime's own (its handle open while a view the
        // title sees is of it, and `section_gone` comes before it closes).
        let view = unsafe {
            let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
            let place = (group.base + at as usize) as *mut std::ffi::c_void;
            if !last {
                mem::VirtualFree(place, bytes as usize, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER);
            }
            mem::MapViewOfFile3(section as _, process, place, 0, bytes as usize, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0)
        };
        // The room is used either way (a failed view leaves a hole).
        group.filled += bytes;
        if group.filled + K64 as u64 > group.len || group.members.len() + 1 >= members {
            group.closed = true;
        }
        if view.Value.is_null() {
            tracing::warn!(section = format_args!("{section:#x}"), mb = bytes >> 20, error = %std::io::Error::last_os_error(), "page list: no view of a section in its group; it keeps windows of its own");
            self.loners.insert(section);
            return;
        }
        group.members.push((section, at, bytes, true));
        group.dirty = true;
        self.members.insert(section, (g, at));
        count(16, 1);
    }

    /// Imports again every group that changed: one import over its views
    /// (the old one stays alive with whoever holds it).
    fn import_groups(&mut self) {
        for g in 0..self.groups.len() {
            if !self.groups[g].dirty {
                continue;
            }
            self.groups[g].dirty = false;
            let (base, filled) = (self.groups[g].base, self.groups[g].filled);
            match import_region(base, filled) {
                Ok(import) => {
                    count(11, 1);
                    MADE_ALL.fetch_add(1, Relaxed);
                    let number = self.groups[g].number;
                    if number == 0 {
                        match self.number(import) {
                            Some(n) => self.groups[g].number = n,
                            None => {
                                self.groups[g].closed = true;
                                continue;
                            }
                        }
                    } else if let Some(Some(slot)) = self.numbers.get_mut(number as usize - 1) {
                        // Every offset of the old import is the same in the new.
                        slot.import = import;
                    }
                    self.groups[g].covered = filled;
                }
                Err(why) => {
                    count(12, 1);
                    let group = &mut self.groups[g];
                    group.closed = true;
                    tracing::warn!(group = g, mb = filled >> 20, why, "page list: a group's import was refused; it takes no more sections");
                    // Members its import does not hold go back to windows, and
                    // their views here go (they would hold the sections' memory).
                    let (base, covered) = (group.base, group.covered);
                    let mut out = Vec::new();
                    for m in group.members.iter_mut().filter(|m| m.3 && m.1 + m.2 > covered) {
                        m.3 = false;
                        unmap_slot(base, m.1);
                        out.push(m.0);
                    }
                    for section in out {
                        self.members.remove(&section);
                        self.loners.insert(section);
                    }
                }
            }
        }
    }

    /// Brings a GPU copy up to date for `submission`: the most recent one no
    /// flight uses.
    fn version_for(&mut self, submission: u64) -> Result<usize, Miss> {
        if self.versions.is_empty() {
            let host = crate::host::host().ok_or(Miss::NoVersion)?;
            for k in 0..flights() {
                let Some((buffer, data)) = host.shared_buffer(u64::from(PAGES) * 8) else {
                    tracing::warn!("page list: no memory for the table's GPU copies");
                    self.versions.clear();
                    return Err(Miss::NoVersion);
                };
                crate::host::name(&buffer, || format!("page list, copy {k}"));
                // SAFETY: a fresh mapping of that many bytes.
                unsafe { std::ptr::write_bytes(data, 0, PAGES as usize * 8) };
                // SAFETY: a live buffer.
                let gpu = unsafe { buffer.GetGPUVirtualAddress() };
                self.versions.push(Version { buffer, data: data.cast(), gpu, applied: 0, busy_until: 0 });
            }
        }
        let done = crate::host::finished();
        let k = self.versions.iter().enumerate().filter(|(_, v)| v.busy_until <= done).max_by_key(|(_, v)| v.applied).map(|(k, _)| k).ok_or(Miss::NoVersion)?;
        let head = self.log_base + self.log.len() as u64;
        let v = &mut self.versions[k];
        // SAFETY: the copy's mapping, PAGES entries; no flight reads it.
        let copy = unsafe { std::slice::from_raw_parts_mut(v.data, PAGES as usize) };
        if v.applied < self.log_base {
            for (to, from) in copy.iter_mut().zip(table()) {
                *to = gpu_entry(from.load(Relaxed));
            }
            count(9, 1);
        } else {
            let from = (v.applied - self.log_base) as usize;
            count(8, replay(copy, self.log.range(from..)));
        }
        v.applied = head;
        v.busy_until = submission;
        count(7, 1);
        // What every copy holds goes; past the most, the oldest goes anyway.
        let oldest = self.versions.iter().map(|v| v.applied).min().unwrap_or(head);
        let drop_to = oldest.max(head.saturating_sub(LOG_MOST as u64));
        while self.log_base < drop_to && self.log.pop_front().is_some() {
            self.log_base += 1;
        }
        self.given.push_back((submission, k));
        while self.given.len() > 16 {
            self.given.pop_front();
        }
        Ok(k)
    }
}

/// Whether a section of `bytes` joins a group at `filled` of `len` bytes
/// with `members` of at most `most`.
pub(crate) fn fits(filled: u64, len: u64, bytes: u64, members: usize, most: usize) -> bool {
    members < most && filled.checked_add(bytes).is_some_and(|end| end <= len)
}

/// An entry as the card reads it.
const fn gpu_entry(entry: u64) -> u64 {
    entry & !PENDING
}

/// Writes `changes` into `copy`; how many.
pub(crate) fn replay<'a>(copy: &mut [u64], changes: impl Iterator<Item = &'a (u32, u64)>) -> u64 {
    let mut n = 0;
    for &(page, entry) in changes {
        if let Some(to) = copy.get_mut(page as usize) {
            *to = gpu_entry(entry);
            n += 1;
        }
    }
    n
}

impl Group {
    fn reserve() -> Option<Group> {
        let len = group_bytes();
        // SAFETY: plain reservation of a placeholder of ours.
        let base = unsafe {
            mem::VirtualAlloc2(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                std::ptr::null(),
                len as usize,
                mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER,
                mem::PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        };
        if base.is_null() {
            tracing::warn!(mb = len >> 20, error = %std::io::Error::last_os_error(), "page list: no room for a group of sections");
            return None;
        }
        Some(Group { base: base as usize, len, filled: 0, members: Vec::new(), number: 0, covered: 0, dirty: false, closed: false })
    }
}

/// The view of a member at `at` in a group's region at `base` goes back to
/// a placeholder (a hole of the group's next import).
fn unmap_slot(base: usize, at: u64) {
    // SAFETY: our own view in our own region.
    unsafe {
        mem::UnmapViewOfFile2(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: (base + at as usize) as *mut std::ffi::c_void },
            mem::MEM_PRESERVE_PLACEHOLDER,
        )
    };
}

/// Opens `[base, base + len)` of a group (views of sections side by side,
/// holes reserved) as one heap and buffer, checked with the shim.
fn import_region(base: usize, len: u64) -> Result<Import, String> {
    let host = crate::host::host().ok_or("no device yet")?;
    let before = shim::counts();
    let made = super::open(&host.device, From::Part(base, len as usize)).and_then(|heap| {
        let buffer = super::place(&host.device, &heap, 0, len)?;
        Ok((heap, buffer))
    });
    let after = shim::counts();
    let (heap, buffer) = made.map_err(|e| format!("the host refused: {e}"))?;
    match (before, after) {
        (Some(b), Some(n)) => {
            let d = b.since(&n);
            if d.udmabuf[0] == 0 || d.refused > 0 || d.userptr[0] > 0 {
                return Err(format!("the shim did not make it one dma-buf: {}", shim::way(&d)));
            }
        }
        _ => return Err("no shim counters (tools/uma-shim not loaded?)".to_owned()),
    }
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    crate::host::name(&buffer, || format!("page list group {base:#x}+{len:#x} in place"));
    Ok(Import { buffer, heap, gpu })
}

// ---------------------------------------------------------------- events

/// The runtime mapped `[at, at + len)` as a view of `section` from
/// `offset` on (from `super::title_memory_view`, after the views are told).
pub(crate) fn mapped(at: usize, len: usize, section: usize, offset: u64) {
    if !on() || len == 0 {
        return;
    }
    let aligned = at % K64 == 0 && offset % K64 as u64 == 0;
    mark(at, len, |k| aligned.then_some((section, offset + (k * K64) as u64)));
}

/// What `[at, at + len)` showed is gone (each view `super::views_gone`
/// forgot).
pub(crate) fn unmapped(at: usize, len: usize) {
    if !on() || len == 0 {
        return;
    }
    mark(at, len, |_| None);
}

fn mark(at: usize, len: usize, what: impl Fn(usize) -> Option<(usize, u64)>) {
    let first = at / K64;
    let last = at.saturating_add(len).div_ceil(K64).min(PAGES as usize);
    if first >= last {
        return;
    }
    let t = table();
    with(|s| {
        for page in first..last {
            s.pending.insert(page as u32, what(page - first));
            t[page].fetch_or(PENDING, Relaxed);
        }
    });
    count(0, (last - first) as u64);
}

/// A section's handle is let go or given out again: its windows and its
/// place in a group go (its pages were unmapped before).
pub(crate) fn section_gone(section: usize) {
    if !on() {
        return;
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    let windows: Vec<(usize, u64)> = s.windows.keys().filter(|k| k.0 == section).copied().collect();
    for key in windows {
        if let Some(n) = s.windows.remove(&key) {
            s.orphan(n);
        }
    }
    s.answered.retain(|k| k.0 != section);
    s.loners.remove(&section);
    if let Some((gi, at)) = s.members.remove(&section) {
        let group = &mut s.groups[gi];
        if let Some(m) = group.members.iter_mut().find(|m| m.0 == section && m.1 == at) {
            m.3 = false;
            // The section's pages go once the group's import is made again.
            unmap_slot(group.base, at);
            group.dirty |= group.number != 0;
        }
    }
    drop(g);
    range_forget(section);
}

// ---------------------------------------------------------------- submission

/// The submitting thread, at submission `submission` (before its lists are
/// prepared): the pages marked since the last one are resolved and written
/// into the table, small sections join groups, and a GPU copy of the table
/// is given to the submission.
pub(crate) fn submit(submission: u64) {
    if !on() {
        return;
    }
    let t = table();
    with(|s| {
        let mut changes: Vec<(u32, Option<(usize, u64)>)> = s.pending.drain().collect();
        changes.sort_unstable_by_key(|c| c.0);
        // Sections first, so that their pages resolve into the group.
        if group_section_most() > 0 {
            let mut seen = HashSet::new();
            for &(_, what) in &changes {
                if let Some((section, _)) = what
                    && seen.insert(section)
                {
                    s.join(section);
                }
            }
        }
        s.import_groups();
        for &(page, what) in &changes {
            let entry = match what {
                None => 0,
                Some((section, offset)) => match s.resolve(section, offset, true) {
                    Ok((n, o)) => pack(n, o),
                    Err(why) => {
                        missed(why);
                        0
                    }
                },
            };
            let old = t[page as usize].swap(entry, Relaxed);
            let (was, _) = unpack(old);
            let (now, _) = unpack(entry);
            s.refs(was, false);
            s.refs(now, true);
            match (was != 0, now != 0) {
                (false, true) => {
                    FILLED.fetch_add(1, Relaxed);
                }
                (true, false) => {
                    FILLED.fetch_sub(1, Relaxed);
                }
                _ => {}
            }
            s.log.push_back((page, entry));
        }
        if !changes.is_empty() {
            count(1, changes.len() as u64);
            count(2, 1);
        }
        if FILLED.load(Relaxed) > 0 || !s.versions.is_empty() {
            if let Err(why) = s.version_for(submission) {
                missed(why);
            }
        }
    });
}

/// The GPU copy of the table submission `submission` was given, and the
/// buffers its numbers name (index `n - 1`): what a shader that reads the
/// table binds. Whoever binds them holds the buffers until it ran.
#[allow(dead_code)]
pub(crate) fn table_for(submission: u64) -> Option<(u64, Vec<Option<ID3D12Resource>>)> {
    let g = state();
    let s = g.as_ref()?;
    let &(_, k) = s.given.iter().rev().find(|g| g.0 == submission)?;
    let imports = s.numbers.iter().map(|n| n.as_ref().map(|n| n.import.buffer.clone())).collect();
    Some((s.versions.get(k)?.gpu, imports))
}

// ---------------------------------------------------------------- lookups

/// A page in place.
#[derive(Clone)]
#[allow(dead_code)]
pub(crate) struct Hit {
    pub(crate) number: u32,
    pub(crate) buffer: ID3D12Resource,
    /// The buffer's GPU address.
    pub(crate) gpu: u64,
    /// The page's first byte, from `gpu`.
    pub(crate) offset: u32,
}

/// The entry of the page that holds `at`: from the table, or for a page
/// that changed since the last submission from the views now.
fn entry_of(at: usize) -> Result<(u32, u32), Miss> {
    let page = at / K64;
    if page >= PAGES as usize {
        return Err(Miss::Beyond);
    }
    let entry = table()[page].load(Relaxed);
    if entry & PENDING == 0 {
        let (n, o) = unpack(entry);
        if n == 0 {
            return Err(Miss::Unmapped);
        }
        count(3, 1);
        return Ok((n, o));
    }
    let (section, offset) = view_of(page * K64)?;
    let r = with(|s| s.resolve(section, offset, true));
    if r.is_ok() {
        count(4, 1);
    }
    r
}

/// The section and offset the views show at address `at` (a page's first
/// byte) now.
fn view_of(at: usize) -> Result<(usize, u64), Miss> {
    let v = super::views();
    let (&base, &(bytes, section, offset)) = v.views.range(..=at).next_back().ok_or(Miss::Unmapped)?;
    let within = at.checked_sub(base).filter(|&w| w < bytes).ok_or(Miss::Unmapped)?;
    if base % K64 != 0 || offset % K64 as u64 != 0 {
        return Err(Miss::Unaligned);
    }
    Ok((section, offset + within as u64))
}

/// Where the card reads the title page that holds `at`.
#[allow(dead_code)]
pub(crate) fn lookup(at: usize) -> Result<Hit, Miss> {
    let (number, offset) = entry_of(at).map_err(missed)?;
    let import = with(|s| s.import(number).cloned()).ok_or_else(|| missed(Miss::NoImport))?;
    Ok(Hit { number, buffer: import.buffer, gpu: import.gpu, offset })
}

/// The page offsets of `entries` (one per page) if they name one import:
/// the number, the offsets, and whether they follow each other.
pub(crate) fn one_import(entries: &[(u32, u32)]) -> Result<(u32, Vec<u32>, bool), Miss> {
    let &(number, _) = entries.first().ok_or(Miss::Unmapped)?;
    if entries.iter().any(|e| e.0 != number) {
        return Err(Miss::Spread);
    }
    let run = entries.windows(2).all(|w| w[0].1.checked_add(K64 as u32) == Some(w[1].1));
    Ok((number, entries.iter().map(|e| e.1).collect(), run))
}

/// `[at, at + len)` for readers that take a page list
/// (`super::reach::card_range`): one import, any order of its pages.
pub(crate) fn reach(at: usize, len: usize) -> Result<Reach, Away> {
    let start = at & !(K64 - 1);
    let end = at.saturating_add(len.max(1)).next_multiple_of(K64);
    let entries: Vec<(u32, u32)> = (start..end).step_by(K64).map(entry_of).collect::<Result<_, _>>().map_err(|why| away(missed(why)))?;
    let (number, pages, run) = one_import(&entries).map_err(|why| away(missed(why)))?;
    let import = with(|s| s.import(number).cloned()).ok_or_else(|| away(missed(Miss::NoImport)))?;
    count(5, 1);
    Ok(Reach { buffer: import.buffer, gpu: import.gpu, pages, first: (at - start) as u32, run })
}

fn away(why: Miss) -> Away {
    match why {
        Miss::Unmapped => Away::NotPool,
        Miss::Spread | Miss::NotRun => Away::Spread,
        Miss::Unaligned => Away::Unaligned,
        Miss::Beyond | Miss::NoImport | Miss::NoVersion => Away::Refused,
    }
}

/// `[at, at + len)` as one run of one import: the buffer, the byte offset
/// of `at` in it, and its GPU address (`crate::host::diet::in_place_at`).
pub(crate) fn contiguous(at: usize, len: usize) -> Option<(ID3D12Resource, u64, u64)> {
    let r = reach(at, len).ok()?;
    if !r.run {
        missed(Miss::NotRun);
        return None;
    }
    count(6, 1);
    let offset = u64::from(r.pages[0]) + u64::from(r.first);
    Some((r.buffer, offset, r.gpu + offset))
}

/// `uma::window_for`'s answer from a group for `[offset, offset + len)` of
/// `section`, if a group's import holds it: no window of its own is made.
pub(crate) fn group_placed(section: usize, offset: u64, len: u64) -> Option<Placed> {
    if !on() {
        return None;
    }
    let mut g = state();
    let s = g.as_mut()?;
    let &(gi, at) = s.members.get(&section)?;
    let group = &s.groups[gi];
    let bytes = group.members.iter().find(|m| m.0 == section && m.1 == at && m.3)?.2;
    if group.number == 0 || offset + len > bytes || at + offset + len > group.covered {
        return None;
    }
    let import = s.import(group.number)?.clone();
    let bias = at + offset;
    if s.answered.insert((section, offset / uma::chunk())) {
        count(13, 1);
        AVOIDED_ALL.fetch_add(1, Relaxed);
    }
    Some(Placed { buffer: import.buffer, heap: import.heap, gpu: import.gpu + bias, bias })
}

// ---------------------------------------------------------------- ranges

/// The pieces a range import holds: (section, offset, bytes) runs of a
/// section's pages, or (0, 0, bytes) for a hole.
pub(crate) type Pieces = Vec<(usize, u64, u64)>;

/// Imported ranges by the pieces they hold, oldest first.
struct Ranges {
    by: HashMap<Pieces, (ID3D12Heap, ID3D12Resource, u64)>,
    order: VecDeque<Pieces>,
    bytes: u64,
}

// SAFETY: D3D12 objects are free-threaded; all access is under the mutex.
unsafe impl Send for Ranges {}

static RANGES: Mutex<Option<Ranges>> = Mutex::new(None);

/// Kept range imports at most (`VICTORY_PAGE_LIST_RANGES`, 256) and their
/// bytes (`VICTORY_PAGE_LIST_RANGES_MB`, 4096).
fn ranges_most() -> (usize, u64) {
    static N: OnceLock<(usize, u64)> = OnceLock::new();
    *N.get_or_init(|| (env_u64("VICTORY_PAGE_LIST_RANGES", 256) as usize, env_u64("VICTORY_PAGE_LIST_RANGES_MB", 4096) * MIB))
}

/// The pieces of `[at, at + len)` in a view map: what one dma-buf of them
/// holds, in order.
pub(crate) fn pieces_of(views: &std::collections::BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> Pieces {
    let end = at + len.max(1);
    let mut out: Pieces = Vec::new();
    let mut reached = at;
    let first = views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at);
    for (&base, &(bytes, section, offset)) in first.into_iter().chain(views.range(at + 1..end)) {
        if base > reached {
            out.push((0, 0, (base - reached) as u64));
        }
        let from = base.max(at);
        let to = (base + bytes).min(end);
        let off = offset + (from - base) as u64;
        match out.last_mut() {
            Some(last) if last.0 == section && section != 0 && last.1 + last.2 == off => last.2 += (to - from) as u64,
            _ => out.push((section, off, (to - from) as u64)),
        }
        reached = to;
    }
    if reached < end {
        out.push((0, 0, (end - reached) as u64));
    }
    out
}

/// A range import of the pieces `[at, at + len)` holds now, if one is kept
/// (`uma::range_for`): no new import when the title maps the same pages in
/// the same order again. The key, for [`range_keep`].
pub(crate) fn range_cached(at: usize, len: usize) -> (Option<(ID3D12Heap, ID3D12Resource, u64)>, Pieces) {
    let key = pieces_of(&super::views().views, at, len);
    let g = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let hit = g.as_ref().and_then(|r| r.by.get(&key).cloned());
    if hit.is_some() {
        count(14, 1);
        AVOIDED_ALL.fetch_add(1, Relaxed);
    }
    (hit, key)
}

/// Keeps a range import made for `key` ([`range_cached`]).
pub(crate) fn range_keep(key: Pieces, heap: &ID3D12Heap, buffer: &ID3D12Resource, gpu: u64) {
    let (most, most_bytes) = ranges_most();
    if most == 0 {
        return;
    }
    let bytes: u64 = key.iter().map(|p| p.2).sum();
    let mut g = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let r = g.get_or_insert_with(|| Ranges { by: HashMap::new(), order: VecDeque::new(), bytes: 0 });
    while !r.order.is_empty() && (r.by.len() >= most || r.bytes + bytes > most_bytes) {
        if let Some(old) = r.order.pop_front()
            && r.by.remove(&old).is_some()
        {
            r.bytes -= old.iter().map(|p| p.2).sum::<u64>();
        }
    }
    if r.by.insert(key.clone(), (heap.clone(), buffer.clone(), gpu)).is_none() {
        r.order.push_back(key);
        r.bytes += bytes;
        count(15, 1);
        MADE_ALL.fetch_add(1, Relaxed);
    }
}

/// Kept ranges that hold pages of `section` go.
fn range_forget(section: usize) {
    let mut g = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = g.as_mut() else { return };
    let gone: Vec<Pieces> = r.by.keys().filter(|k| k.iter().any(|p| p.0 == section)).cloned().collect();
    for key in gone {
        r.by.remove(&key);
        r.bytes -= key.iter().map(|p| p.2).sum::<u64>();
    }
    r.order.retain(|k| r.by.contains_key(k));
}

// ---------------------------------------------------------------- lines

/// The frame-rate line's (`frames` since the last).
pub(crate) fn frame_line(frames: f64) {
    if !on() {
        return;
    }
    let n = |i: usize| COUNT[i].swap(0, Relaxed) as f64 / frames;
    let (marked, applied, submits, fast, slow, reaches, runs) = (n(0), n(1), n(2), n(3), n(4), n(5), n(6));
    let (versions, replayed, whole) = (n(7), n(8), n(9));
    let (windows, groups, refused, answered, cached, kept, joined) = (n(10), n(11), n(12), n(13), n(14), n(15), n(16));
    let misses: Vec<String> = (0..MISSES)
        .filter_map(|i| {
            let v = MISSED[i].swap(0, Relaxed);
            (v > 0).then(|| format!("{} {:.1}", MISS_NAMES[i], v as f64 / frames))
        })
        .collect();
    tracing::info!(
        "page list per frame (VICTORY_PAGE_LIST=1): table {} pages; {marked:.1} pages marked by maps and unmaps, {applied:.1} entries \
         applied at {submits:.2} submissions; GPU copies: {versions:.2} given, {replayed:.1} entries replayed, {whole:.2} made whole; \
         imports made: {windows:.2} windows, {groups:.2} groups ({refused:.2} refused, {joined:.2} sections joined), {kept:.2} ranges kept; \
         imports avoided: {answered:.2} window asks a group answered, {cached:.2} ranges already imported ({} made, {} avoided since the start); \
         lookups served: {fast:.1} from the table, {slow:.1} from the views (pending), {reaches:.1} ranges, {runs:.1} runs; misses: {}",
        FILLED.load(Relaxed),
        MADE_ALL.load(Relaxed),
        AVOIDED_ALL.load(Relaxed),
        if misses.is_empty() { "none".to_owned() } else { misses.join(", ") },
    );
}

/// The memory line's.
pub(crate) fn memory_line() {
    if !on() {
        return;
    }
    let g = state();
    let Some(s) = g.as_ref() else { return };
    let reserved: u64 = s.groups.iter().map(|g| g.len).sum();
    let covered: u64 = s.groups.iter().map(|g| g.covered).sum();
    let members: usize = s.groups.iter().map(|g| g.members.iter().filter(|m| m.3).count()).sum();
    let live = s.numbers.iter().filter(|n| n.is_some()).count();
    let (ranges, range_bytes) = RANGES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or((0, 0), |r| (r.by.len(), r.bytes));
    tracing::info!(
        "memory, page list: CPU table {} MB, {} GPU copies of {} MB, {} imports numbered ({} windows), {} groups ({} MB reserved, {} MB imported, {} sections), \
         {} ranges kept ({} MB), log {} entries",
        (u64::from(PAGES) * 8) >> 20,
        s.versions.len(),
        (u64::from(PAGES) * 8) >> 20,
        live,
        s.windows.len(),
        s.groups.len(),
        reserved >> 20,
        covered >> 20,
        members,
        ranges,
        range_bytes >> 20,
        s.log.len(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_pack_number_then_offset_and_lose_the_mark() {
        let e = pack(7, 0x30000);
        assert_eq!(e as u32, 7, "the number is the first dword, as the directory's");
        assert_eq!((e >> 32) as u32, 0x30000);
        assert_eq!(unpack(e | PENDING), (7, 0x30000));
        assert_eq!(gpu_entry(e | PENDING), e);
        assert_eq!(unpack(0), (0, 0));
    }

    #[test]
    fn a_copy_takes_the_changes_in_order_the_last_wins() {
        let mut copy = vec![0u64; 8];
        let log = [(1u32, pack(1, 0)), (2, pack(1, 0x10000)), (1, pack(2, 0x20000) | PENDING), (9, pack(3, 0))];
        // The one beyond the copy is not written.
        assert_eq!(replay(&mut copy, log.iter()), 3);
        assert_eq!(copy[1], pack(2, 0x20000));
        assert_eq!(copy[2], pack(1, 0x10000));
        assert_eq!(copy[0], 0);
    }

    #[test]
    fn a_group_takes_sections_while_room_and_members_last() {
        let m = 64 << 20;
        assert!(fits(0, 1024 * MIB, m, 0, 8));
        assert!(fits(1024 * MIB - m, 1024 * MIB, m, 7, 8));
        assert!(!fits(1024 * MIB - m + K64 as u64, 1024 * MIB, m, 3, 8), "no room");
        assert!(!fits(0, 1024 * MIB, m, 8, 8), "members at the most");
        assert!(!fits(u64::MAX, 1024 * MIB, m, 0, 8));
    }

    #[test]
    fn a_range_is_served_from_one_import_in_any_order() {
        let k = K64 as u32;
        assert_eq!(one_import(&[(3, 2 * k), (3, 0), (3, 5 * k)]), Ok((3, vec![2 * k, 0, 5 * k], false)));
        assert_eq!(one_import(&[(3, 2 * k), (3, 3 * k)]), Ok((3, vec![2 * k, 3 * k], true)));
        assert_eq!(one_import(&[(3, 0), (4, k)]), Err(Miss::Spread));
        assert_eq!(one_import(&[]), Err(Miss::Unmapped));
    }

    #[test]
    fn pieces_join_views_that_follow_in_a_section_and_name_holes() {
        let k = K64;
        let mut views = std::collections::BTreeMap::new();
        // Two views that follow each other in section 5, a hole, one of section 6.
        views.insert(0x100000, (k, 5usize, 0u64));
        views.insert(0x100000 + k, (k, 5, k as u64));
        views.insert(0x100000 + 3 * k, (k, 6, 7 * k as u64));
        let p = pieces_of(&views, 0x100000, 4 * k);
        assert_eq!(p, vec![(5, 0, 2 * k as u64), (0, 0, k as u64), (6, 7 * k as u64, k as u64)]);
        // The same pages mapped elsewhere are the same pieces.
        let moved: std::collections::BTreeMap<usize, (usize, usize, u64)> = views.iter().map(|(&a, &v)| (a + 0x4000_0000, v)).collect();
        assert_eq!(pieces_of(&moved, 0x4010_0000, 4 * k), p);
        // From inside a view.
        assert_eq!(pieces_of(&views, 0x100000 + k, k), vec![(5, k as u64, k as u64)]);
    }
}
