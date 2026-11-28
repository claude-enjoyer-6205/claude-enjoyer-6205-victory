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
| A heavy night scene in the city | about 20 to 22 frames a second rendered, without frame generation |
| The same with 2x frame generation | about 36 frames a second shown |
| The fixed idle scene used for measurements | 40 to 50 ms a frame |
| Windows | builds and runs; less tested than Linux |
| Other cards (NVIDIA, Intel, discrete AMD) | not tested by this fork |

It is playable in the sense of "you can walk and drive around", not smooth.
Expect hitches while the world streams in, a long first start while shaders
and pipelines are made, and bugs.

## What this fork adds

- **The night sky.** It was black. It is drawn when the console's own
  ray-tracing structure builder runs, and with every ray made a miss
  (both on by default) that costs nothing measurable
  ([docs/ray-tracing.md](docs/ray-tracing.md)).
- **Direct FSR 3.1 frame generation.** The runtime dispatches AMD's frame
  generation itself, presents from its own thread with a steady clock, and
  can lock presents to whole refreshes
  ([docs/frame-generation.md](docs/frame-generation.md)).
- **Unified memory on AMD APUs.** The card reads the title's memory in place
  instead of copies of it, through a small preloaded shim
  ([docs/linux-proton.md](docs/linux-proton.md)).
- **A compact performance overlay**, settings in a file and an in-game menu
  ([docs/settings.md](docs/settings.md)).
- **Picture fixes**: reflections and bloom held to sane values, an ambient
  stand-in for the ray-traced indirect light.
- **Console API correctness**: the mask of `Wait32BitValueX`, resource
  states and barrier flags the PC runtime accepts, sampler heap limits,
  GameInput and DirectStorage answers.
- **Ports from other forks**, each named where it lands in the code
  ([CREDITS.md](CREDITS.md)), and a ranked record of what each change
  measured, dead ends included ([docs/performance.md](docs/performance.md)).

The full list is in [CHANGELOG.md](CHANGELOG.md).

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

tools/linux/play.sh --warm /path/to/your/dump    # once per build, minutes
tools/linux/play.sh /path/to/your/dump
```

Read [docs/linux-proton.md](docs/linux-proton.md) first: the script needs
`umu-run` and a Windows copy of `d3dcompiler_47.dll`, and unified memory
needs the shim built.

## Documentation

| | |
|---|---|
| [docs/building.md](docs/building.md) | building on Windows and cross-building on Linux; warming shaders |
| [docs/linux-proton.md](docs/linux-proton.md) | running under Proton; the launcher script; unified memory |
| [docs/settings.md](docs/settings.md) | the settings file and the in-game menu |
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
