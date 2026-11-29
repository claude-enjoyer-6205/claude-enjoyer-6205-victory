//! The user's settings.
//!
//! `settings.cfg` in the data folder holds `key = value` lines. Each key
//! stands for one of the runtime's `VICTORY_*` switches ([`SETTINGS`]). For
//! each, in this order: the switch set in the environment by the user, the
//! file's line, the default here.
//!
//! [`init`] runs first thing in a run: it reads the file (writing it with
//! every default as a comment if it is not there) and puts what it says into
//! the process's environment, where the rest of the runtime reads its
//! switches as it always did. A setting marked live is also read again when
//! it changes ([`var`], [`Cached`]): the file is looked at twice a second,
//! and the in-game menu ([`menu`]) changes values and writes the file.
//!
//! A launcher that exports defaults of its own names them in
//! [`DEFAULTED`], so that they do not count as set by the user.

pub mod font;
pub mod graph;
pub mod menu;
pub mod title_graphics;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// What a setting's value can be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `on` or `off`, and what the switch is set to for each.
    Toggle { on: &'static str, off: &'static str },
    /// One of some names, and what the switch is set to for each.
    Choice(&'static [(&'static str, &'static str)]),
    /// A number from `min` to `max`, written with `decimals` places; the
    /// menu moves it by `step`.
    Number { min: f64, max: f64, step: f64, decimals: usize },
    /// Any text (a file's path). The switch is the text itself, or empty for
    /// `default`; the menu turns it between `default` and `other`.
    Text { other: &'static str },
}

/// One line of the file.
#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub key: &'static str,
    /// The menu's name for it.
    pub label: &'static str,
    /// The switch it sets.
    pub env: &'static str,
    pub kind: Kind,
    pub default: &'static str,
    /// Whether a change applies in a running title (else at the next start).
    pub live: bool,
    pub section: &'static str,
    pub help: &'static str,
}

/// Values a setting took before and still reads as: key, value (any case),
/// the value it stands for now. A choice that was a toggle keeps its file's
/// `on` and `off` and its switch's `1` and `0`.
pub const ALIASES: &[(&str, &str, &str)] = &[
    ("frame_generation", "on", "2x"),
    ("frame_generation", "1", "2x"),
    ("frame_generation", "off", "none"),
    ("frame_generation", "0", "none"),
    // AMD's frame generation makes one frame between two: 3x and 4x were held to 2x.
    ("frame_generation", "3x", "2x"),
    ("frame_generation", "4x", "2x"),
    // Ray tracing quality ultra crashed the game at start: read as low (tested).
    ("game_rt_quality", "ultra", "low"),
    ("unified_memory", "1", "on"),
    ("unified_memory", "0", "off"),
    ("unified_memory", "true", "on"),
    ("unified_memory", "yes", "on"),
    ("unified_memory", "false", "off"),
    ("unified_memory", "no", "off"),
];

/// `on`: the switch is `1`; `off`: `0`.
pub const ON_OFF: Kind = Kind::Toggle { on: "1", off: "0" };

