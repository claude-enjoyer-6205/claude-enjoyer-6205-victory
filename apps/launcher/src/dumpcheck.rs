//! Is the dump whole? Nothing about the game's files is shipped with the
//! launcher: no list of their names, sizes or checksums.
//!
//! - Before the game has run well here once, only the entry files the
//!   runtime is started with by name ([`ENTRY_FILES`]) are looked at: there,
//!   and not empty.
//! - At the first run that reaches the world and ends well, the launcher
//!   notes the names and sizes of the files of the user's own dump, in the
//!   user's data folder ([`LOCAL_FILE`], made by [`learn`]; it never leaves
//!   the computer). Later starts compare against that.
//! - The quick check (before a start, and on the System page): every noted
//!   file there, at its size, and on Linux not sparse (a file with holes
//!   reads zeros where its data should be: a copy or download cut short).
//! - The full check (on demand): every byte read (a disk error shows), a
//!   SHA-256 of each file kept in the data folder (`dump-sha256.txt`); a
//!   later full check names files whose bytes changed since.
//!
//! A dump that grew since it was noted (another game version) has other
//! sizes: those are reported as different, not as damaged. Deleting
//! [`LOCAL_FILE`] has the next good run note the dump afresh.

use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// The files the runtime is started with by name: the title's program, and
/// the shader archive the shaders are translated from.
pub const ENTRY_FILES: [&str; 2] = ["game_scarlett_master.exe", "shaders.rpf"];
/// The names and sizes of the user's own dump as it was at a good run, in
/// the data folder. Made on this computer, never shipped.
pub const LOCAL_FILE: &str = "dump-manifest.local.txt";
/// The full check's checksums, in the data folder.
pub const SUMS_FILE: &str = "dump-sha256.txt";

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Relative to the dump folder, with '/'.
    pub path: String,
    /// 0: an entry file before anything is noted: only there and not empty.
    pub size: u64,
}

/// What a check goes by.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub entries: Vec<Entry>,
    /// From the dump as noted at a good run here; false: the entry files only.
    pub noted: bool,
}

fn folder_line(game: &Path) -> String {
    let real = std::fs::canonicalize(game).unwrap_or_else(|_| game.to_owned());
    format!("# folder {}", real.display())
}

/// What is known of the dump in `game`: what was noted of it in the data
/// folder, else the entry files alone. A note of another folder is not used.
pub fn known(data: &Path, game: &Path) -> Known {
    if let Ok(text) = std::fs::read_to_string(data.join(LOCAL_FILE))
        && text.lines().any(|l| l == folder_line(game))
    {
        let entries = parse(&text);
        if !entries.is_empty() {
            return Known {
                entries,
                noted: true,
            };
        }
    }
    Known {
        entries: ENTRY_FILES
            .iter()
            .map(|p| Entry {
                path: (*p).to_owned(),
                size: 0,
            })
            .collect(),
        noted: false,
    }
}

/// Every file of the dump as it is now (for the full check before anything
/// was noted).
pub fn as_it_is(game: &Path) -> Vec<Entry> {
    make(game).map(|m| parse(&m)).unwrap_or_default()
}

/// After a run that reached the world and ended well: notes the dump's
/// names and sizes in the data folder, unless this folder is noted already.
/// Returns whether it wrote.
pub fn learn(data: &Path, game: &Path) -> std::io::Result<bool> {
    if known(data, game).noted {
        return Ok(false);
    }
    let text = format!("{}\n{}", folder_line(game), make(game)?);
    std::fs::create_dir_all(data)?;
    std::fs::write(data.join(LOCAL_FILE), text)?;
    Ok(true)
}

/// `size<TAB>path` lines; `#` starts a comment.
pub fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (size, path) = l.split_once('\t')?;
            Some(Entry {
                path: path.to_owned(),
                size: size.trim().parse().ok()?,
            })
        })
        .collect()
}

/// Files that are not the game's: left out of a manifest.
fn not_the_games(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    name == "readme.txt"
        || name.starts_with('.')
        || [
            ".log", ".dmp", ".tmp", ".bak", ".nfo", ".sfv", ".md5", ".txt",
        ]
        .iter()
        .any(|e| name.ends_with(e))
        || name.starts_with("victory")
}

