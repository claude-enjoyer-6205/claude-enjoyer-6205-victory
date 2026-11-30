//! What this machine can run, said before anything starts: the card's
//! generation, whether the runtime's needs are met (mesh shaders: AMD RDNA 2
//! or newer), what is untested, and which way title memory goes (unified
//! memory or copies). `tools/linux/play.sh` decides unified memory the same
//! way; the two must agree.

use crate::detect::{Gpu, GpuKind, Specs, Vendor};

/// AMD's generations, as far as they matter here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Generation {
    /// GCN, Polaris, Vega (and the Vega graphics of Ryzen 2000-5000 APUs).
    Older,
    /// RX 5000: no mesh shaders.
    Rdna1,
    /// RX 6000, Steam Deck, Ryzen 6000 / 7000 desktop graphics.
    Rdna2,
    /// RX 7000, Ryzen 7040 / 8040 graphics.
    Rdna3,
    /// Ryzen AI 300 / AI Max graphics.
    Rdna35,
    /// RX 9000.
    Rdna4,
}

impl Generation {
    pub fn name(self) -> &'static str {
        match self {
            Generation::Older => "older than RDNA",
            Generation::Rdna1 => "RDNA 1",
            Generation::Rdna2 => "RDNA 2",
            Generation::Rdna3 => "RDNA 3",
            Generation::Rdna35 => "RDNA 3.5",
            Generation::Rdna4 => "RDNA 4",
        }
    }
}

/// The oldest Mesa whose RADV has what the runtime asks of the card: mesh
/// shaders (VK_EXT_mesh_shader) on top of the Vulkan 1.3 that vkd3d-proton
/// needs (Mesa 22.0). From Mesa's release notes: on by default on RDNA 2
/// from 23.0, on RDNA 3 (GFX11) from 23.1; RDNA 4 (GFX12) cards run from
/// 25.0.
pub const MESA_MINIMUM: (u32, u32) = (23, 0);
pub const MESA_RDNA3: (u32, u32) = (23, 1);
pub const MESA_RDNA4: (u32, u32) = (25, 0);

/// The first Mesa for a generation (the oldest of all where it is not known).
pub fn mesa_first(generation: Option<Generation>) -> (u32, u32) {
    match generation {
        Some(Generation::Rdna4) => MESA_RDNA4,
        Some(Generation::Rdna3 | Generation::Rdna35) => MESA_RDNA3,
        _ => MESA_MINIMUM,
    }
}
/// What vkd3d-proton recommends for RADV, and the oldest line this release
/// was run on (26.2 and 26.3).
pub const MESA_TESTED: (u32, u32) = (26, 1);

/// By PCI device id: exact where the id is known.
fn generation_by_id(id: u32) -> Option<Generation> {
    Some(match id {
        0x7310..=0x731f | 0x7340..=0x734f | 0x7360..=0x7362 => Generation::Rdna1,
        0x73a0..=0x73ff | 0x7420..=0x743f => Generation::Rdna2,
        // Van Gogh, Sephiroth, Rembrandt, Raphael, Granite Ridge, Mendocino.
        0x163f | 0x1435 | 0x1681 | 0x164e | 0x13c0 | 0x1506 => Generation::Rdna2,
        0x7440..=0x749f => Generation::Rdna3,
        // Phoenix, Phoenix 2, Hawk Point.
        0x15bf | 0x15c8 | 0x1900 | 0x1901 => Generation::Rdna3,
        // Strix Point, Strix Halo, Krackan Point.
        0x150e | 0x1586 | 0x1114 => Generation::Rdna35,
        0x7550..=0x755f | 0x7590..=0x759f => Generation::Rdna4,
        // Vega APUs (Raven, Picasso, Renoir, Cezanne, Lucienne, Barcelo),
        // then the GCN, Polaris and Vega cards.
        0x15d8 | 0x15dd | 0x1636 | 0x1638 | 0x164c | 0x15e7 => Generation::Older,
        0x6600..=0x6fff | 0x9830..=0x99ff => Generation::Older,
        _ => return None,
    })
}

