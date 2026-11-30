//! What the machine is: processor, memory, graphics card, system, screen,
//! and (on Linux) Proton and the patched RADV. Everything here is cheap: a
//! few files read and at most a couple of small tools run.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)] // SteamOS is its name.
pub enum Os {
    Windows,
    Linux,
    SteamOs,
}

impl Os {
    pub fn is_linux(self) -> bool {
        matches!(self, Os::Linux | Os::SteamOs)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    Amd,
    Nvidia,
    Intel,
    Other(u32),
}

impl Vendor {
    pub fn from_id(id: u32) -> Vendor {
        match id {
            0x1002 | 0x1022 => Vendor::Amd,
            0x10de => Vendor::Nvidia,
            0x8086 => Vendor::Intel,
            other => Vendor::Other(other),
        }
    }
    pub fn name(self) -> String {
        match self {
            Vendor::Amd => "AMD".into(),
            Vendor::Nvidia => "NVIDIA".into(),
            Vendor::Intel => "Intel".into(),
            Vendor::Other(id) => format!("vendor {id:#06x}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuKind {
    Integrated,
    Discrete,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gpu {
    pub vendor: Vendor,
    pub name: String,
    pub kind: GpuKind,
    pub device_id: Option<u32>,
    /// The card's own memory; for an APU the carve-out the firmware gives it.
    pub vram_mb: Option<u64>,
    /// Linux: the Vulkan driver ("radv") and what it says of itself
    /// ("Mesa 26.2.3"), from vulkaninfo.
    pub driver_name: Option<String>,
    pub driver_info: Option<String>,
    /// Linux: whether the Vulkan driver offers VK_EXT_mesh_shader (the
    /// runtime's mesh shaders); `None` where vulkaninfo is not there to ask.
    pub mesh_shaders: Option<bool>,
    /// Memory budgets, ReBAR and the Vulkan version, where the system says.
    pub detail: GpuDetail,
}

/// What is known of a card's memory and API beyond its size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuDetail {
    /// What the game may use of the card's memory now: Windows' DXGI budget;
    /// on Linux the card's memory less what is in use before the game starts.
    pub vram_budget_mb: Option<u64>,
    /// Card memory the CPU can map (Linux: `mem_info_vis_vram_total`). All of
    /// it with Resizable BAR; 256 MB without.
    pub vram_visible_mb: Option<u64>,
    /// System memory the card may map (Linux GTT; Windows shared memory).
    pub gtt_mb: Option<u64>,
    /// The Vulkan version its driver offers (Linux, vulkaninfo).
    pub vulkan_api: Option<(u32, u32)>,
}

impl Gpu {
    /// Resizable BAR (or an APU, where all of it is the CPU's anyway):
    /// whether the CPU maps all of the card's memory. `None`: unknown.
    pub fn rebar(&self) -> Option<bool> {
        let (total, visible) = (self.vram_mb?, self.detail.vram_visible_mb?);
        Some(visible + 64 >= total)
    }
}

/// The machine's memory beyond its size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    /// Free for a new program now (Linux MemAvailable).
    pub available_mb: Option<u64>,
    /// Swap (Linux, zram included) or the page file beyond RAM (Windows).
    pub swap_mb: Option<u64>,
    pub swap_free_mb: Option<u64>,
}

/// A folder the game needs room on, and the room there.
#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    /// "dump", "cache", "data".
    pub what: &'static str,
    pub path: PathBuf,
    pub free_mb: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cpu {
    pub model: String,
    pub cores: u32,
    pub threads: u32,
    /// Highest clock (boost), where the system says it.
    pub max_mhz: Option<u32>,
    /// Groups of cores sharing one L3 (CCDs/CCXs), and the size of the
    /// largest L3 in MB.
    pub l3_groups: Option<u32>,
    pub l3_mb: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deck {
    /// LCD model (Jupiter): 1280x800 at 60 Hz.
    Lcd,
    /// OLED model (Galileo): 1280x800 at 90 Hz.
    Oled,
    /// Looks like a Deck (SteamOS on a 1280x800 Van Gogh), model unknown.
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proton {
    pub umu_run: Option<PathBuf>,
    /// Proton builds found in Steam's compatibility tools folders.
    pub builds: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Specs {
    pub cpu: Cpu,
    pub ram_mb: u64,
    pub gpus: Vec<Gpu>,
    pub os: Os,
    /// The system's own name for itself ("Bazzite", "Windows 11", ...).
    pub os_name: String,
    pub deck: Option<Deck>,
    pub displays: Vec<Display>,
    pub proton: Proton,
    /// The patched RADV (tools/linux/build-radv-unified.sh): its ICD file.
    pub patched_radv: Option<PathBuf>,
    /// tools/uma-shim, built where play.sh looks for it.
    pub uma_shim: bool,
    /// AMD's FidelityFX libraries are where the runtime looks for them
    /// (frame generation needs them). Filled by the caller, which knows
    /// where victory.exe is.
    pub fsr_libs: bool,
    pub memory: Memory,
    /// Free room where the dump, the shader cache and the data folder are.
    /// Filled by the caller, which knows the paths.
    pub disks: Vec<Disk>,
}

impl Specs {
    /// The card the game will run on: a discrete one if there is one.
    pub fn gpu(&self) -> Option<&Gpu> {
        self.gpus
            .iter()
            .find(|g| g.kind == GpuKind::Discrete)
            .or_else(|| self.gpus.first())
    }

    /// The screen the game opens on (`display = 1`: the first).
    pub fn display(&self) -> Option<&Display> {
        self.displays.first()
    }

    pub fn amd_apu(&self) -> bool {
        self.gpu()
            .is_some_and(|g| g.vendor == Vendor::Amd && g.kind == GpuKind::Integrated)
    }

    /// A summary, one line per thing, for the terminal and the report.
    pub fn lines(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let c = &self.cpu;
        let mut cpu = format!("{} ({} cores / {} threads", c.model, c.cores, c.threads);
        if let Some(m) = c.max_mhz {
            cpu += &format!(", up to {:.1} GHz", m as f32 / 1000.0);
        }
        if let (Some(g), Some(mb)) = (c.l3_groups, c.l3_mb) {
            cpu += &format!(", L3 {g} x {mb} MB");
        }
        cpu += ")";
        out.push(("CPU".into(), cpu));
        let gb = |mb: u64| mb as f64 / 1024.0;
        let mut mem = format!("{:.1} GB", gb(self.ram_mb));
        if let Some(a) = self.memory.available_mb {
            mem += &format!(", {:.1} GB free", gb(a));
        }
        match (self.memory.swap_mb, self.memory.swap_free_mb) {
            (Some(0), _) => mem += ", no swap",
            (Some(t), Some(f)) => mem += &format!("; swap {:.1} GB ({:.1} free)", gb(t), gb(f)),
            (Some(t), None) => mem += &format!("; swap {:.1} GB", gb(t)),
            _ => {}
        }
        out.push(("Memory".into(), mem));
        for (i, g) in self.gpus.iter().enumerate() {
            let kind = match g.kind {
                GpuKind::Integrated => "integrated",
                GpuKind::Discrete => "discrete",
                GpuKind::Unknown => "type unknown",
            };
            let vram = g
                .vram_mb
                .map(|v| format!(", {:.1} GB VRAM", v as f64 / 1024.0))
                .unwrap_or_default();
            let label = if self.gpus.len() > 1 {
                format!("GPU {}", i + 1)
            } else {
                "GPU".into()
            };
            let vendor = g.vendor.name();
            let name = if g
                .name
                .to_ascii_lowercase()
                .starts_with(&vendor.to_ascii_lowercase())
            {
                g.name.clone()
            } else {
                format!("{vendor} {}", g.name)
            };
            let generation = crate::support::generation(g)
                .map(|g| format!(", {}", g.name()))
                .unwrap_or_default();
            out.push((label.clone(), format!("{name} ({kind}{generation}{vram})")));
            let d = &g.detail;
            let mut more = Vec::new();
            if let Some(b) = d.vram_budget_mb {
                more.push(format!("budget {:.1} GB", gb(b)));
            }
            match (g.kind, g.rebar(), d.vram_visible_mb) {
                (GpuKind::Discrete, Some(true), _) => more.push("Resizable BAR on".into()),
                (GpuKind::Discrete, Some(false), Some(v)) => {
                    more.push(format!("Resizable BAR off ({v} MB CPU-visible)"))
                }
                _ => {}
            }
            if let Some(t) = d.gtt_mb {
                more.push(format!("{:.1} GB system memory mappable", gb(t)));
            }
            if let Some((a, b)) = d.vulkan_api {
                more.push(format!("Vulkan {a}.{b}"));
            }
            if !more.is_empty() {
                out.push((format!("{label} memory"), more.join(", ")));
            }
        }
        if self.gpus.is_empty() {
            out.push(("GPU".into(), "not found".into()));
        }
        let mut os = self.os_name.clone();
        if let Some(d) = self.deck {
            os += match d {
                Deck::Lcd => " (Steam Deck LCD)",
                Deck::Oled => " (Steam Deck OLED)",
                Deck::Unknown => " (Steam Deck)",
            };
        }
        out.push(("System".into(), os));
        for d in &self.displays {
            let hz = d
                .refresh_hz
                .map(|h| format!(" at {h:.0} Hz"))
                .unwrap_or_default();
            out.push((
                "Screen".into(),
                format!("{} {}x{}{hz}", d.name, d.width, d.height),
            ));
        }
        if self.os.is_linux()
            && let Some(g) = self.gpu()
            && (g.driver_name.is_some() || g.mesh_shaders.is_some())
        {
            let mesh = match g.mesh_shaders {
                Some(true) => ", mesh shaders yes",
                Some(false) => ", mesh shaders NO",
                None => "",
            };
            out.push((
                "Vulkan driver".into(),
                format!(
                    "{} {}{mesh}",
                    g.driver_name.as_deref().unwrap_or("unknown"),
                    g.driver_info.as_deref().unwrap_or("")
                ),
            ));
        }
        let support = crate::support::support(self);
        out.push(("Support".into(), support.line()));
        for note in &support.notes {
            out.push(("Note".into(), note.clone()));
        }
        if self.os.is_linux() {
            let umu = if self.proton.umu_run.is_some() {
                "umu-run found"
            } else {
                "umu-run missing"
            };
            let newest = newest_ge_proton(&self.proton.builds)
                .map(|n| format!("newest {n}; "))
                .unwrap_or_default();
            let builds = if self.proton.builds.is_empty() {
                "no Proton build in compatibilitytools.d (umu fetches GE-Proton)".to_owned()
            } else {
                self.proton.builds.join(", ")
            };
            out.push(("Proton".into(), format!("{umu}; {newest}{builds}")));
            out.push((
                "Patched RADV".into(),
                if self.patched_radv.is_some() {
                    "built".into()
                } else {
                    "not built (optional: unified memory on APUs)".into()
                },
            ));
        }
        for d in &self.disks {
            let free = d
                .free_mb
                .map_or("free room unknown".to_owned(), |f| format!("{:.0} GB free", gb(f)));
            out.push((format!("Disk ({})", d.what), free));
        }
        out.push((
            "FidelityFX".into(),
            if self.fsr_libs {
                "found".into()
            } else {
                "not found".into()
            },
        ));
        out
    }
}

/// Everything, for this machine.
pub fn detect(radv_hint: Option<&Path>) -> Specs {
    #[cfg(windows)]
    let mut specs = windows::detect();
    #[cfg(not(windows))]
    let mut specs = linux::detect(radv_hint);
    #[cfg(windows)]
    let _ = radv_hint;
    specs.deck = deck(&specs);
    if specs.deck.is_some()
        && specs.os == Os::Linux
        && specs.os_name.to_ascii_lowercase().contains("steamos")
    {
        specs.os = Os::SteamOs;
    }
    specs
}

/// AMD APU device ids (the graphics part of the processor), for systems that
/// do not say whether a card is integrated.
const AMD_APUS: &[u32] = &[
    0x163f, // Van Gogh (Steam Deck LCD)
    0x1435, // Sephiroth (Steam Deck OLED)
    0x1586, // Strix Halo (Radeon 8050S/8060S)
    0x150e, // Strix Point (890M/880M)
    0x15bf, // Phoenix (780M/760M)
    0x15c8, // Phoenix 2
    0x1900, // Hawk Point
    0x1901, // Hawk Point
    0x1114, // Krackan Point
    0x15e7, // Barcelo
    0x1681, // Rembrandt (680M)
    0x1636, // Renoir
    0x1638, // Cezanne
    0x164c, // Lucienne
    0x164e, // Raphael / Granite Ridge iGPU
    0x13c0, // Granite Ridge
    0x1506, // Mendocino
    0x15d8, // Picasso
    0x15dd, // Raven Ridge
];

/// Names for a few cards, where no tool is there to say (a container).
#[cfg(not(windows))]
pub fn known_name(vendor: u32, device: u32) -> Option<&'static str> {
    match (vendor, device) {
        (0x1002, 0x1586) => Some("Radeon 8060S/8050S Graphics (Strix Halo)"),
        (0x1002, 0x163f) => Some("Custom GPU 0405 (Steam Deck, Van Gogh)"),
        (0x1002, 0x1435) => Some("Custom GPU 0932 (Steam Deck OLED)"),
        (0x1002, 0x150e) => Some("Radeon 890M/880M (Strix Point)"),
        (0x1002, 0x15bf) => Some("Radeon 780M/760M (Phoenix)"),
        _ => None,
    }
}

pub fn is_amd_apu_id(id: u32) -> bool {
    AMD_APUS.contains(&id)
}

/// A guess at integrated or discrete from what is known of a card.
pub fn guess_kind(
    vendor: Vendor,
    device_id: Option<u32>,
    name: &str,
    vram_mb: Option<u64>,
) -> GpuKind {
    let lower = name.to_ascii_lowercase();
    match vendor {
        Vendor::Amd if device_id.is_some_and(is_amd_apu_id) => GpuKind::Integrated,
        Vendor::Amd
            if lower.contains("radeon(tm) graphics") || lower.ends_with("radeon graphics") =>
        {
            GpuKind::Integrated
        }
        Vendor::Amd
            if [
                "8060s", "8050s", "890m", "880m", "780m", "760m", "680m", "660m",
            ]
            .iter()
            .any(|n| lower.contains(n)) =>
        {
            GpuKind::Integrated
        }
        Vendor::Amd => {
            if vram_mb.is_some_and(|v| v < 2048) {
                GpuKind::Integrated
            } else if device_id.is_some() || vram_mb.is_some() {
                GpuKind::Discrete
            } else {
                GpuKind::Unknown
            }
        }
        Vendor::Nvidia => GpuKind::Discrete,
        Vendor::Intel
            if lower.contains("arc a")
                || lower.contains("arc b")
                || lower.contains("arc(tm) a")
                || lower.contains("arc(tm) b") =>
        {
            GpuKind::Discrete
        }
        Vendor::Intel => GpuKind::Integrated,
        Vendor::Other(_) => GpuKind::Unknown,
    }
}

fn deck(specs: &Specs) -> Option<Deck> {
    #[cfg(not(windows))]
    {
        let product = std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
        match product.trim() {
            "Jupiter" => return Some(Deck::Lcd),
            "Galileo" => return Some(Deck::Oled),
            _ => {}
        }
    }
    let van_gogh = specs
        .gpus
        .iter()
        .any(|g| matches!(g.device_id, Some(0x163f | 0x1435)));
    let panel = specs
        .displays
        .iter()
        .any(|d| (d.width, d.height) == (1280, 800) || (d.width, d.height) == (800, 1280));
    let steamos = specs.os_name.to_ascii_lowercase().contains("steamos");
    if van_gogh && (panel || steamos) {
        return Some(match specs.gpus.iter().find_map(|g| g.device_id) {
            Some(0x1435) => Deck::Oled,
            Some(0x163f) => Deck::Lcd,
            _ => Deck::Unknown,
        });
    }
    None
}

/// The newest GE-Proton among Proton builds ("GE-Proton10-25"): by its
/// two numbers.
pub fn newest_ge_proton(builds: &[String]) -> Option<&str> {
    builds
        .iter()
        .filter_map(|b| {
            let rest = b.strip_prefix("GE-Proton")?;
            let (major, minor) = rest.split_once('-')?;
            let num = |t: &str| t.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok();
            Some(((num(major)?, num(minor)?), b.as_str()))
        })
        .max_by_key(|(v, _)| *v)
        .map(|(_, b)| b)
}

/// Free room on the drive holding `path` (the nearest folder of it that
/// exists), in MB.
pub fn free_mb(path: &Path) -> Option<u64> {
    let mut p = path.to_path_buf();
    while !p.exists() {
        p = p.parent()?.to_path_buf();
    }
    #[cfg(windows)]
    {
        windows::free_mb(&p)
    }
    #[cfg(not(windows))]
    {
        let text = output("df", &["-Pk", &p.to_string_lossy()])?;
        linux::parse_df(&text)
    }
}

/// A program on PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// A tool's standard output, if it ran and succeeded.
pub fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(not(windows))]
pub mod linux {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;

    pub fn detect(radv_hint: Option<&Path>) -> Specs {
        let os_release = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let field = |k: &str| {
            os_release
                .lines()
                .find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
                .map(|v| v.trim_matches('"').to_owned())
        };
        let id = field("ID").unwrap_or_default();
        let os_name = field("PRETTY_NAME")
            .or_else(|| field("NAME"))
            .unwrap_or_else(|| "Linux".into());
        let os = if id == "steamos" {
            Os::SteamOs
        } else {
            Os::Linux
        };
        let (ram_mb, memory) = meminfo();
        Specs {
            cpu: cpu(),
            ram_mb,
            gpus: gpus(),
            os,
            os_name: if id == "steamos" && !os_name.to_ascii_lowercase().contains("steamos") {
                format!("SteamOS ({os_name})")
            } else {
                os_name
            },
            deck: None,
            displays: displays(),
            proton: proton(),
            patched_radv: patched_radv(radv_hint),
            uma_shim: data_home().join("victory/libvictory_uma_shim.so").is_file(),
            fsr_libs: false,
            memory,
            disks: Vec::new(),
        }
    }

    pub fn cpu() -> Cpu {
        let info = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let mut model = String::new();
        let mut threads = 0;
        let mut cores = BTreeSet::new();
        let (mut phys, mut core) = (String::new(), String::new());
        for line in info.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "processor" => threads += 1,
                "model name" if model.is_empty() => model = v.to_owned(),
                "physical id" => phys = v.to_owned(),
                "core id" => {
                    core = v.to_owned();
                    cores.insert((phys.clone(), core.clone()));
                }
                _ => {}
            }
        }
        let _ = core;
        let threads = threads.max(1);
        let cores = if cores.is_empty() {
            threads
        } else {
            cores.len() as u32
        };
        // The highest clock it may run at now: the hardware's, or a lower
        // limit the system set (a power profile, a Steam Deck-like cap).
        let khz = |f: &str| {
            fs::read_to_string(format!("/sys/devices/system/cpu/cpu0/cpufreq/{f}"))
                .ok()
                .and_then(|t| t.trim().parse::<u64>().ok())
        };
        let max_mhz = match (khz("cpuinfo_max_freq"), khz("scaling_max_freq")) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
        .map(|khz| (khz / 1000) as u32);
        // L3 groups: the distinct sets of processors that share an L3.
        let mut groups: BTreeMap<String, u32> = BTreeMap::new();
        for cpu in 0..threads {
            let dir = format!("/sys/devices/system/cpu/cpu{cpu}/cache/index3");
            let (Ok(shared), Ok(size)) = (
                fs::read_to_string(format!("{dir}/shared_cpu_list")),
                fs::read_to_string(format!("{dir}/size")),
            ) else {
                continue;
            };
            groups.insert(shared.trim().to_owned(), parse_size_kb(&size) / 1024);
        }
        Cpu {
            model: if model.is_empty() {
                "unknown processor".into()
            } else {
                model
            },
            cores,
            threads,
            max_mhz,
            l3_groups: (!groups.is_empty()).then_some(groups.len() as u32),
            l3_mb: groups.values().copied().max(),
        }
    }

    fn parse_size_kb(text: &str) -> u32 {
        let t = text.trim();
        if let Some(k) = t.strip_suffix('K') {
            k.parse().unwrap_or(0)
        } else if let Some(m) = t.strip_suffix('M') {
            m.parse::<u32>().unwrap_or(0) * 1024
        } else {
            t.parse::<u32>().unwrap_or(0) / 1024
        }
    }

    /// `/proc/meminfo`: (total, available, swap total, swap free) in MB.
    pub fn parse_meminfo(text: &str) -> (u64, Option<u64>, Option<u64>, Option<u64>) {
        let field = |k: &str| {
            text.lines()
                .find(|l| l.starts_with(k) && l[k.len()..].starts_with(':'))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|kb| kb.parse::<u64>().ok())
                .map(|kb| kb / 1024)
        };
        (
            field("MemTotal").unwrap_or(0),
            field("MemAvailable"),
            field("SwapTotal"),
            field("SwapFree"),
        )
    }