/// For the title's own settings ([`title_graphics`]): `game` leaves its
/// value; the others are written into its settings file as they are.
const GAME_ON_OFF: &[(&str, &str)] = &[("game", "game"), ("on", "on"), ("off", "off")];
const GAME_LEVELS: &[(&str, &str)] =
    &[("game", "game"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("ultra", "Ultra")];
const GAME_SCALES: &[(&str, &str)] =
    &[("game", "game"), ("full", "Mode1o1"), ("3/4", "Mode3o4"), ("2/3", "Mode2o3"), ("1/2", "Mode1o2")];

/// Every setting, in the file's and the menu's order.
pub const SETTINGS: &[Setting] = &[
    Setting {
        key: PRESET,
        label: "Preset",
        env: "VICTORY_PRESET",
        kind: Kind::Choice(&[
            ("custom", "custom"),
            ("balanced", "balanced"),
            ("performance", "performance"),
            ("ultra_perf", "ultra_perf"),
        ]),
        default: "custom",
        // (Its own value changes nothing; the settings it sets are each live
        // or restart as marked.)
        live: true,
        section: "Preset",
        help: "Resolution, scale and game graphics at once. ultra_perf: fastest. RT stays.",
    },
    Setting {
        key: "ambient_level",
        label: "Ambient light",
        env: "VICTORY_AMBIENT",
        kind: Kind::Number { min: 0.0, max: 2.0, step: 0.05, decimals: 2 },
        default: "0.30",
        live: true,
        section: "Lighting",
        help: "Stand-in for indirect light (with rays too: Ambient with rays). 0: off.",
    },
    Setting {
        key: "ambient_with_rt",
        label: "Ambient with rays",
        env: "VICTORY_AMBIENT_WITH_RT",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Lighting",
        help: "Ambient light while rays run: lights people indoors at night, by the light around.",
    },
    Setting {
        key: "reflect_with_rt",
        label: "Limit reflections with rays",
        env: "VICTORY_REFLECT_WITH_RT",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Lighting",
        help: "Reflection limits also while rays run (no sky glare on floors and glass indoors).",
    },
    Setting {
        key: "reflect_hold",
        label: "Reflection limit",
        env: "VICTORY_AMBIENT_REFLECT",
        kind: Kind::Number { min: 0.1, max: 4.0, step: 0.1, decimals: 1 },
        default: "2.0",
        live: true,
        section: "Lighting",
        help: "Brightest reflection (glass too), times the light around. Lower: less glare.",
    },
    Setting {
        key: "reflect_floor_hold",
        label: "Floor reflection limit",
        env: "VICTORY_AMBIENT_REFLECT_SCREEN",
        kind: Kind::Number { min: 0.05, max: 2.0, step: 0.05, decimals: 2 },
        default: "0.50",
        live: true,
        section: "Lighting",
        help: "Brightest screen-space reflection (floors, tables), times the light around.",
    },
    Setting {
        key: "ambient_shade",
        label: "Ambient shading",
        env: "VICTORY_AMBIENT_SHADE",
        kind: Kind::Number { min: 0.0, max: 1.0, step: 0.1, decimals: 1 },
        default: "1.0",
        live: true,
        section: "Lighting",
        help: "How much less ambient light reaches creases and corners. 0: none.",
    },
    Setting {
        key: "fullscreen",
        label: "Fullscreen",
        env: "VICTORY_FULLSCREEN",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Display",
        help: "Borderless fullscreen from the start. Alt+Enter and F11 switch it too.",
    },
    Setting {
        key: "hud",
        label: "Figures in the caption",
        env: "VICTORY_HUD",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Display",
        help: "Frame rate, GPU, CPU, memory and draws in the window's caption.",
    },
    Setting {
        key: "upscale_mode",
        label: "Upscaling mode",
        env: "VICTORY_UPSCALE_MODE",
        kind: Kind::Choice(&[("performance", "performance"), ("quality", "quality")]),
        default: "performance",
        live: false,
        section: "Display",
        help: "Performance: 1080p by FSR, scaled to the screen. Quality: 1440p to 2160p. (restart)",
    },
    Setting {
        key: "upscaler",
        label: "Upscaler",
        env: "VICTORY_UPSCALER",
        kind: Kind::Choice(&[("fsr4", "fsr4"), ("fsr3.1", "fsr3.1"), ("fsr1", "fsr1"), ("bilinear", "bilinear")]),
        default: "fsr4",
        // (AMD's context, FSR 4's or FSR 3.1's, is made with the title's
        // upscaler, or by the first frame after a change to it.)
        live: true,
        section: "Display",
        help: "fsr4: AMD FSR 4. fsr3.1: AMD FSR 3.1, about 1 ms faster than FSR 4, a little softer.",
    },
    Setting {
        key: "sharpness",
        label: "Sharpness",
        env: "VICTORY_SHARPNESS",
        kind: Kind::Number { min: 0.0, max: 1.0, step: 0.05, decimals: 2 },
        default: "0.25",
        live: true,
        section: "Display",
        help: "Sharpening after upscaling. 0: none.",
    },
    Setting {
        key: "fps_limit",
        label: "FPS limit",
        env: "VICTORY_FPS_LIMIT",
        kind: Kind::Choice(&[
            ("display", "display"),
            ("off", "off"),
            ("18", "18"),
            ("24", "24"),
            ("30", "30"),
            ("40", "40"),
            ("45", "45"),
            ("60", "60"),
            ("90", "90"),
            ("120", "120"),
            ("144", "144"),
            ("title", "title"),
        ]),
        default: "display",
        live: true,
        section: "Display",
        help: "Most frames a second. display: the monitor's rate. title: what the title asks (30).",
    },
    Setting {
        key: "vsync",
        label: "VSync",
        env: "VICTORY_VSYNC",
        kind: ON_OFF,
        default: "off",
        live: true,
        section: "Display",
        help: "Frames are shown in step with the display (no tearing; may hold frames back).",
    },
    Setting {
        key: "display_mode",
        label: "Display mode",
        env: "VICTORY_DISPLAY_MODE",
        kind: Kind::Choice(&[
            ("3840x2160", "3840x2160"),
            ("3200x1800", "3200x1800"),
            ("2560x1440", "2560x1440"),
            ("1920x1080", "1920x1080"),
            ("1600x900", "1600x900"),
            ("1280x720", "1280x720"),
        ]),
        default: "1920x1080",
        live: false,
        section: "Display",
        help: "The television the title is told it has (restart). Experimental below 3840x2160.",
    },
    Setting {
        key: "present_size",
        label: "Present size",
        env: "VICTORY_PRESENT_SIZE",
        kind: Kind::Choice(&[("auto", "auto"), ("window", "window"), ("render", "render")]),
        default: "auto",
        // (A change resizes the swap chain's buffers, as a window resize.)
        live: true,
        section: "Display",
        help: "window: fit to the window. render: at most the mode. auto: render if it fits evenly.",
    },
    Setting {
        key: "render_resolution",
        label: "Render resolution",
        env: "VICTORY_OUTPUT",
        kind: Kind::Choice(&[
            ("native", "native"),
            ("2560x1440", "2560x1440"),
            ("1920x1080", "1920x1080"),
            ("1664x936", "1664x936"),
            ("1280x720", "1280x720"),
        ]),
        default: "1920x1080",
        live: false,
        section: "Display",
        help: "The size the title renders and outputs at (restart). native: its own. Experimental.",
    },
    Setting {
        key: "render_scale",
        label: "Render scale",
        env: "VICTORY_RENDER_SCALE",
        kind: Kind::Choice(&[
            ("title", "title"),
            ("0.5", "0.5"),
            ("0.6", "0.6"),
            ("0.75", "0.75"),
            ("0.85", "0.85"),
            ("1.0", "1.0"),
        ]),
        default: "1.0",
        live: false,
        section: "Display",
        help: "The title's own upscaler's scale of the output (restart). title: its 2/3.",
    },
    Setting {
        key: "series_x_upscaler",
        label: "Series X upscaler",
        env: "VICTORY_SERIES_X_UPSCALER",
        kind: ON_OFF,
        default: "off",
        live: false,
        section: "Display",
        help: "Series X: the title upscales through FSR 4 and frame generation works there (restart).",
    },
    Setting {
        key: "perf_graph",
        label: "Performance overlay",
        env: "VICTORY_PERF_GRAPH",
        kind: Kind::Choice(&[("off", "0"), ("on", "1"), ("full", "2")]),
        default: "on",
        live: true,
        section: "Display",
        help: "on: frame rate, times and a strip, small. full: also GPU, CPU cores and memory.",
    },
    Setting {
        key: "display",
        label: "Monitor",
        env: "VICTORY_DISPLAY",
        kind: Kind::Number { min: 0.0, max: 8.0, step: 1.0, decimals: 0 },
        default: "1",
        live: true,
        section: "Display",
        help: "Monitor for the window and fullscreen: 1, 2, ... in system order. 0: where it opens.",
    },
    Setting {
        key: "frame_generation",
        label: "Frame generation",
        env: "VICTORY_FRAME_GENERATION",
        kind: Kind::Choice(&[("none", "none"), ("1x", "1x"), ("2x", "2x")]),
        default: "none",
        // (From `none` with the system's swap chain, AMD's is made in its
        // place at the next present, and the system's again after `none`.)
        live: true,
        section: "Frame generation",
        help: "Frames shown per frame rendered (AMD FSR makes one between). 1x: pacing alone.",
    },
    Setting {
        key: "frame_gen_mode",
        label: "Frame gen mode",
        env: "VICTORY_FRAME_GEN_MODE",
        kind: Kind::Choice(&[("swapchain", "swapchain"), ("direct", "direct")]),
        default: "swapchain",
        // (`direct` from AMD's swap chain: the system's returns after 30
        // presents, as at `none`; back to `swapchain`: AMD's is made again.)
        live: true,
        section: "Frame generation",
        help: "swapchain: AMD's swap chain paces. direct: we make and present both frames.",
    },
    Setting {
        key: "frame_gen_resolution",
        label: "Frame gen resolution",
        env: "VICTORY_FRAME_GEN_RESOLUTION",
        kind: Kind::Choice(&[("screen", "screen"), ("1080p", "1080"), ("900p", "900"), ("720p", "720")]),
        default: "1080p",
        // (A change resizes the swap chain's buffers, as a window resize.)
        live: true,
        section: "Frame generation",
        help: "Height frame generation works at; the screen stretches its frames. screen: full size.",
    },
    Setting {
        key: "frame_gen_async",
        label: "Frame gen async compute",
        env: "VICTORY_FRAME_GEN_ASYNC",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Frame generation",
        help: "The made frames are worked out on a compute queue of their own, beside the next frame.",
    },
    Setting {
        key: "frame_gen_pacing",
        label: "Frame gen pacing",
        env: "VICTORY_FRAME_GEN_PACING",
        kind: Kind::Choice(&[("default", "default"), ("power", "power"), ("catchup", "catchup")]),
        default: "power",
        live: true,
        section: "Frame generation",
        help: "How frames are spaced. power: sleeps, spins less. catchup: back to speed sooner.",
    },
    Setting {
        key: "frame_gen_min_fps",
        label: "Frame gen min rendered FPS",
        env: "VICTORY_FRAME_GEN_MIN_FPS",
        kind: Kind::Number { min: 0.0, max: 60.0, step: 5.0, decimals: 0 },
        default: "0",
        live: true,
        section: "Frame generation",
        help: "direct mode: no made frames below this rendered rate (input lag). 0: always made.",
    },
    Setting {
        key: "frame_gen_debug",
        label: "Frame gen debug marks",
        env: "VICTORY_FRAME_GEN_DEBUG",
        kind: ON_OFF,
        default: "off",
        live: true,
        section: "Frame generation",
        help: "Coloured bars at the sides of made frames, to see that they are shown.",
    },
    Setting {
        key: "unified_memory",
        label: "Unified memory",
        env: "VICTORY_UMA",
        // auto: the runtime decides, on (level 2) under Wine with the
        // launcher's shim loaded into the process, else off
        // (`inplace::uma::level` in victory-gpu). The shim must be preloaded
        // before the runtime starts, so a launcher reads this line itself
        // (docs/settings.md, Launchers). Was a toggle: its `1`, `0` and the
        // like still read (ALIASES).
        kind: Kind::Choice(&[("auto", "auto"), ("on", "2"), ("off", "0")]),
        default: "auto",
        live: false,
        section: "Performance",
        help: "GPU reads title memory in place (APUs). auto: on with the launcher's shim (restart).",
    },
    Setting {
        key: "card_buffers",
        label: "Buffers in card memory",
        env: "VICTORY_CARD_BUFFERS",
        kind: ON_OFF,
        default: "on",
        live: false,
        section: "Performance",
        help: "Without unified memory: the title's buffers are copied into card memory (restart).",
    },
    Setting {
        key: "texture_no_wait",
        label: "Textures without waiting",
        env: "VICTORY_TEXTURE_NO_WAIT",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Performance",
        help: "Texture refreshes do not wait for title memory. A texture may be a frame late.",
    },
    Setting {
        key: "pipeline_wait_ms",
        label: "Pipeline wait (ms)",
        env: "VICTORY_PIPELINE_WAIT_MS",
        kind: Kind::Number { min: 0.0, max: 12000.0, step: 250.0, decimals: 0 },
        default: "500",
        live: true,
        section: "Performance",
        help: "The most a frame waits for pipelines being built. Lower: objects appear later.",
    },
    Setting {
        key: "texture_stage_ms",
        label: "Texture time a frame (ms)",
        env: "VICTORY_TEXTURE_STAGE_MS",
        kind: Kind::Number { min: 50.0, max: 2000.0, step: 50.0, decimals: 0 },
        default: "250",
        live: true,
        section: "Performance",
        help: "Time a frame may spend bringing in textures. Lower: evener frames, later textures.",
    },
    Setting {
        key: "texture_stage_mb",
        label: "Texture bytes a frame (MB)",
        env: "VICTORY_TEXTURE_STAGE_MB",
        kind: Kind::Number { min: 32.0, max: 1024.0, step: 32.0, decimals: 0 },
        default: "256",
        live: true,
        section: "Performance",
        help: "Texture memory brought in per frame. Higher: textures sooner. 192: by card memory.",
    },
    Setting {
        key: "texture_catchup",
        label: "Texture catch-up",
        env: "VICTORY_TEXTURE_CATCHUP",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Performance",
        help: "A long queue of textures comes in at a faster pace (heavier frames after loading).",
    },
    Setting {
        key: "driver_background",
        label: "Driver background work",
        env: "VICTORY_D3D12_BACKGROUND",
        kind: ON_OFF,
        default: "on",
        live: false,
        section: "Performance",
        help: "The driver recompiles shaders in the background (restart). Off is an experiment.",
    },
    Setting {
        key: "audio_ahead_ms",
        label: "Audio decoded ahead (ms)",
        env: "VICTORY_AUDIO_AHEAD_MS",
        kind: Kind::Number { min: 0.0, max: 500.0, step: 20.0, decimals: 0 },
        default: "0",
        live: true,
        section: "Performance",
        help: "Sound decoded ahead of the game's reads. 0: as it reads (no gain was measured).",
    },
    Setting {
        key: "audio_buffer_ms",
        label: "Audio output buffer (ms)",
        env: "VICTORY_AUDIO_BUFFER_MS",
        kind: Kind::Number { min: 0.0, max: 200.0, step: 10.0, decimals: 0 },
        default: "0",
        live: false,
        section: "Performance",
        help: "Shortest sound buffer the game gets from the host (restart). 0: what it asks.",
    },
    Setting {
        key: "runtime_nice",
        label: "Our threads yield (nice)",
        env: "VICTORY_RUNTIME_NICE",
        // auto: 19 with 8 logical processors or fewer (Steam Deck class),
        // else 0 (`modules::audio::first` in victory-hle). Any other number
        // 0-19 in the environment is taken as it is.
        kind: Kind::Choice(&[
            ("auto", "auto"),
            ("0", "0"),
            ("5", "5"),
            ("10", "10"),
            ("15", "15"),
            ("19", "19"),
        ]),
        default: "auto",
        live: false,
        section: "Performance",
        help: "Linux: our threads yield to the game's so its sound keeps up. auto: on <= 8 CPUs.",
    },
    Setting {
        key: "level_of_detail",
        label: "Level of detail",
        env: "VICTORY_LOD_LEVEL",
        kind: Kind::Number { min: 0.1, max: 1.0, step: 0.05, decimals: 2 },
        default: "1.00",
        live: true,
        section: "Performance",
        help: "How far the world keeps its detail. 1.00: the game's own. Lower: faster, more pop-in.",
    },
    Setting {
        key: "skip_intro",
        label: "Skip the intro",
        env: "VICTORY_AUTO_ENGAGE",
        kind: ON_OFF,
        default: "on",
        live: false,
        section: "Start",
        help: "No intro films, and the first screen's A is pressed for you (launcher; restart).",
    },
    Setting {
        key: AUTO_RESTART,
        label: "Auto restart",
        env: "VICTORY_AUTO_RESTART",
        kind: ON_OFF,
        default: "off",
        // (Read when the menu closes: see `menu`.)
        live: true,
        section: "Start",
        help: "On: closing the menu after changing a (restart) setting restarts the game.",
    },
    Setting {
        key: "mouse_keyboard",
        label: "Mouse and keyboard",
        env: "VICTORY_MNK",
        kind: ON_OFF,
        default: "off",
        live: true,
        section: "Controls",
        help: "Mouse and keyboard, beside any controller. The mouse is captured in play; F2 frees it.",
    },
    Setting {
        key: "mouse_bindings",
        label: "Key bindings",
        env: "VICTORY_MNK_BINDINGS",
        kind: Kind::Text { other: "bindings.ini" },
        default: "default",
        live: true,
        section: "Controls",
        help: "default: built-in keys. Else a file, in the data folder if relative, made if missing.",
    },
    Setting {
        key: "kbm_controls",
        label: "PC keys, F2 mouse look",
        env: "VICTORY_KBM_GTA",
        kind: ON_OFF,
        default: "on",
        live: true,
        section: "Controls",
        help: "Mouse and keyboard off: keys use the bindings anyway; the mouse looks after F2 or ~.",
    },
    Setting {
        key: "mouse_sensitivity",
        label: "Mouse sensitivity",
        env: "VICTORY_MOUSE_SENS",
        kind: Kind::Number { min: 0.1, max: 5.0, step: 0.1, decimals: 1 },
        default: "1.0",
        live: true,
        section: "Controls",
        help: "How far mouse look turns for a mouse movement.",
    },
    Setting {
        key: "mouse_invert_y",
        label: "Invert mouse look",
        env: "VICTORY_MOUSE_INVERT_Y",
        kind: ON_OFF,
        default: "off",
        live: true,
        section: "Controls",
        help: "Mouse look: moving the mouse forward looks down.",
    },
    Setting {
        key: "ray_tracing",
        label: "Ray tracing builder",
        env: "VICTORY_BVH_BUILDER",
        kind: ON_OFF,
        default: "on",
        live: false,
        section: "Ray tracing",
        help: "Runs the title's structure builder (restart): the night sky needs it. Rays miss.",
    },
    Setting {
        key: "game_texture_lod",
        label: "Texture LOD scale",
        env: "VICTORY_GAME_TEXTURE_LOD",
        kind: Kind::Choice(&[("game", "game"), ("0.25", "0.25"), ("0.5", "0.5"), ("0.75", "0.75"), ("1.0", "1.0"), ("1.5", "1.5"), ("2.0", "2.0")]),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "Distance scale of texture detail (texLodScale_Global; live). No change seen yet.",
    },
    Setting {
        key: "game_mip_bias",
        label: "Texture mip bias",
        env: "VICTORY_GAME_MIP_BIAS",
        kind: Kind::Choice(&[("game", "game"), ("-1.0", "-1.0"), ("-0.5", "-0.5"), ("0.0", "0.0"), ("0.5", "0.5"), ("1.0", "1.0"), ("2.0", "2.0"), ("3.0", "3.0")]),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "Texture sharpness (manualMipBias; game: -1.5). Higher: blurrier. On new textures.",
    },
    Setting {
        key: "game_motion_blur",
        label: "Motion blur",
        env: "VICTORY_GAME_MOTION_BLUR",
        kind: Kind::Choice(GAME_ON_OFF),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "The title's motion blur (motionBlur; live).",
    },
    Setting {
        key: "game_motion_blur_scale",
        label: "Motion blur strength",
        env: "VICTORY_GAME_MOTION_BLUR_SCALE",
        kind: Kind::Choice(&[("game", "game"), ("0.25", "0.25"), ("0.5", "0.5"), ("0.75", "0.75"), ("1.0", "1.0")]),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "Strength of the title's motion blur (motionBlurScale; live).",
    },
    Setting {
        key: "game_screen_shadows",
        label: "Screen-space shadows",
        env: "VICTORY_GAME_SCREEN_SHADOWS",
        kind: Kind::Choice(&[("game", "game"), ("0", "0"), ("1", "1"), ("2", "2"), ("3", "3")]),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "Sun shadows traced on screen (directionalScreenSpaceShadowQuality; live).",
    },
    Setting {
        key: "game_particle_shadows",
        label: "Particle shadows",
        env: "VICTORY_GAME_PARTICLE_SHADOWS",
        kind: Kind::Choice(GAME_ON_OFF),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "Smoke, sparks and particles cast shadows (shadowParticleShadows; live).",
    },
    Setting {
        key: "game_tree_tessellation",
        label: "Tree tessellation",
        env: "VICTORY_GAME_TREE_TESSELLATION",
        kind: Kind::Choice(GAME_ON_OFF),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "Tessellated trees (treeTessellationEnabled; live; the game: off).",
    },
    Setting {
        key: "game_sharpen",
        label: "Title sharpening",
        env: "VICTORY_GAME_SHARPEN",
        kind: Kind::Choice(GAME_ON_OFF),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "The title's own sharpening pass (sharpenEnabled; live), before ours.",
    },
    Setting {
        key: "game_vrs",
        label: "Variable rate shading",
        env: "VICTORY_GAME_VRS",
        kind: Kind::Choice(GAME_ON_OFF),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "Coarser shading where it shows less (vrsEnabled; live; the game: off).",
    },
    Setting {
        key: "game_sun_shadows",
        label: "Sun shadow quality",
        env: "VICTORY_GAME_SUN_SHADOWS",
        kind: Kind::Choice(GAME_LEVELS),
        default: "game",
        live: false,
        section: "Game graphics",
        help: "(experimental) Sun shadow map (directionalShadowQuality; restart). Game: medium.",
    },
    Setting {
        key: "game_local_shadows",
        label: "Local shadow quality",
        env: "VICTORY_GAME_LOCAL_SHADOWS",
        kind: Kind::Choice(GAME_LEVELS),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "(experimental) Shadows of lamps and local lights (localShadowQuality; live).",
    },
    Setting {
        key: "game_grass_shadows",
        label: "Grass shadows",
        env: "VICTORY_GAME_GRASS_SHADOWS",
        kind: Kind::Choice(GAME_LEVELS),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "(experimental) Shadows grass casts (shadowGrassShadows; live; the game: low).",
    },
    Setting {
        key: "game_volumetric_light",
        label: "Volumetric lighting",
        env: "VICTORY_GAME_VOLUMETRIC_LIGHT",
        kind: Kind::Choice(GAME_LEVELS),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "(experimental) Light in fog (volumetricsLightingQuality; live; game: low).",
    },
    Setting {
        key: "game_volumetric_march",
        label: "Volumetric steps",
        env: "VICTORY_GAME_VOLUMETRIC_MARCH",
        kind: Kind::Choice(GAME_LEVELS),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "(experimental) Steps through fog (volumetricsRaymarchQuality; live; game: medium).",
    },
    Setting {
        key: "game_trees",
        label: "Tree quality",
        env: "VICTORY_GAME_TREES",
        kind: Kind::Choice(GAME_LEVELS),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "(experimental) Tree detail (treeQuality; live; game: low). High, ultra: far trees go.",
    },
    Setting {
        key: "game_rt_quality",
        label: "Ray tracing quality",
        env: "VICTORY_GAME_RT_QUALITY",
        // Ultra stops the game at start (the title's own check, 0x80000003,
        // while it makes its compute pipelines): not offered.
        kind: Kind::Choice(&[("game", "game"), ("low", "Low"), ("medium", "Medium"), ("high", "High")]),
        default: "game",
        live: true,
        section: "Game graphics",
        help: "(experimental) Ray-tracing structure detail (live). Ultra crashed the game.",
    },
];

/// The key of the preset setting: `custom`, or the name of one of [`PRESETS`].
pub const PRESET: &str = "preset";

/// `balanced`: today's defaults, every covered setting at its default.
const BALANCED: &[(&str, &str)] = &[
    ("render_resolution", "1920x1080"),
    ("render_scale", "1.0"),
    ("upscale_mode", "performance"),
    ("level_of_detail", "1.00"),
    ("game_texture_lod", "game"),
    ("game_mip_bias", "game"),
    ("game_motion_blur", "game"),
    ("game_motion_blur_scale", "game"),
    ("game_screen_shadows", "game"),
    ("game_particle_shadows", "game"),
    ("game_tree_tessellation", "game"),
    ("game_sharpen", "game"),
    ("game_vrs", "game"),
    ("game_sun_shadows", "game"),
    ("game_local_shadows", "game"),
    ("game_grass_shadows", "game"),
    ("game_volumetric_light", "game"),
    ("game_volumetric_march", "game"),
    ("game_trees", "game"),
];

/// `performance`: lighter game graphics at a 0.75 render scale. The same
/// settings as [`BALANCED`]; those it does not lower stay at `game`.
const PERFORMANCE: &[(&str, &str)] = &[
    ("render_resolution", "1920x1080"),
    ("render_scale", "0.75"),
    ("upscale_mode", "performance"),
    ("level_of_detail", "0.40"),
    ("game_texture_lod", "game"),
    ("game_mip_bias", "game"),
    ("game_motion_blur", "off"),
    ("game_motion_blur_scale", "game"),
    ("game_screen_shadows", "0"),
    ("game_particle_shadows", "off"),
    ("game_tree_tessellation", "off"),
    ("game_sharpen", "game"),
    ("game_vrs", "game"),
    // Medium, not low: the title's medium sun shadow map is the smaller one
    // (1280 px against low's 1536).
    ("game_sun_shadows", "medium"),
    ("game_local_shadows", "low"),
    ("game_grass_shadows", "low"),
    ("game_volumetric_light", "low"),
    ("game_volumetric_march", "low"),
    ("game_trees", "low"),
];

/// `ultra_perf`: the cheapest of everything, looks aside, at
/// [`PERFORMANCE`]'s upscaling (render size, scale and mode).
const ULTRA_PERFORMANCE: &[(&str, &str)] = &[
    ("render_resolution", "1920x1080"),
    ("render_scale", "0.75"),
    ("upscale_mode", "performance"),
    ("level_of_detail", "0.15"),
    ("game_texture_lod", "0.5"),
    ("game_mip_bias", "1.0"),
    ("game_motion_blur", "off"),
    ("game_motion_blur_scale", "game"),
    ("game_screen_shadows", "0"),
    ("game_particle_shadows", "off"),
    ("game_tree_tessellation", "off"),
    ("game_sharpen", "off"),
    ("game_vrs", "on"),
    ("game_sun_shadows", "medium"),
    ("game_local_shadows", "low"),
    ("game_grass_shadows", "low"),
    ("game_volumetric_light", "low"),
    ("game_volumetric_march", "low"),
    ("game_trees", "low"),
];

/// Every preset by name, and the values it gives the settings it covers.
/// Ray tracing (`ray_tracing`, `game_rt_quality`) is covered by none: a
/// preset never lowers or turns it off.
///
/// How a preset and the settings it covers go together:
/// - Chosen (in the menu, or by a changed `preset` line while the game runs),
///   it sets every one of them, as a change of each would ([`State::change`]):
///   live or waiting for a restart as each setting is.
/// - A covered setting changed afterwards to another value makes the preset
///   `custom`.
/// - A run that starts with a preset in the file (or a file read again with
///   the same preset): a covered setting without a line (or with a value it
///   cannot take) gets the preset's value; one with a line keeps it. If such a
///   line differs from the preset's value, the preset is `custom`, and the
///   file says so: `preset = custom`, and the preset's values in lines of their
///   own for the covered settings that had none, so that nothing changes.
/// - A switch set in the environment holds its setting as ever: a preset
///   neither changes it nor turns `custom` for it. A preset held by the
///   environment fills the settings without a line and never turns `custom`.
pub const PRESETS: &[(&str, &[(&str, &str)])] =
    &[("balanced", BALANCED), ("performance", PERFORMANCE), ("ultra_perf", ULTRA_PERFORMANCE)];

/// The values of the preset called `name`; `None` for `custom`.
pub fn preset(name: &str) -> Option<&'static [(&'static str, &'static str)]> {
    PRESETS.iter().find(|(n, _)| *n == name).map(|(_, values)| *values)
}

