# Running on Linux under Proton

`victory.exe` is a Windows program. On Linux it runs under Proton: Wine
provides the Windows interfaces, vkd3d-proton turns Direct3D 12 into Vulkan,
and the Vulkan driver does the rest. This fork is developed that way on an
AMD APU and, from v4.0, also run on a discrete Radeon (RDNA 4) with a stock
distribution Mesa and a stock GE-Proton. Nothing in it needs a patched
driver or a patched Proton; both are optional speed-ups (below).

`tools/linux/play.sh` does everything below. It is short; read it.

## Supported cards and drivers

| | |
|---|---|
| AMD RDNA 2, 3, 3.5 and 4 (Radeon RX 6000, 7000, 9000; Steam Deck; Ryzen 6000 and newer graphics), APUs and discrete cards | supported. Run on RDNA 3 (a discrete RX 7900 XTX), RDNA 3.5 (an APU) and RDNA 4 (a discrete AI PRO R9700); RDNA 2 uses the same driver paths but nobody has run it here |
| AMD before RDNA 2 (RX 5000, RX 500/400, Vega, the Vega graphics of Ryzen 2000 to 5000 APUs) | **not supported**: no mesh shaders, which the game's geometry needs. The launcher says so instead of starting; the runtime's log says `THIS GRAPHICS CARD OR DRIVER IS NOT SUPPORTED` |
| NVIDIA, Intel | not tested by this fork (the launcher says "untested" and starts) |

| | Minimum | Tested |
|---|---|---|
| Mesa (RADV) | the first with mesh shaders (`VK_EXT_mesh_shader`) on by default for the card, from Mesa's release notes: **23.0** on RDNA 2, **23.1** on RDNA 3, **25.0** on RDNA 4 (the first that runs those cards at all). vkd3d-proton itself needs Vulkan 1.3 (Mesa 22.0) | **26.2 and 26.3** only. vkd3d-proton recommends 26.1 or newer for RADV: on an older Mesa, update it first if something does not start or draws wrongly |
| Proton | not established. FSR 4 needs a Proton whose vkd3d-proton is 3.0 or newer | GE-Proton11-15 unpatched, as umu-run downloads it (and a GE-Proton11-14 with a wineserver patch, on the development machine) |
| Kernel | one whose amdgpu runs your card | 7.2 and 7.3 |

The minimums are where the features the runtime asks for appear, not
versions that were run: nothing older than Mesa 26.2 was tried.

AMDVLK and the closed Vulkan driver are not tested; use RADV. The launcher
reads the driver and its version from `vulkaninfo` (the `vulkan-tools`
package) and says what it found: `victory-launcher --auto --dry-run`.

## What you need

- A build of `victory.exe` ([building.md](building.md)).
- Your own dump of the title, in a folder whose path has no spaces.
- [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher)
  (`umu-run`). It downloads a recent GE-Proton by itself.
- A Vulkan driver with mesh shaders (Mesa RADV on AMD; the table above).
- 16 GB of memory at least (32 GB on an APU, whose card shares it), and a
  discrete card with 8 GB or more of its own (3 to 10.6 GB were in use at
  1080p on the 32 GB card tested; no smaller card was run).
- `d3dcompiler_47.dll` from Windows 10 or 11 (64-bit, from `System32`). The
  runtime compiles a few helper shaders of its own with it, and Wine's
  built-in one cannot. Copy it to
  `~/.local/share/victory/redist/d3dcompiler_47.x64.dll`.
- Optional: AMD's FidelityFX DLLs (`amd_fidelityfx_loader_dx12.dll`,
  `amd_fidelityfx_upscaler_dx12.dll`, `amd_fidelityfx_framegeneration_dx12.dll`)
  in `~/.local/share/victory/fsr/`, for the FSR upscaler and frame
  generation. `victory.exe upscaler-check` tests them
  ([upscaler-check.md](upscaler-check.md)).