    fn meminfo() -> (u64, Memory) {
        let (total, available_mb, swap_mb, swap_free_mb) =
            parse_meminfo(&fs::read_to_string("/proc/meminfo").unwrap_or_default());
        (
            total,
            Memory {
                available_mb,
                swap_mb,
                swap_free_mb,
            },
        )
    }

    /// `df -Pk <path>`: the free room (4th column of the 2nd line) in MB.
    pub fn parse_df(text: &str) -> Option<u64> {
        let line = text.lines().nth(1)?;
        line.split_whitespace()
            .nth(3)?
            .parse::<u64>()
            .ok()
            .map(|kb| kb / 1024)
    }

    /// "1.4.318" or "4206847 (1.3.255)": (1, 4) / (1, 3).
    pub fn parse_api_version(v: &str) -> Option<(u32, u32)> {
        let v = match (v.find('('), v.find(')')) {
            (Some(a), Some(b)) if b > a => &v[a + 1..b],
            _ => v,
        };
        let mut parts = v.trim().split('.');
        let major = parts.next()?.trim().parse().ok()?;
        let minor = parts.next()?.trim().parse().ok()?;
        Some((major, minor))
    }

    /// One card from `vulkaninfo --summary`.
    #[derive(Debug, Default, Clone, PartialEq)]
    pub struct VkDevice {
        pub vendor: u32,
        pub device: u32,
        pub kind: String,
        pub name: String,
        pub driver_name: String,
        pub driver_info: String,
        pub api: Option<(u32, u32)>,
    }

