//! Where things are: the data folder (settings.cfg and launcher.toml), the
//! dump, victory.exe, the source tree. Found by looking next to the launcher
//! first; what the user picks is remembered in launcher.toml.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "launcher.toml";
/// The dump's executable: a folder with it is a dump.
pub const TITLE_EXE: &str = "game_scarlett_master.exe";
pub const TARGET: &str = "x86_64-pc-windows-msvc";

/// launcher.toml, beside settings.cfg.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The dump (the folder holding game_scarlett_master.exe).
    pub game_dir: Option<PathBuf>,
    /// victory.exe (release build).
    pub exe: Option<PathBuf>,
    /// The diagnostics build's victory.exe (`--profile diag`).
    pub diag_exe: Option<PathBuf>,
    /// Shader cache (Windows; on Linux play.sh keeps it under its own folder).
    pub cache_dir: Option<PathBuf>,
    /// The source tree, for the Build page.
    pub source_dir: Option<PathBuf>,
    /// The patched RADV's prefix or ICD file, if not where play.sh looks.
    pub radv_icd: Option<PathBuf>,
    /// The distrobox/toolbox to build in (Linux), if cargo-xwin is not on the host.
    pub build_box: Option<String>,
    /// A command of your own that Play runs instead of play.sh / victory.exe
    /// (through `sh -c`, or `cmd /C` on Windows). Warm runs it with ` --warm`.
    pub launch_command: Option<String>,
    /// settings.cfg to write, if not the data folder's (for a launch command
    /// whose runtime keeps its data elsewhere).
    pub settings_file: Option<PathBuf>,
    /// The log the launch command's runtime writes (else its output is
    /// kept in logs/command.log).
    pub launch_log: Option<PathBuf>,
    /// Steam Deck mode: unset follows the detection.
    pub deck_mode: Option<bool>,
    /// The translator version the shaders were last warmed for.
    pub warmed_translator: Option<u32>,
    /// The build (size and time of victory.exe) the shaders were last warmed for.
    pub warmed_exe: Option<String>,
    /// Check for a new launcher at start-up (at most once a day); unset is on.
    pub update_check: Option<bool>,
    /// `stable` (default) or `beta` (prereleases too).
    pub update_channel: Option<String>,
    /// When the last automatic check ran (Unix seconds).
    pub update_last_check: Option<u64>,
    /// A release tag the user chose to skip.
    pub update_skip: Option<String>,
    /// Set just before an update restarts the launcher: the version it came
    /// from, so the new one can offer to update the game runtime too.
    pub updated_from: Option<String>,
    /// Safety rules turned off by the user (their ids, `safety.rs`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub safety_off: Vec<String>,
    /// The dump folder the last quick dump check passed for.
    pub dump_checked: Option<PathBuf>,
    /// What the last play run came to (crash recovery).
    pub last_run: Option<crate::recovery::LastRun>,
}

impl Config {
    /// The launch command, if one is set.
    pub fn command(&self) -> Option<&str> {
        self.launch_command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
    }

    pub fn load(data: &Path) -> Config {
        std::fs::read_to_string(data.join(FILE_NAME))
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(data)?;
        let text = format!(
            "# Victory Launcher by Claude Enjoyer: the paths it was given and what it remembers.\n{}",
            toml::to_string_pretty(self)?
        );
        std::fs::write(data.join(FILE_NAME), text)?;
        Ok(())
    }
}

/// The launcher's own folder (and the runtime's base) for logs and the like.
pub fn share_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("victory")
    }
    #[cfg(not(windows))]
    {
        crate::detect::linux::data_home().join("victory")
    }
}

/// The data folder: where the runtime keeps settings.cfg and saves. On
/// Windows the runtime's default (%LOCALAPPDATA%\victory\data); on Linux
/// play.sh's ($XDG_DATA_HOME/victory/data).
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("VICTORY_DATA_DIR").filter(|d| !d.is_empty() && cfg!(windows))
    {
        return PathBuf::from(d);
    }
    share_dir().join("data")
}

pub fn logs_dir() -> PathBuf {
    share_dir().join("logs")
}

/// The launcher's own folder, and the ones above it (a release zip, or
/// target/<profile> in a source tree).
fn near() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let exe = exe.canonicalize().unwrap_or(exe);
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..5 {
            let Some(d) = dir else { break };
            out.push(d.clone());
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd);
    }
    out
}

