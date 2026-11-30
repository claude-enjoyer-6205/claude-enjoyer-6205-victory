//! Low-spec safety: from what the machine has, the settings that keep the
//! game from running out of memory or into a path known to fail, and the
//! hard minimum below which it is not started without asking.
//!
//! Three parts, each a table here so docs/launcher.md can list it as it is:
//!
//! - [`RULES`]: applied on top of the recommendation (`recommend.rs`). Each
//!   rule has a condition on the machine, what it changes (settings, a
//!   lighter preset, a switch in the environment at launch, or only a
//!   warning), and its reason, shown beside the change. The user turns any
//!   rule off on the Play page (launcher.toml `safety_off`); a setting
//!   changed by hand afterwards stays as set.
//! - [`MINIMUM`]: below any of these the game is not started without a
//!   "Start anyway" (`--force` with `--auto`).
//! - [`check_settings`]: what in the current settings.cfg is known to fail;
//!   said, not changed (the user chose it).
//!
//! A whole measured profile (the Steam Deck's) is kept as measured: rules
//! that change settings pass over it; switches and warnings still apply.

use crate::detect::{GpuKind, Specs, Vendor};
use crate::recommend::{self, Choice, Recommendation};
use crate::support::{self, Generation};

/// What the rules look at, taken from the machine once.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// Installed memory in GB: what the system reports, plus an APU's
    /// carve-out for its graphics (taken from the same chips).
    pub ram_gb: f64,
    /// Free memory now, if known.
    pub available_gb: Option<f64>,
    pub swap_gb: Option<f64>,
    /// The game runs on an APU's graphics (memory shared with the CPU).
    pub apu: bool,
    pub discrete: bool,
    /// The discrete card's own memory.
    pub vram_gb: Option<f64>,
    pub threads: u32,
    pub generation: Option<Generation>,
    pub amd: bool,
    pub linux: bool,
    /// The Vulkan version of the game's card's driver (Linux).
    pub vulkan: Option<(u32, u32)>,
    /// Free room where the shader cache and the dump are.
    pub cache_free_gb: Option<f64>,
}

impl Facts {
    pub fn of(specs: &Specs) -> Facts {
        let gpu = specs.gpu();
        let gb = |mb: u64| mb as f64 / 1024.0;
        let integrated = gpu.is_some_and(|g| g.kind == GpuKind::Integrated);
        let carve = if integrated {
            gpu.and_then(|g| g.vram_mb).unwrap_or(0)
        } else {
            0
        };
        let discrete = gpu.is_some_and(|g| g.kind == GpuKind::Discrete);
        Facts {
            ram_gb: gb(specs.ram_mb + carve),
            available_gb: specs.memory.available_mb.map(gb),
            swap_gb: specs.memory.swap_mb.map(gb),
            apu: integrated,
            discrete,
            vram_gb: gpu.filter(|_| discrete).and_then(|g| g.vram_mb).map(gb),
            threads: specs.cpu.threads,
            generation: gpu.and_then(support::generation),
            amd: gpu.is_some_and(|g| g.vendor == Vendor::Amd),
            linux: specs.os.is_linux(),
            vulkan: gpu.and_then(|g| g.detail.vulkan_api),
            cache_free_gb: specs
                .disks
                .iter()
                .find(|d| d.what == "cache")
                .and_then(|d| d.free_mb)
                .map(gb),
        }
    }

    /// FSR 4 is offered on this card: RDNA 4, and RDNA 3.5 (where it ran).
    pub fn fsr4(&self) -> bool {
        matches!(
            self.generation,
            Some(Generation::Rdna4 | Generation::Rdna35)
        )
    }
}

/// When a rule applies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cond {
    /// Always: a guard on what the launcher picks by itself.
    Always,
    /// A discrete card with at most this much memory (GB).
    DiscreteVramAtMost(f64),
    /// An APU's graphics, with less installed memory than this (GB).
    ApuRamBelow(f64),
    /// Less installed memory than `discrete` GB (a card with memory of its
    /// own), or than `apu` GB on an APU, whose graphics share it.
    RamBelow { discrete: f64, apu: f64 },
    /// Less swap than `swap` GB with less memory than `ram` GB.
    SwapBelow { swap: f64, ram: f64 },
    /// Less memory free right now than this (GB).
    AvailableBelow(f64),
    /// At most this many CPU threads.
    ThreadsAtMost(u32),
    /// A discrete card.
    Discrete,
    /// A card FSR 4 is not offered on.
    NoFsr4,
    /// Less free room where the shader cache is than this (GB).
    CacheFreeBelow(f64),
}

