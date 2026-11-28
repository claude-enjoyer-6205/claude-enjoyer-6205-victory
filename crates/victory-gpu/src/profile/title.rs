//! The profile's part on the title's own threads: where the title's code
//! spends its time, by function, by kind of thread and by the last three
//! functions of the title's on the stack, and how much of its threads' time
//! is the title's code, the runtime's calls made for it and waits.
//!
//! Functions are known by the title image's own function table (`.pdata`):
//! an address is counted at the start of the function it lies in, given as
//! `T+0x<offset>` (the function's start as an offset into the image; the
//! image maps the title's executable at its own offsets).
//! A script outside this repository can turn them into the executable's
//! function starts (from its `.pdata`) and guess at the subsystem from the
//! text each function refers to.
//!
//! A thread is the title's if a sample of it found the title's code at the
//! top of its stack or among its callers. A sample at the runtime's own code
//! has no stack walked (that is how the profile is cheap), so time inside
//! the runtime's calls counts by thread only, not by the title's function
//! that called.

use std::collections::HashMap;

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

use super::{Image, Modules, Seen, Thread, own_code, waits};

/// Lines of each listing.
const FUNCTIONS: usize = 60;
const CALLING_OUT: usize = 30;
const STACKS: usize = 40;

/// The prefix of the title image's file name (`victory-loader` names it).
const PREFIX: &str = "victory-image-";

/// The title's image: where it is mapped, its file's name, its function
/// table.
struct Title {
    base: u64,
    name: String,
    image: Image,
}

/// The title's image among the process's modules, if one is loaded.
fn find() -> Option<Title> {
    // SAFETY: plain queries; the snapshot's handle is closed below; the
    // title's image stays mapped for the process's life.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, GetCurrentProcessId());
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: MODULEENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<MODULEENTRY32W>() as u32;
        let mut more = Module32FirstW(snapshot, &mut entry) != 0;
        let mut found = None;
        while more {
            let len = entry.szModule.iter().position(|&c| c == 0).unwrap_or(entry.szModule.len());
            let name = String::from_utf16_lossy(&entry.szModule[..len]).to_ascii_lowercase();
            if name.starts_with(PREFIX) && !entry.modBaseAddr.is_null() {
                let base = entry.modBaseAddr as u64;
                found = Image::mapped(entry.modBaseAddr.cast_const()).map(|image| Title { base, name, image });
                break;
            }
            more = Module32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        found
    }
}

impl Title {
    /// The start of the function the address lies in, as an offset into the
    /// image (`after_call`: a return address, which may lie past its call's
    /// function), and whether the table had it; else the address's own.
    fn function(&self, address: u64, after_call: bool) -> (u32, bool) {
        let at = if after_call { address.saturating_sub(1) } else { address };
        match self.image.function_at(at) {
            Some(range) => ((range.start - self.base) as u32, true),
            None => ((address - self.base) as u32, false),
        }
    }

    fn named(&self, (start, known): (u32, bool)) -> String {
        if known { format!("T+{start:#x}") } else { format!("T+{start:#x}(no table entry)") }
    }
}

/// Where a sample of a thread of the title's found it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Doing {
    /// In the title's code.
    Title,
    /// In the runtime's own code (its calls for the title, or its own work).
    Runtime,
    /// Waiting, under a call of the runtime's.
    WaitingInOurs,
    /// Waiting in the system, called by the title (or by a library) itself.
    WaitingElse,
    /// At work in the system's libraries (or the driver's).
    System,
}

const DOINGS: [(Doing, &str); 5] = [
    (Doing::Title, "title code"),
    (Doing::Runtime, "the runtime's code"),
    (Doing::WaitingInOurs, "waiting in the runtime's calls"),
    (Doing::WaitingElse, "waiting in the system's calls"),
    (Doing::System, "the system's code"),
];

#[derive(Default)]
struct Kind {
    threads: Vec<usize>,
    samples: u64,
    doing: HashMap<Doing, u64>,
}