/// By name: RADV's chip name in brackets ("(RADV NAVI48)", "(RADV GFX1201)")
/// or the card's sold name ("Radeon RX 9070 XT").
fn generation_by_name(name: &str) -> Option<Generation> {
    use Generation::*;
    let n = name.to_ascii_uppercase();
    // Chip names first (exact), then sold names; the first match wins, so
    // "RX 5500" is found before "RX 5".
    const TABLE: &[(&str, Generation)] = &[
        ("NAVI44", Rdna4),
        ("NAVI48", Rdna4),
        ("GFX120", Rdna4),
        ("STRIX", Rdna35),
        ("KRACKAN", Rdna35),
        ("GFX115", Rdna35),
        ("NAVI31", Rdna3),
        ("NAVI32", Rdna3),
        ("NAVI33", Rdna3),
        ("PHOENIX", Rdna3),
        ("HAWK", Rdna3),
        ("GFX110", Rdna3),
        ("NAVI21", Rdna2),
        ("NAVI22", Rdna2),
        ("NAVI23", Rdna2),
        ("NAVI24", Rdna2),
        ("SIENNA", Rdna2),
        ("NAVY_FLOUNDER", Rdna2),
        ("DIMGREY", Rdna2),
        ("BEIGE_GOBY", Rdna2),
        ("VANGOGH", Rdna2),
        ("REMBRANDT", Rdna2),
        ("YELLOW_CARP", Rdna2),
        ("RAPHAEL", Rdna2),
        ("MENDOCINO", Rdna2),
        ("GFX103", Rdna2),
        ("NAVI10", Rdna1),
        ("NAVI12", Rdna1),
        ("NAVI14", Rdna1),
        ("GFX101", Rdna1),
        ("POLARIS", Older),
        ("VEGA", Older),
        ("RAVEN", Older),
        ("RENOIR", Older),
        ("CEZANNE", Older),
        ("LUCIENNE", Older),
        ("BARCELO", Older),
        ("PICASSO", Older),
        ("STONEY", Older),
        ("CARRIZO", Older),
        ("FIJI", Older),
        ("TONGA", Older),
        ("HAWAII", Older),
        ("BONAIRE", Older),
        ("KAVERI", Older),
        ("RX 90", Rdna4),
        ("R9700", Rdna4),
        ("R9600", Rdna4),
        ("8060S", Rdna35),
        ("8050S", Rdna35),
        ("890M", Rdna35),
        ("880M", Rdna35),
        ("860M", Rdna35),
        ("840M", Rdna35),
        ("RX 79", Rdna3),
        ("RX 78", Rdna3),
        ("RX 77", Rdna3),
        ("RX 76", Rdna3),
        ("PRO W7", Rdna3),
        ("780M", Rdna3),
        ("760M", Rdna3),
        ("740M", Rdna3),
        ("RX 69", Rdna2),
        ("RX 68", Rdna2),
        ("RX 67", Rdna2),
        ("RX 66", Rdna2),
        ("RX 65", Rdna2),
        ("RX 64", Rdna2),
        ("PRO W6", Rdna2),
        ("680M", Rdna2),
        ("660M", Rdna2),
        ("610M", Rdna2),
        ("RX 5700", Rdna1),
        ("RX 5600", Rdna1),
        ("RX 5500", Rdna1),
        ("RX 5300", Rdna1),
        ("PRO W5", Rdna1),
        ("RX 5", Older),
        ("RX 4", Older),
        ("RX VEGA", Older),
        ("RADEON VII", Older),
        ("RADEON R9", Older),
        ("RADEON R7", Older),
        ("RADEON R5", Older),
    ];
    TABLE.iter().find(|(pat, _)| n.contains(pat)).map(|(_, g)| *g)
}

/// An AMD card's generation; `None` for another vendor's card or one this
/// table does not know.
pub fn generation(gpu: &Gpu) -> Option<Generation> {
    if gpu.vendor != Vendor::Amd {
        return None;
    }
    gpu.device_id
        .and_then(generation_by_id)
        .or_else(|| generation_by_name(&gpu.name))
}