/// Memory as reported falls short of the installed size (firmware,
/// kernel): a 24 GB machine says ~23.3 GB. Sizes in conditions are the
/// installed ones; this much is allowed for.
const REPORTED_SHORT_GB: f64 = 1.0;

fn below_installed(reported: f64, installed: f64) -> bool {
    reported > 0.0 && reported + REPORTED_SHORT_GB < installed
}

impl Cond {
    pub fn holds(&self, f: &Facts) -> bool {
        match *self {
            Cond::Always => true,
            Cond::DiscreteVramAtMost(gb) => f.discrete && f.vram_gb.is_some_and(|v| v <= gb),
            Cond::ApuRamBelow(gb) => f.apu && below_installed(f.ram_gb, gb),
            Cond::RamBelow { discrete, apu } => {
                below_installed(f.ram_gb, if f.apu { apu } else { discrete })
            }
            Cond::SwapBelow { swap, ram } => {
                below_installed(f.ram_gb, ram) && f.swap_gb.is_some_and(|s| s < swap)
            }
            Cond::AvailableBelow(gb) => f.available_gb.is_some_and(|a| a < gb),
            Cond::ThreadsAtMost(n) => f.threads > 0 && f.threads <= n,
            Cond::Discrete => f.discrete,
            Cond::NoFsr4 => !f.fsr4(),
            Cond::CacheFreeBelow(gb) => f.cache_free_gb.is_some_and(|c| c < gb),
        }
    }

    /// In words, for the docs and the Play page.
    pub fn describe(&self) -> String {
        match *self {
            Cond::Always => "always (a guard)".into(),
            Cond::DiscreteVramAtMost(gb) => format!("discrete card with <= {gb:.0} GB"),
            Cond::ApuRamBelow(gb) => format!("APU with < {gb:.0} GB of memory"),
            Cond::RamBelow { discrete, apu } => {
                format!("< {discrete:.0} GB of memory (< {apu:.0} GB on an APU)")
            }
            Cond::SwapBelow { swap, ram } => {
                format!("< {swap:.0} GB swap with < {ram:.0} GB memory")
            }
            Cond::AvailableBelow(gb) => format!("< {gb:.0} GB of memory free now"),
            Cond::ThreadsAtMost(n) => format!("<= {n} CPU threads"),
            Cond::Discrete => "discrete card".into(),
            Cond::NoFsr4 => "card without FSR 4 (not RDNA 4 / 3.5)".into(),
            Cond::CacheFreeBelow(gb) => format!("< {gb:.0} GB free for the shader cache"),
        }
    }
}

/// What a rule does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// A setting to this value.
    Set(&'static str, &'static str),
    /// The preset no heavier than this one ([`PRESET_WEIGHT`]).
    PresetAtMost(&'static str),
    /// A runtime switch in the environment at launch, unless already set
    /// there.
    Env(&'static str, &'static str),
    /// A setting at `from` becomes `to`.
    Replace(&'static str, &'static str, &'static str),
    /// With `if_key = if_value`, a setting at any of `from` becomes `to`.
    ReplaceIf {
        if_key: &'static str,
        if_value: &'static str,
        key: &'static str,
        from: &'static [&'static str],
        to: &'static str,
    },
    /// Nothing changed: a warning on the Play page.
    Warn,
}

impl Effect {
    pub fn describe(&self) -> String {
        match *self {
            Effect::Set(k, v) => format!("{k} = {v}"),
            Effect::PresetAtMost(p) => format!("preset {p} or lighter"),
            Effect::Env(k, v) => format!("{k}={v} at launch"),
            Effect::Replace(k, from, to) => format!("{k} {from} -> {to}"),
            Effect::ReplaceIf {
                if_key,
                if_value,
                key,
                from,
                to,
            } => format!(
                "with {if_key} = {if_value}: {key} {} -> {to}",
                from.join("/")
            ),
            Effect::Warn => "warning only".into(),
        }
    }
}

pub struct Rule {
    pub id: &'static str,
    pub when: Cond,
    pub effects: &'static [Effect],
    pub reason: &'static str,
}

/// Presets from the lightest to the heaviest. `original_s` sits with
/// `balanced` (the title's own Series S values, full detail).
pub const PRESET_WEIGHT: &[&str] = &[
    "max_fps",
    "max_perf",
    "ultra_perf",
    "performance",
    "original_s",
    "balanced",
    "original_x",
];

fn weight(preset: &str) -> Option<usize> {
    PRESET_WEIGHT.iter().position(|p| *p == preset)
}