/// A source tree: a workspace with apps/victory.
pub fn is_source_tree(dir: &Path) -> bool {
    dir.join("Cargo.toml").is_file() && dir.join("apps/victory/Cargo.toml").is_file()
}

/// Where a build of `profile` puts victory.exe in a tree, on this system.
pub fn built_exe(tree: &Path, profile: &str) -> PathBuf {
    if cfg!(windows) {
        tree.join("target").join(profile).join("victory.exe")
    } else {
        tree.join("target")
            .join(TARGET)
            .join(profile)
            .join("victory.exe")
    }
}

/// The translator's version in a source tree
/// (`victory_shader::TRANSLATOR_VERSION`).
pub fn translator_version(tree: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(tree.join("crates/victory-shader/src/lib.rs")).ok()?;
    text.lines()
        .find_map(|l| l.trim().strip_prefix("pub const TRANSLATOR_VERSION: u32 ="))
        .and_then(|v| v.trim().trim_end_matches(';').trim().parse().ok())
}

/// A build's identity: size and modification time of the file.
pub fn exe_stamp(exe: &Path) -> Option<String> {
    let m = std::fs::metadata(exe).ok()?;
    let t = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(format!("{}-{t}", m.len()))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paths {
    pub data: PathBuf,
    pub game: Option<PathBuf>,
    pub exe: Option<PathBuf>,
    pub diag_exe: Option<PathBuf>,
    pub source: Option<PathBuf>,
    pub cache: Option<PathBuf>,
}

impl Paths {
    /// launcher.toml's paths where they still exist, else what is found nearby.
    pub fn resolve(data: &Path, cfg: &Config) -> Paths {
        let near = near();
        let source = cfg
            .source_dir
            .clone()
            .filter(|d| is_source_tree(d))
            .or_else(|| near.iter().find(|d| is_source_tree(d)).cloned());
        let exe = cfg.exe.clone().filter(|p| p.is_file()).or_else(|| {
            let mut tries: Vec<PathBuf> = near.iter().map(|d| d.join("victory.exe")).collect();
            if let Some(t) = &source {
                tries.push(built_exe(t, "release"));
                tries.push(built_exe(t, "release-lto"));
            }
            tries.into_iter().find(|p| p.is_file())
        });
        let diag_exe = cfg.diag_exe.clone().filter(|p| p.is_file()).or_else(|| {
            source
                .as_ref()
                .map(|t| built_exe(t, "diag"))
                .filter(|p| p.is_file())
        });
        let game = cfg
            .game_dir
            .clone()
            .filter(|d| d.join(TITLE_EXE).is_file())
            .or_else(|| find_game(&near));
        Paths {
            data: data.to_owned(),
            game,
            exe,
            diag_exe,
            source,
            cache: cfg.cache_dir.clone(),
        }
    }
}

/// A dump next to the launcher: in one of its folders, or one level below
/// one of them; on Linux also play.sh's own `game = ` line.
fn find_game(near: &[PathBuf]) -> Option<PathBuf> {
    for d in near {
        if d.join(TITLE_EXE).is_file() {
            return Some(d.clone());
        }
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.join(TITLE_EXE).is_file() {
                    return Some(p);
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let conf = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?
            .join("victory/play.conf");
        let text = std::fs::read_to_string(conf).ok()?;
        let line = text
            .lines()
            .filter_map(|l| l.trim().strip_prefix("game"))
            .filter_map(|r| r.trim().strip_prefix('='))
            .next_back()?;
        let p = PathBuf::from(line.trim());
        if p.join(TITLE_EXE).is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            game_dir: Some("g".into()),
            deck_mode: Some(true),
            warmed_translator: Some(7),
            safety_off: vec!["few-threads".into()],
            last_run: Some(crate::recovery::judge("", Some(1), 2, false, true)),
            ..Default::default()
        };
        cfg.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()), cfg);
    }

    #[test]
    fn translator_version_is_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("crates/victory-shader/src")).unwrap();
        std::fs::write(
            dir.path().join("crates/victory-shader/src/lib.rs"),
            "/// x\npub const TRANSLATOR_VERSION: u32 = 7;\n",
        )
        .unwrap();
        assert_eq!(translator_version(dir.path()), Some(7));
    }
}