/// "Mesa 26.2.3-1ubuntu1" or "26.3.1": (26, 2).
pub fn mesa_version(driver_info: &str) -> Option<(u32, u32)> {
    let at = driver_info.find("Mesa")?;
    let rest = driver_info[at + 4..].trim_start();
    let mut parts = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// The kind of machine this release was run on.
    Supported,
    /// May well run; nobody has tried.
    Untested(String),
    /// Will not show the game: say so instead of starting.
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Support {
    pub verdict: Verdict,
    /// Things to know that do not stop a run.
    pub notes: Vec<String>,
}

impl Support {
    pub fn unsupported(&self) -> Option<&str> {
        match &self.verdict {
            Verdict::Unsupported(why) => Some(why),
            _ => None,
        }
    }

    /// One line for the summary.
    pub fn line(&self) -> String {
        match &self.verdict {
            Verdict::Supported => "supported".to_owned(),
            Verdict::Untested(why) => format!("untested: {why}"),
            Verdict::Unsupported(why) => format!("NOT SUPPORTED: {why}"),
        }
    }
}

pub fn support(specs: &Specs) -> Support {
    let mut notes = Vec::new();
    let Some(gpu) = specs.gpu() else {
        return Support {
            verdict: Verdict::Untested("no graphics card found".into()),
            notes,
        };
    };
    let generation = generation(gpu);
    let mesa = gpu.driver_info.as_deref().and_then(mesa_version);
    let mut verdict = match (gpu.vendor, generation) {
        (Vendor::Amd, Some(g)) if g < Generation::Rdna2 => Verdict::Unsupported(format!(
            "{} is {}: the game's geometry needs mesh shaders, which AMD cards have from RDNA 2 (Radeon RX 6000, Steam Deck) on",
            gpu.name,
            g.name()
        )),
        (Vendor::Amd, Some(_)) => Verdict::Supported,
        (Vendor::Amd, None) => Verdict::Untested(
            "an AMD card of a generation this launcher does not know (RDNA 2 or newer is needed)"
                .into(),
        ),
        _ => Verdict::Untested(
            "this release is tested on AMD cards only (RDNA 2 or newer)".into(),
        ),
    };
    if specs.os.is_linux() {
        // What the driver itself says goes before any table.
        if gpu.mesh_shaders == Some(false) && !matches!(verdict, Verdict::Unsupported(_)) {
            verdict = Verdict::Unsupported(format!(
                "the Vulkan driver of {} offers no mesh shaders (VK_EXT_mesh_shader): update Mesa (RADV has them from {}.{} on RDNA 2, {}.{} on RDNA 3)",
                gpu.name, MESA_MINIMUM.0, MESA_MINIMUM.1, MESA_RDNA3.0, MESA_RDNA3.1
            ));
        }
        if gpu.vendor == Vendor::Amd {
            match gpu.driver_name.as_deref() {
                Some(d) if !d.eq_ignore_ascii_case("radv") => notes.push(format!(
                    "the Vulkan driver is {d}, not Mesa's RADV: only RADV is tested"
                )),
                _ => {}
            }
        }
        if let Some((major, minor)) = mesa {
            let v = (major, minor);
            let first = mesa_first(generation);
            // (Where the driver itself says it has mesh shaders, a note is enough.)
            if v < first
                && gpu.mesh_shaders != Some(true)
                && !matches!(verdict, Verdict::Unsupported(_))
            {
                verdict = Verdict::Unsupported(format!(
                    "Mesa {major}.{minor} is older than {}.{}, the first whose RADV runs the game on this card (mesh shaders): update Mesa",
                    first.0, first.1
                ));
            } else if v < first {
                notes.push(format!(
                    "Mesa {major}.{minor} is older than {}.{}, the first release said to run this card's generation: update Mesa",
                    first.0, first.1
                ));
            } else if v < MESA_TESTED {
                notes.push(format!(
                    "Mesa {major}.{minor} is older than the tested {}.{}+ (vkd3d-proton's recommendation for RADV): if the game does not start or draws wrongly, update Mesa first",
                    MESA_TESTED.0, MESA_TESTED.1
                ));
            }
        }
        if specs.proton.umu_run.is_none() {
            notes.push("umu-run is not installed: install umu-launcher to start the game".into());
        }
    }
    // Below 16 GB of memory or 6 GB of card memory: the hard minimum
    // (`safety::MINIMUM`) says so.
    let ram_gb = specs.ram_mb as f64 / 1024.0;
    if gpu.kind == GpuKind::Integrated && specs.ram_mb > 0 && (15.0..23.0).contains(&ram_gb) {
        notes.push(format!(
            "{ram_gb:.0} GB of memory shared with the graphics: it runs, 32 GB is comfortable"
        ));
    }
    if !specs.fsr_libs {
        notes.push(
            "AMD's FidelityFX libraries are not installed: FSR 1 upscaling and no frame generation (docs/settings.md)"
                .into(),
        );
    }
    Support { verdict, notes }
}

/// Which way title memory goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unified {
    /// The patched RADV maps title memory for the card (the fastest).
    DriverMapped,
    /// The page pool read in place through tools/uma-shim.
    Shim,
    /// Title memory is copied to the card: works everywhere.
    Copies,
}