/// The switch that puts windows outside buffers into card memory the CPU
/// maps (6144 MB by default with unified memory; see crates/victory-gpu/src/shadow.rs).
pub const WINDOWS_BAR: &str = "VICTORY_WINDOWS_BAR_MB";

/// The rules, in the order they apply. docs/launcher.md lists them.
pub const RULES: &[Rule] = &[
    Rule {
        id: "never-max-quality",
        when: Cond::Always,
        effects: &[Effect::Replace("preset", "max_quality", "balanced")],
        reason: "max_quality left the menu (the title stopped at its start in 2 of 5 tries): an old file's max_quality is read as balanced",
    },
    Rule {
        id: "never-series-x-fg4x",
        when: Cond::Always,
        effects: &[Effect::ReplaceIf {
            if_key: "upscale_mode",
            if_value: "quality",
            key: "frame_generation",
            from: &["3x", "4x"],
            to: "2x",
        }],
        reason: "the Series X path with 3x/4x frame generation is suspected of taking a machine down: never picked by the launcher",
    },
    Rule {
        id: "fsr4-where-offered",
        when: Cond::NoFsr4,
        effects: &[Effect::Replace("upscaler", "fsr4", "fsr3.1")],
        reason: "FSR 4 is made for RDNA 4 (and ran on RDNA 3.5); elsewhere AMD's library has FSR 3.1",
    },
    Rule {
        id: "discrete-no-unified-memory",
        when: Cond::Discrete,
        effects: &[Effect::Set("unified_memory", "off")],
        reason: "a discrete card has memory of its own: unified memory is for APUs (forced on, an R9700 took 460 ms a frame)",
    },
    Rule {
        id: "small-vram-no-bar-windows",
        when: Cond::DiscreteVramAtMost(8.5),
        effects: &[Effect::Env(WINDOWS_BAR, "0")],
        reason: "<= 8 GB of card memory: no windows in card memory the CPU maps (with them an 8 GB card ran out of card memory, KLBF #277)",
    },
    Rule {
        id: "small-vram-textures",
        when: Cond::DiscreteVramAtMost(8.5),
        effects: &[
            Effect::Set("game_texture_quality", "low"),
            Effect::Set("game_texture_streaming_quality", "medium"),
            Effect::Set("texture_stage_mb", "128"),
        ],
        reason: "<= 8 GB of card memory: lower textures, less eager streaming and half the texture bytes a frame keep card memory from running out",
    },
    Rule {
        id: "apu-small-shared-bar",
        when: Cond::ApuRamBelow(32.0),
        effects: &[Effect::Env(WINDOWS_BAR, "0")],
        reason: "APU with < 32 GB shared between CPU and graphics: 6 GB of windows mapped for the card would leave the title too little",
    },
    Rule {
        id: "low-memory",
        when: Cond::RamBelow {
            discrete: 24.0,
            apu: 32.0,
        },
        effects: &[Effect::PresetAtMost("max_perf"), Effect::Warn],
        reason: "< 24 GB of memory (< 32 GB on an APU, whose graphics share it): the lightest graphics keep the title's memory down",
    },
    Rule {
        id: "very-low-memory",
        when: Cond::RamBelow {
            discrete: 20.0,
            apu: 24.0,
        },
        effects: &[
            Effect::PresetAtMost("max_fps"),
            Effect::Set("frame_generation", "none"),
        ],
        reason: "16 GB-class memory: max_fps, and no frame generation (its frames and AMD's context take memory too)",
    },
    Rule {
        id: "little-swap",
        when: Cond::SwapBelow {
            swap: 8.0,
            ram: 32.0,
        },
        effects: &[Effect::Warn],
        reason: "< 8 GB of swap with < 32 GB of memory: add swap or zram (8 GB or more) so a peak does not end the game",
    },
    Rule {
        id: "little-free-memory",
        when: Cond::AvailableBelow(10.0),
        effects: &[Effect::Warn],
        reason: "< 10 GB of memory free right now: close what you can (browsers, other games) before playing",
    },
    Rule {
        id: "few-threads",
        when: Cond::ThreadsAtMost(8),
        effects: &[Effect::Set("runtime_nice", "19")],
        reason: "<= 8 CPU threads: our threads yield to the game's so its sound keeps up (what runtime_nice auto does; written so it shows)",
    },
    Rule {
        id: "low-disk-cache",
        when: Cond::CacheFreeBelow(5.0),
        effects: &[Effect::Warn],
        reason: "< 5 GB free where the shader cache is: translated shaders may not be kept and the drive may fill",
    },
];

