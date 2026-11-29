//! Which processors our own threads run on: where a processor has two kinds
//! of cores, where `VICTORY_SUBMIT_CORE` gives the submitting thread a
//! core of its own, and where `VICTORY_CCD` sorts our threads by last-level
//! cache (below). `cpu_sets` and `keep_on_fast_cores` are
//! fxceless/victory-fork's (`framelog.rs`, commit 0b0074e0, GPL-3.0-or-later,
//! as this).

/// The system's processor sets of group 0: each one's id and its efficiency
/// class (higher is faster).
fn cpu_sets() -> Vec<(u32, u8)> {
    cpu_sets_placed().into_iter().map(|(id, class, _)| (id, class)).collect()
}

/// [`cpu_sets`], each with its logical processor's number too.
fn cpu_sets_placed() -> Vec<(u32, u8, u8)> {
    use windows_sys::Win32::System::SystemInformation::{GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe { GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut bytes, GetCurrentProcess(), 0) };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe { GetSystemCpuSetInformation(buffer.as_mut_ptr().cast(), bytes, &mut bytes, GetCurrentProcess(), 0) };
    let mut sets = Vec::new();
    let mut at = 0usize;
    while ok != 0 && at + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe { &*(buffer.as_ptr().cast::<u8>().add(at).cast::<SYSTEM_CPU_SET_INFORMATION>()) };
        if info.Size == 0 {
            break;
        }
        // SAFETY: the record's type is CpuSet (the only one there is).
        let set = unsafe { &info.Anonymous.CpuSet };
        if set.Group == 0 {
            sets.push((set.Id, set.EfficiencyClass, set.LogicalProcessorIndex));
        }
        at += info.Size as usize;
    }
    sets
}

/// The sets of the fastest class, if there are slower ones too.
fn fast_of(sets: &[(u32, u8)]) -> Vec<u32> {
    let best = sets.iter().map(|c| c.1).max().unwrap_or(0);
    let fast: Vec<u32> = sets.iter().filter(|c| c.1 == best).map(|c| c.0).collect();
    if fast.len() == sets.len() { Vec::new() } else { fast }
}

