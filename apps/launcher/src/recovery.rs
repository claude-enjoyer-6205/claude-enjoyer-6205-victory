//! After a crash: what the last run came to, the log line that says why,
//! and Safe mode for the next start.
//!
//! A run is judged from its log when it ends:
//! - Crashed: the log has a crash line (an unhandled exception, a lost
//!   device, a panic, the title's own crash reporter), whatever the exit
//!   code (a wrapper may exit 0);
//! - NoWorld: it ended without reaching the world (no frame with more
//!   than [`WORLD_DRAWS`] draws) and with an error code, or within
//!   [`QUICK_END_SECONDS`] seconds: the title's crashes at its start show
//!   nothing on the screen;
//! - Stopped: the user pressed Stop;
//! - Ok: anything else.
//!
//! After Crashed or NoWorld the Play page offers Safe mode: [`safe_pairs`]
//! (every setting at its default, then a light preset, no frame generation,
//! no unified memory) and [`SAFE_ENV`]. The settings file is kept first as
//! `settings.cfg.before-safe-mode`.

use serde::{Deserialize, Serialize};

/// A frame with more draws than this is the world (the title's menus and
/// loading screens draw a few hundred at most).
pub const WORLD_DRAWS: u64 = 3000;
/// A run ending this quickly without the world counts as failed.
pub const QUICK_END_SECONDS: u64 = 45;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Ok,
    Stopped,
    Crashed,
    NoWorld,
}

impl Outcome {
    pub fn failed(self) -> bool {
        matches!(self, Outcome::Crashed | Outcome::NoWorld)
    }
}

/// launcher.toml's record of the last play run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LastRun {
    pub outcome: Outcome,
    /// The log line that says why (a damaged-files line first).
    #[serde(default)]
    pub key_line: Option<String>,
    /// A game file the log names as damaged or incomplete.
    #[serde(default)]
    pub damaged_file: Option<String>,
    #[serde(default)]
    pub reached_world: bool,
    #[serde(default)]
    pub seconds: u64,
    /// The run was in Safe mode.
    #[serde(default)]
    pub safe_mode: bool,
    /// The user put the offer away.
    #[serde(default)]
    pub dismissed: bool,
}

impl LastRun {
    /// Offer Safe mode at the next start.
    pub fn offer_safe_mode(&self) -> bool {
        self.outcome.failed() && !self.dismissed
    }

    /// One line for the Play page and the terminal.
    pub fn headline(&self) -> String {
        let what = match self.outcome {
            Outcome::Ok => "ended normally",
            Outcome::Stopped => "was stopped",
            Outcome::Crashed if self.reached_world => "crashed in the world",
            Outcome::Crashed => "crashed before reaching the world",
            Outcome::NoWorld => "ended before reaching the world",
        };
        let safe = if self.safe_mode {
            " (in Safe mode)"
        } else {
            ""
        };
        format!("The last run {what}{safe} after {} s", self.seconds)
    }
}

/// A line of the log, colour codes off.
fn plain(line: &str) -> String {
    crate::logs::strip_ansi(line)
}

/// Whether the log shows a frame of the world: the runtime's frame-rate
/// line `host: 31.2 fps, ... 5321 draws/frame`.
pub fn reached_world(log: &str) -> bool {
    log.lines().any(|l| {
        let l = plain(l);
        l.contains(" fps, ")
            && l.split(" draws/f")
                .next()
                .filter(|head| head.len() < l.len())
                .and_then(|head| head.rsplit(|c: char| !c.is_ascii_digit()).next())
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|n| n > WORLD_DRAWS)
    })
}

/// Crash lines, strongest first.
const CRASH: &[&str] = &[
    "unhandled exception",
    "panicked at",
    "device removed",
    "DEVICE_REMOVED",
    "device lost",
    "DEVICE_LOST",
    "0x887A0005",
    "access violation",
    "EXCEPTION_",
    // The title's own crash reporter (Breakpad) preparing its upload.
    "BacktraceBreakpad",
];

/// The runtime's damaged-files line.
pub const DAMAGED: &str = "game files damaged or incomplete";

/// A crash line in the log, if it crashed.
pub fn crash_line(log: &str) -> Option<String> {
    for m in CRASH {
        if let Some(l) = log.lines().rev().find(|l| l.contains(m)) {
            return Some(short(&plain(l)));
        }
    }
    None
}

