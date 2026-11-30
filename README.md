# VIctory (AMD and Linux fork)

A fork of [VIctory](https://github.com/Marvisak/VIctory), a Rust Direct3D 12
runtime that runs the Xbox Series build of GTA VI on a PC from files you
supply. This fork's focus is **AMD graphics on Linux under Proton**
(vkd3d-proton and Mesa RADV): from v4.0 any AMD card of RDNA 2 or newer,
APU or discrete, with the distribution's own Mesa and a stock GE-Proton.
It also builds and runs on Windows.

**This repository contains no game files, code or assets.** You need your
own dump of your own copy of the game. The project is not affiliated with or
endorsed by the game's developer or publisher, nor by upstream VIctory.

## Status

Developed on one machine, an AMD APU (Strix Halo, RDNA 3.5) under Linux,
and from v4.0 also run on two discrete Radeons (an RX 7900 XTX, RDNA 3,
with a Ryzen 7 7800X3D; an AI PRO R9700, RDNA 4, with a Ryzen 7 9800X3D)
on a stock Linux Mint with a stock Mesa and GE-Proton. The
Series S profile at 1080p output is what is tested. Rendered frames (what
frame generation multiplies), five minutes and more at one fixed scene (a
waterfront in the city at night, a still camera), v4.0:

| Machine | Driver and Proton | A frame |
|---|---|---|
| APU, the development setup | patched RADV (driver-mapped unified memory), GE-Proton with a wineserver patch | 41 ms (24 frames a second) settled, 42.8 ms median over the hold; with 4x frame generation 85 to 100 frames shown a second |
| The same APU, as a public user gets it | the system's Mesa 26.3, stock GE-Proton11-15, `unified_memory = auto` (falls back to copies) | 51 ms settled, 52.7 ms median (19 frames a second); 60.7 ms before the copies' gather |
| Discrete Radeon RX 7900 XTX (RDNA 3, with a Ryzen 7 7800X3D) | Mesa 26.2.3, stock GE-Proton11-15; title memory copied; FSR 3.1 | 50 to 51 ms settled, 54.4 ms median (18 frames a second) over 7 minutes; the card 65 % busy |
| Discrete Radeon AI PRO R9700 (with a Ryzen 7 9800X3D) | Mesa 26.2.3, stock GE-Proton11-15, a new prefix; title memory copied | 49.4 ms median (20 frames a second) on the build before the copies' gather; 41 to 42 ms with it, measured with the development launcher (the release build itself was not run there again) |

| | |
|---|---|
| AMD RDNA 2 cards (RX 6000, Steam Deck) | supported (the same driver paths), but none was run |
| AMD before RDNA 2 (RX 5000 and older) | not supported: no mesh shaders. The launcher says so |
| With 2x frame generation | works on both machines; pacing still jitters when the rendered rate swings. 3x and 4x are new in v4.0 |
| Windows | builds and runs; less tested than Linux |
| NVIDIA, Intel | not tested by this fork |

It is playable in the sense of "you can walk and drive around", not smooth.
Expect hitches while the world streams in, a long first start while shaders
and pipelines are made, and bugs.

## What is new in v4.0

**Any AMD card of RDNA 2 or newer on any mainstream Linux**: no patched
driver, no patched Proton, APUs and discrete cards alike. Run on two
machines (the table above); everything else in this section is checked by
the launcher's rules and their tests, not on hardware.

- **Unified memory only where it works.** It is for AMD APUs with the
  patched RADV built, and `unified_memory = auto` (the default) takes it
  there by itself. An APU on a stock driver falls back to copying title
  memory; a discrete card never takes it, whatever the setting or a
  variable says. The launch script's first line and the launcher's Detected
  list say which way was taken and why
  ([docs/linux-proton.md](docs/linux-proton.md#unified-memory-amd-apus)).
- **The launcher says what is supported** before it starts anything: the
  card's generation (from its id or name), the Vulkan driver and its
  version, and whether the driver has mesh shaders. A card from before
  RDNA 2 (RX 5000, RX 500, Vega), or a Mesa too old for mesh shaders, is
  called not supported in plain words instead of showing an empty world
  ([docs/launcher.md](docs/launcher.md#what-is-supported)); the runtime's
  log says the same.
- **Defaults for discrete cards**: unified memory off, the game sent to the
  discrete card when an APU's graphics sit beside it, FSR 4 on RDNA 4 and
  3.5 and FSR 3.1 on older cards, 1080p rendered, and an expected frame
  time from the one discrete card measured, so frame generation is only
  recommended where the rendered rate carries it.
- **Minimum versions** written down: Mesa 23.0 (RDNA 2), 23.1 (RDNA 3),
  25.0 (RDNA 4); tested on 26.2 and 26.3
  ([docs/linux-proton.md](docs/linux-proton.md#supported-cards-and-drivers)).
- **"Game files damaged or incomplete"**: a read of a game file that fails
  or does not decode is said in the log and in red on the screen, instead
  of a crash somewhere unrelated a moment later.
- **Frame generation 3x and 4x**: AMD's frame generation makes the middle
  frame; frames of ours along the title's motion vectors make the others,
  each picture used only where it shows the pixel's own thing (so no second
  figure beside the player when the camera turns). 1x is gone (it made
  nothing).
- **Discrete cards about 13 % faster** (`VICTORY_CARD_GATHER`, on by
  itself wherever title memory is copied): what shaders wrote comes down
  with the submission that wrote it instead of in a fetch of its own that
  was waited for. Radeon AI PRO R9700: 48 → 41 to 42 ms a frame; an APU
  without unified memory: 55 → 48 ms
  ([docs/discrete-copies.md](docs/discrete-copies.md)).
- **Loading is quicker**: the frame pacer no longer holds loading screens
  (start to the world 40.4 → 35.5 s on the test machine).
- **More presets and game settings.** `original_s` and `original_x` (the
  game's own settings on its Series S and Series X paths), `max_perf` and
  `max_fps` below `ultra_perf`.
  99 more of the game's own settings in the menu ("Game settings
  (advanced)"), and switches for single places where the game lowers
  quality because it is told it is a Series S
  ([docs/settings.md](docs/settings.md#presets)). On a machine bound by
  its processor (the ones tested) presets mostly change the look, not the
  frame time: 36 to 38 ms under every preset here.
- **2x frame generation paced evenly** by the same clock as 3x and 4x
  (spread between shown frames 0.9 ms against 2 to 4 ms).
- **The launcher looks after weak machines**: rules for little memory and
  small cards, a hard minimum it asks about before starting, a
  Safe mode offered after a crash, and a check of your dump against what
  it noted of it at the first good run, on your computer only
  ([docs/launcher.md](docs/launcher.md)).
- **Faces fixed**: characters' faces and arms no longer come out as a pale
  mask or blocks of colour, and they keep their tattoos and make-up
  ([docs/visual-fixes.md](docs/visual-fixes.md)).
- **Presets take effect again**: the level of detail the presets set was
  not reaching the game on this dump; and the menu now asks to restart when
  a restart-only setting was changed.
- **The launcher updates itself** from the public releases (About page;
  SHA-256 verified, the old one kept for rollback; the daily check sends
  nothing about you and can be turned off). v3.x launchers have no updater:
  download v4.0's once by hand
  ([docs/launcher.md](docs/launcher.md#updates)).
- **A driver fault while a pipeline is made no longer ends the run**
  (Windows, `VICTORY_DRIVER_GUARD`): the pipeline is refused, its shaders
  are saved and listed, and later runs skip it until the driver changes.
  Written for the RX 9070 crash inside AMD's `amdxc64.dll`; not yet
  confirmed on such a machine.

Known limits of v4.0:

- **On a discrete card, copies are still much of the frame.** With the
  gather above, about 7 ms of reading back and 10 ms of copying title
  memory to the card remain in a 41 ms frame on the R9700; the card is
  busy 70 % of the time. A faster card helps little; the APU with unified
  memory is as fast as the discrete card for this reason.
- **The Series X path with 4x frame generation is not recommended**: the
  pair is under investigation after a test machine went offline with it.
  The Series S path (`upscale_mode = performance`, the default) is what is
  tested.
- RDNA 2 cards and Valve's own Proton builds were not run.
- 3x and 4x frame generation are new: looked at walking and in camera
  turns on one machine; a thin ragged fringe can show on the leading edge
  of a moving figure. Not looked at: vsync, HDR.

## What is new in v3.0

Measured on the same AMD Strix Halo APU under Linux and Proton, still
camera, release builds. Shaders warmed for v2.0 are still good.

| Change | Switch | Measured |
|---|---|---|
| Presets retuned; `ultra_perf` added | `preset = performance` / `ultra_perf` (live) | 40.5 ms (balanced) → **36.5 ms** (performance, −4 ms) and **about 36 ms** (ultra_perf, −4.5 ms) a frame; draws 5,400 → 4,500 / 4,400 |
| Level of detail down to 0.10, set by the presets | Performance > Level of detail, `VICTORY_LOD_LEVEL` (live) | −3.5 to −4 ms at 0.3; 0.15 a further −0.5 to −0.9 ms against 0.30 |
| Frame pacing: an early present is held to 0.9 of the recent mean | `VICTORY_LINE_PACE` (on; `=0` off, live) | frame-to-frame change 29–31 ms → 6 ms, 10th–90th percentile 17.7–62.6 → 36.1–47.2 ms, mean no worse |
| Audio dropouts on small CPUs fixed | `runtime_nice = auto` (Linux nice 19 for our threads with ≤ 8 logical processors) | 712–754 → 64–102 dropouts a minute on 4 cores / 8 threads, frame time the same |
| FSR 3.1 as an upscaler choice | Display > Upscaler, `upscaler = fsr3.1` (live; `fsr4` stays default) | the upscaling pass 0.74 ms of the card's time against 2.0–2.2 ms (FSR 4), a little softer |

Also new:

- **Game graphics settings that reach the game.** The title ignores its
  settings.xml for graphics on this dump; the runtime now writes 15 of
  those settings in the title's memory, live (sun shadows: restart), and
  the 12 the title never reads are gone from the menu and the presets.
- **Mouse and keyboard** (Controls > `mouse_keyboard`, off by default,
  live), merged with any controller, with a bindings file
  ([docs/controls.md](docs/controls.md)).
- **auto_restart** (off by default): closing the menu with a restart-only
  setting changed restarts the game with it, on Windows and Linux.
- **The VIctory Launcher** (`apps/launcher`): detects the machine,
  recommends settings with reasons, builds, warms and starts the game;
  Steam Deck mode ([docs/launcher.md](docs/launcher.md)).
- **Low-texture choices** for small machines: `game_texture_lod` 0.25,
  `game_mip_bias` 2.0 and 3.0.
- Every number here was taken with `VICTORY_BENCH_STILL=1`, which keeps
  the game's idle camera from starting.

Known issue: on **Windows with an RX 9070** (native Direct3D 12) the run
ends 1.6 s after the start, inside AMD's driver (`amdxc64.dll`, its shader
compiler, while a compute pipeline is made). See v4.0 above. The full list
is in [CHANGELOG.md](CHANGELOG.md).

## What is new in v2.0

Measured on an AMD Strix Halo APU under Linux and Proton (GE-Proton,
vkd3d-proton, RADV) at one fixed scene, 1080p, Series S profile, frame
generation off. With the night sky on, a frame went from about **43 ms
(23 frames a second) to about 34 ms (29 frames a second)**. One machine,
one scene: not a claim for other hardware. Each of these is a default
now, with what it measured by itself:

| Default | What it is | A frame |
|---|---|---|
| Driver-mapped unified memory (opt-in) | Title memory lives in the card driver's own pages, so nothing is copied and no shim is preloaded. Off by default: build the patched RADV with `tools/linux/build-radv-unified.sh`, then put `unified_memory = on` in `settings.cfg` ([docs/unified-memory.md](docs/unified-memory.md)). From lobomfz/VIctory-xmem. | −4.5 ms |
| `VICTORY_INDIRECT_BATCH=2` | Dispatches no longer end a batch of clamped indirect arguments. | −2.7 ms |
| `VICTORY_TEXTURE_ALLOCATION_INFO` | The host's allocation info is asked once per texture description and kept. From lobomfz/VIctory-xmem. | −2.0 ms |
| `VICTORY_MEMCMP_SSE2` (under Wine) | A 16-byte SSE2 `memcmp` in place of Wine's C runtime's, which compares eight bytes at a step. From dfmbrollins's Linux fork. | −1.3 to −2.4 ms |
| `VICTORY_CCD=near` | On a processor with two last-level caches, the list-translating threads go on the cache the title is not on. From LibsMQG's fork. | −1.5 ms |
| `VICTORY_LEGACY_MUL_PLAIN` | The console's legacy multiplies are written as plain multiplies. From nyoothing/VIctory. See [known issues](#known-issues). | −1.2 ms |
| `VICTORY_LINE_QUIET` | A list-translating line is woken only by the recording it waits for. | −1.4 to −3.0 ms |

Also new:

- **Level of detail** (menu: Performance > Level of detail, live): sets
  the game's own level of detail in memory, which settings.xml never
  reached. At 0.3 about −4 ms and 18% fewer draws, with only the far field
  simpler; 1.0 (the default) is the game's own.
- **Glossy glass no longer sparkles** with rainbow or red-orange noise
  (dropped pixels keep running for their 2x2 quad, as on the console; from
  Serph91P).

- **Picture fixes** from Op-lite/victory-scarlett and others: the depth
  plane a draw tests against, stale aliased textures, textures that stayed
  grey, small packed textures, the 64 KiB layouts, grey squares on foliage
  while it streams, flat night lighting. Each is listed with its off
  switch in [docs/visual-fixes.md](docs/visual-fixes.md).
- **A fix for the device loss at world entry with frame generation on**:
  the presenting thread's fence waits check the fence after every wake
  (`VICTORY_FRAME_GEN_FENCE_RECHECK`).
- **`VICTORY_LATE_WAIT=default` means the default**, not off. From
  zocram4cc/victory-linux-perf.
- **Windows** builds and runs the same program (`Play-VIctory.cmd`); the
  unified-memory path is Linux-only and is skipped there by itself.
- **The Linux launch script** (`tools/linux/play.sh`) picks the patched driver by
  itself, reads the settings file for what it has to decide, and rebuilds
  the program when the tree is newer than it.

Opt-ins, off unless you ask:

| | |
|---|---|
| `VICTORY_ALLOC=mimalloc` | mimalloc in place of the process heap, which under Wine is one lock for every thread: about −1 ms a frame |
| `VICTORY_DSTORAGE_CACHE_MB=1536` | DirectStorage's decoded results kept in memory; no change measured standing still, turning the camera not measured. From kroeeee's fork |
| `--profile release-lto` | a build with fat LTO and one codegen unit (`VICTORY_BUILD_PROFILE=release-lto` for the launcher); not measured here. After dfmbrollins's Linux fork |

### Known issues

- `VICTORY_LEGACY_MUL_PLAIN` makes 0 × infinity a NaN where the console's
  rule gives 0. The scenes tested looked the same, but a shader that
  relies on the old rule would show black or bright pixels in scenes not
  tested. `VICTORY_LEGACY_MUL_PLAIN=0` turns it off (the shaders are
  translated again either way).
- The device-loss fix is unproven: the loss was not reproduced before or
  after it. If the device is still lost, keep the log.
- Frame generation still jitters when the rendered frame rate swings.
- On the test machine the package sits at its 65 W power limit at the test
  scene and the card does not reach its top clock; the frame rates above
  are at that limit.
- Driver-mapped unified memory has been run on one machine. Its risks are
  listed in [docs/unified-memory.md](docs/unified-memory.md).

## What this fork adds

Our own findings; work ported from other forks is credited in
[CREDITS.md](CREDITS.md) and listed in [CHANGELOG.md](CHANGELOG.md).

- **The night sky.** It was black. It is drawn when the console's own
  ray-tracing structure builder runs, and with every ray made a miss
  (both on by default) that costs nothing measurable
  ([docs/ray-tracing.md](docs/ray-tracing.md)).
- **Level of detail that reaches the game.** The game ignores the LOD value
  in its settings file; the runtime writes the game's own value in memory
  instead (menu: Performance > Level of detail, live). At 0.3 about 4 ms a
  frame and 18% fewer draws, with only the far field simpler.
- **Direct FSR 3.1 frame generation.** The runtime dispatches AMD's frame
  generation itself, presents from its own thread with a steady clock, and
  can lock presents to whole refreshes
  ([docs/frame-generation.md](docs/frame-generation.md)).
- **Lighting with the structure builder on**: the indirect light is raised
  only where the game's own light is below the scene's average (people lit
  indoors, the night sky and water kept dark), and the reflection holds keep
  running so glossy floors and glass do not glare
  ([docs/visual-fixes.md](docs/visual-fixes.md)).
- **Game settings written where the game reads them.** The title's
  settings.xml reaches none of its graphics fields on this dump; the
  runtime finds the title's live settings and the values its apply derives
  from them, checks them, and writes them as it runs. Which of them the
  title reads at all was measured one by one (15 live, 12 never read).
- **Even frame pacing.** Frames alternated short and long because a
  present whose lists were all translated went out at once; holding an
  early present to 0.9 of the recent mean evens them out at no cost to the
  mean ([docs/performance.md](docs/performance.md), rank 97).
- **Why the sound cut out on small CPUs.** The title's own mixer missed
  its blocks because Windows thread priorities do not reach Linux under
  Wine; lowering our own threads' priority fixes it
  ([docs/audio-dropouts.md](docs/audio-dropouts.md)).
- **The VIctory Launcher**: machine detection, settings recommended with
  reasons, build, warm, launch and restart in one window.
- **A compact performance overlay**, settings in a file and an in-game menu
  ([docs/settings.md](docs/settings.md)).
- **Console API correctness**: the mask of `Wait32BitValueX`, resource
  states and barrier flags the PC runtime accepts, sampler heap limits,
  GameInput and DirectStorage answers.
- **A measured record**: what each change did to the frame, with in-process
  A/B tests paired against the game's own camera loop, dead ends included
  ([docs/performance.md](docs/performance.md)).

## Requirements

- A 64-bit x86 CPU with AVX2. Frames are bound by the processor: 8 fast
  cores or more are what the numbers above come from.
- **An AMD card of RDNA 2 or newer** (Radeon RX 6000, 7000, 9000; Steam
  Deck; Ryzen 6000 and newer graphics), APU or discrete: the game's
  geometry needs mesh shaders at shader model 6.6. RX 5000 and older are
  not supported. NVIDIA and Intel cards with those features may run but
  are not tested by this fork.
- **Linux**: Mesa (RADV) **26.1 or newer recommended** (26.2 and 26.3 are
  tested); the minimum for mesh shaders is 23.0 on RDNA 2, 23.1 on RDNA 3
  and 25.0 on RDNA 4. Proton through
  [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher):
  **GE-Proton** (11-15 tested, unpatched). No patched driver or Proton is
  needed ([docs/linux-proton.md](docs/linux-proton.md)).
- **Memory**: 16 GB at least, 32 GB on an APU (its card shares the RAM).
  The process peaked near 9 GB in a 12 GB test; the base fork recommends
  more, and streaming is smoother with it. A discrete card with **8 GB or
  more** is what to expect to need: the 32 GB card tested had 3 to 10.6 GB
  in use at 1080p (the runtime keeps to the budget the driver gives it, but
  no smaller card was run).
- Your own complete dump of the game (the folder with
  `game_scarlett_master.exe`), outside this repository.
- To build: Rust (the toolchain is pinned in `rust-toolchain.toml`) and
  either the MSVC build tools or `cargo-xwin`.

## Quick start

### Windows

```powershell
cargo build --release --locked -p victory
$env:VICTORY_GAME_DIR  = 'D:\Games\MyDump'
$env:VICTORY_CACHE_DIR = 'D:\Games\victory-cache'    # outside the repository
target\release\victory.exe shaders D:\Games\MyDump\shaders.rpf   # once per build, minutes
.\Play-VIctory.cmd
```

`Play-VIctory.cmd` looks for the dump in `..\Game` if `VICTORY_GAME_DIR` is
not set. Use the same `VICTORY_CACHE_DIR` for warming and for playing, or
the translated shaders are not found.

### Linux

```sh
# build inside a container with cargo-xwin (docs/building.md)
XWIN_ACCEPT_LICENSE=1 cargo xwin build --release -p victory --target x86_64-pc-windows-msvc

tools/linux/build-radv-unified.sh                # optional, AMD APUs only: the patched RADV, once;
                                                 # unified memory is then taken by itself

tools/linux/play.sh --warm /path/to/your/dump    # once per build, minutes
tools/linux/play.sh /path/to/your/dump
```

Read [docs/linux-proton.md](docs/linux-proton.md) first: the script needs
`umu-run` and a Windows copy of `d3dcompiler_47.dll`. Nothing else is
needed on any supported card; on an APU the patched driver is an optional
speed-up. Coming from v1.0, warm the shaders again: v2.0 translates them
differently.

### VIctory Launcher

The **VIctory Launcher** (`apps/launcher`, new in v3.0) does the above for
you on Windows and Linux: it detects the machine, says whether its card and
driver are supported (v4.0), recommends settings (each
with its reason, all changeable), writes `settings.cfg`, builds and warms
`victory.exe` on request, and starts the game (natively on Windows, through
Proton with `tools/linux/play.sh` on Linux), restarting it when asked. It has
a Steam Deck mode (big, controller-driven) and a Logs page that copies a
shareable report with personal paths taken out.

```sh
cargo build --release -p launcher                  # a native build, on Windows or Linux
target/release/victory-launcher                    # the window
target/release/victory-launcher --auto --dry-run   # what it would choose and run
```

See [docs/launcher.md](docs/launcher.md), including how to add it to Steam.

## Documentation

| | |
|---|---|
| [docs/building.md](docs/building.md) | building on Windows and cross-building on Linux; warming shaders |
| [docs/linux-proton.md](docs/linux-proton.md) | running under Proton; supported cards, Mesa and Proton versions; the launch script; unified memory |
| [docs/unified-memory.md](docs/unified-memory.md) | driver-mapped unified memory: building the patched RADV, checking it, risks |
| [docs/visual-fixes.md](docs/visual-fixes.md) | the picture fixes of v1 and v2 and how to turn each off |
| [docs/settings.md](docs/settings.md) | the settings file and the in-game menu |
| [docs/controls.md](docs/controls.md) | mouse and keyboard: the setting, the bindings file |
| [docs/launcher.md](docs/launcher.md) | the VIctory Launcher: what it detects and recommends, Steam |
| [docs/audio-dropouts.md](docs/audio-dropouts.md) | why the sound cut out on small CPUs under Wine, and the fix |
| [docs/frame-generation.md](docs/frame-generation.md) | direct mode, pacing, vsync, the log line |
| [docs/ray-tracing.md](docs/ray-tracing.md) | what the title does with rays, the night sky, the ambient stand-in |
| [docs/performance.md](docs/performance.md) | every change tried, ranked by what it measured |
| [docs/switches.md](docs/switches.md) | every `VICTORY_*` environment switch |
| [docs/architecture.md](docs/architecture.md) | the crates and how a frame goes through them |
| [docs/profiling-the-title.md](docs/profiling-the-title.md) | the built-in profiler and per-pass GPU times |
| [docs/replay.md](docs/replay.md) | recording a frame and replaying it |
| [docs/upscaler-check.md](docs/upscaler-check.md) | testing the FSR libraries without the title |
| [docs/title-memory-backend.md](docs/title-memory-backend.md), [docs/in-place-plan.md](docs/in-place-plan.md) | design notes: title memory read in place |
| [docs/table-cache.md](docs/table-cache.md) | a descriptor-table cache that was measured and not used |
| [docs/findings.md](docs/findings.md) | the base fork's notes from a discrete AMD card |
| [docs/asset-policy.md](docs/asset-policy.md) | rule 1: nothing from the game is ever committed |

## Credits

Almost all of this is other people's work: upstream VIctory and a long line
of forks. See [CREDITS.md](CREDITS.md).

## License

GPL-3.0-or-later, as VIctory. See [LICENSE](LICENSE). The one file that is
not covered is named in [docs/asset-policy.md](docs/asset-policy.md).