/// `VICTORY_FAST_CORES`: 0: no thread asks; 1: the threads a frame waits for
/// one by one; 2 (the default): the threads they share their work with too;
/// 3: those that work beside the rest as well (lists translated, descriptors
/// made): more threads by then than the fast cores run at a time, while the
/// slow ones stood idle.
fn stage() -> u32 {
    static STAGE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *STAGE.get_or_init(|| std::env::var("VICTORY_FAST_CORES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(2))
}

/// Asks the system to run the calling thread, which a frame waits for, on
/// the fast cores only, where the processor has two kinds. That fork's submit
/// thread was found on a slow one in 1,529 looks of 24,021. (A selection of
/// processors is a preference the scheduler keeps unless nothing of it is
/// free.) The title's threads are not asked for.
pub(crate) fn keep_on_fast_cores(what: &str) {
    stay_off_submit_core();
    ask(what, 1);
}

/// [`keep_on_fast_cores`] for the thread that prepares and sends the
/// submissions (`victory-submit`): also the thread [`submit_core`] keeps on
/// a core of its own.
pub(crate) fn keep_submitting(what: &str) {
    keep(true);
    ask(what, 1);
}

/// [`keep_on_fast_cores`] for one of the threads a submission's preparing or
/// a landing shares its work with.
pub(crate) fn keep_helper_on_fast_cores(what: &str) {
    stay_off_submit_core();
    ask(what, 2);
}

/// [`keep_on_fast_cores`] for one of many threads whose work is ahead of what
/// a frame waits for.
pub(crate) fn keep_many_on_fast_cores(what: &str) {
    stay_off_submit_core();
    ask(what, 3);
}

/// The calling thread, one of the runtime's own, is kept off the core that
/// [`submit_core`] gives the submitting thread, while it does (nothing
/// otherwise).
pub(crate) fn stay_off_submit_core() {
    keep(false);
}

/// Where `VICTORY_SUBMIT_CORE` puts the submitting thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    /// The logical processor (as Windows, or Wine, numbers them).
    core: u32,
    /// The logical processors of its physical core (it and its sibling):
    /// what the runtime's other threads keep off.
    alone: usize,
    /// The process's own.
    all: usize,
}

/// `VICTORY_SUBMIT_CORE=<n|auto>` (unset or `off`: nothing, as before): the
/// thread that prepares and sends submissions (`victory-submit`, there with
/// `VICTORY_ASYNC_SUBMIT=1` or `VICTORY_THIN=1`) runs on logical processor
/// `n` alone (`SetThreadAffinityMask`, which Wine maps to the kernel's
/// affinity; `SetThreadIdealProcessor` too), and the runtime's other kept
/// threads (helpers of refreshes and landings, translating threads, the
/// heap-sync, beside and relay threads, the pipeline makers, ...) keep off
/// both logical processors of that physical core. `auto`: the first logical
/// processor of the second physical core (the first takes most interrupts
/// on Linux). The title's own threads are not moved.
///
/// The submitting thread's round is what a frame waits for here (about
/// 30 ms "preparing" of a 46-50 ms frame, CPU-bound). On a machine of one
/// kind of core [`keep_on_fast_cores`] asks for nothing, so the thread goes
/// wherever the scheduler puts it, across both core complexes, and meets the
/// runtime's other busy threads there. Another tree (Ryzen 5 3600, CPU-bound)
/// measured -10 ms a frame by an in-process A/B for pinning its submitting
/// thread to its own core. Not measured here. (Keeping the whole process on
/// one core complex was: no change, performance.md rank 48.)
///
/// Diagnostics: A/B-able live (`VICTORY_AB=<s>,VICTORY_SUBMIT_CORE`): the
/// core is this variable's value if it names one, else `auto`; at each
/// change of phase every kept thread is placed again, or given back the
/// process's processors.
fn submit_core() -> Option<Place> {
    static PLACE: std::sync::OnceLock<Option<Place>> = std::sync::OnceLock::new();
    *PLACE.get_or_init(|| {
        let value = std::env::var("VICTORY_SUBMIT_CORE").ok();
        let value = value.as_deref().map(str::trim).filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("off"));
        #[cfg(feature = "diagnostics")]
        let value = value.or_else(|| crate::ab::bit("VICTORY_SUBMIT_CORE").map(|_| "auto"));
        let value = value?;
        let mut all = 0usize;
        let mut system = 0usize;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
        // SAFETY: our own process, two words to write.
        if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut all, &mut system) } == 0 || all == 0 {
            tracing::warn!(error = %std::io::Error::last_os_error(), "VICTORY_SUBMIT_CORE: the process's processors are not known: not placed");
            return None;
        }
        let place = choose(value, &physical_cores(), all);
        match place {
            Some(p) => tracing::info!(
                core = p.core,
                siblings = format_args!("{:#x}", p.alone),
                process = format_args!("{:#x}", p.all),
                "VICTORY_SUBMIT_CORE: the submitting thread on its own logical processor, the runtime's other threads off its physical core"
            ),
            None => tracing::warn!(value, process = format_args!("{:#x}", all), "VICTORY_SUBMIT_CORE: no such processor of the process's: not placed"),
        }
        place
    })
}

/// Of [`submit_core`]: the place `value` names, given the physical cores'
/// masks of group 0 (in any order) and the process's mask. `None` if it
/// names none of the process's processors, or leaves no other for the rest.
fn choose(value: &str, cores: &[usize], all: usize) -> Option<Place> {
    let mut ours: Vec<usize> = cores.iter().map(|m| m & all).filter(|&m| m != 0).collect();
    ours.sort_unstable();
    let core = if value.eq_ignore_ascii_case("auto") {
        match ours.get(1).or(ours.first()) {
            Some(m) => m.trailing_zeros(),
            None => all.trailing_zeros(),
        }
    } else {
        value.parse::<u32>().ok()?
    };
    let bit = 1usize.checked_shl(core)?;
    if all & bit == 0 {
        return None;
    }
    let alone = ours.iter().copied().find(|m| m & bit != 0).unwrap_or(bit) | bit;
    (all & !alone != 0).then_some(Place { core, alone, all })
}