/// The game file a damaged-files line names (`file="G:\\levels.rpf"`).
pub fn damaged_file(log: &str) -> Option<String> {
    let line = log.lines().find(|l| l.contains(DAMAGED))?;
    let line = plain(line);
    let at = line.find("file=\"")? + 6;
    let rest = &line[at..];
    let end = rest.find('"')?;
    let name = rest[..end].replace("\\\\", "\\");
    Some(name.rsplit(['\\', '/']).next().unwrap_or(&name).to_owned())
}

/// The line that says why the run ended: the damaged-files line first (the
/// title crashes a moment after it, somewhere unrelated, and its notice on
/// the screen is never seen), else the crash line, else the last error.
pub fn key_line(log: &str) -> Option<String> {
    if log.contains(DAMAGED) {
        let file = damaged_file(log).unwrap_or_else(|| "a file".into());
        return Some(format!(
            "Game files damaged or incomplete: a read of {file} failed. Check the dump (System page) or copy it again."
        ));
    }
    crash_line(log).or_else(|| {
        log.lines()
            .rev()
            .map(plain)
            .find(|l| crate::logs::is_error(l))
            .map(|l| short(&l))
    })
}

/// A log line without its time stamp and module, at most 160 characters.
fn short(line: &str) -> String {
    let l = line.trim();
    let l = l.split("VIctory: ").last().unwrap_or(l);
    // "2026-...Z ERROR victory_hle::modules::x: message" -> "message".
    let l = match l.find(": ") {
        Some(at) if l[..at].contains("::") || l[..at].ends_with(" ERROR") => &l[at + 2..],
        _ => l,
    };
    let l = l.trim();
    if l.chars().count() > 160 {
        format!("{}...", l.chars().take(157).collect::<String>())
    } else {
        l.to_owned()
    }
}

/// What a play run came to, from its log.
pub fn judge(
    log: &str,
    code: Option<i32>,
    seconds: u64,
    stopped: bool,
    safe_mode: bool,
) -> LastRun {
    let world = reached_world(log);
    let crash = crash_line(log).is_some() || log.contains(DAMAGED);
    let outcome = if stopped && !crash {
        Outcome::Stopped
    } else if crash {
        Outcome::Crashed
    } else if !world && (code != Some(0) || seconds < QUICK_END_SECONDS) {
        Outcome::NoWorld
    } else {
        Outcome::Ok
    };
    LastRun {
        outcome,
        key_line: if outcome == Outcome::Ok || outcome == Outcome::Stopped {
            None
        } else {
            key_line(log)
        },
        damaged_file: damaged_file(log),
        reached_world: world,
        seconds,
        safe_mode,
        dismissed: false,
    }
}

/// The preset Safe mode takes.
pub const SAFE_PRESET: &str = "max_perf";

/// Switches Safe mode sets at launch.
pub const SAFE_ENV: &[(&str, &str)] = &[(crate::safety::WINDOWS_BAR, "0")];

/// Safe mode's settings: every setting at its default, then
/// [`SAFE_PRESET`], no frame generation, no unified memory, FSR 3.1 (the
/// lighter upscaler, on every card).
pub fn safe_pairs() -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = victory_settings::SETTINGS
        .iter()
        .map(|s| (s.key, s.default.to_owned()))
        .collect();
    let mut put = |k: &'static str, v: &str| match out.iter_mut().find(|(key, _)| *key == k) {
        Some(p) => p.1 = v.to_owned(),
        None => out.push((k, v.to_owned())),
    };
    let preset = if victory_settings::preset(SAFE_PRESET).is_some() {
        SAFE_PRESET
    } else {
        "performance"
    };
    put(victory_settings::PRESET, preset);
    for (k, v) in victory_settings::preset(preset).unwrap_or(&[]) {
        put(k, v);
    }
    put("frame_generation", "none");
    put("unified_memory", "off");
    put("upscaler", "fsr3.1");
    out
}