/// Names, separated by commas or spaces, of switches that are in the
/// environment as someone's default rather than by the user's wish: a
/// launcher's, or the ones [`init`] set in a process that started this one.
pub const DEFAULTED: &str = "VICTORY_SETTINGS_DEFAULTED";

/// The file's name in the data folder.
pub const FILE_NAME: &str = "settings.cfg";

/// The key of the setting that restarts the game when the menu closes with
/// restart settings changed ([`menu`]).
pub const AUTO_RESTART: &str = "auto_restart";

/// Written into the data folder (beside [`FILE_NAME`]) just before the
/// runtime ends itself to restart with changed settings: a launcher that
/// finds it deletes it and starts the game again. (Under Proton the process's
/// exit code does not reliably reach the launcher's shell.)
pub const RESTART_MARKER: &str = "restart.request";

/// The process's exit code when it ends itself to restart ([`RESTART_MARKER`]):
/// for launchers on Windows, where it arrives as it is. (EX_TEMPFAIL; no other
/// exit of the runtime uses it.)
pub const RESTART_EXIT_CODE: u32 = 75;

fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// `v` without the zeros a switch does not need (`0.60`: `0.6`, `0.00`: `0`).
fn short(v: f64, decimals: usize) -> String {
    let text = format!("{v:.decimals$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

impl Setting {
    /// `text` as the file would best say it, or `None` if it is no value of
    /// this setting. A number out of range is the nearest end of the range.
    pub fn normalise(&self, text: &str) -> Option<String> {
        let text = text.trim();
        match self.kind {
            Kind::Toggle { .. } => match text.to_ascii_lowercase().as_str() {
                "on" | "1" | "true" | "yes" => Some("on".to_owned()),
                "off" | "0" | "false" | "no" => Some("off".to_owned()),
                _ => None,
            },
            Kind::Choice(names) => names
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(text))
                .map(|(name, _)| (*name).to_owned())
                .or_else(|| self.alias(text)),
            Kind::Number { min, max, decimals, .. } => {
                number(text).map(|v| format!("{:.decimals$}", v.clamp(min, max) + 0.0))
            }
            Kind::Text { .. } if text.is_empty() || text.eq_ignore_ascii_case("default") => Some("default".to_owned()),
            Kind::Text { .. } => Some(text.to_owned()),
        }
    }

    /// The value an earlier value of this setting stands for ([`ALIASES`]).
    fn alias(&self, text: &str) -> Option<String> {
        ALIASES
            .iter()
            .find(|(key, old, _)| *key == self.key && old.eq_ignore_ascii_case(text))
            .map(|(_, _, now)| (*now).to_owned())
    }

    /// What the switch is set to for `value` (as [`Self::normalise`] gives it).
    pub fn to_env(&self, value: &str) -> String {
        match self.kind {
            Kind::Toggle { on, off } => (if value == "on" { on } else { off }).to_owned(),
            Kind::Choice(names) => names
                .iter()
                .find(|(name, _)| *name == value)
                .map_or(value, |(_, env)| *env)
                .to_owned(),
            Kind::Number { decimals, .. } => {
                number(value).map_or_else(|| value.to_owned(), |v| short(v, decimals))
            }
            Kind::Text { .. } if value == "default" => String::new(),
            Kind::Text { .. } => value.to_owned(),
        }
    }

    /// The value the switch's text `env` stands for; the text itself where
    /// it is none of this setting's.
    pub fn from_env(&self, env: &str) -> String {
        let env = env.trim();
        let known = match self.kind {
            Kind::Toggle { on, off } => {
                if env == on {
                    Some("on".to_owned())
                } else if env == off {
                    Some("off".to_owned())
                } else {
                    None
                }
            }
            Kind::Choice(names) => names
                .iter()
                .find(|(_, e)| e.eq_ignore_ascii_case(env))
                .map(|(name, _)| (*name).to_owned())
                .or_else(|| self.alias(env)),
            Kind::Number { .. } | Kind::Text { .. } => self.normalise(env),
        };
        known.unwrap_or_else(|| env.to_owned())
    }

    /// The value one step up (`up`) or down from `value`; names go round.
    pub fn step(&self, value: &str, up: bool) -> String {
        let round = |names: &[(&str, &str)]| {
            let n = names.len();
            let next = match names.iter().position(|(name, _)| *name == value) {
                Some(at) if up => (at + 1) % n,
                Some(at) => (at + n - 1) % n,
                None => 0,
            };
            names[next].0.to_owned()
        };
        match self.kind {
            Kind::Toggle { .. } => (if value == "on" { "off" } else { "on" }).to_owned(),
            Kind::Choice(names) => round(names),
            Kind::Number { min, max, step, decimals } => {
                let now = number(value).unwrap_or(min);
                let steps = (now / step).round() + if up { 1.0 } else { -1.0 };
                format!("{:.decimals$}", (steps * step).clamp(min, max) + 0.0)
            }
            Kind::Text { other } => (if value == "default" { other } else { "default" }).to_owned(),
        }
    }

    /// The values it takes, for the file's comments.
    pub fn range(&self) -> String {
        match self.kind {
            Kind::Toggle { .. } => "on, off".to_owned(),
            Kind::Choice(names) => names.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", "),
            Kind::Number { min, max, decimals, .. } => format!("{} to {}", short(min, decimals), short(max, decimals)),
            Kind::Text { other } => format!("default, or a file ({other}: in the data folder)"),
        }
    }
}