/// A manifest of the dump in `dir`: names and sizes only.
pub fn make(dir: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    files.retain(|(rel, _)| !not_the_games(rel));
    files.sort_by_key(|f| f.0.to_ascii_lowercase());
    let version = std::fs::read_to_string(dir.join("appxmanifest.xml"))
        .ok()
        .and_then(|t| {
            let at = t.find("<Identity")?;
            let rest = &t[at..];
            let v = rest.find("Version=\"")? + 9;
            let end = rest[v..].find('"')?;
            Some(rest[v..v + end].to_owned())
        });
    let total: u64 = files.iter().map(|(_, s)| s).sum();
    let mut out = String::new();
    out += "# Names and sizes of the files of your own dump, as they were at a run that went well. Kept on this computer only. size<TAB>path.\n";
    if let Some(v) = version {
        out += &format!("# game version {v}\n");
    }
    out += &format!("# {} files, {} bytes\n", files.len(), total);
    for (rel, size) in files {
        out += &format!("{size}\t{rel}\n");
    }
    Ok(out)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, u64)>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        let ft = e.file_type()?;
        if ft.is_dir() {
            walk(root, &p, out)?;
        } else if ft.is_file() {
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, e.metadata()?.len()));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    Missing {
        path: String,
    },
    /// An entry file with nothing in it.
    Empty {
        path: String,
    },
    /// Smaller than when it was noted: cut short.
    Short {
        path: String,
        have: u64,
        want: u64,
    },
    /// Larger: likely another game version.
    Different {
        path: String,
        have: u64,
        want: u64,
    },
    /// Fewer bytes on the disk than its size: holes that read as zeros.
    Sparse {
        path: String,
        stored: u64,
        size: u64,
    },
    Unreadable {
        path: String,
        error: String,
    },
    /// Its bytes are not what the last full check read.
    Changed {
        path: String,
    },
}

impl Problem {
    pub fn line(&self) -> String {
        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        match self {
            Problem::Missing { path } => format!("{path}: missing"),
            Problem::Empty { path } => format!("{path}: empty (copy it again)"),
            Problem::Short { path, have, want } => format!(
                "{path}: {:.1} MB of {:.1} MB, cut short (copy it again)",
                mb(*have),
                mb(*want)
            ),
            Problem::Different { path, have, want } => {
                format!("{path}: {have} bytes, it had {want} when the game last ran well here (another game version?)")
            }
            Problem::Sparse { path, stored, size } => format!(
                "{path}: only {:.1} of {:.1} MB stored on the disk: holes that read as zeros (an unfinished copy or download)",
                mb(*stored),
                mb(*size)
            ),
            Problem::Unreadable { path, error } => format!("{path}: could not be read: {error}"),
            Problem::Changed { path } => {
                format!("{path}: its bytes changed since the last full check")
            }
        }
    }

    /// Will break the game (a different size may only be another version).
    pub fn serious(&self) -> bool {
        !matches!(self, Problem::Different { .. })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub files: usize,
    pub bytes: u64,
    pub problems: Vec<Problem>,
    pub full: bool,
    /// Checked against the dump as noted at a good run (else: entry files).
    pub noted: bool,
}

impl Report {
    pub fn ok(&self) -> bool {
        !self.problems.iter().any(Problem::serious)
    }

    pub fn summary(&self) -> String {
        let gb = self.bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let kind = if self.full { "full check" } else { "sizes" };
        if self.problems.is_empty() && !self.noted && !self.full {
            "the entry files are there (the rest is noted at the first run that goes well, and checked from then on)".to_owned()
        } else if self.problems.is_empty() {
            format!(
                "{} files, {gb:.1} GB: all as when the game last ran well here ({kind})",
                self.files
            )
        } else {
            let serious = self.problems.iter().filter(|p| p.serious()).count();
            format!(
                "{} files, {gb:.1} GB: {} problem(s), {serious} that break the game ({kind})",
                self.files,
                self.problems.len()
            )
        }
    }
}

/// Bytes the file takes on the disk, where the system says (Linux).
fn stored(meta: &std::fs::Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(meta.blocks() * 512)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Holes smaller than this are a file system's own business.
const SPARSE_SLACK: u64 = 1 << 20;

fn check_one(dir: &Path, e: &Entry) -> Option<Problem> {
    let path = e.path.clone();
    let meta = match std::fs::metadata(dir.join(&e.path)) {
        Ok(m) if m.is_file() => m,
        _ => return Some(Problem::Missing { path }),
    };
    let have = meta.len();
    if e.size == 0 {
        return (have == 0).then_some(Problem::Empty { path });
    }
    if have < e.size {
        return Some(Problem::Short {
            path,
            have,
            want: e.size,
        });
    }
    if have > e.size {
        return Some(Problem::Different {
            path,
            have,
            want: e.size,
        });
    }
    if let Some(s) = stored(&meta)
        && s + SPARSE_SLACK < have
    {
        return Some(Problem::Sparse {
            path,
            stored: s,
            size: have,
        });
    }
    None
}

/// Names and sizes (and holes, on Linux): a moment's work.
pub fn quick(dir: &Path, entries: &[Entry]) -> Report {
    Report {
        files: entries.len(),
        bytes: entries.iter().map(|e| e.size).sum(),
        problems: entries.iter().filter_map(|e| check_one(dir, e)).collect(),
        full: false,
        noted: entries.iter().any(|e| e.size != 0),
    }
}

/// The quick check by what is known of the dump.
pub fn quick_known(data: &Path, game: &Path) -> Report {
    quick(game, &known(data, game).entries)
}

/// What the full check reads: the dump as noted, else as it is now.
pub fn for_full(data: &Path, game: &Path) -> Vec<Entry> {
    let k = known(data, game);
    if k.noted { k.entries } else { as_it_is(game) }
}

/// The full check's progress, for another thread to show.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub current: Mutex<String>,
    pub stop: AtomicBool,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        let t = self.total.load(Ordering::Relaxed).max(1);
        self.done.load(Ordering::Relaxed) as f32 / t as f32
    }
}