impl Unified {
    pub fn name(self) -> &'static str {
        match self {
            Unified::DriverMapped => "driver-mapped (patched RADV)",
            Unified::Shim => "page pool in place (uma shim)",
            Unified::Copies => "off (title memory is copied)",
        }
    }
}

/// The way play.sh will take for a `unified_memory` setting (`auto`, `on`
/// or `off`), and why. Unified memory is for AMD APUs on Linux only: a
/// discrete card never takes it, whatever the setting says. `auto` takes
/// the driver-mapped way when the patched RADV is built; the shim only
/// when asked for with `on`. Without either everything is copied.
pub fn unified(specs: &Specs, setting: &str) -> (Unified, String) {
    let copies = |why: &str| (Unified::Copies, why.to_owned());
    if !specs.os.is_linux() {
        return copies("unified memory is Linux-only; on Windows title memory is copied");
    }
    // What the card is goes first: there no setting could turn it on.
    if !specs.amd_apu() {
        return match specs.gpu().map(|g| g.kind) {
            Some(GpuKind::Discrete) => copies(
                "a discrete card has memory of its own: title memory is copied to it (unified memory is for APUs)",
            ),
            _ => copies("not an AMD APU: title memory is copied"),
        };
    }
    if matches!(setting, "off" | "0" | "false" | "no") {
        return copies("unified_memory = off: title memory is copied");
    }
    if specs.patched_radv.is_some() {
        return (
            Unified::DriverMapped,
            "AMD APU and the patched RADV is built: the driver maps title memory (the runtime checks the driver at start and copies if it does not pass)"
                .to_owned(),
        );
    }
    let on = matches!(setting, "on" | "1" | "2" | "true" | "yes");
    if on && specs.uma_shim {
        return (
            Unified::Shim,
            "AMD APU, unified_memory = on and the uma shim is built: the page pool is read in place"
                .to_owned(),
        );
    }
    if on {
        return copies(
            "unified_memory = on, but neither the patched RADV nor the uma shim is built: title memory is copied",
        );
    }
    copies(
        "AMD APU on the stock Mesa driver: title memory is copied (optional and faster: the patched RADV, docs/unified-memory.md)",
    )
}