/// The setting called `key` and its place in [`SETTINGS`].
pub fn find(key: &str) -> Option<(usize, &'static Setting)> {
    SETTINGS.iter().enumerate().find(|(_, s)| s.key == key)
}

/// The file's text, line by line, so that what the user wrote around the
/// values stays when a value is changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    lines: Vec<String>,
}

/// `key` and value of a line that sets one; the value ends at a `#`.
fn assignment(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with(['#', ';']) {
        return None;
    }
    let (key, rest) = line.split_once('=')?;
    let value = rest.split('#').next().unwrap_or("").trim();
    let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
    Some((key.trim(), value.trim()))
}

impl File {
    pub fn parse(text: &str) -> File {
        File { lines: text.lines().map(str::to_owned).collect() }
    }

    /// The value of `key`: its last line's, as written.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines.iter().rev().filter_map(|l| assignment(l)).find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }

    /// Keys with a line that are not in [`SETTINGS`].
    pub fn unknown(&self) -> Vec<&str> {
        self.lines.iter().filter_map(|l| assignment(l)).map(|(k, _)| k).filter(|k| find(&k.to_ascii_lowercase()).is_none()).collect()
    }

    /// Sets `key`: in its last line (a comment after the value stays), else
    /// in place of its commented default, else in a new line at the end.
    pub fn set(&mut self, key: &str, value: &str) {
        let sets = |l: &str| assignment(l).is_some_and(|(k, _)| k.eq_ignore_ascii_case(key));
        if let Some(line) = self.lines.iter_mut().rev().find(|l| sets(l)) {
            let note = line.find('#').map(|at| line[at..].to_owned());
            *line = match note {
                Some(note) => format!("{key} = {value}  {note}"),
                None => format!("{key} = {value}"),
            };
            return;
        }
        let commented = |l: &str| {
            l.trim().strip_prefix('#').is_some_and(|rest| !rest.trim_start().starts_with('#') && sets(rest))
        };
        match self.lines.iter_mut().rev().find(|l| commented(l)) {
            Some(line) => *line = format!("{key} = {value}"),
            None => self.lines.push(format!("{key} = {value}")),
        }
    }

    pub fn text(&self) -> String {
        let mut text = self.lines.join("\n");
        text.push('\n');
        text
    }
}

/// The file as first written: what it is, and every setting with its
/// default as a comment.
pub fn default_text() -> String {
    let mut text = String::from(
        "# Settings of the runtime: performance and graphics.\n\
         #\n\
         # Lines are `key = value`; a `#` starts a comment. Every setting is listed below\n\
         # with its default as a comment: take the `#` off the line and change the value.\n\
         # A line left as a comment follows the build's default.\n\
         #\n\
         # Each key stands for one VICTORY_* switch (named with it). That switch set in the\n\
         # environment wins over this file, and this file over the default.\n\
         #\n\
         # [live]    applies in a running game, within a second of saving the file\n\
         # [restart] applies the next time the game starts\n\
         #\n\
         # In the game, F9 (or View+Menu held on a controller) opens a menu with the same\n\
         # settings; what is changed there is written here.\n",
    );
    let mut section = "";
    for s in SETTINGS {
        if s.section != section {
            section = s.section;
            text.push_str(&format!("\n## {section}\n"));
        }
        let when = if s.live { "live" } else { "restart" };
        text.push_str(&format!("\n# {} [{when}] ({})\n# {}: {}\n# {} = {}\n", s.help, s.env, s.label, s.range(), s.key, s.default));
    }
    text
}

/// A setting as a run has it.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    /// The switch's text where the user set it in the environment: neither
    /// the file nor the menu changes the setting then.
    env: Option<String>,
    /// The value the run started with.
    started: String,
    /// The value now: the file's, or the default.
    current: String,
}

/// Every setting as a run has it, and the file.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    file: File,
    entries: Vec<Entry>,
    /// The file's text was changed by a preset's rules, not by a change
    /// ([`State::take_edited`]).
    edited: bool,
}

/// Why a change was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The switch is set in the environment.
    SetInEnvironment,
    /// Not a value of the setting.
    NoSuchValue,
}

/// The file's value of `s`, or its default; a value that is none is named
/// in `bad`.
fn wanted(file: &File, s: &Setting, bad: &mut Vec<String>) -> String {
    match file.get(s.key) {
        Some(written) => s.normalise(written).unwrap_or_else(|| {
            bad.push(format!("{} = {written}", s.key));
            s.default.to_owned()
        }),
        None => s.default.to_owned(),
    }
}