/// A rule that applied, and what it did here.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub id: &'static str,
    /// What changed ("preset max_perf (was balanced)", "VICTORY_WINDOWS_BAR_MB=0 at launch").
    pub changes: Vec<String>,
    pub reason: &'static str,
    /// Only a warning: nothing changed.
    pub warning: bool,
    /// Turned off by the user (launcher.toml `safety_off`): nothing done.
    pub off: bool,
}

/// The rules' result for this machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Safety {
    pub hits: Vec<Hit>,
    /// (switch, value, rule) for the launch.
    pub env: Vec<(&'static str, &'static str, &'static str)>,
}

impl Safety {
    pub fn warnings(&self) -> impl Iterator<Item = &Hit> {
        self.hits.iter().filter(|h| h.warning && !h.off)
    }
}

/// The value the recommendation leaves `key` at: its last override, else
/// its preset's (or a profile's).
fn current(rec: &Recommendation, key: &str) -> String {
    if let Some(p) = rec.profile
        && let Some((_, v)) = p.values.iter().find(|(k, _)| *k == key)
    {
        return (*v).to_owned();
    }
    if key == victory_settings::PRESET {
        return rec.preset.clone();
    }
    rec.overrides
        .iter()
        .rev()
        .find(|c| c.key == key)
        .map(|c| c.value.clone())
        .unwrap_or_else(|| recommend::preset_value(&rec.preset, key))
}

fn set(rec: &mut Recommendation, key: &'static str, value: &str, why: String) {
    rec.overrides.retain(|c| c.key != key);
    rec.overrides.push(Choice {
        key,
        value: value.to_owned(),
        why,
    });
}

/// "1280x720" -> pixels; a number -> itself.
fn size_of(v: &str) -> Option<f64> {
    match v.split_once('x') {
        Some((w, h)) => Some(w.parse::<f64>().ok()? * h.parse::<f64>().ok()?),
        None => v.parse().ok(),
    }
}

/// Settings the recommendation decides from the machine whatever the
/// preset: kept when a rule picks a lighter preset.
const KEEP_OVER_PRESET: &[&str] = &[
    "unified_memory",
    "frame_generation",
    "frame_gen_resolution",
    "upscaler",
    "upscale_mode",
    "runtime_nice",
];

/// To a lighter preset: overrides for settings the new preset covers go,
/// except the machine's own decisions and sizes no larger than the
/// preset's (a 720p render for an 800p panel stays).
fn lighter_preset(rec: &mut Recommendation, to: &str, why: &str) {
    let covered: Vec<&str> = victory_settings::preset(to)
        .map(|v| v.iter().map(|(k, _)| *k).collect())
        .unwrap_or_default();
    rec.overrides.retain(|c| {
        if !covered.contains(&c.key) || KEEP_OVER_PRESET.contains(&c.key) {
            return true;
        }
        let preset = recommend::preset_value(to, c.key);
        matches!((size_of(&c.value), size_of(&preset)), (Some(a), Some(b)) if a <= b)
    });
    // The first lighter preset's reason names what the CPU rules chose.
    let first = rec.preset_why.starts_with("safety (");
    rec.preset_why = if first {
        why.to_owned()
    } else {
        format!("{why} (instead of {})", rec.preset)
    };
    rec.preset = to.to_owned();
}