## Quick start

```sh
mkdir -p ~/.config/victory
echo 'game = /path/to/your/dump' > ~/.config/victory/play.conf

tools/linux/build-radv-unified.sh   # optional, AMD APUs, once: the patched RADV (below)

tools/linux/play.sh --warm    # once per build: translates the shaders, minutes
tools/linux/play.sh           # play
tools/linux/play.sh --rebuild # build victory.exe first, then play
```

The script builds `victory.exe` when there is none, when you pass
`--rebuild`, and when the tree's last commit is newer than the program (so
a `git pull` is not run with the old build). It builds with `cargo xwin`
if that is installed where the script runs, else inside the distrobox
`victory-build` of [building.md](building.md) (`VICTORY_BUILD_BOX` names
another; `VICTORY_BUILD_CMD` is a command of your own). Set
`XWIN_ACCEPT_LICENSE=1` in your environment once you have read that
licence. `VICTORY_NO_REBUILD=1` never rebuilds, and
`VICTORY_BUILD_PROFILE=release-lto` (or `diag`) builds and runs another
profile. Warm the shaders again after every build.

Logs are in `~/.local/share/victory/logs/`: `victory.log` is the runtime's,
`proton.log` is Proton's. Settings are in
`~/.local/share/victory/data/settings.cfg` and in the in-game menu
([settings.md](settings.md)).

## What the script does

**Proton through umu-run.** Three variables are enough:

```sh
export GAMEID=umu-default
export PROTONPATH=GE-Proton                       # or the folder of a Proton of your own
export WINEPREFIX=~/.local/share/victory/prefix
```

**Paths as Wine sees them.** Wine maps the Linux root to drive `Z:`, so the
runtime is told where things are in that form:

```sh
export VICTORY_GAME_DIR='Z:\path\to\your\dump'
export VICTORY_CACHE_DIR='Z:\home\you\.local\share\victory\cache'
export VICTORY_DATA_DIR='Z:\home\you\.local\share\victory\data'
```

Use the real path if `/home` is a symbolic link on your system (the script
resolves it). The cache and data folders must be outside the repository.

**The log, through cmd.exe.** Started directly, the runtime's output is
mixed into Proton's. The script starts it through the prefix's `cmd.exe`
and lets that redirect the output to a file:

```sh
umu-run "$WINEPREFIX/pfx/drive_c/windows/system32/cmd.exe" /c \
  'Z:\...\victory.exe run Z:\...\game_scarlett_master.exe --execute --console series-s > Z:\...\victory.log 2>&1'
```

**d3dcompiler_47.** The script copies your Windows copy into the prefix and
sets `WINEDLLOVERRIDES=d3dcompiler_47=n` so that Wine loads it instead of its
own.

**Recommended switches.** The script exports these unless you set them
yourself ([switches.md](switches.md) lists every switch):

| Switch | Why |
|---|---|
| `VICTORY_BVH_BUILDER=1 VICTORY_RT_MISS=1` | the night sky ([ray-tracing.md](ray-tracing.md)) |
| `VICTORY_THIN=1 VICTORY_JOIN_PARTS=8 VICTORY_CARD_STEPS=2` | the title's list calls translated by threads of the runtime |
| `VICTORY_TEXTURE_NO_WAIT=1`, `VICTORY_PIPELINE_WAIT_MS=2000` | shorter hitches while the world streams in |
| `VICTORY_WIDE_REFRESH=1 VICTORY_WIDE_BACK=1` | copies and compares on several threads |
| `VICTORY_FILL_TITLE=1`, `VICTORY_PORT_GUARD=1 VICTORY_PORT_JOURNAL=1 VICTORY_PORT_DESCRIPTORS=1`, `VICTORY_SYNC_IN_PLACE=1`, `VICTORY_INPLACE_LEAD=off` | waits for the card done without; the renderer ports |
| `VK_DRIVER_FILES=<patched RADV>`, `VICTORY_UNIFIED=1 VICTORY_UMA=0`, `VICTORY_WINDOWS_BAR_MB=6144` | driver-mapped unified memory, only with the patched driver below; these three are exported outright |
| `VICTORY_UMA=2 VICTORY_LATE_WAIT=3 VICTORY_CARD_BUFFERS=1 VICTORY_WINDOWS_BAR_MB=6144` | unified memory through the shim, only with the shim below and without the patched driver |