impl State {
    /// The settings from the file's `text` and the environment `env`, and
    /// the switches to set for them: every setting's whose switch the user
    /// did not set. Also what the file says that means nothing.
    pub fn new(text: &str, env: &dyn Fn(&str) -> Option<String>) -> (State, Vec<(&'static str, String)>, Vec<String>) {
        let file = File::parse(text);
        let defaulted = env(DEFAULTED).unwrap_or_default();
        let defaulted: Vec<&str> = defaulted.split([',', ' ']).filter(|n| !n.is_empty()).collect();
        let mut bad: Vec<String> = file.unknown().iter().map(|k| format!("{k} (no such setting)")).collect();
        let entries = SETTINGS
            .iter()
            .map(|s| {
                let by_user = env(s.env).filter(|_| !defaulted.contains(&s.env));
                let value = wanted(&file, s, &mut bad);
                Entry { env: by_user, started: value.clone(), current: value }
            })
            .collect();
        let mut state = State { file, entries, edited: false };
        state.settle_preset();
        let mut set = Vec::new();
        for (s, e) in SETTINGS.iter().zip(&mut state.entries) {
            e.started.clone_from(&e.current);
            if e.env.is_none() {
                set.push((s.env, s.to_env(&e.current)));
            }
        }
        (state, set, bad)
    }

    /// Whether the file's text was changed by a preset's rules since this
    /// was last asked, as [`State::new`] or [`State::reload`] may: it is to
    /// be written.
    pub fn take_edited(&mut self) -> bool {
        std::mem::take(&mut self.edited)
    }

    /// The file's preset where it covers settings without a line, and
    /// `custom` where a line differs ([`PRESETS`]).
    fn settle_preset(&mut self) {
        let at = preset_at();
        let Some(values) = preset(&self.value(at)) else { return };
        let mut differs = false;
        let mut missing = Vec::new();
        for &(key, value) in values {
            let (i, s) = find(key).expect("a preset names settings");
            if self.locked(i) {
                continue;
            }
            match self.file.get(key).and_then(|written| s.normalise(written)) {
                Some(written) => differs |= written != value,
                None => {
                    value.clone_into(&mut self.entries[i].current);
                    missing.push((key, value));
                }
            }
        }
        if differs && !self.locked(at) {
            for (key, value) in missing {
                self.file.set(key, value);
            }
            self.file.set(PRESET, "custom");
            "custom".clone_into(&mut self.entries[at].current);
            self.edited = true;
        }
    }

    /// Every setting the preset now chosen covers, set to its value.
    fn apply_preset(&mut self) -> bool {
        let Some(values) = preset(&self.value(preset_at())) else { return false };
        let mut any = false;
        for &(key, value) in values {
            let (i, _) = find(key).expect("a preset names settings");
            if !self.locked(i) {
                any |= self.set_one(i, value).expect("a preset's values are values");
            }
        }
        any
    }

    /// The value of setting `index` now, as the menu shows it.
    pub fn value(&self, index: usize) -> String {
        let e = &self.entries[index];
        match &e.env {
            Some(env) => SETTINGS[index].from_env(env),
            None => e.current.clone(),
        }
    }

    /// Whether the environment holds setting `index`.
    pub fn locked(&self, index: usize) -> bool {
        self.entries[index].env.is_some()
    }

    /// Whether setting `index` was changed and waits for the next start.
    pub fn pending(&self, index: usize) -> bool {
        let e = &self.entries[index];
        e.env.is_none() && !SETTINGS[index].live && e.current != e.started
    }

    /// The menu's names of every setting that was changed and waits for
    /// the next start ([`State::pending`]), in the menu's order.
    pub fn pending_labels(&self) -> Vec<&'static str> {
        (0..SETTINGS.len()).filter(|&i| self.pending(i)).map(|i| SETTINGS[i].label).collect()
    }

    /// What the switch `env` is set to now, if it is a setting's: the
    /// user's own text, a live setting's value now, or another's as the
    /// run started with it.
    pub fn var(&self, env: &str) -> Option<String> {
        let index = SETTINGS.iter().position(|s| s.env == env)?;
        let (s, e) = (&SETTINGS[index], &self.entries[index]);
        Some(match &e.env {
            Some(env) => env.clone(),
            None => s.to_env(if s.live { &e.current } else { &e.started }),
        })
    }

    /// Sets setting `index` to `value`, in the file's text too. `Ok(true)`
    /// if anything changed. A preset chosen sets the settings it covers; a
    /// covered setting set to another value than the preset's makes it
    /// `custom` ([`PRESETS`]).
    pub fn change(&mut self, index: usize, value: &str) -> Result<bool, Refused> {
        let at = preset_at();
        let mut any = self.set_one(index, value)?;
        if index == at {
            // (Chosen again: its values again, should any have strayed.)
            any |= self.apply_preset();
        } else if any && !self.locked(at) {
            let key = SETTINGS[index].key;
            let strays = preset(&self.value(at))
                .and_then(|values| values.iter().find(|(k, _)| *k == key))
                .is_some_and(|(_, v)| *v != self.entries[index].current);
            if strays {
                self.set_one(at, "custom")?;
            }
        }
        Ok(any)
    }

    /// Sets setting `index` to `value`, in the file's text too, as it is.
    fn set_one(&mut self, index: usize, value: &str) -> Result<bool, Refused> {
        let s = &SETTINGS[index];
        if self.locked(index) {
            return Err(Refused::SetInEnvironment);
        }
        let value = s.normalise(value).ok_or(Refused::NoSuchValue)?;
        if self.entries[index].current == value {
            return Ok(false);
        }
        self.file.set(s.key, &value);
        self.entries[index].current = value;
        Ok(true)
    }

    /// Takes the file's new `text`. Whether a value changed, and what in
    /// the text means nothing.
    /// A preset line that changed is a preset chosen; else the file's
    /// preset is taken as at the start ([`PRESETS`]). Either may change the
    /// text ([`State::take_edited`]).
    pub fn reload(&mut self, text: &str) -> (bool, Vec<String>) {
        let at = preset_at();
        let before: Vec<String> = self.entries.iter().map(|e| e.current.clone()).collect();
        self.file = File::parse(text);
        let mut bad = Vec::new();
        for (s, e) in SETTINGS.iter().zip(&mut self.entries) {
            e.current = wanted(&self.file, s, &mut bad);
        }
        if !self.locked(at) && self.entries[at].current != before[at] {
            self.edited |= self.apply_preset();
        } else {
            self.settle_preset();
        }
        let changed = self.entries.iter().zip(&before).any(|(e, was)| e.env.is_none() && e.current != *was);
        (changed, bad)
    }

    /// The file's text.
    pub fn text(&self) -> String {
        self.file.text()
    }
}

/// The preset setting's place in [`SETTINGS`].
fn preset_at() -> usize {
    find(PRESET).expect("the preset is a setting").0
}

/// The run's settings: the file's path, the state, and the text last read
/// or written.
static STATE: Mutex<Option<(PathBuf, State, String)>> = Mutex::new(None);

/// Counts changes of values in a running title; 0 until [`init`].
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn state() -> std::sync::MutexGuard<'static, Option<(PathBuf, State, String)>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Goes up whenever a value changes (the file was edited, or the menu
/// changed one).
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

fn changed() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    menu::touch();
}

/// Reads `file` (written first, with the defaults as comments, if it is
/// not there), sets the switches of every setting the user did not set in
/// the environment, and starts looking at the file twice a second.
///
/// Call it once, before anything reads a switch and while the process has
/// one thread.
pub fn init(file: &Path) {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let text = default_text();
            match std::fs::write(file, &text) {
                Ok(()) => tracing::info!(file = %file.display(), "settings file written with the defaults"),
                Err(e) => tracing::warn!(file = %file.display(), %e, "settings file not written"),
            }
            text
        }
        Err(e) => {
            tracing::warn!(file = %file.display(), %e, "settings file not read; defaults");
            String::new()
        }
    };
    let (mut new, set, bad) = State::new(&text, &|name| std::env::var(name).ok());
    let text = if new.take_edited() {
        // The preset turned custom: the file says so (lib docs, PRESETS).
        let edited = new.text();
        match std::fs::write(file, &edited) {
            Ok(()) => tracing::info!(file = %file.display(), "settings: preset now custom, its values written"),
            Err(e) => tracing::warn!(file = %file.display(), %e, "settings file not written"),
        }
        edited
    } else {
        text
    };
    for line in bad {
        tracing::warn!(file = %file.display(), "settings: ignored: {line}");
    }
    // Ours count as defaults in a process this one starts (a title that
    // relaunches itself), like a launcher's.
    let mut defaulted: Vec<String> = std::env::var(DEFAULTED)
        .unwrap_or_default()
        .split([',', ' '])
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .collect();
    for (name, value) in &set {
        // SAFETY: the caller's promise: no other thread yet.
        unsafe { std::env::set_var(name, value) };
        if !defaulted.iter().any(|n| n == name) {
            defaulted.push((*name).to_owned());
        }
    }
    // SAFETY: as above.
    unsafe { std::env::set_var(DEFAULTED, defaulted.join(",")) };
    let held: Vec<&str> = SETTINGS.iter().enumerate().filter(|(i, _)| new.locked(*i)).map(|(_, s)| s.env).collect();
    tracing::info!(file = %file.display(), from_file_or_default = set.len(), held_by_environment = ?held, "settings");
    *state() = Some((file.to_owned(), new, text));
    GENERATION.fetch_add(1, Ordering::AcqRel);
    let _ = std::thread::Builder::new().name("victory-settings".into()).spawn(watch);
    test_autorestart();
}

/// Takes the file's text when it is not the text last read or written.
fn watch() {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut guard = state();
        let Some((path, state, last)) = guard.as_mut() else { return };
        let Ok(text) = std::fs::read_to_string(&*path) else { continue };
        if text == *last {
            continue;
        }
        let (any, bad) = state.reload(&text);
        *last = text;
        if state.take_edited() {
            let edited = state.text();
            if let Err(e) = std::fs::write(&*path, &edited) {
                tracing::warn!(file = %path.display(), %e, "settings file not written");
            }
            *last = edited;
        }
        drop(guard);
        for line in bad {
            tracing::warn!("settings: ignored: {line}");
        }
        if any {
            tracing::info!("settings read again from the file");
            changed();
        }
    }
}

/// What the switch `env` is set to: a setting's value now, else the
/// environment's.
pub fn var(env: &str) -> Option<String> {
    let set = state().as_ref().and_then(|(_, state, _)| state.var(env));
    set.or_else(|| std::env::var(env).ok())
}