/// `MESA_VK_DEVICE_SELECT` for a machine with more than one card, so the
/// game runs on the card the launcher chose (a discrete AMD card beside an
/// APU's graphics): "1002:7551".
pub fn device_select(specs: &Specs) -> Option<String> {
    let real = specs
        .gpus
        .iter()
        .filter(|g| g.device_id.is_some_and(|d| d != 0))
        .count();
    let gpu = specs.gpu()?;
    if real < 2 || gpu.vendor != Vendor::Amd || gpu.kind != GpuKind::Discrete {
        return None;
    }
    Some(format!("1002:{:04x}", gpu.device_id?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recommend::fake;

    fn amd(name: &str, id: Option<u32>) -> Gpu {
        Gpu {
            vendor: Vendor::Amd,
            name: name.into(),
            kind: GpuKind::Discrete,
            device_id: id,
            vram_mb: Some(8 * 1024),
            driver_name: Some("radv".into()),
            driver_info: Some("Mesa 26.2.3".into()),
            mesh_shaders: Some(true),
            detail: Default::default(),
        }
    }

    #[test]
    fn generations_by_id_and_name() {
        let g = |name: &str, id: Option<u32>| generation(&amd(name, id));
        assert_eq!(g("x", Some(0x7551)), Some(Generation::Rdna4));
        assert_eq!(g("x", Some(0x1586)), Some(Generation::Rdna35));
        assert_eq!(g("x", Some(0x744c)), Some(Generation::Rdna3));
        assert_eq!(g("x", Some(0x73bf)), Some(Generation::Rdna2));
        assert_eq!(g("x", Some(0x163f)), Some(Generation::Rdna2));
        assert_eq!(g("x", Some(0x731f)), Some(Generation::Rdna1));
        assert_eq!(g("x", Some(0x67df)), Some(Generation::Older));
        assert_eq!(g("x", Some(0x1638)), Some(Generation::Older));
        for (name, want) in [
            ("AMD Radeon AI PRO R9700 (RADV GFX1201)", Generation::Rdna4),
            ("AMD Radeon RX 9070 XT (RADV NAVI48)", Generation::Rdna4),
            ("AMD Radeon RX 9070 XT", Generation::Rdna4),
            ("AMD Radeon 8060S Graphics (RADV STRIX_HALO)", Generation::Rdna35),
            ("AMD Radeon RX 7900 XTX (RADV NAVI31)", Generation::Rdna3),
            ("AMD Radeon 780M (RADV GFX1103_R1)", Generation::Rdna3),
            ("AMD Radeon RX 7600", Generation::Rdna3),
            ("AMD Radeon RX 6600 (RADV NAVI23)", Generation::Rdna2),
            ("AMD Radeon RX 6700 XT", Generation::Rdna2),
            ("AMD Custom GPU 0405 (RADV VANGOGH)", Generation::Rdna2),
            ("AMD Radeon Graphics (RADV RAPHAEL_MENDOCINO)", Generation::Rdna2),
            ("AMD Radeon RX 5700 XT (RADV NAVI10)", Generation::Rdna1),
            ("AMD Radeon RX 5500 XT", Generation::Rdna1),
            ("AMD Radeon RX 580 Series (RADV POLARIS10)", Generation::Older),
            ("Radeon RX 570 Series", Generation::Older),
            ("AMD Radeon Graphics (RADV RENOIR)", Generation::Older),
            ("AMD Radeon RX Vega 64", Generation::Older),
        ] {
            assert_eq!(g(name, None), Some(want), "{name}");
        }
        assert_eq!(g("AMD Radeon Graphics", None), None);
    }

    #[test]
    fn mesa_versions() {
        assert_eq!(mesa_version("Mesa 26.2.3 - kisak-mesa PPA"), Some((26, 2)));
        assert_eq!(mesa_version("Mesa 25.0.7-0ubuntu0.24.04.2"), Some((25, 0)));
        assert_eq!(mesa_version("Mesa 26.3.1"), Some((26, 3)));
        assert_eq!(mesa_version("2025.Q2.1 (LLPC)"), None);
    }

    fn linux_with(gpu: Gpu) -> Specs {
        let mut s = fake::x3d_9070();
        s.os = crate::detect::Os::Linux;
        s.proton.umu_run = Some("umu-run".into());
        s.gpus = vec![gpu];
        s
    }

    #[test]
    fn rdna2_and_newer_are_supported_older_cards_are_not() {
        let s = linux_with(amd("AMD Radeon AI PRO R9700 (RADV GFX1201)", Some(0x7551)));
        assert_eq!(support(&s).verdict, Verdict::Supported);
        assert!(support(&s).notes.is_empty(), "{:?}", support(&s).notes);
        let s = linux_with(amd("AMD Radeon RX 6600 (RADV NAVI23)", Some(0x73ff)));
        assert_eq!(support(&s).verdict, Verdict::Supported);
        assert_eq!(support(&fake::deck()).verdict, Verdict::Supported);
        assert_eq!(support(&fake::strix_halo()).verdict, Verdict::Supported);
        for (name, id) in [
            ("AMD Radeon RX 5700 XT (RADV NAVI10)", 0x731f),
            ("AMD Radeon RX 580 Series (RADV POLARIS10)", 0x67df),
            ("AMD Radeon Graphics (RADV RENOIR)", 0x1636),
        ] {
            let mut gpu = amd(name, Some(id));
            gpu.mesh_shaders = Some(false);
            let sup = support(&linux_with(gpu));
            let why = sup.unsupported().unwrap_or_else(|| panic!("{name}"));
            assert!(why.contains("mesh shaders") && why.contains("RDNA 2"), "{why}");
            assert!(sup.line().starts_with("NOT SUPPORTED"));
        }
    }

    #[test]
    fn the_driver_decides_where_the_table_does_not_know() {
        // A supported card on a Mesa too old for mesh shaders.
        let mut gpu = amd("AMD Radeon RX 6600 (RADV NAVI23)", Some(0x73ff));
        gpu.mesh_shaders = Some(false);
        gpu.driver_info = Some("Mesa 22.3.6".into());
        assert!(support(&linux_with(gpu)).unsupported().is_some_and(|w| w.contains("update Mesa")));
        // RDNA 3 got them one release later; nothing to ask the driver (no vulkaninfo).
        let mut gpu = amd("AMD Radeon RX 7800 XT", Some(0x747e));
        gpu.mesh_shaders = None;
        gpu.driver_info = Some("Mesa 23.0.4".into());
        assert!(support(&linux_with(gpu)).unsupported().is_some_and(|w| w.contains("23.1")));
        assert_eq!(mesa_first(Some(Generation::Rdna4)), (25, 0));
        assert_eq!(mesa_first(Some(Generation::Rdna2)), (23, 0));
        // An old but workable Mesa: a note, not a refusal.
        let mut gpu = amd("AMD Radeon RX 7800 XT (RADV NAVI32)", Some(0x747e));
        gpu.driver_info = Some("Mesa 25.0.7".into());
        let sup = support(&linux_with(gpu));
        assert_eq!(sup.verdict, Verdict::Supported);
        assert!(sup.notes.iter().any(|n| n.contains("older than the tested")));
        // Another vendor: untested, not refused.
        assert!(matches!(support(&fake::laptop_4core()).verdict, Verdict::Untested(_)));
        // amdvlk.
        let mut gpu = amd("AMD Radeon RX 7800 XT", Some(0x747e));
        gpu.driver_name = Some("amdvlk".into());
        gpu.driver_info = Some("2025.Q2.1 (LLPC)".into());
        assert!(support(&linux_with(gpu)).notes.iter().any(|n| n.contains("not Mesa's RADV")));
    }

    #[test]
    fn small_memory_is_the_minimums_business() {
        let mut gpu = amd("AMD Radeon RX 6500 XT (RADV NAVI24)", Some(0x743f));
        gpu.vram_mb = Some(4096);
        let mut s = linux_with(gpu);
        s.ram_mb = 8 * 1024;
        assert!(support(&s).notes.is_empty(), "{:?}", support(&s).notes);
        let below = crate::safety::below_minimum(&s);
        assert!(below.iter().any(|(id, _)| *id == "memory"));
        assert!(below.iter().any(|(id, _)| *id == "card-memory"));
    }

    #[test]
    fn unified_memory_only_on_an_apu_with_its_driver() {
        // The dev machine: APU and the patched RADV.
        let halo = fake::strix_halo();
        assert_eq!(unified(&halo, "auto").0, Unified::DriverMapped);
        assert_eq!(unified(&halo, "on").0, Unified::DriverMapped);
        assert_eq!(unified(&halo, "off").0, Unified::Copies);
        // The same APU on a stock driver: falls back, and says how to get it.
        let mut stock = fake::strix_halo();
        stock.patched_radv = None;
        let (way, why) = unified(&stock, "auto");
        assert_eq!(way, Unified::Copies);
        assert!(why.contains("stock Mesa"), "{why}");
        // The shim only when asked for.
        stock.uma_shim = true;
        assert_eq!(unified(&stock, "auto").0, Unified::Copies);
        assert_eq!(unified(&stock, "on").0, Unified::Shim);
        // A discrete card never, whatever is built or asked.
        let mut card = linux_with(amd("AMD Radeon AI PRO R9700 (RADV GFX1201)", Some(0x7551)));
        card.patched_radv = Some("radeon_icd.x86_64.json".into());
        card.uma_shim = true;
        for setting in ["auto", "on", "off"] {
            let (way, why) = unified(&card, setting);
            assert_eq!(way, Unified::Copies, "{setting}");
            assert!(why.contains("discrete"), "{why}");
        }
        // Windows never.
        assert_eq!(unified(&fake::x3d_9070(), "on").0, Unified::Copies);
    }

    #[test]
    fn the_discrete_card_is_selected_beside_an_apu() {
        let mut s = linux_with(amd("AMD Radeon RX 9070 XT (RADV NAVI48)", Some(0x7550)));
        assert_eq!(device_select(&s), None, "one card: nothing to choose");
        let mut igpu = amd("AMD Radeon Graphics (RADV RAPHAEL_MENDOCINO)", Some(0x164e));
        igpu.kind = GpuKind::Integrated;
        s.gpus.insert(0, igpu);
        assert_eq!(device_select(&s).as_deref(), Some("1002:7550"));
    }
}