/// The rules on top of `rec`, for `specs`; `off` names rules the user
/// turned off.
pub fn apply(rec: &mut Recommendation, specs: &Specs, off: &[String]) -> Safety {
    let facts = Facts::of(specs);
    let mut out = Safety::default();
    let profile = rec.profile.is_some();
    for r in RULES {
        if !r.when.holds(&facts) {
            continue;
        }
        let is_off = off.iter().any(|o| o == r.id);
        let mut hit = Hit {
            id: r.id,
            changes: Vec::new(),
            reason: r.reason,
            warning: false,
            off: is_off,
        };
        let line = format!("safety ({}): {}", r.id, r.reason);
        let why = |_: &str| line.clone();
        for e in r.effects {
            match *e {
                Effect::Warn => hit.warning = true,
                Effect::Env(k, v) => {
                    hit.changes.push(format!("{k}={v} at launch"));
                    if !is_off {
                        out.env.push((k, v, r.id));
                    }
                }
                // A measured profile stands as measured.
                _ if profile => {}
                Effect::Set(k, v) => {
                    let now = current(rec, k);
                    let same = now == v
                        || victory_settings::find(k)
                            .and_then(|(_, s)| s.normalise(v))
                            .is_some_and(|n| n == now);
                    if !same {
                        hit.changes.push(format!("{k} = {v} (was {now})"));
                        if !is_off {
                            set(rec, k, v, why(""));
                        }
                    }
                }
                Effect::PresetAtMost(p) => {
                    let now = rec.preset.clone();
                    let heavier = match (weight(&now), weight(p)) {
                        (Some(a), Some(b)) => a > b,
                        // custom or unknown: take the rule's.
                        (None, Some(_)) => true,
                        _ => false,
                    };
                    if heavier && victory_settings::preset(p).is_some() {
                        hit.changes.push(format!("preset {p} (was {now})"));
                        if !is_off {
                            lighter_preset(rec, p, &why(""));
                        }
                    }
                }
                Effect::Replace(k, from, to) => {
                    if current(rec, k) == from {
                        hit.changes.push(format!("{k} = {to} (was {from})"));
                        if !is_off {
                            if k == victory_settings::PRESET {
                                rec.preset = to.to_owned();
                                rec.preset_why = why("");
                            } else {
                                set(rec, k, to, why(""));
                            }
                        }
                    }
                }
                Effect::ReplaceIf {
                    if_key,
                    if_value,
                    key,
                    from,
                    to,
                } => {
                    let now = current(rec, key);
                    if current(rec, if_key) == if_value && from.contains(&now.as_str()) {
                        hit.changes.push(format!("{key} = {to} (was {now})"));
                        if !is_off {
                            set(rec, key, to, why(""));
                        }
                    }
                }
            }
        }
        if !hit.changes.is_empty() || hit.warning {
            out.hits.push(hit);
        }
    }
    out
}

/// Only the launch switches of the rules (for a launch whatever the
/// settings say).
pub fn env(specs: &Specs, off: &[String]) -> Vec<(&'static str, &'static str, &'static str)> {
    let facts = Facts::of(specs);
    RULES
        .iter()
        .filter(|r| r.when.holds(&facts) && !off.iter().any(|o| o == r.id))
        .flat_map(|r| {
            r.effects.iter().filter_map(move |e| match *e {
                Effect::Env(k, v) => Some((k, v, r.id)),
                _ => None,
            })
        })
        .collect()
}

/// The rules and the minimum as Markdown tables (`--safety-rules`; the
/// tables in docs/launcher.md).
pub fn markdown() -> String {
    let mut out = String::from("| Rule | When | Does | Why |\n|---|---|---|---|\n");
    for r in RULES {
        let does: Vec<String> = r
            .effects
            .iter()
            .filter(|e| **e != Effect::Warn || r.effects.len() == 1)
            .map(|e| format!("`{}`", e.describe()))
            .collect();
        let warn = if r.effects.len() > 1 && r.effects.contains(&Effect::Warn) {
            ", and a warning"
        } else {
            ""
        };
        out += &format!(
            "| `{}` | {} | {}{warn} | {} |\n",
            r.id,
            r.when.describe(),
            does.join(", "),
            r.reason
        );
    }
    out += "\n| Minimum | Needs |\n|---|---|\n";
    for m in MINIMUM {
        out += &format!("| `{}` | {} |\n", m.id, m.what);
    }
    out
}

// ---- The hard minimum ---------------------------------------------------

/// Installed memory below which the game is not started without asking
/// (16 GB, less a little the firmware keeps).
pub const MIN_RAM_GB: f64 = 15.0;
/// A discrete card's memory below which (6 GB, less what such a card
/// reports short).
pub const MIN_VRAM_GB: f64 = 5.5;
/// vkd3d-proton needs Vulkan 1.3.
pub const MIN_VULKAN: (u32, u32) = (1, 3);

/// One requirement of the hard minimum.
pub struct Minimum {
    pub id: &'static str,
    pub what: &'static str,
    /// `Some(why)` where this machine is below it.
    pub below: fn(&Specs, &Facts) -> Option<String>,
}