/// Sets setting `index` to `value` and writes the file.
pub fn change(index: usize, value: &str) -> Result<bool, Refused> {
    let mut guard = state();
    let Some((path, state, last)) = guard.as_mut() else { return Ok(false) };
    let any = state.change(index, value)?;
    if any {
        let text = state.text();
        if let Err(e) = std::fs::write(&*path, &text) {
            tracing::warn!(file = %path.display(), %e, "settings file not written");
        }
        *last = text;
        drop(guard);
        tracing::info!(key = SETTINGS[index].key, value, "setting changed");
        changed();
    }
    Ok(any)
}

/// The menu's names of the settings changed in this run that wait for the
/// next start. Empty before [`init`].
pub fn pending_restart() -> Vec<&'static str> {
    state().as_ref().map(|(_, state, _)| state.pending_labels()).unwrap_or_default()
}

/// Whether `auto_restart` is on now.
pub fn auto_restart() -> bool {
    let env = find(AUTO_RESTART).expect("auto_restart is a setting").1.env;
    var(env).is_some_and(|v| v.trim() == "1")
}

/// The data folder: the settings file's. `None` before [`init`].
pub fn folder() -> Option<PathBuf> {
    let guard = state();
    let (path, _, _) = guard.as_ref()?;
    Some(path.parent().unwrap_or(Path::new(".")).to_owned())
}

/// Where [`RESTART_MARKER`] goes: beside the settings file. `None` before
/// [`init`].
pub fn restart_marker() -> Option<PathBuf> {
    let guard = state();
    let (path, _, _) = guard.as_ref()?;
    Some(path.parent().unwrap_or(Path::new(".")).join(RESTART_MARKER))
}

/// `VICTORY_TEST_AUTORESTART=<seconds>`: a test of `auto_restart` without a
/// keyboard. That many seconds into the run the menu opens,
/// `game_sun_shadows` is set to `low` (a restart setting; `game_trees`, used
/// before, is live now) and the menu closes, as F9 would.
/// A run that already starts with `low` changes nothing, so the restarted
/// game stays up.
fn test_autorestart() {
    let Some(secs) = std::env::var("VICTORY_TEST_AUTORESTART").ok().and_then(|v| v.trim().parse::<u64>().ok()) else {
        return;
    };
    let _ = std::thread::Builder::new().name("victory-test-autorestart".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(secs));
        let (index, setting) = find("game_sun_shadows").expect("a setting");
        debug_assert!(!setting.live, "the test needs a restart setting");
        tracing::info!(secs, auto_restart = auto_restart(), "test: auto restart: the menu opens, game_sun_shadows = low");
        menu::key(menu::Key::Toggle);
        let _ = change(index, "low");
        std::thread::sleep(std::time::Duration::from_millis(500));
        if menu::is_open() {
            menu::key(menu::Key::Toggle);
        }
    });
}

/// Every setting for the menu: value, whether the environment holds it,
/// and whether its change waits for a restart. Empty before [`init`].
pub fn snapshot() -> Vec<(String, bool, bool)> {
    match state().as_ref() {
        Some((_, state, _)) => (0..SETTINGS.len()).map(|i| (state.value(i), state.locked(i), state.pending(i))).collect(),
        None => Vec::new(),
    }
}

/// A number worked out from a switch, worked out again when a setting
/// changes: for code that asks often. Without [`init`] it is worked out
/// once.
pub struct Cached {
    /// The generation it was worked out at, plus one (0: never).
    seen: AtomicU64,
    value: AtomicU64,
}

impl Cached {
    pub const fn new() -> Self {
        Cached { seen: AtomicU64::new(0), value: AtomicU64::new(0) }
    }

    /// `parse` of what the switch `env` is set to ([`var`]).
    pub fn get(&self, env: &str, parse: impl Fn(Option<&str>) -> u64) -> u64 {
        let now = generation() + 1;
        if self.seen.load(Ordering::Acquire) != now {
            self.value.store(parse(var(env).as_deref()), Ordering::Release);
            self.seen.store(now, Ordering::Release);
        }
        self.value.load(Ordering::Acquire)
    }
}