pub(super) fn report(known: &[Thread], samples: &HashMap<(usize, Seen), u32>, seconds: f64, modules: &mut Modules) {
    let Some(title) = find() else {
        tracing::info!("profile: title: no image of the title's is loaded (`{PREFIX}*`)");
        return;
    };
    let (own_from, own_to) = own_code();
    let in_title = |a: u64| title.image.contains(a);
    // A thread is the title's if any of its samples has the title's code.
    let mut of_title = vec![false; known.len()];
    for &(thread, seen) in samples.keys() {
        if in_title(seen.rip) || seen.chain.iter().take_while(|a| **a != 0).any(|a| in_title(*a)) {
            of_title[thread] = true;
        }
    }
    let mut kinds: HashMap<String, Kind> = HashMap::new();
    let mut functions: HashMap<(u32, bool), u64> = HashMap::new();
    let mut calling_out: HashMap<String, u64> = HashMap::new();
    let mut stacks: HashMap<String, u64> = HashMap::new();
    let mut all = 0u64;
    for (&(thread, seen), &n) in samples.iter() {
        if !of_title[thread] {
            continue;
        }
        let n = u64::from(n);
        all += n;
        let chain: Vec<u64> = seen.chain.iter().copied().take_while(|a| *a != 0).collect();
        let doing = if in_title(seen.rip) {
            Doing::Title
        } else if (own_from..own_to).contains(&seen.rip) {
            Doing::Runtime
        } else {
            let (_, symbol, named) = modules.place(seen.rip);
            if named && waits(&symbol) {
                // Under a call of ours if the runtime's code is below the
                // title's first frame (or there is none of the title's).
                let ours = chain.iter().take_while(|a| !in_title(**a)).any(|a| (own_from..own_to).contains(a));
                if ours { Doing::WaitingInOurs } else { Doing::WaitingElse }
            } else {
                Doing::System
            }
        };
        let kind = known[thread].name.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
        let k = kinds.entry(kind).or_default();
        k.samples += n;
        *k.doing.entry(doing).or_default() += n;
        if !k.threads.contains(&thread) {
            k.threads.push(thread);
        }
        // The title's functions on the stack, the innermost first.
        let mut frames: Vec<(u32, bool)> = Vec::new();
        if doing == Doing::Title {
            frames.push(title.function(seen.rip, false));
        }
        frames.extend(chain.iter().filter(|a| in_title(**a)).map(|&a| title.function(a, true)));
        frames.dedup();
        if doing == Doing::Title
            && let Some(&first) = frames.first()
        {
            *functions.entry(first).or_default() += n;
        } else if let Some(&first) = frames.first() {
            let what = DOINGS.iter().find(|d| d.0 == doing).map_or("", |d| d.1);
            *calling_out.entry(format!("{} in {what}", title.named(first))).or_default() += n;
        }
        if !frames.is_empty() {
            let top: Vec<String> = frames.iter().take(3).map(|&f| title.named(f)).collect();
            *stacks.entry(top.join(" <- ")).or_default() += n;
        }
    }
    let share = |k: u64| k as f64 * 100.0 / all.max(1) as f64;
    let mut doing_all: HashMap<Doing, u64> = HashMap::new();
    for k in kinds.values() {
        for (d, n) in &k.doing {
            *doing_all.entry(*d).or_default() += n;
        }
    }
    let split = |doing: &HashMap<Doing, u64>, of: u64| {
        DOINGS
            .iter()
            .map(|(d, what)| format!("{what} {:.1}%", doing.get(d).copied().unwrap_or(0) as f64 * 100.0 / of.max(1) as f64))
            .collect::<Vec<_>>()
            .join(", ")
    };
    tracing::info!(
        "profile: title: image {} at {:#x}; {} of its threads sampled, {all} samples: {}",
        title.name,
        title.base,
        of_title.iter().filter(|t| **t).count(),
        split(&doing_all, all)
    );
    let mut kinds: Vec<(String, Kind)> = kinds.into_iter().collect();
    kinds.sort_unstable_by(|a, b| b.1.samples.cmp(&a.1.samples).then_with(|| a.0.cmp(&b.0)));
    for (kind, k) in &kinds {
        let used: u64 = k.threads.iter().map(|&t| known[t].used.0 + known[t].used.1).sum();
        tracing::info!(
            "profile: title thread [{kind}]: {} threads, busy {:.0}% of one core (processor time), {} samples: {}",
            k.threads.len(),
            used as f64 / 1e5 / seconds,
            k.samples,
            split(&k.doing, k.samples)
        );
    }
    let sorted = |map: HashMap<String, u64>| {
        let mut v: Vec<(String, u64)> = map.into_iter().collect();
        v.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    };
    let functions: HashMap<String, u64> = functions.into_iter().map(|(f, n)| (title.named(f), n)).collect();
    for (function, n) in sorted(functions).into_iter().take(FUNCTIONS) {
        tracing::info!("profile: title function {function}: {:.2}% of the title's threads' samples", share(n));
    }
    for (place, n) in sorted(calling_out).into_iter().take(CALLING_OUT) {
        tracing::info!("profile: title calls out of {place}: {:.2}%", share(n));
    }
    for (stack, n) in sorted(stacks).into_iter().take(STACKS) {
        tracing::info!("profile: title stack {stack}: {:.2}%", share(n));
    }
}