/// `sha256<TAB>size<TAB>path` lines.
pub fn parse_sums(text: &str) -> Vec<(String, u64, String)> {
    text.lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            Some((
                p.next()?.to_owned(),
                p.next()?.parse().ok()?,
                p.next()?.to_owned(),
            ))
        })
        .collect()
}

fn sha256_file(path: &Path, progress: &Progress) -> std::io::Result<Option<String>> {
    use sha2::Digest;
    let mut f = std::fs::File::open(path)?;
    let mut hash = sha2::Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    loop {
        if progress.stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        progress.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(Some(
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// Everything read; `previous` is the last full check's sums file. Returns
/// the report and the new sums file (None if stopped).
pub fn full(
    dir: &Path,
    entries: &[Entry],
    previous: Option<&str>,
    progress: &Progress,
    threads: usize,
) -> (Report, Option<String>) {
    let mut report = quick(dir, entries);
    report.full = true;
    let bad: Vec<String> = report
        .problems
        .iter()
        .filter_map(|p| match p {
            Problem::Missing { path } | Problem::Short { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect();
    let todo: Vec<&Entry> = entries.iter().filter(|e| !bad.contains(&e.path)).collect();
    progress
        .total
        .store(todo.iter().map(|e| e.size).sum(), Ordering::Relaxed);
    progress.done.store(0, Ordering::Relaxed);
    // Largest first, so the threads end together.
    let mut todo = todo;
    todo.sort_by_key(|e| std::cmp::Reverse(e.size));
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(String, u64, Result<Option<String>, String>)>> = Mutex::default();
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(e) = todo.get(i) else { break };
                    *progress.current.lock().unwrap() = e.path.clone();
                    let r =
                        sha256_file(&dir.join(&e.path), progress).map_err(|err| err.to_string());
                    results.lock().unwrap().push((e.path.clone(), e.size, r));
                }
            });
        }
    });
    if progress.stop.load(Ordering::Relaxed) {
        return (report, None);
    }
    let mut results = results.into_inner().unwrap();
    results.sort_by(|a, b| a.0.cmp(&b.0));
    let before = previous.map(parse_sums).unwrap_or_default();
    let mut sums = String::new();
    for (path, size, r) in results {
        match r {
            Err(error) => report.problems.push(Problem::Unreadable { path, error }),
            Ok(None) => {}
            Ok(Some(hash)) => {
                if before
                    .iter()
                    .any(|(h, s, p)| *p == path && *s == size && *h != hash)
                {
                    report
                        .problems
                        .push(Problem::Changed { path: path.clone() });
                }
                sums += &format!("{hash}\t{size}\t{path}\n");
            }
        }
    }
    (report, Some(sums))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("pack/a")).unwrap();
        std::fs::write(d.path().join("game_scarlett_master.exe"), vec![1u8; 4096]).unwrap();
        std::fs::write(d.path().join("pack/a/a.rpf"), vec![2u8; 10_000]).unwrap();
        std::fs::write(d.path().join("README.txt"), "a group's text").unwrap();
        std::fs::write(
            d.path().join("appxmanifest.xml"),
            "<Package><Identity Name=\"x\" Version=\"1.2.3.4\" /></Package>",
        )
        .unwrap();
        d
    }

    #[test]
    fn nothing_of_the_game_is_shipped_and_the_dump_is_noted_at_a_good_run() {
        let d = dump();
        std::fs::write(d.path().join("shaders.rpf"), vec![5u8; 2048]).unwrap();
        let data = tempfile::tempdir().unwrap();
        // Before any run: the entry files alone, there and not empty.
        let k = known(data.path(), d.path());
        assert!(!k.noted);
        assert_eq!(
            k.entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
            ENTRY_FILES
        );
        let r = quick_known(data.path(), d.path());
        assert!(r.ok() && !r.noted && r.summary().contains("entry files"), "{r:?}");
        std::fs::write(d.path().join("shaders.rpf"), b"").unwrap();
        let r = quick_known(data.path(), d.path());
        assert_eq!(r.problems, vec![Problem::Empty { path: "shaders.rpf".into() }]);
        assert!(!r.ok());
        std::fs::remove_file(d.path().join("game_scarlett_master.exe")).unwrap();
        assert!(!quick_known(data.path(), d.path()).ok());
        // A good run notes the dump, once, in the data folder.
        std::fs::write(d.path().join("game_scarlett_master.exe"), vec![1u8; 4096]).unwrap();
        std::fs::write(d.path().join("shaders.rpf"), vec![5u8; 2048]).unwrap();
        assert!(learn(data.path(), d.path()).unwrap());
        assert!(!learn(data.path(), d.path()).unwrap(), "noted already");
        let k = known(data.path(), d.path());
        assert!(k.noted && k.entries.len() == 4, "{k:?}");
        let r = quick_known(data.path(), d.path());
        assert!(r.ok() && r.noted && r.summary().contains("last ran well"), "{}", r.summary());
        // From then on a file cut short is found.
        std::fs::write(d.path().join("pack/a/a.rpf"), vec![2u8; 100]).unwrap();
        let r = quick_known(data.path(), d.path());
        assert!(matches!(r.problems.first(), Some(Problem::Short { .. })), "{r:?}");
        // Another dump folder is not judged by this one's note.
        let other = dump();
        assert!(!known(data.path(), other.path()).noted);
    }

    #[test]
    fn make_then_check() {
        let d = dump();
        let m = make(d.path()).unwrap();
        assert!(m.contains("# game version 1.2.3.4"));
        assert!(!m.contains("README"), "{m}");
        let entries = parse(&m);
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries
                .iter()
                .find(|e| e.path == "pack/a/a.rpf")
                .map(|e| e.size),
            Some(10_000)
        );
        let r = quick(d.path(), &entries);
        assert!(r.ok() && r.problems.is_empty(), "{r:?}");
        assert!(r.summary().contains("all as when the game last ran well"));
    }

    #[test]
    fn missing_short_and_different_files() {
        let d = dump();
        let mut entries = parse(&make(d.path()).unwrap());
        std::fs::remove_file(d.path().join("game_scarlett_master.exe")).unwrap();
        std::fs::write(d.path().join("pack/a/a.rpf"), vec![2u8; 9_000]).unwrap();
        entries.push(Entry {
            path: "appxmanifest.xml".into(),
            size: 1,
        });
        let r = quick(d.path(), &entries);
        assert!(!r.ok());
        let lines: Vec<String> = r.problems.iter().map(Problem::line).collect();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("game_scarlett_master.exe: missing")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("a.rpf") && l.contains("cut short")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("another game version")),
            "{lines:?}"
        );
        assert!(r.problems.iter().filter(|p| p.serious()).count() == 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_sparse_file_is_found() {
        let d = dump();
        let f = std::fs::File::create(d.path().join("holes.rpf")).unwrap();
        f.set_len(64 << 20).unwrap();
        let entries = vec![Entry {
            path: "holes.rpf".into(),
            size: 64 << 20,
        }];
        let r = quick(d.path(), &entries);
        assert!(
            matches!(r.problems.first(), Some(Problem::Sparse { .. })),
            "{r:?} (a file system without sparse files?)"
        );
    }

    #[test]
    fn full_check_reads_everything_and_finds_changes() {
        let d = dump();
        let entries = parse(&make(d.path()).unwrap());
        let progress = Progress::default();
        let (r, sums) = full(d.path(), &entries, None, &progress, 2);
        assert!(r.ok() && r.full, "{r:?}");
        let sums = sums.unwrap();
        assert_eq!(parse_sums(&sums).len(), 3);
        assert_eq!(progress.fraction(), 1.0);
        // Same size, other bytes.
        std::fs::write(d.path().join("pack/a/a.rpf"), vec![3u8; 10_000]).unwrap();
        let (r, _) = full(d.path(), &entries, Some(&sums), &Progress::default(), 2);
        assert_eq!(
            r.problems,
            vec![Problem::Changed {
                path: "pack/a/a.rpf".into()
            }]
        );
        // Stopped: no sums.
        let p = Progress::default();
        p.stop.store(true, Ordering::Relaxed);
        assert!(full(d.path(), &entries, None, &p, 1).1.is_none());
    }
}
