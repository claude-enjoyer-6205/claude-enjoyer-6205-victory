//! From the machine to settings: a preset, a few overrides, and one line
//! each on why.
//!
//! What drives it (measured on the runtime, docs/performance.md):
//! - frames are CPU-bound by translation: more cores and faster cores help
//!   most, so the tier comes from the processor;
//! - `level_of_detail` 0.3 saves ~4 ms a frame, 0.5 ~2 ms;
//! - unified memory helps a lot on AMD APUs, but only under Linux with the
//!   patched RADV; everywhere else title memory is copied (`support::unified`);
//! - on a discrete card those copies cross the bus: on the one such card
//!   measured (Radeon AI PRO R9700 with a Ryzen 7 9800X3D, stock Mesa) a
//!   frame took ~50 ms, 22 of them reading back what shaders wrote;
//! - frame generation doubles the frames shown and adds latency: worth it
//!   from about 25 rendered frames a second.
//!
//! The presets themselves come from `victory_settings::PRESETS`: a preset
//! added there (say `ultra_perf`) is used here as soon as it exists.

use crate::detect::{GpuKind, Specs, Vendor};
use crate::support::{self, Generation, Unified};
use crate::profiles::{self, Profile};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Weak,
    Mid,
    Strong,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::Weak => "weak",
            Tier::Mid => "mid",
            Tier::Strong => "strong",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub key: &'static str,
    pub value: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    pub tier: Tier,
    pub preset: String,
    pub preset_why: String,
    /// Settings set after the preset (they may make it `custom`).
    pub overrides: Vec<Choice>,
    /// What the rules expect a rendered frame to take, in ms.
    pub expected_ms: f32,
    /// Steam Deck mode for the launcher's own window.
    pub deck_mode: bool,
    /// A whole measured profile instead of preset and overrides (the
    /// overrides are then only its highlights, for the why lines).
    pub profile: Option<&'static Profile>,
}

impl Recommendation {
    /// The `key = value` pairs to write: the preset first.
    pub fn pairs(&self) -> Vec<(&'static str, String)> {
        if let Some(p) = self.profile {
            return p.pairs();
        }
        let mut out = vec![(victory_settings::PRESET, self.preset.clone())];
        out.extend(self.overrides.iter().map(|c| (c.key, c.value.clone())));
        out
    }

    /// Every "why" line, the preset's first.
    pub fn why_lines(&self) -> Vec<(String, String)> {
        let mut out = match self.profile {
            Some(p) => vec![(format!("profile = {}", p.name), self.preset_why.clone())],
            None => vec![(format!("preset = {}", self.preset), self.preset_why.clone())],
        };
        out.extend(
            self.overrides
                .iter()
                .map(|c| (format!("{} = {}", c.key, c.value), c.why.clone())),
        );
        out
    }
}

/// The reference point: Strix Halo (16 Zen 5 cores at 5.1 GHz) renders a
/// frame of the test scene in ~44 ms at the defaults without the patched
/// RADV, 39.5 ms with it (measured, docs/performance.md).
const REFERENCE_INDEX: f32 = 20.4;
const REFERENCE_MS: f32 = 44.0;

/// A rough processor speed figure: the square root of the cores (the
/// translator spreads, but not evenly) times the boost clock, and half as
/// much again for a big (X3D-sized) L3: the translator's tables live there.
pub fn cpu_index(specs: &Specs) -> f32 {
    let c = &specs.cpu;
    let cores = c.cores.clamp(1, 16) as f32;
    let ghz = c.max_mhz.map_or(3.5, |m| m as f32 / 1000.0);
    let mut index = cores.sqrt() * ghz;
    if c.l3_mb.is_some_and(|mb| mb >= 64) {
        index *= 1.5;
    }
    index
}

