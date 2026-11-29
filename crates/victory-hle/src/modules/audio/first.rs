//! The title's threads first (Linux, under Wine): our own threads and the
//! drivers' run at a higher nice than the title's.
//!
//! The title's sound mixer (fmod, in the title) writes a 10 ms block to the
//! host every period from a block its mixer thread made ahead; when that
//! thread has not run in time the block goes out as zeros. With 4 cores
//! busy (a Steam Deck class test: 4 cores, 8 threads online) about 18 blocks a
//! second were zeros: 10-20 ms dropouts in the game's own stream, ~1000 a
//! minute, while our XMA rings and the host's buffer never ran dry
//! (counters of `modules::audio` and recordings of the stream). Windows thread
//! priorities do not reach Linux under Wine (every thread is nice 0, and a
//! process may not lower its nice below 0), but it may raise the nice of
//! its own threads: with ours at 10, 13-16 zero blocks a second became ~3,
//! at 19 ~1-2 (dropouts 712-754 a minute -> 64-102), the median frame
//! within 0.1 ms (docs/audio-dropouts.md).
//!
//! Wine's ntdll starts a native shell for it (`__wine_unix_spawnvp`; a
//! direct system call from here could be taken for a Windows one: Proton
//! catches them). Started as a child of this process (waited for, so not
//! double-forked), the shell takes its parent's id (not `/proc/self`, which
//! a Wine process opens through the wineserver: it named the wineserver)
//! and leaves a loop behind that every 2 s gives each thread of this
//! process still at nice 0 the nice asked for, but the title's (`title-*`,
//! and the main thread), Wine's audio feeder (`audio_client_main`) and our
//! XMA decoder, which feeds the title's mixer. It ends with the process.
//! Nothing on Windows.

use std::ffi::{CString, c_char};
use std::sync::Once;

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

/// `VICTORY_RUNTIME_NICE` (setting `runtime_nice`, default `auto`): the nice
/// our threads get, 1-19; 0: as Wine leaves them. `auto` (or unset): 19 when
/// the process has 8 logical processors or fewer, else 0 (on a desktop with
/// processors to spare, a browser or a build would outrank our threads and
/// cost frame time; not measured, so not done). A thread's nice cannot be
/// lowered again by the process, so a change applies at the next start.
pub fn nice() -> u32 {
    let asked = victory_settings::var("VICTORY_RUNTIME_NICE");
    match asked.as_deref().map(str::trim).and_then(|v| v.parse::<f64>().ok()) {
        Some(n) => n.clamp(0.0, 19.0) as u32,
        None => auto(std::thread::available_parallelism().map_or(0, usize::from)),
    }
}

/// `auto` for a process with `processors` logical processors (0: unknown).
fn auto(processors: usize) -> u32 {
    if (1..=8).contains(&processors) { 19 } else { 0 }
}

const SCRIPT: &str = r#"P=$PPID; N=$1
case "$(tr '\0' ' ' < /proc/$P/cmdline 2>/dev/null)" in *victory*) ;; *) exit 0;; esac
(
trap '' HUP
while [ -d /proc/$P ]; do
  for t in /proc/$P/task/*; do
    read -r c < $t/comm 2>/dev/null || continue
    case "$c" in title-*|main|audio_client*|"victory XMA"*) continue;; esac
    read -r s < $t/stat 2>/dev/null || continue
    s=${s##*) }; set -- $s
    [ "${17}" = 0 ] && renice -n $N -p ${t##*/} >/dev/null 2>&1
  done
  sleep 2
done
) </dev/null >/dev/null 2>&1 &
echo $P"#;

/// Starts the loop, once.
pub fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let nice = nice();
        if nice == 0 {
            tracing::info!(
                processors = std::thread::available_parallelism().map_or(0, usize::from),
                "title threads first: off"
            );
            return;
        }
        // SAFETY: looking up an export of the loaded ntdll.
        let spawn = unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            if ntdll.is_null() {
                return;
            }
            GetProcAddress(ntdll, c"__wine_unix_spawnvp".as_ptr().cast())
        };
        let Some(spawn) = spawn else {
            return; // not Wine
        };
        let args: Vec<CString> = ["bash", "-c", SCRIPT, "victory-nice", &nice.to_string()]
            .iter()
            .map(|a| CString::new(*a).expect("no NUL"))
            .collect();
        let mut argv: Vec<*mut c_char> = args.iter().map(|a| a.as_ptr().cast_mut()).collect();
        argv.push(std::ptr::null_mut());
        // SAFETY: `NTSTATUS __wine_unix_spawnvp(char *const argv[], int wait)`;
        // the strings live through the call. Waited for: the shell exits at
        // once, leaving its loop.
        let status = unsafe {
            let spawn: unsafe extern "C" fn(*const *mut c_char, i32) -> i32 = std::mem::transmute(spawn);
            spawn(argv.as_ptr(), 1)
        };
        tracing::info!(
            nice,
            processors = std::thread::available_parallelism().map_or(0, usize::from),
            status = format_args!("{status:#x}"),
            "title threads first: our threads' nice"
        );
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn auto_yields_on_eight_processors_or_fewer() {
        assert_eq!(super::auto(8), 19);
        assert_eq!(super::auto(4), 19);
        assert_eq!(super::auto(32), 0);
        assert_eq!(super::auto(0), 0, "unknown");
    }
}
