# Changelog

## v4.0

Any AMD card of RDNA 2 or newer on any mainstream Linux, with the
distribution's Mesa and a stock GE-Proton; APUs and discrete cards alike.
The shader cache's key did not change: shaders warmed for v2.0 and v3.x are
still good. Launcher 4.0.0.

### Verified

Five minutes and more at the fixed scene (a waterfront in the city at
night, a still camera; 1080p, Series S profile), no crash, no device loss.
The frame times are of rendered frames:

| Machine | Driver, Proton, unified memory | To the world | A frame (median) |
|---|---|---|---|
| AMD Strix Halo APU (RDNA 3.5), the development setup | patched RADV 26.3 (driver-mapped unified memory), GE-Proton11-14 with a wineserver patch; 4x frame generation on | 61 s | 41 ms settled, 42.8 ms median over 5.5 min (85 to 100 frames shown a second) |
| The same APU, the public path | the launcher alone in a folder, its built-in play.sh, the system's Mesa 26.3.1, GE-Proton11-15 unpatched; `unified_memory = auto` fell back to copies | 61 s (81 s the first time, in a new prefix) | 51 ms settled, 52.7 ms median over 5.5 min (60.7 ms before `VICTORY_CARD_GATHER`) |
| The APU, 3x frame generation | the development setup | 60 s | 45.1 ms rendered, 58 to 66 frames shown a second, 17 ms apart with a spread of 0.6 ms |
| Radeon RX 7900 XTX (RDNA 3, discrete, 24 GB) with a Ryzen 7 7800X3D, Linux Mint 22.3, the public path | the same launcher (it chose FSR 3.1 and unified memory off), Mesa 26.2.3, GE-Proton11-15 unpatched; `VICTORY_CARD_GATHER` on | 96 s | 50 to 51 ms settled, 54.4 ms median over 7 min (18 frames a second), no failed read; the card 65 % busy, up to 10.6 GB of its memory in use. The launcher had expected 52 ms |
| Radeon AI PRO R9700 (RDNA 4, discrete, 32 GB) with a Ryzen 7 9800X3D, Linux Mint 22.3, the public path | the same launcher, Mesa 26.2.3, GE-Proton11-15 unpatched, a new prefix; unified memory off (a discrete card) | 95 s | **on the build before the last merges** (without `VICTORY_CARD_GATHER`, the presets, the pacer fix): 49.4 ms median over 7 min, the card 60 % busy, up to 10.6 GB of its memory in use. With the gather 41 to 42 ms there, measured with the development launcher. The release build itself was not run on this card again (the machine was not available) |

Also played on the RX 7900 XTX machine through the same launcher, with a
save of the maintainer's own and the settings the launcher chose (a new
prefix made by that start): seven minutes in the world, 45.9 ms a frame
median (37 to 67 ms from the 10th to the 90th percentile, moving about),
no error line, no failed read.

Not run: RDNA 2 cards, Valve's own Proton builds, a Mesa older
than 26.2, Windows. The runtime's `VICTORY_UMA=auto` guard was run on both
machines (the APU with the shim: on; the R9700 with the shim: off).

### Compatibility

- **Unified memory is taken only where it works** (`tools/linux/play.sh`,
  `apps/launcher/src/support.rs`). An AMD APU with the patched RADV built:
  driver-mapped, by itself with `unified_memory = auto` (the default; v3
  needed `on`). An APU on a stock driver: title memory is copied, and the
  script says the patched driver is optional. A discrete card, or another
  vendor's: copied, always; `unified_memory = on`, `VICTORY_UMA` and
  `VICTORY_UNIFIED` are ignored there with a line saying so (both switches
  are exported as 0; `VICTORY_UNIFIED_FORCE=1` is for experiments). The
  card's kind comes from the launcher (`VICTORY_GPU_KIND`) or, for the
  script alone, from the kernel's PCI ids. The way taken and the reason are
  the script's first line and in the launcher's Detected list.
- **The runtime's own `VICTORY_UMA=auto` never turns on on a discrete
  card.** It went on by itself whenever the uma shim was loaded into the
  process, whatever the card: on a Radeon AI PRO R9700 that gave 460 ms a
  frame (2 frames a second) with the card 9 % busy. Now `auto` is off when
  the Vulkan driver says the card is a discrete one, and a level asked for
  by number there (`VICTORY_UMA=1`/`2`) is warned of in capitals. The
  launch script of this release never loads the shim there in the first
  place.