/// The best preset of these that exists, in order.
fn first_preset(names: &[&'static str]) -> &'static str {
    names
        .iter()
        .copied()
        .find(|n| victory_settings::preset(n).is_some())
        .unwrap_or("balanced")
}

/// A preset's value for a setting (or the setting's default).
pub fn preset_value(preset: &str, key: &str) -> String {
    victory_settings::preset(preset)
        .and_then(|v| {
            v.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        })
        .or_else(|| victory_settings::find(key).map(|(_, s)| s.default.to_owned()))
        .unwrap_or_default()
}

/// ms a frame saved by a level of detail (measured: 0.3 ~4 ms, 0.5 ~2 ms).
fn lod_saving(lod: f32) -> f32 {
    if lod <= 0.3 + 1e-3 {
        4.0
    } else if lod <= 0.5 + 1e-3 {
        2.0
    } else if lod < 1.0 {
        1.0
    } else {
        0.0
    }
}

/// The rest of a preset (lighter title graphics, a lower render scale):
/// a guessed share of the frame.
fn preset_factor(preset: &str) -> f32 {
    match preset {
        "balanced" => 1.0,
        "performance" => 0.95,
        "ultra_perf" => 0.9,
        _ => 1.0,
    }
}

/// On a Steam Deck: the Steam Deck profile, as measured.
fn deck_recommendation() -> Recommendation {
    let p = &profiles::STEAM_DECK;
    let value = |k: &str| {
        p.values
            .iter()
            .find(|(key, _)| *key == k)
            .map_or("", |(_, v)| *v)
            .to_owned()
    };
    let highlight = |key: &'static str, why: &str| Choice {
        key,
        value: value(key),
        why: why.to_owned(),
    };
    Recommendation {
        tier: Tier::Weak,
        preset: "custom".into(),
        preset_why: format!("Steam Deck: {}", p.about),
        overrides: vec![
            highlight(
                "level_of_detail",
                "the shortest detail distance: the CPU is the limit (0.3 alone saves ~4 ms)",
            ),
            highlight("render_resolution", "720p, upscaled to the 1280x800 panel"),
            highlight("render_scale", "the title's own upscaler at 3/4 on top"),
            highlight(
                "frame_generation",
                "4x asked (the runtime holds it to 2x): ~14 fps rendered shows ~28; one frame more latency",
            ),
            highlight(
                "ray_tracing",
                "off: 13.9 fps against 11-13 with it; the night sky is black without it",
            ),
            highlight(
                "unified_memory",
                "auto: on a Deck it engages only with the patched RADV; title memory is copied without it",
            ),
            highlight("perf_graph", "the small overlay"),
        ],
        expected_ms: p.measured_ms,
        deck_mode: true,
        profile: Some(p),
    }
}

pub fn recommend(specs: &Specs) -> Recommendation {
    let index = cpu_index(specs);
    let base_ms = REFERENCE_MS * REFERENCE_INDEX / index.max(1.0);
    let deck = specs.deck.is_some();
    let cores = specs.cpu.cores;
    let tier = if deck || cores <= 4 || index < 9.0 {
        Tier::Weak
    } else if index < 17.0 {
        Tier::Mid
    } else {
        Tier::Strong
    };
    if deck {
        return deck_recommendation();
    }
    let cpu_line = format!(
        "{} cores, speed index {index:.1} (Strix Halo = {REFERENCE_INDEX})",
        cores
    );

    let (preset, preset_why) = match tier {
        Tier::Weak => {
            let p = first_preset(&["ultra_perf", "performance"]);
            let who = if deck { "Steam Deck" } else { "weak CPU" };
            (
                p,
                format!("{who} ({cpu_line}): frames are CPU-bound, the lightest preset"),
            )
        }
        Tier::Mid => (
            "performance",
            format!("mid CPU ({cpu_line}): lighter graphics, render scale 0.75"),
        ),
        Tier::Strong => ("balanced", format!("strong CPU ({cpu_line}): the defaults")),
    };

    let mut overrides = Vec::new();
    let screen = specs.display();
    let (sw, sh) = screen.map_or((1920, 1080), |d| {
        (d.width.max(d.height), d.width.min(d.height))
    });
    let refresh = screen.and_then(|d| d.refresh_hz).unwrap_or(60.0);

    // Level of detail.
    let mut lod: f32 = preset_value(preset, "level_of_detail")
        .parse()
        .unwrap_or(1.0);
    if tier == Tier::Weak && lod > 0.3 {
        lod = 0.3;
        overrides.push(Choice {
            key: "level_of_detail",
            value: "0.30".into(),
            why: "weak CPU: level of detail 0.3 saves ~4 ms a frame (more pop-in)".into(),
        });
    }

    // Render resolution, from the screen. 1080p is the size everything was
    // measured at; nothing above it is recommended (a discrete card would
    // have the room, but copies, not the card, are its limit).
    let gpu = specs.gpu();
    let discrete = gpu.is_some_and(|g| g.kind == GpuKind::Discrete);
    let (res, res_why) = if sh <= 800 {
        (
            "1280x720",
            format!("{sw}x{sh} panel: render 720p, upscaled to the panel"),
        )
    } else if tier == Tier::Weak {
        (
            "1280x720",
            "weak CPU: render 720p, upscaled to the screen".to_owned(),
        )
    } else if sh >= 1440 {
        (
            "1920x1080",
            format!("{sw}x{sh} screen: render 1080p (the tested size), upscaled to the screen"),
        )
    } else {
        ("1920x1080", format!("{sw}x{sh} screen: render 1080p"))
    };
    overrides.push(Choice {
        key: "render_resolution",
        value: res.into(),
        why: res_why,
    });

    // The upscaler: the Series S path is the tested one.
    overrides.push(Choice {
        key: "upscale_mode",
        value: "performance".into(),
        why:
            "performance: FSR from the Series S path (the tested one); quality is the Series X path"
                .into(),
    });

    // The upscaler's version. FSR 4 is made for RDNA 4; it was also run on
    // RDNA 3.5 (Strix Halo, with Proton's FSR4_UPGRADE). On anything else
    // FSR 3.1: lighter, and what AMD's library falls back to anyway where
    // it does not offer FSR 4.
    let generation = gpu.and_then(support::generation);
    let (upscaler, upscaler_why) = match (gpu.map(|g| g.vendor), generation) {
        (_, Some(Generation::Rdna4)) => ("fsr4", "RDNA 4: FSR 4".to_owned()),
        (_, Some(Generation::Rdna35)) => (
            "fsr4",
            "RDNA 3.5: FSR 4 (tested on Strix Halo; fsr3.1 is ~1 ms cheaper)".to_owned(),
        ),
        (Some(Vendor::Amd), Some(g)) => (
            "fsr3.1",
            format!("{}: FSR 3.1 (FSR 4 is made for RDNA 4; lighter here)", g.name()),
        ),
        _ => (
            "fsr3.1",
            "FSR 3.1: AMD's library offers FSR 4 on its own RDNA 4 cards only".to_owned(),
        ),
    };
    overrides.push(Choice {
        key: "upscaler",
        value: upscaler.into(),
        why: upscaler_why,
    });

    // Unified memory: AMD APUs on Linux only, and decided at launch from
    // what is built (`support::unified`, as tools/linux/play.sh). `auto`
    // there, so a patched RADV built later is taken without a new setting;
    // `off` everywhere else, where no setting could turn it on.
    let (um_way, um_why) = support::unified(specs, "auto");
    let um = um_way == Unified::DriverMapped;
    let um_auto = specs.amd_apu() && specs.os.is_linux();
    overrides.push(Choice {
        key: "unified_memory",
        value: if um_auto { "auto" } else { "off" }.into(),
        why: um_why,
    });

    // Expected frame time, then frame generation.
    let mut expected_ms = base_ms * preset_factor(preset) - lod_saving(lod);
    if discrete {
        // Measured on one discrete card (Radeon AI PRO R9700, Ryzen 7
        // 9800X3D, stock Mesa): ~50 ms where the rule above gives 40. The
        // card itself is fast (9 ms of the frame); copies to it and back
        // over the bus are what a discrete card adds.
        expected_ms *= 1.25;
    }
    if um {
        // Measured on Strix Halo: -4.5 ms against the shim path, more
        // against copying.
        expected_ms -= 4.5;
    }
    let expected_ms = expected_ms.max(8.0);
    let fps = 1000.0 / expected_ms;
    let (fg, fg_why) = if fps < 25.0 {
        (
            "none",
            format!("expected ~{fps:.0} fps rendered: below ~25 frame generation feels laggy"),
        )
    } else if fps >= refresh * 0.95 {
        (
            "none",
            format!("expected ~{fps:.0} fps already reaches the {refresh:.0} Hz screen"),
        )
    } else if !specs.fsr_libs {
        (
            "none",
            format!(
                "expected ~{fps:.0} fps would suit 2x, but AMD's FidelityFX libraries are not installed"
            ),
        )
    } else {
        (
            "2x",
            format!(
                "expected ~{fps:.0} fps rendered, ~{:.0} shown (one frame more latency)",
                (fps * 2.0).min(refresh)
            ),
        )
    };
    overrides.push(Choice {
        key: "frame_generation",
        value: fg.into(),
        why: fg_why,
    });
    if fg != "none" && sh <= 900 {
        overrides.push(Choice {
            key: "frame_gen_resolution",
            value: if sh <= 800 { "720p" } else { "900p" }.into(),
            why: format!("frame generation at the panel's {sh}p, not above it"),
        });
    }

    Recommendation {
        tier,
        preset: preset.into(),
        preset_why,
        overrides,
        expected_ms,
        deck_mode: deck,
        profile: None,
    }
}

/// Made-up machines: the tests' and `--sample`'s.
pub mod fake {
    use crate::detect::*;

    fn specs(cpu: Cpu, ram_gb: u64, gpu: Gpu, os: Os, display: (u32, u32, f32)) -> Specs {
        Specs {
            cpu,
            ram_mb: ram_gb * 1024,
            gpus: vec![gpu],
            os,
            os_name: format!("{os:?}"),
            deck: None,
            displays: vec![Display {
                name: "screen".into(),
                width: display.0,
                height: display.1,
                refresh_hz: Some(display.2),
            }],
            proton: Proton::default(),
            patched_radv: None,
            uma_shim: false,
            fsr_libs: true,
            memory: Memory {
                available_mb: Some(ram_gb * 1024 * 3 / 4),
                swap_mb: Some(8 * 1024),
                swap_free_mb: Some(8 * 1024),
            },
            disks: Vec::new(),
        }
    }

    pub fn deck() -> Specs {
        let mut s = specs(
            Cpu {
                model: "AMD Custom APU 0405".into(),
                cores: 4,
                threads: 8,
                max_mhz: Some(3500),
                l3_groups: Some(1),
                l3_mb: Some(4),
            },
            16,
            Gpu {
                vendor: Vendor::Amd,
                name: "AMD Custom GPU 0405 (RADV VANGOGH)".into(),
                kind: GpuKind::Integrated,
                device_id: Some(0x163f),
                vram_mb: Some(1024),
                driver_name: Some("radv".into()),
                driver_info: Some("Mesa 26.2.3".into()),
                mesh_shaders: Some(true),
                detail: Default::default(),
            },
            Os::SteamOs,
            (1280, 800, 60.0),
        );
        s.deck = Some(Deck::Lcd);
        s
    }

    pub fn strix_halo() -> Specs {
        let mut s = specs(
            Cpu {
                model: "AMD RYZEN AI MAX+ 395 w/ Radeon 8060S".into(),
                cores: 16,
                threads: 32,
                max_mhz: Some(5100),
                l3_groups: Some(2),
                l3_mb: Some(32),
            },
            128,
            Gpu {
                vendor: Vendor::Amd,
                name: "AMD Radeon 8060S Graphics (RADV STRIX_HALO)".into(),
                kind: GpuKind::Integrated,
                device_id: Some(0x1586),
                vram_mb: Some(512),
                driver_name: Some("radv".into()),
                driver_info: Some("Mesa 26.3.1".into()),
                mesh_shaders: Some(true),
                detail: Default::default(),
            },
            Os::Linux,
            (2560, 1600, 180.0),
        );
        s.patched_radv = Some("radeon_icd.x86_64.json".into());
        s
    }

    pub fn x3d_9070() -> Specs {
        specs(
            Cpu {
                model: "AMD Ryzen 7 7800X3D 8-Core Processor".into(),
                cores: 8,
                threads: 16,
                max_mhz: Some(5000),
                l3_groups: Some(1),
                l3_mb: Some(96),
            },
            32,
            Gpu {
                vendor: Vendor::Amd,
                name: "AMD Radeon RX 9070 XT".into(),
                kind: GpuKind::Discrete,
                device_id: Some(0x7550),
                vram_mb: Some(16 * 1024),
                driver_name: None,
                driver_info: None,
                mesh_shaders: None,
                detail: Default::default(),
            },
            Os::Windows,
            (2560, 1440, 165.0),
        )
    }

    /// The discrete card this release was run on: Radeon AI PRO R9700
    /// (RDNA 4) with a Ryzen 7 9800X3D, Linux, stock Mesa.
    pub fn r9700_linux() -> Specs {
        let mut s = specs(
            Cpu {
                model: "AMD Ryzen 7 9800X3D 8-Core Processor".into(),
                cores: 8,
                threads: 16,
                max_mhz: Some(5270),
                l3_groups: Some(1),
                l3_mb: Some(96),
            },
            64,
            Gpu {
                vendor: Vendor::Amd,
                name: "AMD Radeon AI PRO R9700 (RADV GFX1201)".into(),
                kind: GpuKind::Discrete,
                device_id: Some(0x7551),
                vram_mb: Some(32 * 1024),
                driver_name: Some("radv".into()),
                driver_info: Some("Mesa 26.2.3".into()),
                mesh_shaders: Some(true),
                detail: Default::default(),
            },
            Os::Linux,
            (1920, 1080, 60.0),
        );
        s.proton.umu_run = Some("umu-run".into());
        s
    }

    /// A card from before RDNA 2: not supported.
    /// A low-spec Linux machine: 6-core CPU, 16 GB, an 8 GB RX 6600, little swap.
    pub fn rx6600_16gb() -> Specs {
        let mut s = r9700_linux();
        s.cpu = Cpu {
            model: "AMD Ryzen 5 5600".into(),
            cores: 6,
            threads: 12,
            max_mhz: Some(4400),
            l3_groups: Some(1),
            l3_mb: Some(32),
        };
        s.ram_mb = 16 * 1024 - 400;
        s.memory = Memory {
            available_mb: Some(11 * 1024),
            swap_mb: Some(4 * 1024),
            swap_free_mb: Some(4 * 1024),
        };
        s.gpus[0] = Gpu {
            vendor: Vendor::Amd,
            name: "AMD Radeon RX 6600 (RADV NAVI23)".into(),
            kind: GpuKind::Discrete,
            device_id: Some(0x73ff),
            vram_mb: Some(8 * 1024),
            driver_name: Some("radv".into()),
            driver_info: Some("Mesa 25.2.4".into()),
            mesh_shaders: Some(true),
            detail: GpuDetail {
                vram_budget_mb: Some(7600),
                vram_visible_mb: Some(256),
                gtt_mb: Some(8 * 1024),
                vulkan_api: Some((1, 4)),
            },
        };
        s
    }

    /// Below the minimum: 12 GB and a 4 GB RX 6500 XT.
    pub fn rx6500_12gb() -> Specs {
        let mut s = rx6600_16gb();
        s.ram_mb = 12 * 1024 - 400;
        s.memory.available_mb = Some(8 * 1024);
        s.gpus[0].name = "AMD Radeon RX 6500 XT (RADV NAVI24)".into();
        s.gpus[0].device_id = Some(0x743f);
        s.gpus[0].vram_mb = Some(4 * 1024);
        s
    }

    pub fn rx580_linux() -> Specs {
        let mut s = r9700_linux();
        s.gpus[0] = Gpu {
            vendor: Vendor::Amd,
            name: "AMD Radeon RX 580 Series (RADV POLARIS10)".into(),
            kind: GpuKind::Discrete,
            device_id: Some(0x67df),
            vram_mb: Some(8 * 1024),
            driver_name: Some("radv".into()),
            driver_info: Some("Mesa 26.2.3".into()),
            mesh_shaders: Some(false),
            detail: Default::default(),
        };
        s
    }

    /// By name, for `--sample`.
    pub fn by_name(name: &str) -> Option<Specs> {
        Some(match name {
            "deck" => deck(),
            "strix-halo" => strix_halo(),
            "x3d-9070" => x3d_9070(),
            "r9700" => r9700_linux(),
            "rx6600-16gb" => rx6600_16gb(),
            "rx6500-12gb" => rx6500_12gb(),
            "rx580" => rx580_linux(),
            "laptop" => laptop_4core(),
            _ => return None,
        })
    }

    pub fn laptop_4core() -> Specs {
        specs(
            Cpu {
                model: "Intel Core i5-1135G7".into(),
                cores: 4,
                threads: 8,
                max_mhz: Some(4200),
                l3_groups: Some(1),
                l3_mb: Some(8),
            },
            16,
            Gpu {
                vendor: Vendor::Intel,
                name: "Intel Iris Xe Graphics".into(),
                kind: GpuKind::Integrated,
                device_id: Some(0x9a49),
                vram_mb: Some(128),
                driver_name: None,
                driver_info: None,
                mesh_shaders: None,
                detail: Default::default(),
            },
            Os::Windows,
            (1920, 1080, 60.0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(r: &'a Recommendation, key: &str) -> Option<&'a str> {
        r.overrides
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.value.as_str())
    }

    #[test]
    fn deck_gets_the_steam_deck_profile() {
        let r = recommend(&fake::deck());
        assert_eq!(r.tier, Tier::Weak);
        assert!(r.deck_mode);
        assert_eq!(r.profile.map(|p| p.id), Some("steam-deck"));
        // The whole profile is written: every setting, the profile's values.
        let pairs = r.pairs();
        assert_eq!(pairs.len(), victory_settings::SETTINGS.len());
        let v = |k: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(v("level_of_detail"), Some("0.15"));
        assert_eq!(v("render_resolution"), Some("1280x720"));
        assert_eq!(v("frame_generation"), Some("2x"));
        assert_eq!(v("upscaler"), Some("fsr3.1"));
        assert_eq!(v("ray_tracing"), Some("off"));
        assert_eq!(v("game_mip_bias"), Some("3.0"));
        assert_eq!(v("unified_memory"), Some("auto"));
        assert_eq!(v("perf_graph"), Some("on"));
        assert_eq!(v("preset"), Some("custom"));
        assert!((r.expected_ms - 72.0).abs() < 0.1);
    }

    #[test]
    fn weak_laptop_gets_ultra_perf() {
        assert_eq!(recommend(&fake::laptop_4core()).preset, "ultra_perf");
    }

    #[test]
    fn strix_halo_balanced_with_unified_memory_and_frame_gen() {
        let r = recommend(&fake::strix_halo());
        assert_eq!(r.tier, Tier::Strong);
        assert_eq!(r.preset, "balanced");
        assert_eq!(get(&r, "level_of_detail"), None);
        assert_eq!(get(&r, "render_resolution"), Some("1920x1080"));
        assert_eq!(get(&r, "unified_memory"), Some("auto"));
        assert!(r.overrides.iter().any(|c| c.key == "unified_memory" && c.why.contains("patched RADV is built")));
        assert_eq!(get(&r, "upscaler"), Some("fsr4"));
        assert_eq!(get(&r, "frame_generation"), Some("2x"));
        assert!(!r.deck_mode);
    }

    #[test]
    fn strix_halo_without_patched_radv_falls_back_to_copies() {
        let mut s = fake::strix_halo();
        s.patched_radv = None;
        let r = recommend(&s);
        // auto: nothing to turn on, and the why line says it is copied.
        assert_eq!(get(&r, "unified_memory"), Some("auto"));
        assert!(
            r.overrides
                .iter()
                .any(|c| c.key == "unified_memory" && c.why.contains("stock Mesa") && c.why.contains("copied"))
        );
        // Without the driver's -4.5 ms.
        assert!(r.expected_ms > recommend(&fake::strix_halo()).expected_ms + 4.0);
    }

    #[test]
    fn discrete_radeon_on_linux_copies_and_expects_what_was_measured() {
        let r = recommend(&fake::r9700_linux());
        assert_eq!(r.tier, Tier::Strong);
        assert_eq!(get(&r, "unified_memory"), Some("off"));
        assert!(r.overrides.iter().any(|c| c.key == "unified_memory" && c.why.contains("discrete")));
        assert_eq!(get(&r, "upscaler"), Some("fsr4"));
        assert_eq!(get(&r, "render_resolution"), Some("1920x1080"));
        // ~50 ms measured: under 25 fps, so no frame generation by default.
        assert!((r.expected_ms - 50.0).abs() < 4.0, "{}", r.expected_ms);
        assert_eq!(get(&r, "frame_generation"), Some("none"));
    }

    #[test]
    fn upscaler_follows_the_generation() {
        let mut s = fake::r9700_linux();
        s.gpus[0].name = "AMD Radeon RX 6700 XT (RADV NAVI22)".into();
        s.gpus[0].device_id = Some(0x73df);
        assert_eq!(get(&recommend(&s), "upscaler"), Some("fsr3.1"));
        s.gpus[0].name = "AMD Radeon RX 7800 XT (RADV NAVI32)".into();
        s.gpus[0].device_id = Some(0x747e);
        assert_eq!(get(&recommend(&s), "upscaler"), Some("fsr3.1"));
        assert_eq!(get(&recommend(&fake::laptop_4core()), "upscaler"), Some("fsr3.1"));
    }

    #[test]
    fn x3d_with_9070_balanced_at_1080p_no_unified_memory() {
        let r = recommend(&fake::x3d_9070());
        assert_eq!(r.tier, Tier::Strong);
        assert_eq!(r.preset, "balanced");
        assert_eq!(get(&r, "render_resolution"), Some("1920x1080"));
        assert_eq!(get(&r, "unified_memory"), Some("off"));
        assert_eq!(get(&r, "upscaler"), Some("fsr4"));
    }

    #[test]
    fn four_core_laptop_is_weak() {
        let r = recommend(&fake::laptop_4core());
        assert_eq!(r.tier, Tier::Weak);
        // The level of detail: the preset's, or the override, at most 0.3.
        let lod: f32 = get(&r, "level_of_detail")
            .map_or_else(|| preset_value(&r.preset, "level_of_detail"), str::to_owned)
            .parse()
            .unwrap();
        assert!(lod <= 0.3 + 1e-3, "{lod}");
        assert_eq!(get(&r, "render_resolution"), Some("1280x720"));
        assert_eq!(get(&r, "unified_memory"), Some("off"));
        assert_eq!(get(&r, "frame_generation"), Some("none"));
    }

    #[test]
    fn no_fidelityfx_no_frame_generation() {
        let mut s = fake::strix_halo();
        s.fsr_libs = false;
        let r = recommend(&s);
        assert_eq!(get(&r, "frame_generation"), Some("none"));
    }

    #[test]
    fn mid_cpu_gets_performance() {
        let mut s = fake::x3d_9070();
        s.cpu.model = "6-core".into();
        s.cpu.cores = 6;
        s.cpu.max_mhz = Some(4400);
        s.cpu.l3_mb = Some(32);
        let r = recommend(&s);
        assert_eq!(r.tier, Tier::Mid);
        assert_eq!(r.preset, "performance");
    }

    #[test]
    fn every_value_is_one_the_setting_takes() {
        for s in [
            fake::deck(),
            fake::strix_halo(),
            fake::x3d_9070(),
            fake::laptop_4core(),
            fake::r9700_linux(),
            fake::rx580_linux(),
        ] {
            let r = recommend(&s);
            for (key, value) in r.pairs() {
                let (_, setting) =
                    victory_settings::find(key).unwrap_or_else(|| panic!("{key} is a setting"));
                assert!(setting.normalise(&value).is_some(), "{key} = {value}");
            }
            assert!(
                r.why_lines()
                    .iter()
                    .all(|(_, why)| !why.is_empty() && !why.contains('\n'))
            );
        }
    }
}