/// The name the settings file is kept under before Safe mode writes it.
pub const BACKUP_SUFFIX: &str = ".before-safe-mode";

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD: &str = "\u{1b}[2m2026-11-30T09:06:01Z\u{1b}[0m  INFO victory_gpu::host: 31.0 fps, 32.2 ms/frame (2.0 preparing), 5321 draws/frame, dropped 0\n";
    const MENU: &str = "2026-11-30T09:06:01Z  INFO victory_gpu::host: 5.6 fps, 178.1 ms/frame (0.0 preparing), 11 draws/frame, dropped 0\n";
    const DAMAGED_LOG: &str = "2026-11-30T09:29:46Z ERROR victory_hle::modules::dstorage: game files damaged or incomplete: a read of this file did not give the data the game stored there. The game will likely crash. file=\"G:\\\\levels.rpf\" offset=73553477056 size=1916 failed=\"zlib\"\n2026-11-30T09:29:47Z  INFO title: BacktraceBreakpad:c:\\code\\http_upload.cc:505:Added file 'crashcontext.log'\n";

    #[test]
    fn the_world_is_a_frame_with_many_draws() {
        assert!(reached_world(WORLD));
        assert!(!reached_world(MENU));
        assert!(!reached_world("draws/frame without a number"));
    }

    #[test]
    fn a_damaged_dump_is_named_before_the_crash() {
        assert_eq!(damaged_file(DAMAGED_LOG).as_deref(), Some("levels.rpf"));
        let k = key_line(DAMAGED_LOG).unwrap();
        assert!(
            k.contains("damaged or incomplete") && k.contains("levels.rpf"),
            "{k}"
        );
        let r = judge(DAMAGED_LOG, Some(0), 3, false, false);
        assert_eq!(r.outcome, Outcome::Crashed);
        assert!(r.offer_safe_mode());
        assert!(r.headline().contains("before reaching the world"));
    }

    #[test]
    fn outcomes() {
        // In the world, quit normally.
        assert_eq!(
            judge(WORLD, Some(0), 600, false, false).outcome,
            Outcome::Ok
        );
        // Menu only, exit 0 after a while: the user quit at the title.
        assert_eq!(judge(MENU, Some(0), 300, false, false).outcome, Outcome::Ok);
        // Menu only, gone within seconds: failed.
        let r = judge(MENU, Some(0), 4, false, false);
        assert_eq!(r.outcome, Outcome::NoWorld);
        assert!(r.offer_safe_mode());
        // An error code and no world.
        assert_eq!(
            judge(MENU, Some(3), 300, false, false).outcome,
            Outcome::NoWorld
        );
        // Stop pressed: no offer.
        let r = judge(MENU, None, 10, true, false);
        assert_eq!(r.outcome, Outcome::Stopped);
        assert!(!r.offer_safe_mode());
        // A crash in the world, wrapper exit 0.
        let log = format!("{WORLD}2026 ERROR VIctory: unhandled exception c0000005 at 0x1234\n");
        let r = judge(&log, Some(0), 900, false, true);
        assert_eq!(r.outcome, Outcome::Crashed);
        assert!(r.reached_world && r.safe_mode);
        assert!(
            r.key_line
                .as_deref()
                .unwrap()
                .starts_with("unhandled exception")
        );
        assert!(r.headline().contains("in the world (in Safe mode)"));
    }

    #[test]
    fn key_line_falls_back_to_the_last_error() {
        let log =
            "2026 ERROR victory_gpu::host: first\n2026 ERROR victory_gpu::host: the last one\n";
        assert_eq!(key_line(log).as_deref(), Some("the last one"));
        assert_eq!(key_line("all fine\n"), None);
    }

    #[test]
    fn last_run_round_trips_through_toml() {
        let r = judge(DAMAGED_LOG, Some(0), 3, false, false);
        #[derive(Serialize, Deserialize)]
        struct W {
            last: LastRun,
        }
        let text = toml::to_string(&W { last: r.clone() }).unwrap();
        assert!(text.contains("outcome = \"crashed\""), "{text}");
        assert_eq!(toml::from_str::<W>(&text).unwrap().last, r);
    }

    #[test]
    fn safe_mode_settings() {
        let pairs = safe_pairs();
        let v = |k: &str| {
            pairs
                .iter()
                .rev()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(v("frame_generation"), Some("none"));
        assert_eq!(v("unified_memory"), Some("off"));
        assert_eq!(v("upscaler"), Some("fsr3.1"));
        assert_eq!(v("level_of_detail"), Some("0.15"));
        // Every value is one its setting takes, and written as a whole the
        // file reads back with them.
        let mut st = crate::settings_io::state("unified_memory = on\nframe_generation = 4x\n");
        let skipped = crate::settings_io::apply_exact(&mut st, &pairs);
        assert!(skipped.is_empty(), "{skipped:?}");
        let again = crate::settings_io::state(&st.text());
        assert_eq!(
            crate::settings_io::value(&again, "frame_generation").as_deref(),
            Some("none")
        );
        assert_eq!(
            crate::settings_io::value(&again, "unified_memory").as_deref(),
            Some("off")
        );
    }
}