/// The masks of the physical cores' logical processors, of group 0.
fn physical_cores() -> Vec<usize> {
    use windows_sys::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut bytes) };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, buffer.as_mut_ptr().cast(), &mut bytes) };
    let mut cores = Vec::new();
    let mut at = 0usize;
    // (The record's fixed part: relationship and size, then the core's.)
    while ok != 0 && at + 8 <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe { &*(buffer.as_ptr().cast::<u8>().add(at).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()) };
        if info.Size == 0 {
            break;
        }
        if info.Relationship == RelationProcessorCore {
            // SAFETY: a core's record; its first group's mask is there.
            let group = unsafe { info.Anonymous.Processor.GroupMask[0] };
            if group.Group == 0 && group.Mask != 0 {
                cores.push(group.Mask);
            }
        }
        at += info.Size as usize;
    }
    cores
}

/// The runtime's threads [`submit_core`] places: a handle of each (usize),
/// and whether it is the submitting thread.
static KEPT: std::sync::Mutex<Vec<(usize, bool)>> = std::sync::Mutex::new(Vec::new());

/// Whether [`submit_core`]'s place is in force now (diagnostics: it changes
/// with the A/B's phases).
static IN_FORCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// At the start: in force as asked; in an A/B that names it, off until its
/// phase comes.
fn in_force_at_start() -> bool {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        #[cfg(feature = "diagnostics")]
        let on = crate::ab::pick("VICTORY_SUBMIT_CORE").unwrap_or(true);
        #[cfg(not(feature = "diagnostics"))]
        let on = true;
        IN_FORCE.store(on, std::sync::atomic::Ordering::SeqCst);
    });
    IN_FORCE.load(std::sync::atomic::Ordering::SeqCst)
}

/// The calling thread joins [`KEPT`] and is placed as it stands now.
fn keep(submitting: bool) {
    let Some(place) = submit_core() else {
        return;
    };
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: a real handle of our own thread, from its pseudo-handle.
    let ok = unsafe {
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut handle, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok == 0 {
        return;
    }
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let on = in_force_at_start();
    place_one(handle as usize, submitting, on, place);
    kept.push((handle as usize, submitting));
}

/// One kept thread placed: in force or not.
fn place_one(handle: usize, submitting: bool, on: bool, place: Place) {
    use windows_sys::Win32::System::Threading::{SetThreadAffinityMask, SetThreadIdealProcessor};
    let mask = match (on, submitting) {
        (true, true) => 1usize << place.core,
        (true, false) => place.all & !place.alone,
        (false, _) => place.all,
    };
    // SAFETY: a handle of a thread of ours, kept open for the run; a mask
    // inside the process's.
    unsafe {
        SetThreadAffinityMask(handle as _, mask);
        if on && submitting {
            SetThreadIdealProcessor(handle as _, place.core);
        }
    }
}

/// Diagnostics: the A/B turned `VICTORY_SUBMIT_CORE` on or off: every kept
/// thread placed again (before the phase's bits change, by the thread that
/// presents).
#[cfg(feature = "diagnostics")]
pub(crate) fn submit_core_switched(on: bool) {
    let Some(place) = submit_core() else {
        return;
    };
    in_force_at_start();
    let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    IN_FORCE.store(on, std::sync::atomic::Ordering::SeqCst);
    for &(handle, submitting) in kept.iter() {
        place_one(handle, submitting, on, place);
    }
    tracing::info!(on, core = place.core, threads = kept.len(), "VICTORY_SUBMIT_CORE: the runtime's threads placed again (A/B)");
}

fn ask(what: &str, from: u32) {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadSelectedCpuSets};
    static FAST: std::sync::OnceLock<(Vec<u32>, usize)> = std::sync::OnceLock::new();
    let (fast, of) = FAST.get_or_init(|| {
        let sets = cpu_sets();
        (fast_of(&sets), sets.len())
    });
    // All alike (or nothing known): nothing to ask for; where `VICTORY_CCD`
    // may place threads, every one that asks is known to it, whatever
    // `VICTORY_FAST_CORES` says (that one is for two kinds of cores).
    if fast.is_empty() {
        ccd_register(what, from);
        return;
    }
    if stage() < from {
        return;
    }
    // SAFETY: our own thread and a list of the system's own set ids.
    let ok = unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), fast.as_ptr(), fast.len() as u32) };
    if ok == 0 {
        tracing::warn!(what, error = %std::io::Error::last_os_error(), "the thread could not be kept on the fast cores");
    } else {
        tracing::info!(what, fast = fast.len(), of, "the thread is kept on the fast cores (VICTORY_FAST_CORES=0: not)");
    }
}