    pub fn parse_vulkaninfo(text: &str) -> Vec<VkDevice> {
        let mut out: Vec<VkDevice> = Vec::new();
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with("GPU") && l.ends_with(':') {
                out.push(VkDevice::default());
                continue;
            }
            let Some((k, v)) = l.split_once('=') else {
                continue;
            };
            let Some(d) = out.last_mut() else { continue };
            let v = v.trim();
            let hex = |v: &str| u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or(0);
            match k.trim() {
                "vendorID" => d.vendor = hex(v),
                "deviceID" => d.device = hex(v),
                "deviceType" => d.kind = v.to_owned(),
                "deviceName" => d.name = v.to_owned(),
                "driverName" => d.driver_name = v.to_owned(),
                "driverInfo" => d.driver_info = v.to_owned(),
                "apiVersion" => d.api = parse_api_version(v),
                _ => {}
            }
        }
        out
    }

    /// The full `vulkaninfo`: for each card (vendor, device), whether its
    /// driver lists VK_EXT_mesh_shader.
    pub fn parse_mesh_shaders(text: &str) -> Vec<(u32, u32, bool)> {
        let mut out: Vec<(u32, u32, bool)> = Vec::new();
        let mut ids: (Option<u32>, Option<u32>) = (None, None);
        let mut open = false;
        let hex = |v: &str| u32::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok();
        for line in text.lines() {
            let l = line.trim();
            if line.starts_with("GPU") && l.ends_with(':') {
                out.push((0, 0, false));
                ids = (None, None);
                open = true;
                continue;
            }
            if !open {
                continue;
            }
            let Some(d) = out.last_mut() else { continue };
            if l.starts_with("VK_EXT_mesh_shader") {
                d.2 = true;
            } else if let Some((k, v)) = l.split_once('=') {
                // The first of each is the card's own (VkPhysicalDeviceProperties).
                match k.trim() {
                    "vendorID" if ids.0.is_none() => {
                        ids.0 = hex(v);
                        d.0 = ids.0.unwrap_or(0);
                    }
                    "deviceID" if ids.1.is_none() => {
                        ids.1 = hex(v);
                        d.1 = ids.1.unwrap_or(0);
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn gpus() -> Vec<Gpu> {
        let vk = output("vulkaninfo", &["--summary"])
            .map(|t| parse_vulkaninfo(&t))
            .unwrap_or_default();
        let mesh = output("vulkaninfo", &[])
            .map(|t| parse_mesh_shaders(&t))
            .unwrap_or_default();
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let Ok(dir) = fs::read_dir("/sys/class/drm") else {
            return out;
        };
        let mut cards: Vec<_> = dir
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("card") && !n.contains('-'))
            .collect();
        cards.sort();
        for card in cards {
            let dev = PathBuf::from("/sys/class/drm").join(&card).join("device");
            let hex = |f: &str| {
                fs::read_to_string(dev.join(f))
                    .ok()
                    .and_then(|t| u32::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok())
            };
            let (Some(vendor_id), device_id) = (hex("vendor"), hex("device")) else {
                continue;
            };
            let slot = fs::canonicalize(&dev)
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
            if let Some(s) = &slot
                && !seen.insert(s.clone())
            {
                continue;
            }
            let vendor = Vendor::from_id(vendor_id);
            let mb = |f: &str| {
                fs::read_to_string(dev.join(f))
                    .ok()
                    .and_then(|t| t.trim().parse::<u64>().ok())
                    .map(|b| b / (1024 * 1024))
            };
            let vram_mb = mb("mem_info_vram_total");
            let detail = GpuDetail {
                vram_budget_mb: vram_mb.zip(mb("mem_info_vram_used")).map(|(t, u)| t.saturating_sub(u)),
                vram_visible_mb: mb("mem_info_vis_vram_total"),
                gtt_mb: mb("mem_info_gtt_total"),
                vulkan_api: None,
            };
            let vkd = vk
                .iter()
                .find(|d| d.vendor == vendor_id && Some(d.device) == device_id);
            let name = vkd
                .map(|d| d.name.clone())
                .or_else(|| {
                    let s = slot.as_deref()?;
                    let line = output("lspci", &["-mm", "-s", s])?;
                    // "c4:00.0" "Display controller" "AMD" "Strix Halo [...]" ...
                    line.split('"').nth(5).map(str::to_owned)
                })
                .or_else(|| known_name(vendor_id, device_id?).map(str::to_owned))
                .unwrap_or_else(|| format!("device {:#06x}", device_id.unwrap_or(0)));
            let kind = match vkd.map(|d| d.kind.as_str()) {
                Some(k) if k.contains("INTEGRATED") => GpuKind::Integrated,
                Some(k) if k.contains("DISCRETE") => GpuKind::Discrete,
                _ => guess_kind(vendor, device_id, &name, vram_mb),
            };
            let some = |s: &String| (!s.is_empty()).then(|| s.clone());
            out.push(Gpu {
                vendor,
                name,
                kind,
                device_id,
                vram_mb,
                driver_name: vkd.and_then(|d| some(&d.driver_name)),
                driver_info: vkd.and_then(|d| some(&d.driver_info)),
                mesh_shaders: mesh
                    .iter()
                    .find(|m| m.0 == vendor_id && Some(m.1) == device_id)
                    .map(|m| m.2),
                detail: GpuDetail {
                    vulkan_api: vkd.and_then(|d| d.api),
                    ..detail
                },
            });
        }
        out
    }

    /// `xrandr --current`: output name, and the current mode's refresh rate.
    pub fn parse_xrandr(text: &str) -> Vec<(String, u32, u32, Option<f32>, bool)> {
        let mut out = Vec::new();
        let mut current: Option<(String, bool)> = None;
        for line in text.lines() {
            if !line.starts_with(' ') {
                let mut words = line.split_whitespace();
                let name = words.next().unwrap_or_default().to_owned();
                current =
                    (words.next() == Some("connected")).then(|| (name, line.contains(" primary ")));
                continue;
            }
            let Some((name, primary)) = &current else {
                continue;
            };
            let mut words = line.split_whitespace();
            let Some(mode) = words.next() else { continue };
            let Some(rate) = words.find(|w| w.contains('*')) else {
                continue;
            };
            let Some((w, h)) = mode.split_once('x') else {
                continue;
            };
            let (Ok(w), Ok(h)) = (w.parse(), h.trim_end_matches('i').parse()) else {
                continue;
            };
            let hz = rate.trim_end_matches(['*', '+']).parse::<f32>().ok();
            out.push((name.clone(), w, h, hz, *primary));
        }
        out
    }

    /// Connected screens: the native size from the kernel (DRM: its
    /// preferred mode, unaffected by desktop scaling), the refresh rate from
    /// xrandr where it knows the output. The primary (else the built-in
    /// panel) first.
    fn displays() -> Vec<Display> {
        let xr = output("xrandr", &["--current"])
            .map(|t| parse_xrandr(&t))
            .unwrap_or_default();
        let mut out: Vec<(bool, Display)> = Vec::new();
        if let Ok(dir) = fs::read_dir("/sys/class/drm") {
            let mut conns: Vec<_> = dir.flatten().map(|e| e.path()).collect();
            conns.sort();
            for c in conns {
                let file = c
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let Some((_, name)) = file.split_once('-') else {
                    continue;
                };
                if fs::read_to_string(c.join("status"))
                    .map(|s| s.trim() != "connected")
                    .unwrap_or(true)
                {
                    continue;
                }
                let Some(mode) = fs::read_to_string(c.join("modes"))
                    .ok()
                    .and_then(|m| m.lines().next().map(str::to_owned))
                else {
                    continue;
                };
                let Some((w, h)) = mode.split_once('x') else {
                    continue;
                };
                let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.trim_end_matches('i').parse::<u32>())
                else {
                    continue;
                };
                let x = xr.iter().find(|x| x.0 == name);
                let primary = x.is_some_and(|x| x.4);
                let refresh_hz = x.and_then(|x| x.3);
                let internal =
                    name.starts_with("eDP") || name.starts_with("LVDS") || name.starts_with("DSI");
                out.push((
                    primary || internal,
                    Display {
                        name: name.to_owned(),
                        width: w,
                        height: h,
                        refresh_hz,
                    },
                ));
            }
        }
        if out.is_empty() {
            // No DRM (a container, say): xrandr alone.
            for (name, w, h, hz, primary) in xr {
                out.push((
                    primary,
                    Display {
                        name,
                        width: w,
                        height: h,
                        refresh_hz: hz,
                    },
                ));
            }
        }
        out.sort_by_key(|(first, _)| !*first);
        out.into_iter().map(|(_, d)| d).collect()
    }

    fn home() -> PathBuf {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
    }

    pub fn data_home() -> PathBuf {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".local/share"))
    }

    fn proton() -> Proton {
        let h = home();
        let mut builds = BTreeSet::new();
        for dir in [
            h.join(".local/share/Steam/compatibilitytools.d"),
            h.join(".steam/root/compatibilitytools.d"),
            h.join(".var/app/com.valvesoftware.Steam/data/Steam/compatibilitytools.d"),
        ] {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.to_ascii_lowercase().contains("proton") {
                        builds.insert(n);
                    }
                }
            }
        }
        Proton {
            umu_run: which("umu-run"),
            builds: builds.into_iter().collect(),
        }
    }

    /// The patched RADV's ICD: where tools/linux/play.sh looks
    /// ($XDG_DATA_HOME/victory/radv-unified), the launcher's own setting, or
    /// ~/opt/radv-unified (build-radv-unified.sh's example prefix).
    fn patched_radv(hint: Option<&Path>) -> Option<PathBuf> {
        let icd = "share/vulkan/icd.d/radeon_icd.x86_64.json";
        let mut tries = Vec::new();
        if let Some(h) = hint {
            tries.push(if h.extension().is_some_and(|e| e == "json") {
                h.to_owned()
            } else {
                h.join(icd)
            });
        }
        tries.push(data_home().join("victory/radv-unified").join(icd));
        tries.push(home().join("opt/radv-unified").join(icd));
        tries.into_iter().find(|p| p.is_file())
    }
}