What each one measured is in [performance.md](performance.md). The defaults
new in v2.0 (`VICTORY_INDIRECT_BATCH=2`, `VICTORY_TEXTURE_ALLOCATION_INFO`,
`VICTORY_MEMCMP_SSE2` under Wine, `VICTORY_CCD=near`,
`VICTORY_LEGACY_MUL_PLAIN`) are the runtime's own and need no launcher.
Opt-ins you export yourself: `VICTORY_ALLOC=mimalloc`,
`VICTORY_DSTORAGE_CACHE_MB=1536`.

**The settings file.** The script reads three lines of `settings.cfg`
itself, because they are decided before the runtime starts:
`unified_memory` (below: only ever on an AMD APU, and only where what it needs is built), `skip_intro` (on: the intro
films are skipped with `-skipToIIS` and the first screen's A is pressed;
`VICTORY_SKIP_INTRO=0` for one run) and `upscale_mode` (`quality` runs the
title as a Series X; `VICTORY_CONSOLE` picks one outright).

**A memory cap.** The run goes into a systemd scope with `MemoryMax` a few
GB under the machine's RAM (6 GB under it above 24 GB, 3 GB under it down
to 13 GB, none below). A run that leaks is then ended by the kernel
instead of freezing the desktop. `VICTORY_MEM_CAP_GB=0` turns it off; where
no systemd user session runs, the game is started without the cap.

**Which card.** With an APU's graphics beside a discrete Radeon, the
launcher sends the game to the discrete card (`MESA_VK_DEVICE_SELECT`,
unless you set it or `DRI_PRIME` yourself). The script alone leaves the
choice to Mesa.

**Auto restart.** With `auto_restart = on`, when the runtime ends itself to
apply restart settings it leaves `restart.request` in its data folder; the
script deletes it and starts the game again with the same environment, at
most five times in two minutes.

**A window instead.** The VIctory Launcher (`apps/launcher`,
[launcher.md](launcher.md)) runs this script for you, with the settings it
recommends and a Steam Deck mode.

## Unified memory (AMD APUs)

On an APU the card has no memory of its own, so it can read the title's
memory where it lies instead of working on copies. **It is optional.**
Without it, and on every discrete card, title memory is copied to the
card, which works on any driver; the script says which way it took:

```
==> card: amd-integrated; unified memory: copies (AMD APU on the stock Mesa driver (optional and faster: the patched RADV, docs/unified-memory.md))
==> card: amd-discrete; unified memory: copies (a discrete card has memory of its own; unified memory is for APUs)
==> card: amd-integrated; unified memory: driver-mapped (AMD APU and the patched RADV is built)
```

| `unified_memory` | AMD APU | discrete card, other vendors |
|---|---|---|
| `auto` (the default) | driver-mapped if the patched RADV is built, else copies | copies |
| `on` | driver-mapped if the patched RADV is built, else the shim if it is built, else copies | copies (a line says the setting was ignored) |
| `off` | copies | copies |

What the card is comes from the launcher (`VICTORY_GPU_KIND`), or, when
the script runs alone, from the kernel: an AMD card whose PCI id is not one
of the APUs' is a discrete one. A discrete card never takes either way,
even if the patched driver is installed. There are two ways:

### With a patched RADV (the faster one)

Title graphics memory is the driver's own, shown to the title at the
addresses it asks for. It needs RADV built with a patch
([unified-memory.md](unified-memory.md) has the whole story, the checks and
the risks):