// `VICTORY_CCD`: on a processor with two or more last-level caches of one
// size (a Ryzen with two core complexes: here a Strix Halo, logical
// processors 0-7,16-23 and 8-15,24-31), our own threads are sorted by cache,
// so that the many that translate lists do not push the title's threads and
// the thread a frame waits for out of their cache. From libsmqg-hle 31e5615
// (GPL-3.0-or-later, as this; itself adapted from the patch motioncsgo
// posted in avatarmanz/VIctory-7900XTX issue 399), which selects CPU sets.
// Wine's `SetThreadSelectedCpuSets` is a stub that says yes and does nothing
// (kernelbase, GE-Proton 11-14: "thread %p, cpu_set_ids %p, count %lu
// stub."), so under Wine the threads' affinity masks are set instead
// (`SetThreadAffinityMask`, which Wine hands to the kernel), from the caches
// `GetLogicalProcessorInformationEx` tells of (Wine reads them from /sys).
// A mask is a rule where a set selection is a preference: a thread kept to
// one cache stays there when all of its processors are busy.
//
// Not `VICTORY_SUBMIT_CORE` (one core for the submitting thread alone,
// measured as nothing here): the two set the same masks, so with that one
// asked for this one does nothing.

/// What `VICTORY_CCD` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ccd {
    /// Nothing: every thread wherever the scheduler puts it, as before.
    Off,
    /// The many threads whose work is ahead of what a frame waits for (list
    /// translators and their like, [`keep_many_on_fast_cores`]) on the caches
    /// without processor 0; the submitting thread, the threads a frame waits
    /// for and their helpers on the cache with it, beside the title.
    Near,
    /// Every thread of ours that asks, on the caches without processor 0.
    Far,
}

/// `near`, `far` (or `1`); anything else, `off` and `0` among it: off.
fn ccd_from(text: Option<&str>) -> Ccd {
    match text.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("far") | Some("1") => Ccd::Far,
        // Unset or empty: near, the default since 2026-11-28 (in-process A/B on this
        // APU's two L3 groups under Wine: -1.5 ms a frame median, -1.2 mean, n=12).
        Some("near") | Some("") | None => Ccd::Near,
        _ => Ccd::Off,
    }
}

/// `VICTORY_CCD=near|far|off` (unset: near), as asked: what is in force when
/// it is. Diagnostics: with `VICTORY_AB=<s>,VICTORY_CCD` it is in force in
/// the phases that have it on only (every placed thread is placed again at
/// each change of phase, [`ccd_switched`]), and without a value of its own
/// it is `near` there.
fn ccd_asked() -> Ccd {
    static MODE: std::sync::OnceLock<Ccd> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let asked = ccd_from(std::env::var("VICTORY_CCD").ok().as_deref());
        #[cfg(feature = "diagnostics")]
        if asked == Ccd::Off && crate::ab::bit("VICTORY_CCD").is_some() {
            return Ccd::Near;
        }
        asked
    })
}