#[cfg(windows)]
pub mod windows {
    use super::*;
    use ::windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
        DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory1,
    };
    use ::windows::core::Interface as _;
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, GlobalMemoryStatusEx, MEMORYSTATUSEX, RelationAll,
        RelationCache, RelationProcessorCore,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn reg_string(key: &str, value: &str) -> Option<String> {
        let (k, v) = (wide(key), wide(value));
        let mut buf = vec![0u16; 512];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: buffers are as long as said.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                k.as_ptr(),
                v.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]).trim().to_owned())
    }

    fn reg_dword(key: &str, value: &str) -> Option<u32> {
        let (k, v) = (wide(key), wide(value));
        let mut out = 0u32;
        let mut size = 4u32;
        // SAFETY: a u32 is four bytes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                k.as_ptr(),
                v.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut out as *mut u32).cast(),
                &mut size,
            )
        };
        (rc == 0).then_some(out)
    }

    pub fn detect() -> Specs {
        let build = reg_dword(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "CurrentBuildNumber",
        )
        .or_else(|| {
            reg_string(
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                "CurrentBuildNumber",
            )
            .and_then(|s| s.parse().ok())
        })
        .unwrap_or(0);
        let os_name = if build >= 22000 {
            "Windows 11".to_owned()
        } else {
            "Windows 10".to_owned()
        };
        let (ram_mb, memory) = memory();
        Specs {
            cpu: cpu(),
            ram_mb,
            gpus: gpus(),
            os: Os::Windows,
            os_name,
            deck: None,
            displays: displays(),
            proton: Proton::default(),
            patched_radv: None,
            uma_shim: false,
            fsr_libs: false,
            memory,
            disks: Vec::new(),
        }
    }

    /// Free room on the drive of `path`, in MB.
    pub fn free_mb(path: &Path) -> Option<u64> {
        let p = wide(&path.to_string_lossy());
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path; out pointers to u64s, the others null.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                p.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free / (1024 * 1024))
    }

    fn cpu() -> Cpu {
        let key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
        let model =
            reg_string(key, "ProcessorNameString").unwrap_or_else(|| "unknown processor".into());
        // "~MHz" is the rated clock; boosts run some 15% above it.
        let max_mhz = reg_dword(key, "~MHz").map(|m| (m as f32 * 1.15) as u32);
        let threads = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        let (mut cores, mut l3_groups, mut l3_mb) = (0u32, 0u32, 0u32);
        let mut len = 0u32;
        // SAFETY: the first call asks the size; the second fills a buffer of it.
        unsafe {
            GetLogicalProcessorInformationEx(RelationAll, std::ptr::null_mut(), &mut len);
            let mut buf = vec![0u8; len as usize];
            if GetLogicalProcessorInformationEx(RelationAll, buf.as_mut_ptr().cast(), &mut len) != 0
            {
                let mut at = 0usize;
                while at + 8 <= len as usize {
                    let p = buf.as_ptr().add(at);
                    let relation = std::ptr::read_unaligned(p.cast::<i32>());
                    let size = std::ptr::read_unaligned(p.add(4).cast::<u32>()) as usize;
                    if relation == RelationProcessorCore {
                        cores += 1;
                    } else if relation == RelationCache {
                        // CACHE_RELATIONSHIP: Level u8, Associativity u8, LineSize u16, CacheSize u32.
                        let level = *p.add(8);
                        let bytes = std::ptr::read_unaligned(p.add(12).cast::<u32>());
                        if level == 3 {
                            l3_groups += 1;
                            l3_mb = l3_mb.max(bytes / (1024 * 1024));
                        }
                    }
                    if size == 0 {
                        break;
                    }
                    at += size;
                }
            }
        }
        Cpu {
            model,
            cores: if cores == 0 { threads } else { cores },
            threads,
            max_mhz,
            l3_groups: (l3_groups > 0).then_some(l3_groups),
            l3_mb: (l3_mb > 0).then_some(l3_mb),
        }
    }

    /// RAM, and the page file beyond it as the swap.
    fn memory() -> (u64, Memory) {
        const MB: u64 = 1024 * 1024;
        // SAFETY: a zeroed struct with its length set.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) == 0 {
                return (0, Memory::default());
            }
            (
                m.ullTotalPhys / MB,
                Memory {
                    available_mb: Some(m.ullAvailPhys / MB),
                    swap_mb: Some(m.ullTotalPageFile.saturating_sub(m.ullTotalPhys) / MB),
                    swap_free_mb: Some(m.ullAvailPageFile.saturating_sub(m.ullAvailPhys) / MB),
                },
            )
        }
    }

    fn gpus() -> Vec<Gpu> {
        let mut out = Vec::new();
        // SAFETY: DXGI's own calls; the factory and adapters are COM objects.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
                return out;
            };
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                    continue;
                }
                let len = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..len])
                    .trim()
                    .to_owned();
                if name.contains("Basic Render Driver") {
                    continue;
                }
                let vendor = Vendor::from_id(desc.VendorId);
                let vram_mb = Some(desc.DedicatedVideoMemory as u64 / (1024 * 1024));
                let device_id = Some(desc.DeviceId);
                let kind = guess_kind(vendor, device_id, &name, vram_mb);
                // DXGI's budget: what the system lets this process use of
                // the card's memory now.
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                let budget = adapter
                    .cast::<IDXGIAdapter3>()
                    .ok()
                    .filter(|a3| {
                        a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                            .is_ok()
                    })
                    .map(|_| info.Budget / (1024 * 1024));
                out.push(Gpu {
                    vendor,
                    name,
                    kind,
                    device_id,
                    vram_mb,
                    driver_name: None,
                    driver_info: None,
                    mesh_shaders: None,
                    detail: GpuDetail {
                        vram_budget_mb: budget,
                        vram_visible_mb: None,
                        gtt_mb: Some(desc.SharedSystemMemory as u64 / (1024 * 1024)),
                        vulkan_api: None,
                    },
                });
            }
        }
        out
    }

    fn displays() -> Vec<Display> {
        // SAFETY: a zeroed DEVMODEW with its size set.
        unsafe {
            let mut mode: DEVMODEW = std::mem::zeroed();
            mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) == 0 {
                return Vec::new();
            }
            vec![Display {
                name: "primary".into(),
                width: mode.dmPelsWidth,
                height: mode.dmPelsHeight,
                refresh_hz: (mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency as f32),
            }]
        }
    }
}

