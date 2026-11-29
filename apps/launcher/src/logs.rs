//! The last run's log: read, filtered, and turned into a short report to
//! share, with personal paths taken out.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Problems,
    Crash,
}

impl Filter {
    pub const ALL: [Filter; 3] = [Filter::All, Filter::Problems, Filter::Crash];
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "Everything",
            Filter::Problems => "Errors and warnings",
            Filter::Crash => "Crash section",
        }
    }
}

/// The end of a file: at most `max` bytes, from a line start.
pub fn tail(path: &Path, max: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).ok()?;
    let mut text = strip_ansi(&String::from_utf8_lossy(&bytes));
    if start > 0
        && let Some(nl) = text.find('\n')
    {
        text.drain(..=nl);
    }
    Some(text)
}

/// The text without terminal colour codes (`ESC [ ... letter`): the
/// runtime colours its log.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for d in chars.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn is_error(line: &str) -> bool {
    line.contains(" ERROR ") || line.starts_with("ERROR ") || line.contains("panicked at")
}

pub fn is_warning(line: &str) -> bool {
    line.contains(" WARN ") || line.starts_with("WARN ")
}

pub fn is_problem(line: &str) -> bool {
    is_error(line) || is_warning(line) || line.starts_with("error") || line.starts_with("!!")
}

/// Lines that start a crash: a removed device and its DRED breadcrumbs, a
/// panic, an exception.
const CRASH_MARKERS: &[&str] = &[
    "DEVICE_REMOVED",
    "device removed",
    "device lost",
    "DEVICE_LOST",
    "DRED",
    "panicked at",
    "EXCEPTION_",
    "access violation",
    "fatal",
];

pub fn is_crash(line: &str) -> bool {
    CRASH_MARKERS.iter().any(|m| line.contains(m))
}

/// The crash section: from a few lines before the first crash line to
/// the end of the log.
pub fn crash_section(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    match lines.iter().position(|l| is_crash(l)) {
        Some(at) => lines[at.saturating_sub(5)..].to_vec(),
        None => Vec::new(),
    }
}

pub fn filter(text: &str, f: Filter) -> Vec<&str> {
    match f {
        Filter::All => text.lines().collect(),
        Filter::Problems => text.lines().filter(|l| is_problem(l)).collect(),
        Filter::Crash => crash_section(text),
    }
}

/// Who and where the user is, to take out of text that is shared.
#[derive(Clone, Debug, Default)]
pub struct Personal {
    pub homes: Vec<String>,
    pub user: Option<String>,
    pub host: Option<String>,
}

impl Personal {
    pub fn here() -> Personal {
        let mut homes = Vec::new();
        for var in ["HOME", "USERPROFILE"] {
            if let Some(h) = std::env::var_os(var)
                .map(|h| h.to_string_lossy().into_owned())
                .filter(|h| h.len() > 1)
            {
                if let Ok(real) = std::fs::canonicalize(&h) {
                    homes.push(real.to_string_lossy().into_owned());
                }
                homes.push(h);
            }
        }
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok();
        let host = std::env::var("COMPUTERNAME")
            .ok()
            .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
            .map(|h| h.trim().to_owned())
            .filter(|h| !h.is_empty());
        Personal { homes, user, host }
    }
}

fn replace_word(text: &str, word: &str, with: &str) -> String {
    if word.len() < 3 {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
    while let Some(at) = rest.find(word) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + word.len()..].chars().next();
        out.push_str(&rest[..at]);
        if boundary(before) && boundary(after) {
            out.push_str(with);
        } else {
            out.push_str(word);
        }
        rest = &rest[at + word.len()..];
    }
    out.push_str(rest);
    out
}

/// `text` with home folders as `~` (also as Wine writes them,
/// `Z:\home\name`), the user's name as `<user>` and the machine's as `<host>`.
pub fn redact(text: &str, who: &Personal) -> String {
    let mut out = text.to_owned();
    let mut homes = who.homes.clone();
    homes.sort_by_key(|h| std::cmp::Reverse(h.len()));
    for h in &homes {
        let wine = format!("Z:{}", h.replace('/', "\\"));
        out = out.replace(&wine, "~");
        out = out.replace(&h.replace('/', "\\"), "~");
        out = out.replace(h, "~");
    }
    if let Some(u) = &who.user {
        out = replace_word(&out, u, "<user>");
    }
    if let Some(h) = &who.host {
        out = replace_word(&out, h, "<host>");
    }
    out
}