/// The largest cache over each logical processor of group 0 that has one:
/// the cache's processors and its size, once per cache.
fn last_level_caches() -> Vec<(usize, u32)> {
    use windows_sys::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationCache, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe { GetLogicalProcessorInformationEx(RelationCache, std::ptr::null_mut(), &mut bytes) };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe { GetLogicalProcessorInformationEx(RelationCache, buffer.as_mut_ptr().cast(), &mut bytes) };
    let mut caches = Vec::new();
    let mut at = 0usize;
    // (The record's fixed part: relationship and size, then the cache's.)
    while ok != 0 && at + 8 <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe { &*(buffer.as_ptr().cast::<u8>().add(at).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()) };
        if info.Size == 0 {
            break;
        }
        if info.Relationship == RelationCache {
            // SAFETY: a cache's record (asked for); its first group's mask is there.
            let (size, group) = unsafe { (info.Anonymous.Cache.CacheSize, info.Anonymous.Cache.Anonymous.GroupMask) };
            if group.Group == 0 && group.Mask != 0 {
                caches.push((group.Mask, size));
            }
        }
        at += info.Size as usize;
    }
    largest_over_each(&caches)
}

/// Of caches of every level (processors, size): the largest over each
/// processor, once per cache, by lowest processor.
fn largest_over_each(caches: &[(usize, u32)]) -> Vec<(usize, u32)> {
    let mut last: Vec<(usize, u32)> = Vec::new();
    for p in 0..usize::BITS {
        let Some(&best) = caches.iter().filter(|c| c.0 >> p & 1 != 0).max_by_key(|c| c.1) else {
            continue;
        };
        if !last.contains(&best) {
            last.push(best);
        }
    }
    last
}

/// Of the last-level caches (processors, size) and the process's own
/// processors `all`: those of the cache with the lowest processor (where the
/// title's threads begin) and those of the other caches, where there are
/// two or more caches, all of one size, apart, and the process has
/// processors of both. `None` otherwise: one cache, or caches of two sizes
/// (a stacked cache on one complex only), or nothing known.
fn ccd_groups(caches: &[(usize, u32)], all: usize) -> Option<(usize, usize)> {
    let size = caches.first()?.1;
    if caches.iter().any(|c| c.1 != size) {
        return None;
    }
    let home = caches.iter().map(|c| c.0).min_by_key(|m| m.trailing_zeros())?;
    let far = caches.iter().map(|c| c.0).filter(|&m| m != home).fold(0, |a, m| a | m);
    if home & far != 0 {
        return None;
    }
    let (near, far) = (home & all, far & all);
    (near != 0 && far != 0).then_some((near, far))
}

/// Whether we run under Wine (its ntdll exports `wine_get_version`).
fn under_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: ntdll is loaded in every process; names as C strings.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
    }
}

/// What `VICTORY_CCD` places threads by.
struct Groups {
    /// The process's own processors, those of them under the cache with the
    /// lowest one, and those under the other caches.
    all: usize,
    near: usize,
    far: usize,
    /// The CPU sets of `near` and of `far`, where threads are placed by set
    /// selection (Windows); `None`: by affinity mask (Wine).
    sets: Option<(Vec<u32>, Vec<u32>)>,
}