- **The launcher's support check.** The card's generation from its PCI id
  or name (RADV chip names and sold names), the Vulkan driver and version
  from `vulkaninfo --summary`, mesh shaders from `vulkaninfo`. AMD before
  RDNA 2, a driver without `VK_EXT_mesh_shader`, or a Mesa older than the
  first with mesh shaders for the card (23.0 on RDNA 2, 23.1 on RDNA 3,
  25.0 on RDNA 4): **not supported**, said on the Play page and by
  `--auto`, which then does not start without `--force`. Unknown AMD
  cards, NVIDIA and Intel: "untested", and started. Notes for a Mesa older
  than 26.1, a driver that is not RADV, little memory, a small card.
- **The runtime says it too**: a host without mesh shaders at shader model
  6.6 gets `THIS GRAPHICS CARD OR DRIVER IS NOT SUPPORTED` in the log at
  the start, where before every mesh pipeline was refused one by one.
- **Recommendations for discrete cards**: `unified_memory = off`;
  `upscaler = fsr4` on RDNA 4 and RDNA 3.5, `fsr3.1` on RDNA 2, RDNA 3 and
  other vendors (AMD's library falls back to 3.1 by itself where it does
  not offer FSR 4); 1080p rendered on every screen (the 1440p rule for big
  cards is gone: copies, not the card, are a discrete card's limit); the
  expected frame time times 1.25 on a discrete card instead of 0.85, from
  the one measured, so frame generation is recommended only from about 25
  rendered frames a second. With an APU's graphics beside a discrete
  Radeon the game is sent to the discrete card (`MESA_VK_DEVICE_SELECT`).
- **The launch script on other systems**: without a systemd user session
  the game is started without the memory cap (before, it was not started);
  the cap leaves 3 GB instead of 6 on machines of 13 to 24 GB.

### Performance

- **Discrete cards, and APUs without unified memory: what shaders wrote
  comes down with its submission** (`VICTORY_CARD_GATHER`; on by itself
  where title memory is copied, off with unified memory; `=1`/`=0` force;
  94 slots a submission). The pass that flags changed pieces also copies
  them into a buffer the CPU reads when the submission lands, where before
  a list of its own fetched them and was waited for behind everything sent
  meanwhile (19 to 23 ms a frame for about 5 MB). Radeon AI PRO R9700:
  47.9 and 48.2 → 42.0 and 40.7 ms a frame (−13 %); the APU without
  unified memory: 54.2 and 56.5 → 47.7 to 48.8 ms; the picture the same
  ([docs/discrete-copies.md](docs/discrete-copies.md), with what was tried
  beside it and left).
- **Loading screens are no longer held by the frame pacer**
  (`VICTORY_LINE_PACE_MEAN=bounded`, the default): its mean of the times
  between presents learned its own holds and kept a loading screen at 4 to
  10 frames a second. Start to the world 40.4 → 35.5 s over eight runs;
  pacing in the world unchanged.
- **2x frame generation by the ready clock** (`VICTORY_FRAME_GEN_READY_CLOCK`,
  now on; `=0` as before): shown frames 46 to 48 a second for 23 to 24
  rendered, the spread between them 0.9 ms against 2 to 4 ms.

### New

- **Presets**: `original_s` and `original_x` (every game setting the
  game's own, on its Series S and its Series X path), `max_perf`
  (`ultra_perf` and every advanced game setting that draws less at its
  lowest), `max_fps` (lower still: render scale 0.5, the cheapest of ray
  tracing). A preset that raised every quality (`max_quality`) was tried and
  left out: the game stopped at its start in two of five tries with it; a
  file's `max_quality` reads as `balanced`. A preset set in the environment now holds for the run.
  What a preset changes is mostly the picture: on the test machine every
  preset renders the test scenes in 36 to 38 ms, since the card is busy 2
  to 3 ms of it; the lower ones gain where the card is the limit
  ([docs/settings.md](docs/settings.md#presets)).
- **"Game settings (advanced)"**: 99 more of the game's own settings in the
  menu (lighting, shadows, textures, level of detail, hair, decals, water
  and more), written into the game before it applies its settings.
- **Series S overrides and the Console path.** The game asks whether it
  runs on a Series S at 70 places; a few of those lower a quality whatever
  the settings say. Each of those can be switched to the Series X branch
  by itself (`seriess_*`, off by default), and `console_path` names the
  path as one setting (`series_s`, `series_x`, `x_with_fsr`). **The Series
  X path with `frame_generation = 4x` is not recommended**: a test machine
  went offline with that pair, and it is under investigation.
- **The launcher's low-spec safety**: rules for little memory, small
  cards and paths known to fail that change the recommendation, each with
  its reason and a tick box; a hard minimum below which Play asks "Start
  anyway?" (`--auto` exits with code 2 unless `--force`); a run that ended
  in a crash or never reached the world is recognised and **Play in Safe
  mode** offered (every setting at its default, preset `max_perf`, no
  frame generation, no unified memory, FSR 3.1); and a check of the dump
  that ships nothing about the game's files: the two entry files must be
  there and not empty, the first run that goes well notes your own dump's
  names and sizes in your data folder, and later starts say which file is
  missing, cut short or sparse ([docs/launcher.md](docs/launcher.md)).
- **"Game files damaged or incomplete."** A DirectStorage request whose
  bytes cannot be read from a game file or do not decode writes an error
  line naming the file and offset, and shows a notice in red on the screen
  for 45 s (also with the overlay off). The title otherwise crashes at
  some unrelated place a moment later.
- **Frame generation 3x and 4x** (Frame generation, live). AMD's frame
  generation makes the frame halfway between two of the title's and no
  other; the frames at a quarter and three quarters (4x) or a third and
  two thirds (3x) are ours, read along the title's motion vectors and
  paced by our clock. A picture is used for a pixel only where it shows
  the pixel's own thing, so the ground beside a figure that stays
  mid-screen while the camera turns is not filled with a second figure
  (checked in game at 4x: 16 of 16 turning frames had the double before, 0
  of 16 after; the frame rate the same). At the fixed scene on the APU:
  about 49 frames shown a second at 2x, 70 to 73 at 3x, 91 to 97 at 4x,
  for 23 to 25 rendered. A thin ragged fringe can show on the leading edge
  of a moving figure. 2x is unchanged. `1x` (pacing alone, nothing made)
  is gone: a file's `1x` reads as `none`.
- **The launcher updates itself** (`apps/launcher/src/update.rs`,
  [docs/launcher.md](docs/launcher.md#updates)). At start, at most once a
  day, the window's launcher asks GitHub for the newest release of the
  public repository (a plain request: a `VIctory-Launcher/<version>`
  User-Agent, no cookie, no token); a newer one is offered with its notes.
  **Update now** downloads the archive for the system and `SHA256SUMS` over
  HTTPS, refuses anything whose SHA-256 is not listed, and puts the new
  launcher in place of the old, which is kept as `.old`
  (`--rollback-update`). Also `--check-update` and `--update` without a
  window; `--auto` never asks the network. Not in place for a launcher in
  a system folder, a sandbox or a source tree: there it shows the download
  link. `update_check = false` in `launcher.toml` turns the daily check
  off. New dependencies of the launcher only: ureq with rustls and ring
  (no OpenSSL), serde_json, sha2, semver, flate2, tar, zip.
- **A fault inside the host driver while it makes a pipeline costs the
  pipeline, not the run** (`VICTORY_DRIVER_GUARD`, on; `=0` as before).
  Windows: the pipeline library's loads and creations run inside a
  structured exception frame of ours; an access violation, illegal
  instruction, division or stack overflow in the driver comes back as an
  error, the pipeline is refused and its draws or dispatches dropped, the
  shaders are saved to `driver-faults/` beside the pipeline library and
  the pipeline is listed in `driver-faults.txt` with the driver's version,
  so later runs do not hand it to the same driver again. Under Wine the
  same for a compiler crash inside a Unix call (adapted from
  Marvisak/VIctory #2401). Crash reports name the pipeline being made, and
  the log says the card, driver version and Windows build (`host GPU`).
  Written for the RX 9070 crash in AMD's `amdxc64.dll` 1.6 s after the
  start; tested by its unit tests under Wine and by the runs above (no
  change in frame time), not on a machine whose driver crashes.

### Fixed

- **A first run on a new Wine prefix starts** (`tools/linux/play.sh`). The
  script installed the Windows `d3dcompiler_47.dll` with `cp -u`, which
  copies only when the source is newer; in a prefix just made, Wine's own
  file is the newer one, so nothing was copied, and with the override to
  the native DLL the runtime (which imports it) then ended at once with an
  empty log. Found on the first run with a stock Proton and a new prefix;
  earlier releases worked only on a prefix that already had the DLL. It is
  now copied whenever the prefix's file differs, and without the DLL the
  override is not set and a line says what will be missing.
- **Presets take effect again.** The level of detail takes the title's own
  distance (1004 on this dump, not only 1000), so `performance` and
  `ultra_perf` reach the game; the menu asks to restart when a restart-only
  setting was changed; a settings file edited while the game runs logs each
  setting it changed.
- **Characters' faces and arms no longer come out as a pale mask or blocks
  of colour**, and characters keep their tattoos, make-up and marks
  (`VICTORY_OWN_UPLOADS_LATE`, on). The title bakes a character's
  decorations on the card and copies the result into a texture of its own;
  an upload of that texture from title memory, recorded on another list
  before the copy, ran over it when submitted behind it. Such an upload is
  now left to its list's submission, where the order is known, and not made
  once a copy into the texture was recorded. In one run of the test scene
  13 of 21 such textures had been overwritten. Also from the hunt: a
  bake's source placed nowhere no longer reads the texture its slot held
  before (`VICTORY_BAKE_NO_MEMORY`, on), and each bake can log its sources
  (`VICTORY_BAKE_LOG`, on) ([docs/visual-fixes.md](docs/visual-fixes.md)).

### Known issues

- **Discrete cards: copies are still much of the frame.** After
  `VICTORY_CARD_GATHER`, a 41 ms frame on the Radeon AI PRO R9700 still
  has about 7 ms of reading back and 10 ms of copying title memory to the
  card; the card is busy about 70 % of the time
  ([docs/discrete-copies.md](docs/discrete-copies.md), "After it").
- **Series X path with 4x frame generation: not recommended**, under
  investigation (above). The Series S path is the tested one.
- Presets mostly change the look on machines bound by the processor.
- 3x and 4x frame generation were not looked at with vsync or HDR.
- RDNA 2 is supported by rule, not by a run.

## v3.1

- **Characters' faces no longer turn into spiked triangles.** `VICTORY_MESH_ONE_DIM`
  (new in v3.0) ran mesh records of one dimension, (n, 0, 0), as (n, 1, 1);
  some of those are meant to draw nothing, and faces came out torn. It is off
  by default now (`=1` turns it on, for the black beaches it was meant for).

## v3.0

### From eikkapine/victory-amd (RAZDA4A-XEN dev), written anew

- **Beaches are no longer black** (`VICTORY_MESH_ONE_DIM`; on in v3.0, off from v3.0.1): mesh records
  of one dimension, (n, 0, 0), run as (n, 1, 1) in the indirect clamps instead
  of drawing nothing.
- Opt-in, no gain measured here (one combined in-process A/B: all on +0.8 ms,
  noise): `VICTORY_MAP_SAME`, `VICTORY_CLAMP_FENCED`, `VICTORY_TEXBACK_ONCE`,
  `VICTORY_JOIN_BARRIERS`.

Settings that reach the game, steadier frames, mouse and keyboard, a
launcher with a window, and sound that no longer cuts out on small CPUs.
Measured on an AMD Strix Halo APU under Linux and Proton, still camera
(`VICTORY_BENCH_STILL=1`), release builds. The shader cache's key did not
change: shaders warmed for v2.0 are still good.

### Performance

- **Presets retuned, and `ultra_perf` added** (menu: Presets,
  `preset = ...`, live). Three restart runs of each at one fixed scene:
  balanced 40.5 ms a frame (5,400 draws), **performance 36.5 ms (−4 ms,
  4,500 draws)** with `level_of_detail` 0.40, **ultra_perf about 36 ms
  (−4.5 ms, 4,400 draws)** with `level_of_detail` 0.15 and the cheapest
  value of every game setting. performance at 0.50 gave nothing measurable;
  0.15 against 0.30 a further −0.5 to −0.9 ms (in-process A/B). The
  presets' values are in [docs/settings.md](docs/settings.md#presets).
- **Level of detail** (Performance > Level of detail, `VICTORY_LOD_LEVEL`,
  live) now goes down to 0.10 (was 0.3) and is what the presets set. It is
  what the frame time follows here: −3.5 to −4 ms at 0.3 against 1.0, with
  only the far field simpler. `game_lod_scale` is gone (it never reached
  the game; `level_of_detail` is the game's lodScale).

### Picture and frame pacing

- **Frame pacing** (`VICTORY_LINE_PACE`, on; `=0` off, live): a present
  that comes sooner than 0.9 of the recent mean (`VICTORY_LINE_PACE_PART`)
  is held until then, so frames no longer alternate short and long. Two
  in-process A/Bs: the change from one frame to the next 29 and 31 ms →
  6.3 and 6.0 ms, lag-1 autocorrelation −0.87/−0.89 → −0.39/−0.33, 10th to
  90th percentile 17.7–62.6 ms → 36.1–47.2 ms; the mean no worse (40.3 and
  38.7 → 40.4 and 37.8 ms). `VICTORY_PACING_LOG=1` writes a line per frame
  with where its time went.
- **FSR 3.1 as an upscaler** (Display > Upscaler, `upscaler = fsr3.1`,
  live): AMD's library asked for its FSR 3.1 upscaler instead of FSR 4.
  The upscaling pass took 0.74 ms of the card's time a frame against 2.0 to
  2.2 ms with FSR 4 (4.1.2), a little softer; frame 36.1/34.8 ms against
  37.6/36.9. `fsr4` stays the default. Frame generation works with either.
  `VICTORY_FSR_VERSION` picks the version `fsr4` runs by name (`3.1`,
  `2.3`).
- **Low-texture choices** for small machines: `game_texture_lod` 0.25 and
  `game_mip_bias` 2.0 and 3.0 (less texture memory). Not timed: no frame
  time change was seen from texture settings at the test scene.

### Features

- **Game graphics settings now reach the game.** On this dump the title's
  settings.xml reaches none of its graphics fields; the runtime now writes
  them in the title's memory as it runs, after checking each holds what the
  title makes of its own value (GTA VI Series X 1.0.2.1). 15 are live
  (texture LOD, mip bias, motion blur and its strength, screen-space,
  particle, local and grass shadows, tree tessellation, sharpening, VRS,
  volumetric light and its steps, trees, RT quality), sun shadows takes a
  restart, and 12 that the title never reads were removed from the menu and
  the presets (LOD scale, grass LOD, decoration shift, small-object cull,
  anisotropic filtering, water reflection size, occlusion samples, FSR
  sharpening, long shadows, reflections, water reflections, render scale).
  No frame-time change from any but level of detail at the test scene.
- **Mouse and keyboard** (Controls > `mouse_keyboard`, `VICTORY_MNK`, off by
  default, live): keys and mouse drive the pad, merged with any controller,
  the mouse captured while the game has focus and freed by the settings
  menu; F2 / `~` toggle it. Bindings in a file (`mouse_bindings`, written
  with the defaults on first use, read again when it changes;
  [docs/controls.md](docs/controls.md)). Ported from the vibr fork,
  ItsMK1/VIctory-MnK-patches and trustno1-coder/VIctory-NVIDIA
  ([CREDITS.md](CREDITS.md)).
- **auto_restart** (Start > `auto_restart`, off by default): closing the
  menu with a restart-only setting changed restarts the game with it
  (progress since the last autosave is lost). `Play-VIctory.cmd`,
  `scripts/play.ps1`, `tools/linux/play.sh` and the VIctory Launcher start
  it again, at most five times in two minutes.
- **The VIctory Launcher** (`apps/launcher`, `cargo build --release -p
  launcher`): a window for Windows and Linux that detects the machine,
  recommends settings with a reason for each, writes `settings.cfg`, builds
  and warms `victory.exe`, starts the game (through `tools/linux/play.sh`
  on Linux) and restarts it when asked. Steam Deck mode with controller
  navigation and its own profile (FSR 3.1, level of detail 0.15, frame
  generation 2x, ray tracing off); a Logs page whose shareable report takes
  out user names, host names and home paths; `--auto --dry-run` without a
  window ([docs/launcher.md](docs/launcher.md)).

### Fixes

- **Audio dropouts on small CPUs** (`runtime_nice`, `VICTORY_RUNTIME_NICE`,
  default `auto`, restart): on 4 cores / 8 threads the game's sound cut out
  712 to 754 times a minute (10–20 ms each). The title's own mixer missed
  its blocks: Windows thread priorities do not reach Linux under Wine, so
  it competed equally with ~80 threads of ours and the drivers'. Under
  Wine, our and the drivers' threads now run at Linux nice 19 when there
  are 8 logical processors or fewer (`auto`), the title's and the audio
  threads at 0: 64 to 102 dropouts a minute (about 9 times fewer), the frame
  time the same (median 64.6 against 64.65 ms). Bigger machines keep 0;
  `0`–`19` forces a value ([docs/audio-dropouts.md](docs/audio-dropouts.md)).
- Audio counters every 10 s (`VICTORY_AUDIO_STATS`, `0` off); two audio
  options that measured as nothing stay off (`audio_ahead_ms`,
  `audio_buffer_ms`).
- Mouse look keeps a held diagonal's direction (the stick's length is
  limited, not each axis).
- **Frame generation 3x and 4x are gone from the menu.** AMD's frame
  generation makes one frame between two rendered ones, so they were always
  held to 2x; `frame_generation` is now none, 1x or 2x, and a file's `3x`
  or `4x` (and `on`) reads as `2x`.

### Tools

- `VICTORY_BENCH_STILL=1` (since v2.0) keeps the game's idle camera from
  starting; every v3.0 number above was taken with it.
- `VICTORY_AB` can switch `VICTORY_LINE_PACE`, `VICTORY_UPSCALER` and
  `VICTORY_FSR_ALT` (FSR 3.1) live for in-process A/Bs. Diagnostics build:
  `titleaudit` logs the title's settings and the values derived from them.
- `VICTORY_MNK_TEST` and `VICTORY_TEST_AUTORESTART` drive mouse and
  keyboard and auto restart in test runs.

### Known issues

- **Windows with an RX 9070 (native Direct3D 12)** reportedly faults on the
  first gameplay frame on v2.0. It is not diagnosed and was not reproduced
  here (no such card). If you have one, a DRED log helps: build the
  diagnostics build (`--profile diag --features diagnostics`), run with
  `VICTORY_D3D12_DRED=light` (or the VIctory Launcher's **Crash report**
  diagnostics run) and attach the log to an issue.
- `game_trees` high or ultra makes distant trees disappear (an island's
  woods turn to a few single trees); it is marked experimental.
- The `runtime_nice` fix is for the title's mixer under Wine on Linux; on
  Windows thread priorities already apply and it does nothing.
- The v2.0 known issues still apply (below).

## v2.0

Measured on an AMD Strix Halo APU under Linux and Proton at the fixed test
scene (1080p, Series S profile, the night sky on, frame generation off):
about 43 ms a frame (23 frames a second) in v1.0, about 34 ms (29 frames a
second) now. The figures beside each entry are what it measured by itself.
The shader cache's key changed: translate the shaders again
(`tools/linux/play.sh --warm`).

### Performance (new defaults)

- **Driver-mapped unified memory** (`VICTORY_UNIFIED`, opt-in): title graphics
  memory lives in the card driver's own pages and the card reads and writes
  it there. It needs RADV with the patch in `tools/linux/patches`, built by
  `tools/linux/build-radv-unified.sh`. Off by default: `unified_memory = on`
  in `settings.cfg` turns it on (the launcher then uses that build, else the
  shim, else copies). −4.5 ms a
  frame against the shim path (39.5/39.0 against 44.3/43.1 ms). From
  lobomfz/VIctory-xmem ([docs/unified-memory.md](docs/unified-memory.md)).
- `VICTORY_INDIRECT_BATCH=2`: dispatches do not end a batch of clamped
  indirect arguments. −2.7 ms (`1`: as in v1.0).
- `VICTORY_TEXTURE_ALLOCATION_INFO`: the host's allocation info is kept per
  texture description. −2.0 ms (`0`: asked every time). From
  lobomfz/VIctory-xmem.
- `VICTORY_MEMCMP_SSE2`: a 16-byte SSE2 `memcmp` of the runtime's own, on
  under Wine. −1.3 ms mean, −2.4 ms median (`0`: the C runtime's; `1`: on
  Windows too). From dfmbrollins's Linux fork.
- `VICTORY_CCD=near`: on a processor with two last-level caches of one
  size, the list-translating threads go on the cache without the title.
  −1.5 ms (`off`: threads unplaced). From LibsMQG's fork, after a patch by
  motioncsgo.
- `VICTORY_LEGACY_MUL_PLAIN`: legacy multiplies written as plain
  multiplies. −1.2 ms (`0`: the zero-factor test as in v1.0). From
  nyoothing/VIctory.
- `VICTORY_LINE_QUIET`: a list-translating line is woken only by the
  recording it waits for. −1.4 and −3.0 ms in two in-process A/Bs indoors
  (`0`: as before).
- Stores beside guards (`VICTORY_STORE_BESIDE`, −5.4 ms in an in-process
  A/B, n=13) and refresh coalescing (`VICTORY_REFRESH_COALESCE`, about
  −1 ms) are on; the address hasher on three more
  hashed sets (from kroeeee's fork).

### Performance (opt-in)

- **Level of detail** (menu: Performance > Level of detail,
  `VICTORY_LOD_LEVEL`, 0.3 to 1.0, live): writes the game's own level of
  detail in memory. On this dump the LOD value in settings.xml never
  reaches the game, so the old "LOD scale" setting does nothing (its help
  says so now). At 0.3: −3.5 and −4.0 ms in two in-process A/Bs, 18% fewer
  draws; at 0.5: −1.9 ms; 0.7: nothing. Only the far field changes (a
  distant pier gets simpler, islands a little softer). The default is 1.0,
  the game's own; the `performance` preset sets 0.5.

- `VICTORY_ALLOC=mimalloc`: mimalloc in place of the process heap. About
  −1 ms a frame.
- `VICTORY_DSTORAGE_CACHE_MB=1536`: DirectStorage's decoded results kept.
  No change standing still; turning the camera was not measured. From
  kroeeee's fork.
- A `release-lto` build profile (fat LTO, one codegen unit), after
  dfmbrollins's Linux fork. Measured as no gain here (37.1/37.1 against
  37.9/36.6 ms), and it builds about five times slower.
- Tried, measured as nothing or worse, and left off: the submitting thread
  on a core of its own, a page cache for the card steps, an incremental
  heap sweep, retired objects dropped on a thread of their own, the
  late-present sweep behind flights, retire batches keeping their memory,
  first-fit texture pool blocks, idle host copies kept a turn longer.

### Picture

All of these are listed with their off switches in
[docs/visual-fixes.md](docs/visual-fixes.md).

- Night lighting no longer goes flat, people indoors are lit, and the
  night sky and water stay dark blue: while the structure builder runs,
  the diffuse light is raised only where the game's own light is below
  `ambient_level` times the scene's average (`ambient_with_rt = on`,
  `ambient_level = 0.30`, both live in the menu;
  `VICTORY_AMBIENT_WITH_RT=constant` for a flat raise).
- **Glossy glass no longer sparkles** with rainbow or red-orange noise.
  Its shader drops pixels in a 2x2 dither and sums its lighting over each
  quad; the dropped pixels now keep running as helpers for their quad, as
  on the console, instead of leaving at once and handing their neighbours
  garbage (`VICTORY_LIVE_QUADS=0`: as before). From Serph91P, by way of
  crashbashash's fork.
- From trustno1-coder/VIctory-NVIDIA: the parallel compare cut no longer
  wraps, and tiled views keep their minimum LOD.
- The reflection holds run again while rays run: indoors, glossy floors and
  tiles no longer show white specks, and glass no longer a blue-green glare
  (`reflect_with_rt`, on, live). Their limits are live settings
  (`reflect_hold`, `reflect_floor_hold`).
- From Op-lite/victory-scarlett: a depth plane behind its twin gets its
  pass before the next draw or dispatch, aliased-texture views are checked
  again, a slot whose view could not be made is made due again, small
  packed textures no longer make each other stale, the 64 KiB layouts.
- Foliage no longer shows grey squares while it streams (the texture
  stand-in's alpha).
- Upstream fixes: render-target and depth views hold their slot until
  recorded (#2844); a view heap let go of takes its by-address views with
  it (#2234).

### Correctness

- A leak of placed-view shapes is closed (`VICTORY_PLACED_PAD_IGNORE`,
  `VICTORY_OWNERLESS_VIEWS`, both on): about 110 new shapes a second
  became about 3. Without it the table filled after hours and every placed
  view then leaked. From trustno1-coder/VIctory-NVIDIA, by way of Op-lite
  and ryuki.
- XMem physical page numbers stay within the title's 21 bits: freed
  numbers are given out again before they pass them. They only ever grew,
  and came back truncated after about 124 GiB of allocations over a run.
  From vibr's fork (there from avatarmanz/VIctory-7900XTX#316).
- The shader translator's unspill table holds 256 scalar codes, not 128;
  shaders that made it panic now translate. From vibr's fork (there from
  Vice-Tay).
- XAsync: a canceled pending call no longer outlives its state (a
  memory-safety fix); `VICTORY_XASYNC_CANCEL=provider` is an opt-in. From
  vibr's fork.
- New opt-ins from the same round, defaults unchanged:
  `VICTORY_EARLY_DEPTH=named|rule` (early depth only for the pixel programs
  named in `VICTORY_EARLY_DEPTH_FOR`, or those and the ones that write
  views; from vibr's fork) and `VICTORY_PLACED_HASH=1` (placed textures
  found by hash; from kroeeee's fork).
- Frame generation (direct mode): a fence wait checks the fence after every
  wake. A stale wake at world entry freed a texture the card still wrote,
  and the device was lost (0x887A0005). The loss was not reproduced, so
  the fix is unproven (`VICTORY_FRAME_GEN_FENCE_RECHECK=0`: as before).
- `VICTORY_LATE_WAIT=default` (or empty) means unset, not stage 0. From
  zocram4cc/victory-linux-perf.

### Tools

- `tools/linux/play.sh`: uses the patched RADV by itself when it is built
  (and refuses it with `VICTORY_UMA` at 1 or more or
  `VICTORY_PORT_CONSTANTS=1`), reads `unified_memory`, `skip_intro` and
  `upscale_mode` from the settings file, rebuilds the program when the
  tree's last commit is newer than it (`--rebuild`,
  `VICTORY_BUILD_PROFILE`).
- `tools/linux/build-radv-unified.sh` and `tools/um-probe`.
- The settings menu opens on a list of sections.
- `VICTORY_FRAME_TIMES_FILE`: every present's time written to a CSV.
- `VICTORY_BENCH_STILL=1`: for benchmarks; keeps the game's idle camera
  from starting (it loops through camera angles about every 60 s and
  swings the draw count from 5,000 to 13,000).
- `VICTORY_REAL_OCCLUSION=1` (off): real occlusion queries. The game's
  queries are for the sun's glare only; no speed change, so it stays off.

### Known issues

- `VICTORY_LEGACY_MUL_PLAIN` may show NaN pixels (black or bright) in
  scenes that were not tested; `=0` turns it off.
- The device-loss fix above is unproven.
- Frame generation jitters when the rendered frame rate swings.
- Early depth is forced on every eligible pixel program, as in v1.0.
  Another fork saw the opening cutscene go wrong with that; if you do,
  try `VICTORY_EARLY_DEPTH=named`
  ([docs/visual-fixes.md](docs/visual-fixes.md)).
- At the test scene the test machine sits at its 65 W package power limit.
- Windows: v2.0 was built and its tests run under Wine; it was not run on a
  Windows machine. Driver-mapped unified memory is Linux-only (patched
  RADV); on Windows the program uses its other paths by itself.

## v1.0

The first public release of this fork. What it adds over upstream
[VIctory](https://github.com/Marvisak/VIctory) and the forks it is built on
([CREDITS.md](CREDITS.md)). Its focus is AMD graphics on Linux under Proton;
it also builds and runs on Windows.

### Picture

- **The night sky is drawn.** The console's ray-tracing structure builder
  runs while every ray is a miss, both on by default (`ray_tracing = off`
  or `VICTORY_RT_MISS=0` to change).
  The sky was black without the builder. The cost was not measurable at the
  test scene ([docs/ray-tracing.md](docs/ray-tracing.md)).
- The ambient stand-in for indirect light stays on in that mode, with its
  magenta filter.
- Reflections are held to the light around them, including see-through
  surfaces and the pass after the screen-space resolve (the floor's glaze).
- Bloom no longer blows out: an infinite colour becomes a bounded value
  (`VICTORY_NAN_GUARD_MAX`, default 64) and an infinite alpha 1 or 0.
- Frames are scaled no larger than the display mode where the window is a
  whole multiple of it (`present_size`).
- A batch of picture fixes ported from other forks: placed views over
  host-written textures, raw views kept inside their buffers, format 191,
  straddling 16-bit loads, the legacy multiply's denormals, textures read
  as zeros looked at again sooner.

### Frame generation

- **Direct mode**: the runtime dispatches AMD FSR 3.1 frame generation
  itself and presents from a thread of its own, so the title's thread never
  waits for a present (`frame_gen_mode = direct`).
- **Steady pacing**: presents follow a clock of the runtime's own, a cushion
  behind the title's frames (`VICTORY_FRAME_GEN_CUSHION`, default 30 %).
- **Whole-refresh lock**: with vsync a tick is a whole number of refreshes,
  and `fps_limit` gains 18 and 24 for 144 Hz displays.
- Frame generation at a smaller size than the window
  (`frame_gen_resolution`), on Series X through the title's FidelityFX path
  (`series_x_upscaler`).
- The log line counts captures of depth and motion and resets of the
  library ([docs/frame-generation.md](docs/frame-generation.md)).

### Performance

- Unified memory on AMD APUs under Wine: the card reads the title's page
  pool in place (`VICTORY_UMA`, with the preloaded shim in `tools/uma-shim`).
- Soft views, write-combined memory left on the card, one wait for flights
  a frame, the title's own frame-rate setting patched, the pipeline library
  working under vkd3d-proton, and the rest of the ranked list in
  [docs/performance.md](docs/performance.md), dead ends included.
- Ports from the NVIDIA fork (the texture pass's staged shortcut) and from
  Project Neptune VI v1.0.2 (wide sends, short safe copies, kept buffer
  views).
- Work taken off the submitting thread: snapshots and write-watch askings
  on a thread beside it, the send to the card's copies inside the
  submission's own call, and narrower askings (each about 4-5 ms a frame
  faster at the test scene).
- A descriptor-table cache was written, measured slower, and left off
  ([docs/table-cache.md](docs/table-cache.md)).

### Correctness

- `Wait32BitValueX` compares only the bits of its mask (`VICTORY_WAIT_MASK`).
- Console resource states are lowered to ones the PC runtime takes; host
  barriers get only the flags PC takes; host sampler heaps are capped at the
  PC limit of 2048.
- GameInput answers device output queries as the API does; DirectStorage
  rejects queue priorities outside its range.
- Dispatches wait for their pipeline, each wait with a budget of its own.
- The fixes needed on Linux are listed in
  [docs/performance.md](docs/performance.md): the shader loop that never
  ended under vkd3d-proton, raw typed loads, deep stacks for pipeline
  workers, and others.

### Tools

- A compact performance overlay by default (`perf_graph = on`); the full one
  with `perf_graph = full`.
- Settings in a file and an in-game menu ([docs/settings.md](docs/settings.md)).
- A built-in sampling profiler and per-pass GPU times
  ([docs/profiling-the-title.md](docs/profiling-the-title.md)).
- `victory.exe upscaler-check` tests the FSR libraries without the title.
- A Linux launcher script (`tools/linux/play.sh`) and the unified-memory
  shim (`tools/uma-shim`).
- An inventory of every `VICTORY_*` switch ([docs/switches.md](docs/switches.md)).