impl Default for Cached {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| vars.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned())
    }

    fn set_of<'a>(set: &'a [(&'static str, String)], name: &str) -> Option<&'a str> {
        set.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    fn index(key: &str) -> usize {
        find(key).unwrap().0
    }

    #[test]
    fn keys_and_switches_are_each_named_once_and_defaults_are_values() {
        for (i, s) in SETTINGS.iter().enumerate() {
            assert_eq!(s.normalise(s.default).as_deref(), Some(s.default), "{}", s.key);
            assert!(s.key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{}", s.key);
            assert!(s.env.starts_with("VICTORY_"));
            assert!(s.help.len() <= 86, "{}: help of {} letters", s.key, s.help.len());
            for other in &SETTINGS[i + 1..] {
                assert_ne!(s.key, other.key);
                assert_ne!(s.env, other.env);
            }
        }
    }

    #[test]
    fn lines_are_keys_and_values_with_comments() {
        let file = File::parse(
            "# a comment\n\n  ambient_level = 0.8   # brighter\n; another\nhud=off\nUpscaler = \"fsr1\"\n\
             # pipeline_wait_ms = 500\nhud = on\nnot a line\n",
        );
        assert_eq!(file.get("ambient_level"), Some("0.8"));
        assert_eq!(file.get("hud"), Some("on"), "the last line counts");
        assert_eq!(file.get("upscaler"), Some("fsr1"));
        assert_eq!(file.get("pipeline_wait_ms"), None, "a commented line sets nothing");
        assert_eq!(file.get("fullscreen"), None);
        assert!(file.unknown().is_empty());
        assert_eq!(File::parse("fps_cap = 30\nhud = on\n").unknown(), ["fps_cap"]);
    }

    #[test]
    fn values_are_checked_and_written_one_way() {
        let of = |key: &str, text: &str| find(key).unwrap().1.normalise(text);
        assert_eq!(of("hud", "ON").as_deref(), Some("on"));
        assert_eq!(of("hud", "false").as_deref(), Some("off"));
        assert_eq!(of("hud", "maybe"), None);
        assert_eq!(of("ambient_level", "0.8").as_deref(), Some("0.80"));
        assert_eq!(of("ambient_level", "7").as_deref(), Some("2.00"), "held to the range");
        assert_eq!(of("ambient_level", "-1").as_deref(), Some("0.00"));
        assert_eq!(of("ambient_level", "bright"), None);
        assert_eq!(of("ambient_level", "NaN"), None);
        assert_eq!(of("pipeline_wait_ms", "500").as_deref(), Some("500"));
        assert_eq!(of("display_mode", "1920X1080").as_deref(), Some("1920x1080"));
        assert_eq!(of("display_mode", "800x600"), None);
    }

    #[test]
    fn values_map_to_the_switches_text_and_back() {
        let s = |key: &str| find(key).unwrap().1;
        assert_eq!(s("unified_memory").to_env("auto"), "auto");
        assert_eq!(s("unified_memory").to_env("on"), "2");
        assert_eq!(s("unified_memory").to_env("off"), "0");
        assert_eq!(s("unified_memory").from_env("2"), "on");
        assert_eq!(s("unified_memory").from_env("auto"), "auto");
        assert_eq!(s("unified_memory").from_env("1"), "on", "the toggle's old spelling");
        assert_eq!(s("unified_memory").from_env("3"), "3", "not one of ours: shown as it is");
        assert_eq!(s("unified_memory").normalise("TRUE").as_deref(), Some("on"));
        assert_eq!(s("unified_memory").normalise("0").as_deref(), Some("off"));
        assert_eq!(s("unified_memory").default, "auto");
        assert_eq!(s("ambient_level").to_env("0.60"), "0.6");
        assert_eq!(s("ambient_level").to_env("0.00"), "0", "the switch's own word for off");
        assert_eq!(s("ambient_level").to_env("2.00"), "2");
        assert_eq!(s("pipeline_wait_ms").to_env("2000"), "2000");
        assert_eq!(s("ambient_level").from_env("off"), "off");
        assert_eq!(s("ray_tracing").from_env("1"), "on");
    }

    #[test]
    fn earlier_values_of_a_setting_still_read() {
        let s = find("frame_generation").unwrap().1;
        assert_eq!(s.normalise("on").as_deref(), Some("2x"));
        assert_eq!(s.normalise("OFF").as_deref(), Some("none"));
        assert_eq!(s.normalise("3X").as_deref(), Some("2x"), "3x and 4x read as 2x");
        assert_eq!(s.normalise("4x").as_deref(), Some("2x"));
        assert_eq!(s.normalise("5x"), None);
        assert_eq!(s.from_env("1"), "2x", "the toggle's switch");
        assert_eq!(s.from_env("0"), "none");
        assert_eq!(s.to_env("2x"), "2x");
        for (key, _, now) in ALIASES {
            let (_, s) = find(key).unwrap();
            assert_eq!(s.normalise(now).as_deref(), Some(*now), "{key}");
        }
    }

    #[test]
    fn steps_stay_in_range_and_names_go_round() {
        let s = |key: &str| find(key).unwrap().1;
        assert_eq!(s("ambient_level").step("0.60", true), "0.65");
        assert_eq!(s("ambient_level").step("0.60", false), "0.55");
        assert_eq!(s("ambient_level").step("2.00", true), "2.00");
        assert_eq!(s("ambient_level").step("0.00", false), "0.00");
        assert_eq!(s("ambient_level").step("0.62", true), "0.65", "onto the steps");
        assert_eq!(s("pipeline_wait_ms").step("2000", false), "1750");
        assert_eq!(s("hud").step("on", true), "off");
        assert_eq!(s("hud").step("off", false), "on");
        assert_eq!(s("display_mode").step("1920x1080", true), "1600x900");
        assert_eq!(s("display_mode").step("1280x720", true), "3840x2160");
        assert_eq!(s("display_mode").step("3840x2160", false), "1280x720");
    }

    #[test]
    fn the_environment_beats_the_file_and_the_file_the_default() {
        let text = "ambient_level = 0.9\npipeline_wait_ms = 500\nunified_memory = off\n";
        let vars = [("VICTORY_AMBIENT", "0.3"), ("VICTORY_UMA", "2")];
        let (state, set, bad) = State::new(text, &env(&vars));
        assert!(bad.is_empty());
        // the environment's: left alone, shown, and not ours to set
        assert_eq!(state.value(index("ambient_level")), "0.30");
        assert!(state.locked(index("ambient_level")));
        assert_eq!(set_of(&set, "VICTORY_AMBIENT"), None);
        assert_eq!(state.value(index("unified_memory")), "on");
        assert_eq!(set_of(&set, "VICTORY_UMA"), None);
        // the file's
        assert_eq!(state.value(index("pipeline_wait_ms")), "500");
        assert_eq!(set_of(&set, "VICTORY_PIPELINE_WAIT_MS"), Some("500"));
        // the default
        assert_eq!(state.value(index("texture_no_wait")), "on");
        assert_eq!(set_of(&set, "VICTORY_TEXTURE_NO_WAIT"), Some("1"));
        assert_eq!(set_of(&set, "VICTORY_BVH_BUILDER"), Some("1"));
        assert_eq!(set.len(), SETTINGS.len() - 2);
    }

    #[test]
    fn a_launchers_defaults_do_not_count_as_the_users() {
        let text = "pipeline_wait_ms = 500\nunified_memory = off\n";
        let vars = [
            ("VICTORY_PIPELINE_WAIT_MS", "2000"),
            ("VICTORY_UMA", "2"),
            ("VICTORY_TEXTURE_NO_WAIT", "0"),
            (DEFAULTED, "VICTORY_PIPELINE_WAIT_MS,VICTORY_UMA VICTORY_CARD_BUFFERS"),
        ];
        let (state, set, _) = State::new(text, &env(&vars));
        assert!(!state.locked(index("pipeline_wait_ms")));
        assert_eq!(set_of(&set, "VICTORY_PIPELINE_WAIT_MS"), Some("500"));
        assert_eq!(set_of(&set, "VICTORY_UMA"), Some("0"));
        // set by the user, and not in the list
        assert!(state.locked(index("texture_no_wait")));
        assert_eq!(state.value(index("texture_no_wait")), "off");
        assert_eq!(set_of(&set, "VICTORY_TEXTURE_NO_WAIT"), None);
    }

    #[test]
    fn what_means_nothing_is_named_and_the_default_stands() {
        let (state, set, bad) = State::new("ambient_level = bright\nfps_cap = 30\n", &env(&[]));
        assert_eq!(bad, ["fps_cap (no such setting)", "ambient_level = bright"]);
        assert_eq!(state.value(index("ambient_level")), "0.30");
        assert_eq!(set_of(&set, "VICTORY_AMBIENT"), Some("0.3"));
    }

    #[test]
    fn a_change_is_live_or_waits_and_lands_in_the_file() {
        let (mut state, _, _) = State::new(&default_text(), &env(&[("VICTORY_HUD", "0")]));
        let (level, uma, hud) = (index("ambient_level"), index("unified_memory"), index("hud"));
        assert_eq!(state.change(level, "0.9"), Ok(true));
        assert_eq!(state.change(level, "0.90"), Ok(false));
        assert_eq!(state.var("VICTORY_AMBIENT").as_deref(), Some("0.9"), "live: the new value");
        assert!(!state.pending(level));
        assert_eq!(state.change(uma, "off"), Ok(true));
        assert_eq!(state.var("VICTORY_UMA").as_deref(), Some("auto"), "not live: as the run started");
        assert!(state.pending(uma));
        assert_eq!(state.value(uma), "off");
        assert_eq!(state.change(hud, "on"), Err(Refused::SetInEnvironment));
        assert_eq!(state.var("VICTORY_HUD").as_deref(), Some("0"));
        assert_eq!(state.change(level, "bright"), Err(Refused::NoSuchValue));
        assert_eq!(state.var("VICTORY_NOT_A_SETTING"), None);
        // the file: the commented defaults gave way to the two lines
        let text = state.text();
        let file = File::parse(&text);
        assert_eq!(file.get("ambient_level"), Some("0.90"));
        assert_eq!(file.get("unified_memory"), Some("off"));
        assert_eq!(file.get("hud"), None);
        assert_eq!(text.lines().count(), default_text().lines().count());
        // and a run that starts with it has them
        let (next, set, bad) = State::new(&text, &env(&[]));
        assert!(bad.is_empty());
        assert_eq!(next.value(uma), "off");
        assert!(!next.pending(uma));
        assert_eq!(set_of(&set, "VICTORY_UMA"), Some("0"));
    }

    #[test]
    fn pending_restart_settings_are_detected() {
        let (mut state, _, _) = State::new(&default_text(), &env(&[("VICTORY_UPSCALE_MODE", "quality")]));
        assert!(state.pending_labels().is_empty(), "nothing changed yet");
        state.change(index("ambient_level"), "0.9").unwrap();
        state.change(index(AUTO_RESTART), "on").unwrap();
        assert!(state.pending_labels().is_empty(), "live changes wait for nothing");
        assert_eq!(state.var("VICTORY_AUTO_RESTART").as_deref(), Some("1"), "auto_restart is live");
        state.change(index("game_sun_shadows"), "low").unwrap();
        state.change(index("ray_tracing"), "off").unwrap();
        assert_eq!(state.change(index("upscale_mode"), "performance"), Err(Refused::SetInEnvironment));
        assert_eq!(state.pending_labels(), ["Ray tracing builder", "Sun shadow quality"], "in the menu's order");
        state.change(index("game_sun_shadows"), "game").unwrap();
        assert_eq!(state.pending_labels(), ["Ray tracing builder"], "changed back: nothing to restart for");
        // the restarted run starts with them: nothing waits
        let (next, _, _) = State::new(&state.text(), &env(&[]));
        assert!(next.pending_labels().is_empty());
        assert_eq!(next.value(index("ray_tracing")), "off");
    }

    #[test]
    fn an_edited_file_is_taken_while_running() {
        let (mut state, _, _) = State::new("ambient_level = 0.5\n", &env(&[("VICTORY_SHARPNESS", "0.2")]));
        assert_eq!(state.reload("ambient_level = 0.5\n# nothing new\n"), (false, vec![]));
        let (any, bad) = state.reload("ambient_level = 1.2\nsharpness = 1\nray_tracing = off\nhud = perhaps\n");
        assert!(any);
        assert_eq!(bad, ["hud = perhaps"]);
        assert_eq!(state.var("VICTORY_AMBIENT").as_deref(), Some("1.2"));
        assert_eq!(state.var("VICTORY_SHARPNESS").as_deref(), Some("0.2"), "the environment's still");
        assert_eq!(state.var("VICTORY_BVH_BUILDER").as_deref(), Some("1"));
        assert!(state.pending(index("ray_tracing")));
        // a line taken out again: the default
        assert!(state.reload("").0);
        assert_eq!(state.var("VICTORY_AMBIENT").as_deref(), Some("0.3"));
        assert!(!state.pending(index("ray_tracing")));
    }

    #[test]
    fn a_changed_line_keeps_its_comment_and_its_place() {
        let mut file = File::parse("# top\nhud = on  # the caption\n# fullscreen = off\n## fullscreen = never\n");
        file.set("hud", "off");
        file.set("fullscreen", "on");
        file.set("ambient_level", "0.70");
        assert_eq!(
            file.text(),
            "# top\nhud = off  # the caption\nfullscreen = on\n## fullscreen = never\nambient_level = 0.70\n"
        );
    }

    #[test]
    fn the_first_file_sets_nothing_and_names_every_setting() {
        let text = default_text();
        let file = File::parse(&text);
        for s in SETTINGS {
            assert_eq!(file.get(s.key), None, "{}", s.key);
            assert!(text.contains(&format!("\n# {} = {}\n", s.key, s.default)), "{}", s.key);
            assert!(text.contains(s.env));
        }
        assert!(file.unknown().is_empty());
        assert!(text.lines().all(|l| l.len() <= 130));
    }

    #[test]
    fn a_text_setting_takes_a_path_or_default() {
        let (_, s) = find("mouse_bindings").unwrap();
        assert_eq!(s.normalise("  ").as_deref(), Some("default"));
        assert_eq!(s.normalise("Default").as_deref(), Some("default"));
        assert_eq!(s.normalise(r"C:\Users\me\keys.ini").as_deref(), Some(r"C:\Users\me\keys.ini"));
        assert_eq!(s.to_env("default"), "");
        assert_eq!(s.to_env("bindings.ini"), "bindings.ini");
        assert_eq!(s.from_env(""), "default");
        assert_eq!(s.from_env("my keys.ini"), "my keys.ini");
        // the menu turns it between the built-in keys and the data folder's file
        assert_eq!(s.step("default", true), "bindings.ini");
        assert_eq!(s.step("bindings.ini", false), "default");
        assert_eq!(s.step(r"D:\x.ini", true), "default");
        // through the file and back
        let (state, set, bad) = State::new("mouse_bindings = \"my keys.ini\"\n", &|_| None);
        assert!(bad.is_empty());
        assert!(set.iter().any(|(env, v)| *env == "VICTORY_MNK_BINDINGS" && v == "my keys.ini"));
        assert_eq!(state.value(index("mouse_bindings")), "my keys.ini");
    }

    #[test]
    fn the_documentation_lists_every_setting_as_it_is() {
        let doc = include_str!("../../../docs/settings.md");
        for s in SETTINGS {
            let row = doc.lines().find(|l| l.starts_with(&format!("| `{}` |", s.key)));
            let row = row.unwrap_or_else(|| panic!("{} is not in docs/settings.md", s.key));
            let cells: Vec<&str> = row.split('|').map(str::trim).collect();
            assert!(cells[2].contains(s.env), "{row}");
            assert_eq!(cells[4], s.default, "{row}");
            assert_eq!(cells[5], if s.live { "live" } else { "restart" }, "{row}");
        }
    }

    fn values_of(state: &State, values: &[(&str, &str)]) -> Vec<(String, String)> {
        values.iter().map(|(k, _)| ((*k).to_owned(), state.value(index(k)))).collect()
    }

    fn wanted_of(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn presets_name_settings_and_their_values_and_cover_the_same_ones() {
        assert_eq!(SETTINGS[0].key, PRESET, "first in the menu");
        let (_, p) = find(PRESET).unwrap();
        for (name, values) in PRESETS {
            assert_eq!(p.normalise(name).as_deref(), Some(*name), "{name} is a value of the preset");
            for (key, value) in *values {
                let (_, s) = find(key).unwrap_or_else(|| panic!("{name}: no setting {key}"));
                assert_ne!(*key, PRESET);
                assert_eq!(s.normalise(value).as_deref(), Some(*value), "{name}: {key} = {value}");
            }
            let keys: Vec<&str> = values.iter().map(|(k, _)| *k).collect();
            let balanced: Vec<&str> = BALANCED.iter().map(|(k, _)| *k).collect();
            assert_eq!(keys, balanced, "{name} covers what balanced does");
        }
        assert_eq!(preset("custom"), None);
        assert_eq!(p.default, "custom");
    }

    #[test]
    fn no_preset_touches_ray_tracing() {
        for (name, values) in PRESETS {
            for (key, _) in *values {
                assert!(*key != "ray_tracing" && *key != "game_rt_quality", "{name} covers {key}");
            }
        }
        let text = "game_rt_quality = medium\nray_tracing = on\n";
        let (mut state, _, _) = State::new(text, &env(&[]));
        for name in ["performance", "balanced", "performance", "custom"] {
            state.change(index(PRESET), name).unwrap();
            assert_eq!(state.value(index("game_rt_quality")), "medium", "{name}");
            assert_eq!(state.value(index("ray_tracing")), "on", "{name}");
        }
        let (state, _, _) = State::new("preset = performance\ngame_rt_quality = high\n", &env(&[]));
        assert_eq!(state.value(index(PRESET)), "performance", "RT is no part of it");
        assert_eq!(state.value(index("game_rt_quality")), "high");
    }

    #[test]
    fn picking_performance_sets_every_value_live_or_at_the_next_start() {
        let (mut state, _, _) = State::new(&default_text(), &env(&[]));
        assert_eq!(state.value(index(PRESET)), "custom", "nothing changes for who never picks one");
        assert_eq!(state.change(index(PRESET), "performance"), Ok(true));
        assert_eq!(state.value(index(PRESET)), "performance");
        assert_eq!(values_of(&state, PERFORMANCE), wanted_of(PERFORMANCE));
        assert!(state.pending(index("render_scale")) && !state.pending(index("game_trees")));
        assert!(!state.pending(index("render_resolution")), "the same as before");
        assert!(!state.pending(index(PRESET)));
        assert_eq!(state.var("VICTORY_RENDER_SCALE").as_deref(), Some("1.0"), "restart: as the run started");
        assert_eq!(state.change(index(PRESET), "performance"), Ok(false));
        // the file has them, and a run that starts with it too, still performance
        let text = state.text();
        let file = File::parse(&text);
        assert_eq!(file.get(PRESET), Some("performance"));
        assert_eq!(file.get("game_sun_shadows"), Some("medium"));
        let (mut next, set, bad) = State::new(&text, &env(&[]));
        assert!(bad.is_empty() && !next.take_edited());
        assert_eq!(next.value(index(PRESET)), "performance");
        assert_eq!(values_of(&next, PERFORMANCE), wanted_of(PERFORMANCE));
        assert_eq!(set_of(&set, "VICTORY_GAME_SUN_SHADOWS"), Some("Medium"));
        assert!(!next.pending(index("render_scale")));
    }

    #[test]
    fn a_covered_setting_changed_away_from_the_preset_makes_it_custom() {
        let (mut state, _, _) = State::new("", &env(&[("VICTORY_GAME_VRS", "on")]));
        state.change(index(PRESET), "performance").unwrap();
        assert_eq!(state.value(index("game_vrs")), "on", "held by the environment: left alone");
        assert_eq!(state.change(index("hud"), "off"), Ok(true));
        assert_eq!(state.value(index(PRESET)), "performance", "not covered");
        assert_eq!(state.change(index("game_trees"), "low"), Ok(false));
        assert_eq!(state.value(index(PRESET)), "performance");
        assert_eq!(state.change(index("game_trees"), "high"), Ok(true));
        assert_eq!(state.value(index(PRESET)), "custom");
        assert_eq!(File::parse(&state.text()).get(PRESET), Some("custom"));
        assert_eq!(state.value(index("level_of_detail")), "0.40", "the others stay");
        // and back to the preset's value: still custom (a preset is chosen, not guessed)
        state.change(index("game_trees"), "low").unwrap();
        assert_eq!(state.value(index(PRESET)), "custom");
    }

    #[test]
    fn balanced_restores_the_defaults() {
        for (key, value) in BALANCED {
            assert_eq!(find(key).unwrap().1.default, *value, "{key}");
        }
        let (mut state, _, _) = State::new("frame_generation = 2x\ngame_anisotropic = 16\n", &env(&[]));
        state.change(index(PRESET), "performance").unwrap();
        assert_eq!(state.change(index(PRESET), "balanced"), Ok(true));
        assert_eq!(values_of(&state, BALANCED), wanted_of(BALANCED));
        assert_eq!(state.value(index("frame_generation")), "2x", "frame generation is not a preset's");
        assert!(!state.pending(index("game_trees")) && !state.pending(index("render_scale")));
        let (next, _, _) = State::new(&state.text(), &env(&[]));
        assert_eq!(next.value(index(PRESET)), "balanced");
    }

    #[test]
    fn a_file_with_a_preset_starts_with_its_values_and_its_own_lines_win() {
        let (mut state, set, bad) = State::new("preset = performance\n", &env(&[]));
        assert!(bad.is_empty());
        assert!(!state.take_edited(), "the file stays as it is");
        assert_eq!(state.value(index(PRESET)), "performance");
        assert_eq!(values_of(&state, PERFORMANCE), wanted_of(PERFORMANCE));
        assert!(!state.pending(index("render_scale")), "the run starts with them");
        assert_eq!(set_of(&set, "VICTORY_RENDER_SCALE"), Some("0.75"));
        assert_eq!(set_of(&set, "VICTORY_GAME_TREES"), Some("Low"));
        assert_eq!(state.var("VICTORY_LOD_LEVEL").as_deref(), Some("0.4"));
        // a line with the preset's own value: still performance
        let (state, _, _) = State::new("preset = performance\ngame_trees = LOW\n", &env(&[]));
        assert_eq!(state.value(index(PRESET)), "performance");
        // a line with another: it wins, custom, and the file says what runs
        let (mut state, set, _) = State::new("preset = performance\ngame_trees = high\n", &env(&[]));
        assert_eq!(state.value(index(PRESET)), "custom");
        assert_eq!(state.value(index("game_trees")), "high");
        assert_eq!(state.value(index("level_of_detail")), "0.40", "the rest from the preset");
        assert_eq!(set_of(&set, "VICTORY_GAME_TREES"), Some("High"));
        assert!(state.take_edited() && !state.take_edited());
        let file = File::parse(&state.text());
        assert_eq!(file.get(PRESET), Some("custom"));
        assert_eq!(file.get("level_of_detail"), Some("0.40"));
        assert_eq!(file.get("game_trees"), Some("high"));
        let (again, _, _) = State::new(&state.text(), &env(&[]));
        assert_eq!(values_of(&again, PERFORMANCE)[..4], values_of(&state, PERFORMANCE)[..4]);
        assert_eq!(again.value(index("game_trees")), "high");
        // a switch in the environment holds its setting and leaves the preset be
        let (state, set, _) = State::new("preset = performance\n", &env(&[("VICTORY_GAME_TREES", "High")]));
        assert_eq!(state.value(index(PRESET)), "performance");
        assert_eq!(state.value(index("game_trees")), "high");
        assert_eq!(set_of(&set, "VICTORY_GAME_TREES"), None);
        // a preset held by the environment: fills, never custom
        let vars = [("VICTORY_PRESET", "performance")];
        let (mut state, _, _) = State::new("game_trees = high\n", &env(&vars));
        assert!(!state.take_edited());
        assert_eq!(state.value(index(PRESET)), "performance");
        assert_eq!(state.value(index("game_trees")), "high");
        assert_eq!(state.value(index("render_scale")), "0.75");
    }

    #[test]
    fn a_preset_chosen_in_the_file_while_running_applies() {
        let (mut state, _, _) = State::new("game_trees = high\n", &env(&[]));
        let (any, bad) = state.reload("preset = performance\ngame_trees = high\n");
        assert!(any && bad.is_empty());
        assert_eq!(state.value(index(PRESET)), "performance");
        assert_eq!(values_of(&state, PERFORMANCE), wanted_of(PERFORMANCE));
        assert!(!state.pending(index("game_trees")), "live");
        assert!(state.take_edited());
        assert_eq!(File::parse(&state.text()).get("game_trees"), Some("low"));
        // the same preset, a covered line edited: custom
        let text = state.text().replace("level_of_detail = 0.40", "level_of_detail = 1.00");
        assert!(state.reload(&text).0);
        assert_eq!(state.value(index(PRESET)), "custom");
        assert_eq!(state.value(index("level_of_detail")), "1.00");
        assert!(state.take_edited());
    }

    /// The one test that touches the process's own environment and file
    /// system: `init` end to end.
    #[test]
    fn a_run_writes_the_file_sets_the_switches_and_follows_the_menu() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        // SAFETY: no other test reads or writes these variables.
        unsafe {
            std::env::set_var("VICTORY_SHARPNESS", "0.25");
            std::env::set_var("VICTORY_PIPELINE_WAIT_MS", "2000");
            std::env::set_var(DEFAULTED, "VICTORY_PIPELINE_WAIT_MS");
        }
        std::fs::write(&file, "pipeline_wait_ms = 750\n").unwrap();
        init(&file);
        assert_eq!(std::env::var("VICTORY_PIPELINE_WAIT_MS").as_deref(), Ok("750"), "the file over a launcher's default");
        assert_eq!(std::env::var("VICTORY_SHARPNESS").as_deref(), Ok("0.25"), "the user's stays");
        assert_eq!(std::env::var("VICTORY_AMBIENT").as_deref(), Ok("0.3"), "a default");
        let defaulted = std::env::var(DEFAULTED).unwrap();
        assert!(defaulted.contains("VICTORY_AMBIENT,") && !defaulted.contains("VICTORY_SHARPNESS"));
        let wait = Cached::new();
        let ms = |v: Option<&str>| v.and_then(|v| v.parse().ok()).unwrap_or(0);
        assert_eq!(wait.get("VICTORY_PIPELINE_WAIT_MS", ms), 750);
        let before = generation();
        assert_eq!(change(index("pipeline_wait_ms"), "1000"), Ok(true));
        assert!(generation() > before);
        assert_eq!(wait.get("VICTORY_PIPELINE_WAIT_MS", ms), 1000);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "pipeline_wait_ms = 1000\n");
        assert_eq!(change(index("sharpness"), "1"), Err(Refused::SetInEnvironment));
        // edited by hand: taken within a second
        std::fs::write(&file, "pipeline_wait_ms = 250\nambient_level = 1\n").unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while var("VICTORY_AMBIENT").as_deref() != Some("1") && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(var("VICTORY_AMBIENT").as_deref(), Some("1"));
        assert_eq!(wait.get("VICTORY_PIPELINE_WAIT_MS", ms), 250);
        let shown = snapshot();
        assert_eq!(shown[index("pipeline_wait_ms")], ("250".to_owned(), false, false));
        assert_eq!(shown[index("sharpness")], ("0.25".to_owned(), true, false));
    }
}