/// The processor's cache groups, if `VICTORY_CCD` has two to place threads
/// by: found once, at the first thread of ours that asks for a place (the
/// start), and logged there whether the switch is on or not.
fn groups() -> Option<&'static Groups> {
    static GROUPS: std::sync::OnceLock<Option<Groups>> = std::sync::OnceLock::new();
    GROUPS
        .get_or_init(|| {
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
            let caches = last_level_caches();
            let (mut all, mut system) = (0usize, 0usize);
            // SAFETY: our own process, two words to write.
            if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut all, &mut system) } == 0 {
                all = 0;
            }
            let split = ccd_groups(&caches, all);
            let wine = under_wine();
            let listed: Vec<String> = caches.iter().map(|c| format!("{:#x} ({} KiB)", c.0, c.1 >> 10)).collect();
            tracing::info!(
                "VICTORY_CCD: last-level caches of the processor [{}], the process's processors {all:#x}: {}; \
                 threads placed by {}; asked: {:?}",
                listed.join(", "),
                match split {
                    Some((near, far)) => format!("near {near:#x}, far {far:#x}"),
                    None => "no two groups alike, nothing to place by".to_string(),
                },
                if wine { "affinity mask (Wine: CPU set selection is a stub)" } else { "CPU set selection" },
                ccd_asked()
            );
            let (near, far) = split?;
            let sets = (!wine).then(|| {
                let of = |mask: usize| -> Vec<u32> {
                    cpu_sets_placed().into_iter().filter(|s| mask >> s.2 & 1 != 0).map(|s| s.0).collect()
                };
                (of(near), of(far))
            });
            Some(Groups { all, near, far, sets })
        })
        .as_ref()
}

/// The threads `VICTORY_CCD` places: a handle of each (usize) and its stage
/// (1: a frame waits for it; 2: a helper of those; 3: one of the many).
static CCD_KEPT: std::sync::Mutex<Vec<(usize, u32)>> = std::sync::Mutex::new(Vec::new());

/// Whether `VICTORY_CCD` is in force now (diagnostics: it changes with the
/// A/B's phases). Read and written under [`CCD_KEPT`]'s lock.
static CCD_IN_FORCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// At the start: in force as asked; in an A/B that names it, as its first
/// phase has it.
fn ccd_in_force_at_start() -> bool {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        #[cfg(feature = "diagnostics")]
        let on = crate::ab::pick("VICTORY_CCD").unwrap_or(true);
        #[cfg(not(feature = "diagnostics"))]
        let on = true;
        CCD_IN_FORCE.store(on, std::sync::atomic::Ordering::SeqCst);
    });
    CCD_IN_FORCE.load(std::sync::atomic::Ordering::SeqCst)
}

/// The calling thread, of stage `from`, is known to `VICTORY_CCD` from now
/// on and placed as that stands.
fn ccd_register(what: &str, from: u32) {
    let groups = groups();
    if ccd_asked() == Ccd::Off {
        return;
    }
    let Some(groups) = groups else {
        return;
    };
    if submit_core().is_some() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!("VICTORY_CCD does nothing with VICTORY_SUBMIT_CORE (both set the threads' processors): not placed"));
        return;
    }
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: a real handle of our own thread, from its pseudo-handle; kept for the run.
    let ok = unsafe {
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut handle, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok == 0 {
        return;
    }
    let mut kept = CCD_KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let on = ccd_in_force_at_start();
    let placed = ccd_place(handle as usize, from, on, groups);
    kept.push((handle as usize, from));
    tracing::info!(what, stage = from, on, placed, mode = ?ccd_asked(), "VICTORY_CCD: a thread of ours placed by cache");
}

/// Where a thread of stage `from` goes: `Some(true)` the caches without
/// processor 0, `Some(false)` the cache with it, `None` anywhere.
fn ccd_side(mode: Ccd, from: u32) -> Option<bool> {
    match mode {
        Ccd::Off => None,
        Ccd::Far => Some(true),
        Ccd::Near => Some(from >= 3),
    }
}