#[cfg(test)]
mod common_tests {
    use super::*;

    #[test]
    fn newest_ge_proton_by_its_numbers() {
        let b: Vec<String> = ["GE-Proton9-27", "GE-Proton10-3", "GE-Proton10-25", "Proton-Experimental"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(newest_ge_proton(&b), Some("GE-Proton10-25"));
        assert_eq!(newest_ge_proton(&[]), None);
    }

    #[test]
    fn resizable_bar_from_the_visible_memory() {
        let mut g = Gpu {
            vendor: Vendor::Amd,
            name: "x".into(),
            kind: GpuKind::Discrete,
            device_id: None,
            vram_mb: Some(16 * 1024),
            driver_name: None,
            driver_info: None,
            mesh_shaders: None,
            detail: GpuDetail::default(),
        };
        assert_eq!(g.rebar(), None);
        g.detail.vram_visible_mb = Some(256);
        assert_eq!(g.rebar(), Some(false));
        g.detail.vram_visible_mb = Some(16 * 1024);
        assert_eq!(g.rebar(), Some(true));
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::linux::*;

    #[test]
    fn vulkaninfo_summary() {
        let text = "Devices:\n========\nGPU0:\n\tapiVersion = 1.4\n\tvendorID = 0x1002\n\tdeviceID = 0x1586\n\tdeviceType = PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU\n\tdeviceName = AMD Radeon 8060S Graphics (RADV STRIX_HALO)\nGPU1:\n\tvendorID = 0x10005\n\tdeviceID = 0x0000\n\tdeviceType = PHYSICAL_DEVICE_TYPE_CPU\n\tdeviceName = llvmpipe\n";
        let d = parse_vulkaninfo(text);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].device, 0x1586);
        assert!(d[0].kind.contains("INTEGRATED"));
        let text = "GPU0:\n\tdeviceID = 0x7551\n\tdriverName = radv\n\tdriverInfo = Mesa 26.2.3 - kisak-mesa PPA\n";
        let d = parse_vulkaninfo(text);
        assert_eq!((d[0].driver_name.as_str(), d[0].driver_info.as_str()), ("radv", "Mesa 26.2.3 - kisak-mesa PPA"));
    }