pub struct ReportInput<'a> {
    pub hardware: &'a [(String, String)],
    pub changed: &'a [(&'static str, String)],
    pub profile: &'a str,
    pub log_name: &'a str,
    pub log: &'a str,
}

/// The report to paste in an issue or a chat: compact, with what matters
/// first.
pub fn report(input: &ReportInput, who: &Personal) -> String {
    let mut s = String::new();
    s += &format!(
        "Victory Launcher by Claude Enjoyer {}\n\n",
        env!("CARGO_PKG_VERSION")
    );
    s += "## Machine\n";
    for (k, v) in input.hardware {
        s += &format!("- {k}: {v}\n");
    }
    s += &format!("\n## Build\n- {}\n", input.profile);
    s += "\n## Settings changed from the defaults\n";
    if input.changed.is_empty() {
        s += "- none\n";
    }
    for (k, v) in input.changed {
        s += &format!("- {k} = {v}\n");
    }
    let lines: Vec<&str> = input.log.lines().collect();
    let crash = crash_section(input.log);
    if !crash.is_empty() {
        s += "\n## Crash section\n```\n";
        for l in crash.iter().take(150) {
            s += l;
            s.push('\n');
        }
        s += "```\n";
    }
    let problems: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| is_error(l) || is_warning(l))
        .collect();
    s += &format!("\n## Errors and warnings ({})\n```\n", problems.len());
    // The same warning a thousand times says no more than its first 300.
    for l in problems.iter().take(300) {
        s += l;
        s.push('\n');
    }
    s += "```\n";
    let from = lines.len().saturating_sub(200);
    s += &format!(
        "\n## Last {} lines of {}\n```\n",
        lines.len() - from,
        input.log_name
    );
    for l in &lines[from..] {
        s += l;
        s.push('\n');
    }
    s += "```\n";
    redact(&s, who)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who() -> Personal {
        Personal {
            homes: vec!["/var/home/alice".into(), "/home/alice".into()],
            user: Some("alice".into()),
            host: Some("alicebox".into()),
        }
    }

    #[test]
    fn redacts_homes_user_and_host() {
        let text = "log at /home/alice/.local/share/victory/logs/victory.log\nZ:\\var\\home\\alice\\GTA\\game.exe\nuser alice on alicebox; malice stays";
        let r = redact(text, &who());
        assert!(!r.contains("/home/alice"));
        assert!(r.contains("~/.local/share/victory"));
        assert!(r.contains("~\\GTA\\game.exe"));
        assert!(r.contains("user <user> on <host>"));
        assert!(r.contains("malice"));
    }

    #[test]
    fn colour_codes_go() {
        let line = "\u{1b}[2m2026-11-29T08:00:19Z\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m \u{1b}[2mvictory_gpu\u{1b}[0m: slow";
        let plain = strip_ansi(line);
        assert_eq!(plain, "2026-11-29T08:00:19Z  WARN victory_gpu: slow");
        assert!(is_warning(&plain));
    }

    #[test]
    fn crash_section_and_filters() {
        let log = "a\nb\n2026 INFO ok\n2026 WARN slow\nc\nd\ne\nf\n2026 ERROR DEVICE_REMOVED (DRED: light)\nbreadcrumb 1\n";
        assert_eq!(filter(log, Filter::Problems).len(), 2);
        let crash = filter(log, Filter::Crash);
        assert_eq!(crash.first(), Some(&"2026 WARN slow"));
        assert_eq!(crash.last(), Some(&"breadcrumb 1"));
    }

    #[test]
    fn report_has_everything_and_no_home() {
        let log = "2026 INFO started from /home/alice/x\n2026 ERROR boom\n";
        let hw = vec![("CPU".to_owned(), "test".to_owned())];
        let changed = vec![("level_of_detail", "0.30".to_owned())];
        let r = report(
            &ReportInput {
                hardware: &hw,
                changed: &changed,
                profile: "release",
                log_name: "victory.log",
                log,
            },
            &who(),
        );
        assert!(r.contains("level_of_detail = 0.30"));
        assert!(r.contains("2026 ERROR boom"));
        assert!(r.contains("## Machine"));
        assert!(!r.contains("alice"));
    }
}
