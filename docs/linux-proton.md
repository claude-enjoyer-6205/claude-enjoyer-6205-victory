# Running on Linux under Proton

`victory.exe` is a Windows program. On Linux it runs under Proton: Wine
provides the Windows interfaces, vkd3d-proton turns Direct3D 12 into Vulkan,
and the Vulkan driver does the rest. This fork is developed that way on an
AMD APU with unified memory and Mesa's RADV driver. Other cards and drivers
should work but are untested here.

`tools/linux/play.sh` does everything below. It is short; read it. The
script was written fresh for this release and has had little testing itself:
the steps are the ones a working setup uses.

## What you need

- A build of `victory.exe` ([building.md](building.md)).
- Your own dump of the title, in a folder whose path has no spaces.
- [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher)
  (`umu-run`). It downloads a recent GE-Proton by itself.
- A Vulkan driver with mesh shaders (Mesa RADV on AMD).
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

tools/linux/play.sh --warm    # once per build: translates the shaders, minutes
tools/linux/play.sh           # play
```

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
| `VICTORY_UMA=2 VICTORY_LATE_WAIT=3` | unified memory, only with the shim below |

What each one measured is in [performance.md](performance.md).

**A memory cap.** The run goes into a systemd scope with `MemoryMax` a few
GB under the machine's RAM. A run that leaks is then ended by the kernel
instead of freezing the desktop. `VICTORY_MEM_CAP_GB=0` turns it off.

## Unified memory (AMD APUs)

On an APU the card has no memory of its own, so it can read the title's
memory where it lies instead of working on copies. Under Wine this needs a
small preloaded library, because Mesa asks the kernel for that memory in a
way the kernel refuses for Wine's file-backed sections. The top of
`tools/uma-shim/uma_shim.c` explains it.

```sh
cc -O2 -shared -fPIC -o ~/.local/share/victory/libvictory_uma_shim.so tools/uma-shim/uma_shim.c
```

The shim uses the kernel's `udmabuf` device: `/dev/udmabuf` must exist and
be open to your user (on many distributions it belongs to the `kvm` group or
needs a udev rule). When the library is there, the script sets
`VICTORY_UMA=2` and preloads it with `LD_PRELOAD`. Without it the script
sets `VICTORY_UMA=0`: memory is copied, which works everywhere and is the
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

## Not tested

- NVIDIA and Intel cards under Proton.
- Distributions without systemd (the script then runs without the cap).
- Steam's own Proton builds. GE-Proton is what was used.