pub const MINIMUM: &[Minimum] = &[
    Minimum {
        id: "memory",
        what: "16 GB of memory",
        below: |_, f| {
            (f.ram_gb > 0.0 && f.ram_gb < MIN_RAM_GB).then(|| {
                format!(
                    "{:.1} GB of memory: the game needs 16 GB (the title alone takes ~9 GB with the lightest settings)",
                    f.ram_gb
                )
            })
        },
    },
    Minimum {
        id: "card-memory",
        what: "6 GB of card memory (discrete cards)",
        below: |_, f| {
            f.vram_gb.filter(|v| *v < MIN_VRAM_GB).map(|v| {
                format!("{v:.1} GB of card memory: the game needs a card with 6 GB or more")
            })
        },
    },
    Minimum {
        id: "card",
        what: "an AMD card of RDNA 2 or newer with mesh shaders",
        below: |s, _| support::support(s).unsupported().map(str::to_owned),
    },
    Minimum {
        id: "vulkan",
        what: "Vulkan 1.3 (Linux)",
        below: |_, f| {
            let v = f.vulkan?;
            (f.linux && v < MIN_VULKAN).then(|| {
                format!(
                    "the card's Vulkan driver offers Vulkan {}.{}: Proton's D3D12 (vkd3d-proton) needs 1.3; update Mesa",
                    v.0, v.1
                )
            })
        },
    },
];