```sh
tools/linux/build-radv-unified.sh     # into ~/.local/share/victory/radv-unified
```

The system's Mesa is not touched. When that build is there, the script
exports `VK_DRIVER_FILES` (its ICD file), `VICTORY_UNIFIED=1` and
`VICTORY_UMA=0`, and the shim below is not loaded. It measured 39.5/39.0 ms
a frame against 44.3/43.1 ms for the shim path at the test scene. The log
says `unified memory: title graphics memory is the card driver's own` when
it is on.

- `VICTORY_XMEM=0` keeps the script from using the build;
  `VICTORY_RADV_ICD=<file>` names an ICD file somewhere else. A
  `VK_DRIVER_FILES` of your own is left alone, and nothing is exported.
- The script refuses it, with a line saying so, when you set `VICTORY_UMA`
  to 1 or more or `VICTORY_PORT_CONSTANTS=1`: under the patched driver
  those views of title memory are read-only mirrors, and a shader's write
  there loses the device.

### With the shim

Without the patched driver, the page pool can still be read in place. Under
Wine this needs a small preloaded library, because Mesa asks the kernel for
that memory in a way the kernel refuses for Wine's file-backed sections.
The top of `tools/uma-shim/uma_shim.c` explains it.

```sh
cc -O2 -shared -fPIC -o ~/.local/share/victory/libvictory_uma_shim.so tools/uma-shim/uma_shim.c
```

The shim uses the kernel's `udmabuf` device: `/dev/udmabuf` must exist and
be open to your user (on many distributions it belongs to the `kvm` group or
needs a udev rule). When the library is there and the patched driver is
not, the script sets `VICTORY_UMA=2` and preloads it with `LD_PRELOAD`.
Without either the script sets `VICTORY_UMA=0`: memory is copied, which works everywhere and is the
right choice on a discrete card. `VICTORY_UMA_SHIM=off` turns a loaded shim
off.

The two small programs beside it, `udmabuf_probe.c` and `userptr_probe.c`,
show what the kernel answers on your machine.

## Things that help

- **A warm shader cache.** `play.sh --warm` after every rebuild. The first
  run after that still compiles the driver's own pipelines, so it stutters
  for a few minutes; later runs load them from the pipeline library.
- **A fresh memory state before a long session.** After hours of use the
  page cache fills and the same scene can run a third slower. As root:
  `sync; echo 3 > /proc/sys/vm/drop_caches; echo 1 > /proc/sys/vm/compact_memory`.
- **A variable-refresh display**, if you use frame generation
  ([frame-generation.md](frame-generation.md)).
- **A wineserver with a tree of memory views** (optional, not in this
  repository). The title keeps more than 20,000 memory views, and stock
  wineserver walks a list of them on every map and unmap. A Proton built
  with that patch nearly halved the time from launch to the world here
  ([performance.md](performance.md), rank 5). Point `PROTONPATH` at such a
  build if you have one.

## Other Proton builds

`PROTONPATH` picks the Proton: unset, umu-run downloads and uses the newest
GE-Proton, which is what was tested (GE-Proton11-15, unpatched). A folder
of your own works the same way, for example a Steam one:

```sh
PROTONPATH="$HOME/.local/share/Steam/steamapps/common/Proton - Experimental" tools/linux/play.sh /path/to/your/dump
```

Valve's builds were not run here. What differs: `FSR4_UPGRADE` is
GE-Proton's switch, so on Valve's Proton AMD's library offers what the
card supports by itself (FSR 4 on RDNA 4, FSR 3.1 otherwise), and the
runtime falls back to FSR 3.1 by itself where FSR 4 is not offered.

## Not tested

- NVIDIA and Intel cards under Proton.
- AMD RDNA 2 cards (supported, but none was at hand).
- Distributions without systemd (the script then runs without the cap).
- Steam's own Proton builds (above).