    #[test]
    fn vulkaninfo_mesh_shaders() {
        let text = "Device Properties and Extensions:\n=====\nGPU0:\nVkPhysicalDeviceProperties:\n\tapiVersion = 1.4\n\tvendorID          = 0x1002\n\tdeviceID          = 0x7551\nDevice Extensions: count = 2\n\tVK_EXT_mesh_shader : extension revision 1\n\tvendorID = 0x9999\nGPU1:\n\tvendorID = 0x1002\n\tdeviceID = 0x67df\n\tVK_KHR_swapchain : extension revision 70\n";
        assert_eq!(parse_mesh_shaders(text), vec![(0x1002, 0x7551, true), (0x1002, 0x67df, false)]);
    }

    #[test]
    fn meminfo_df_and_vulkan_versions() {
        let m = "MemTotal:       16252928 kB\nMemFree:         1000000 kB\nMemAvailable:   12582912 kB\nSwapTotal:       8388604 kB\nSwapFree:        4194304 kB\n";
        assert_eq!(parse_meminfo(m), (15872, Some(12288), Some(8191), Some(4096)));
        assert_eq!(parse_meminfo("MemTotal: 1024 kB\n"), (1, None, None, None));
        let df = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n/dev/sda2        500000000 300000000 200000000      60% /\n";
        assert_eq!(parse_df(df), Some(195_312));
        assert_eq!(parse_df("garbage"), None);
        assert_eq!(parse_api_version("1.4.318"), Some((1, 4)));
        assert_eq!(parse_api_version("4206847 (1.3.255)"), Some((1, 3)));
        assert_eq!(parse_api_version("x"), None);
        let d = parse_vulkaninfo("GPU0:\n\tapiVersion = 1.2.195\n\tdeviceID = 0x67df\n");
        assert_eq!(d[0].api, Some((1, 2)));
    }

    #[test]
    fn xrandr_current_mode() {
        let text = "Screen 0: minimum 16 x 16\neDP-1 connected primary 1280x800+0+0 (normal) 0mm x 0mm\n   1280x800      90.00*+  60.00\nHDMI-A-1 disconnected\n";
        let x = parse_xrandr(text);
        assert_eq!(x, vec![("eDP-1".to_owned(), 1280, 800, Some(90.0), true)]);
    }
}
