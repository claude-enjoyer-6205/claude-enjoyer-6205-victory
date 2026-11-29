# VIctory (AMD and Linux fork)

A fork of [VIctory](https://github.com/Marvisak/VIctory), a Rust Direct3D 12
runtime that runs the Xbox Series build of GTA VI on a PC from files you
supply. This fork's focus is **AMD graphics on Linux under Proton**
(vkd3d-proton and Mesa RADV). It also builds and runs on Windows.

**This repository contains no game files, code or assets.** You need your
own dump of your own copy of the game. The project is not affiliated with or
endorsed by the game's developer or publisher, nor by upstream VIctory.

## Status

Developed and measured on one machine: an AMD APU with unified memory, under
Linux with a recent GE-Proton. The Series S profile at 1080p output is what
is tested.

| | |
|---|---|
| The fixed test scene (city, night sky on), v2.0 | about 34 ms a frame (29 frames a second) rendered, without frame generation, with driver-mapped unified memory |
| The same scene, v1.0 | about 43 ms a frame (23 frames a second) |
| With 2x frame generation | not measured again for v2.0 (v1.0 showed about 36 frames a second from 20 to 22 rendered in a heavier scene); pacing still jitters ([known issues](#known-issues)) |
| Windows | builds and runs; less tested than Linux |
| Other cards (NVIDIA, Intel, discrete AMD) | not tested by this fork |

It is playable in the sense of "you can walk and drive around", not smooth.
Expect hitches while the world streams in, a long first start while shaders
and pipelines are made, and bugs.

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

Known issue: on **Windows with an RX 9070** (native Direct3D 12), v2.0
reportedly faults on the first gameplay frame. It is undiagnosed; a DRED
log would help (the diagnostics build with `VICTORY_D3D12_DRED=light`, or
the launcher's Crash report run). The full list is in
[CHANGELOG.md](CHANGELOG.md).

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

- A 64-bit x86 CPU with AVX2.
- A Direct3D 12 graphics card and driver with shader model 6.6 and mesh
  shaders. Under Linux that means a current Mesa (RADV) with vkd3d-proton,
  as shipped in GE-Proton.
- Plenty of memory: the title and the runtime together use tens of GB (the
  base fork recommends 64 GB of RAM), and on an APU the card's memory comes
  out of the same RAM.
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

tools/linux/build-radv-unified.sh                # optional, AMD APUs: the patched RADV, once,
                                                 # then unified_memory = on in settings.cfg

tools/linux/play.sh --warm /path/to/your/dump    # once per build, minutes
tools/linux/play.sh /path/to/your/dump
```

Read [docs/linux-proton.md](docs/linux-proton.md) first: the script needs
`umu-run` and a Windows copy of `d3dcompiler_47.dll`, and unified memory
needs the patched driver or the shim built. Coming from v1.0, warm the
shaders again: v2.0 translates them differently.

### VIctory Launcher

The **VIctory Launcher** (`apps/launcher`, new in v3.0) does the above for
you on Windows and Linux: it detects the machine, recommends settings (each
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
| [docs/linux-proton.md](docs/linux-proton.md) | running under Proton; the launcher script; unified memory |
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