/// One thread placed: in force or not. Whether the system took it.
fn ccd_place(handle: usize, from: u32, on: bool, groups: &Groups) -> bool {
    use windows_sys::Win32::System::Threading::{SetThreadAffinityMask, SetThreadSelectedCpuSets};
    let side = ccd_side(if on { ccd_asked() } else { Ccd::Off }, from);
    match &groups.sets {
        Some((near, far)) => {
            let sets: &[u32] = match side {
                None => &[],
                Some(true) => far,
                Some(false) => near,
            };
            let list = if sets.is_empty() { std::ptr::null() } else { sets.as_ptr() };
            // SAFETY: a handle of a thread of ours, kept open for the run,
            // and the system's own set ids (none: the selection is cleared).
            unsafe { SetThreadSelectedCpuSets(handle as _, list, sets.len() as u32) != 0 }
        }
        None => {
            let mask = match side {
                None => groups.all,
                Some(true) => groups.far,
                Some(false) => groups.near,
            };
            // SAFETY: as above; a mask inside the process's.
            unsafe { SetThreadAffinityMask(handle as _, mask) != 0 }
        }
    }
}

/// Diagnostics: the A/B turned `VICTORY_CCD` on or off: every thread it
/// knows placed again (before the phase's bits change, by the thread that
/// presents). A mask or a selection can be set as often as wanted, so one
/// run measures both sides.
#[cfg(feature = "diagnostics")]
pub(crate) fn ccd_switched(on: bool) {
    let Some(groups) = groups() else {
        return;
    };
    ccd_in_force_at_start();
    let kept = CCD_KEPT.lock().unwrap_or_else(|e| e.into_inner());
    CCD_IN_FORCE.store(on, std::sync::atomic::Ordering::SeqCst);
    let placed = kept.iter().filter(|&&(handle, from)| ccd_place(handle, from, on, groups)).count();
    tracing::info!(on, mode = ?ccd_asked(), threads = kept.len(), placed, "VICTORY_CCD: our threads placed again (A/B)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_cores_are_those_of_the_best_class_if_there_is_a_worse_one() {
        assert_eq!(fast_of(&[(256, 1), (257, 1), (258, 0)]), [256, 257]);
        assert!(fast_of(&[(256, 0), (257, 0)]).is_empty());
        assert!(fast_of(&[]).is_empty());
        assert!(!cpu_sets().is_empty());
        std::thread::spawn(|| keep_on_fast_cores("test")).join().unwrap();
    }

    /// `VICTORY_SUBMIT_CORE`: a processor of the process's, its physical
    /// core kept for it, some left for the rest.
    #[test]
    fn the_submitting_thread_gets_a_core_of_the_process_and_its_sibling_is_kept_free() {
        // Four cores of two threads each, numbered as Linux does (siblings 4 apart).
        let cores = [0x11, 0x22, 0x44, 0x88];
        assert_eq!(choose("auto", &cores, 0xff), Some(Place { core: 1, alone: 0x22, all: 0xff }));
        assert_eq!(choose("6", &cores, 0xff), Some(Place { core: 6, alone: 0x44, all: 0xff }));
        assert_eq!(choose("AUTO", &cores[..1], 0x11), None, "nothing left for the rest");
        assert_eq!(choose("9", &cores, 0xff), None);
        assert_eq!(choose("70", &cores, 0xff), None);
        assert_eq!(choose("x", &cores, 0xff), None);
        // Not the process's: not chosen; the process's own cores counted only.
        assert_eq!(choose("1", &cores, 0xfd), None);
        assert_eq!(choose("auto", &cores, 0xee), Some(Place { core: 2, alone: 0x44, all: 0xee }));
        // No topology known: the processor alone.
        assert_eq!(choose("3", &[], 0xff), Some(Place { core: 3, alone: 0x8, all: 0xff }));
        assert!(!physical_cores().is_empty());
    }

    #[test]
    fn caches_alike_split_into_the_one_with_the_lowest_processor_and_the_rest() {
        const MB: u32 = 1 << 20;
        // A Strix Halo as Linux numbers it: siblings 16 apart, two caches.
        let halo = [(0x00ff_00ffusize, 32 * MB), (0xff00_ff00, 32 * MB)];
        assert_eq!(ccd_groups(&halo, 0xffff_ffff), Some((0x00ff_00ff, 0xff00_ff00)));
        // In any order; the process's own processors only.
        assert_eq!(ccd_groups(&[halo[1], halo[0]], 0x0fff_ffff), Some((0x00ff_00ff, 0x0f00_ff00)));
        // The process kept to one cache: nothing to place by.
        assert_eq!(ccd_groups(&halo, 0x00ff_00ff), None);
        assert_eq!(ccd_groups(&halo, 0), None);
        // Zen 2: four caches, one of them with processor 0.
        let zen2 = [(0x0f0fusize, 16 * MB), (0xf0f0, 16 * MB), (0x0f0f_0000, 16 * MB), (0xf0f0_0000, 16 * MB)];
        assert_eq!(ccd_groups(&zen2, 0xffff_ffff), Some((0x0f0f, 0xffff_f0f0)));
        // One cache; a stacked cache on one complex only; nothing known.
        assert_eq!(ccd_groups(&halo[..1], 0xffff_ffff), None);
        assert_eq!(ccd_groups(&[(0x00ff_00ff, 96 * MB), (0xff00_ff00, 32 * MB)], 0xffff_ffff), None);
        assert_eq!(ccd_groups(&[], 0xffff_ffff), None);
        // The largest cache over each processor, once.
        let levels = [(0x0101usize, 48 << 10), (0x0101, MB), (0x00ff_00ff, 32 * MB), (0x0202, MB), (0xff00_ff00, 32 * MB)];
        assert_eq!(largest_over_each(&levels), halo);
    }

    #[test]
    fn the_mode_reads_near_far_or_off_and_sorts_the_stages() {
        assert_eq!(ccd_from(Some("far")), Ccd::Far);
        assert_eq!(ccd_from(Some(" FAR ")), Ccd::Far);
        assert_eq!(ccd_from(Some("1")), Ccd::Far);
        assert_eq!(ccd_from(Some("Near")), Ccd::Near);
        assert_eq!(ccd_from(None), Ccd::Near);
        assert_eq!(ccd_from(Some("")), Ccd::Near);
        for off in [Some("0"), Some("off"), Some("other")] {
            assert_eq!(ccd_from(off), Ccd::Off);
        }
        // Near: the many away, the submitting thread and the helpers beside the title.
        assert_eq!([1, 2, 3].map(|s| ccd_side(Ccd::Near, s)), [Some(false), Some(false), Some(true)]);
        assert_eq!([1, 2, 3].map(|s| ccd_side(Ccd::Far, s)), [Some(true); 3]);
        assert_eq!([1, 2, 3].map(|s| ccd_side(Ccd::Off, s)), [None; 3]);
    }

    /// What this machine tells of its caches, and that a thread's mask can
    /// be set and set back (how `VICTORY_CCD` places under Wine, and why an
    /// A/B can switch it while the title runs).
    #[test]
    fn this_machine_s_caches_are_read_and_a_thread_is_placed_and_freed_again() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetProcessAffinityMask, SetThreadAffinityMask};
        let caches = last_level_caches();
        assert!(!caches.is_empty());
        assert!(caches.iter().all(|c| c.0 != 0 && c.1 > 0));
        let (mut all, mut system) = (0usize, 0usize);
        // SAFETY: our own process, two words to write.
        assert_ne!(unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut all, &mut system) }, 0);
        let split = ccd_groups(&caches, all);
        eprintln!("this machine: wine {}, caches {caches:x?}, process {all:#x}, groups {split:x?}", under_wine());
        let Some((near, far)) = split else {
            return;
        };
        assert_eq!(near & far, 0);
        std::thread::spawn(move || {
            // SAFETY: our own thread; masks inside the process's. Each call
            // gives the mask before it.
            unsafe {
                assert_eq!(SetThreadAffinityMask(GetCurrentThread(), far), all);
                assert_eq!(SetThreadAffinityMask(GetCurrentThread(), near), far);
                assert_eq!(SetThreadAffinityMask(GetCurrentThread(), all), near);
                assert_eq!(SetThreadAffinityMask(GetCurrentThread(), all), all);
            }
        })
        .join()
        .unwrap();
    }
}