/// The minimum in one line.
pub fn minimum_line() -> String {
    MINIMUM
        .iter()
        .map(|m| m.what)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why this machine is below the minimum (empty: it is not).
pub fn below_minimum(specs: &Specs) -> Vec<(&'static str, String)> {
    let facts = Facts::of(specs);
    MINIMUM
        .iter()
        .filter_map(|m| (m.below)(specs, &facts).map(|why| (m.id, why)))
        .collect()
}

// ---- What the current settings ask for ----------------------------------

/// Known failures in the settings as they are (the user's choice: said,
/// not changed).
pub fn check_settings(state: &victory_settings::State, specs: &Specs) -> Vec<String> {
    let v = |k: &str| crate::settings_io::value(state, k).unwrap_or_default();
    let facts = Facts::of(specs);
    let mut out = Vec::new();
    if v("preset") == "max_quality" {
        out.push(
            "preset max_quality is experimental: the title stopped at its start in 2 of 5 tries with it"
                .to_owned(),
        );
    }
    if v("upscale_mode") == "quality" && matches!(v("frame_generation").as_str(), "3x" | "4x") {
        out.push(format!(
            "Series X path with frame generation {}: suspected of taking a machine down; 2x is the tested one",
            v("frame_generation")
        ));
    }
    if v("upscaler") == "fsr4" && !facts.fsr4() && facts.amd {
        out.push("upscaler fsr4 on a card FSR 4 is not made for: AMD's library may fall back or fail; fsr3.1 is safe".to_owned());
    }
    if facts.discrete && matches!(v("unified_memory").as_str(), "on") {
        out.push(
            "unified_memory = on with a discrete card: the runtime ignores it (copies instead)"
                .to_owned(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::Gpu;
    use crate::recommend::{fake, recommend};

    fn value(rec: &Recommendation, key: &str) -> String {
        current(rec, key)
    }

    fn rx6600(vram_gb: u64, ram_gb: u64) -> Specs {
        let mut s = fake::r9700_linux();
        s.ram_mb = ram_gb * 1024;
        s.gpus = vec![Gpu {
            name: "AMD Radeon RX 6600 (RADV NAVI23)".into(),
            device_id: Some(0x73ff),
            vram_mb: Some(vram_gb * 1024),
            ..s.gpus[0].clone()
        }];
        s
    }

    #[test]
    fn every_rule_is_named_once_and_says_why() {
        for (i, r) in RULES.iter().enumerate() {
            assert!(!r.reason.is_empty() && !r.reason.contains('\n'), "{}", r.id);
            assert!(!r.effects.is_empty(), "{}", r.id);
            assert!(RULES[..i].iter().all(|o| o.id != r.id), "{} twice", r.id);
            for e in r.effects {
                if let Effect::Set(k, v) = e {
                    let (_, s) = victory_settings::find(k).unwrap_or_else(|| panic!("{k}"));
                    assert!(s.normalise(v).is_some(), "{k} = {v}");
                }
                if let Effect::PresetAtMost(p) = e {
                    assert!(victory_settings::preset(p).is_some(), "{p}");
                }
            }
        }
        for p in PRESET_WEIGHT {
            assert!(victory_settings::preset(p).is_some(), "{p} is a preset");
        }
        assert_eq!(PRESET_WEIGHT.len(), victory_settings::PRESETS.len());
    }

    #[test]
    fn big_machines_change_nothing() {
        for specs in [fake::strix_halo(), fake::x3d_9070()] {
            let mut rec = recommend(&specs);
            let before = rec.clone();
            let s = apply(&mut rec, &specs, &[]);
            assert!(s.env.is_empty(), "{:?}", s.env);
            assert_eq!(rec.preset, before.preset);
            assert!(s.warnings().next().is_none(), "{:?}", s.hits);
        }
    }

    #[test]
    fn eight_gb_card_no_bar_windows_and_lighter_textures() {
        let specs = rx6600(8, 32);
        let mut rec = recommend(&specs);
        let s = apply(&mut rec, &specs, &[]);
        assert!(
            s.env
                .contains(&(WINDOWS_BAR, "0", "small-vram-no-bar-windows"))
        );
        assert_eq!(value(&rec, "game_texture_quality"), "low");
        assert_eq!(value(&rec, "texture_stage_mb"), "128");
        assert_eq!(value(&rec, "unified_memory"), "off");
        // A 16 GB card: none of that.
        let specs = rx6600(16, 32);
        let mut rec = recommend(&specs);
        let s = apply(&mut rec, &specs, &[]);
        assert!(s.env.is_empty());
        assert!(!s.hits.iter().any(|h| h.id.starts_with("small-vram")));
    }

    #[test]
    fn low_memory_takes_a_lighter_preset_and_warns() {
        let specs = rx6600(12, 16);
        let mut rec = recommend(&specs);
        let s = apply(&mut rec, &specs, &[]);
        assert_eq!(rec.preset, "max_fps");
        assert_eq!(value(&rec, "frame_generation"), "none");
        assert!(s.warnings().any(|h| h.id == "low-memory"));
        // Every value is still one the setting takes.
        for (k, v) in rec.pairs() {
            let (_, set) = victory_settings::find(k).unwrap();
            assert!(set.normalise(&v).is_some(), "{k} = {v}");
        }
        // 24 GB: max_perf only.
        let specs = rx6600(12, 20);
        let mut rec = recommend(&specs);
        apply(&mut rec, &specs, &[]);
        assert_eq!(rec.preset, "max_perf");
        // An APU's graphics share memory: 24 GB there is low.
        let mut apu = fake::strix_halo();
        apu.ram_mb = 24 * 1024;
        let mut rec = recommend(&apu);
        let s = apply(&mut rec, &apu, &[]);
        assert_eq!(rec.preset, "max_perf");
        assert!(s.env.iter().any(|(k, v, _)| *k == WINDOWS_BAR && *v == "0"));
    }

    #[test]
    fn a_lighter_preset_drops_heavier_overrides_but_keeps_the_machines_choices() {
        let mut specs = fake::laptop_4core();
        specs.ram_mb = 16 * 1024;
        let mut rec = recommend(&specs);
        // A heavier level of detail than max_fps's, as an override.
        rec.overrides.push(Choice {
            key: "level_of_detail",
            value: "0.30".into(),
            why: String::new(),
        });
        apply(&mut rec, &specs, &[]);
        assert_eq!(rec.preset, "max_fps");
        // max_fps's own 0.10, not the recommendation's 0.30.
        assert_eq!(value(&rec, "level_of_detail"), "0.10");
        // 720p is no larger than the preset's 1080p: kept.
        assert_eq!(value(&rec, "render_resolution"), "1280x720");
        assert_eq!(value(&rec, "unified_memory"), "off");
    }

    #[test]
    fn rules_turned_off_do_nothing_but_still_show() {
        let specs = rx6600(8, 16);
        let mut rec = recommend(&specs);
        let off: Vec<String> = RULES.iter().map(|r| r.id.to_owned()).collect();
        let before = rec.clone();
        let s = apply(&mut rec, &specs, &off);
        assert_eq!(rec, before);
        assert!(s.env.is_empty());
        assert!(s.hits.iter().all(|h| h.off));
        assert!(s.hits.iter().any(|h| h.id == "small-vram-no-bar-windows"));
        assert!(env(&specs, &off).is_empty());
        assert_eq!(env(&specs, &[]).len(), 1);
    }

    #[test]
    fn guards_never_pick_max_quality_or_series_x_with_4x() {
        let specs = fake::x3d_9070();
        let mut rec = recommend(&specs);
        rec.preset = "max_quality".into();
        rec.overrides.push(Choice {
            key: "upscale_mode",
            value: "quality".into(),
            why: String::new(),
        });
        rec.overrides.push(Choice {
            key: "frame_generation",
            value: "4x".into(),
            why: String::new(),
        });
        apply(&mut rec, &specs, &[]);
        assert_eq!(rec.preset, "balanced");
        assert_eq!(value(&rec, "frame_generation"), "2x");
    }

    #[test]
    fn fsr4_only_where_offered() {
        let specs = rx6600(16, 32);
        let mut rec = recommend(&specs);
        rec.overrides.push(Choice {
            key: "upscaler",
            value: "fsr4".into(),
            why: String::new(),
        });
        apply(&mut rec, &specs, &[]);
        assert_eq!(value(&rec, "upscaler"), "fsr3.1");
        let specs = fake::r9700_linux();
        let mut rec = recommend(&specs);
        apply(&mut rec, &specs, &[]);
        assert_eq!(value(&rec, "upscaler"), "fsr4");
    }

    #[test]
    fn the_steam_deck_profile_stands() {
        let specs = fake::deck();
        let mut rec = recommend(&specs);
        let before = rec.pairs();
        let s = apply(&mut rec, &specs, &[]);
        assert_eq!(rec.pairs(), before);
        // 16 GB APU: the switch for mapped windows still goes.
        assert!(s.env.iter().any(|(k, _, _)| *k == WINDOWS_BAR));
        assert!(
            below_minimum(&specs).is_empty(),
            "{:?}",
            below_minimum(&specs)
        );
    }

    #[test]
    fn hard_minimum() {
        assert!(below_minimum(&fake::strix_halo()).is_empty());
        assert!(below_minimum(&fake::r9700_linux()).is_empty());
        let ids = |s: &Specs| {
            below_minimum(s)
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&rx6600(4, 32)), vec!["card-memory"]);
        assert_eq!(ids(&rx6600(8, 12)), vec!["memory"]);
        assert!(ids(&fake::rx580_linux()).contains(&"card"));
        let mut old = rx6600(8, 32);
        old.gpus[0].detail.vulkan_api = Some((1, 2));
        assert_eq!(ids(&old), vec!["vulkan"]);
        old.gpus[0].detail.vulkan_api = Some((1, 4));
        assert!(ids(&old).is_empty());
        // The Deck: 16 GB less its 1 GB carve-out still counts as 16.
        let mut deck = fake::deck();
        deck.ram_mb = 14_800;
        assert!(ids(&deck).is_empty());
    }

    #[test]
    fn settings_check_says_what_is_known_to_fail() {
        let specs = fake::r9700_linux();
        let mut st = crate::settings_io::state("");
        assert!(check_settings(&st, &specs).is_empty());
        crate::settings_io::apply(
            &mut st,
            &[
                ("preset", "max_quality".into()),
                ("upscale_mode", "quality".into()),
                ("frame_generation", "4x".into()),
            ],
        );
        let notes = check_settings(&st, &specs);
        assert!(notes.iter().any(|n| n.contains("Series X")), "{notes:?}");
    }

    #[test]
    fn every_sample_machine_gets_valid_settings() {
        for name in [
            "deck",
            "strix-halo",
            "x3d-9070",
            "r9700",
            "rx580",
            "rx6600-16gb",
            "rx6500-12gb",
            "laptop",
        ] {
            let specs = fake::by_name(name).unwrap();
            let mut rec = recommend(&specs);
            let s = apply(&mut rec, &specs, &[]);
            for (k, v) in rec.pairs() {
                let (_, set) = victory_settings::find(k).unwrap_or_else(|| panic!("{name}: {k}"));
                assert!(set.normalise(&v).is_some(), "{name}: {k} = {v}");
            }
            assert_ne!(rec.preset, "max_quality", "{name}");
            for h in &s.hits {
                assert!(h.warning || !h.changes.is_empty(), "{name}: {}", h.id);
            }
        }
        // The low-spec sample: what the docs show.
        let specs = fake::by_name("rx6600-16gb").unwrap();
        let mut rec = recommend(&specs);
        let s = apply(&mut rec, &specs, &[]);
        let ids: Vec<&str> = s.hits.iter().map(|h| h.id).collect();
        for want in [
            "small-vram-no-bar-windows",
            "small-vram-textures",
            "low-memory",
            "very-low-memory",
            "little-swap",
        ] {
            assert!(ids.contains(&want), "{want} in {ids:?}");
        }
        assert!(below_minimum(&specs).is_empty());
        let below = below_minimum(&fake::by_name("rx6500-12gb").unwrap());
        assert_eq!(
            below.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec!["memory", "card-memory"]
        );
    }

    #[test]
    fn the_docs_table_lists_every_rule() {
        let md = markdown();
        for r in RULES {
            assert!(md.contains(&format!("`{}`", r.id)), "{}", r.id);
        }
        for m in MINIMUM {
            assert!(md.contains(&format!("`{}`", m.id)), "{}", m.id);
        }
    }

    #[test]
    fn conditions_describe_themselves() {
        for r in RULES {
            assert!(!r.when.describe().is_empty());
            for e in r.effects {
                assert!(!e.describe().is_empty());
            }
        }
    }
}
