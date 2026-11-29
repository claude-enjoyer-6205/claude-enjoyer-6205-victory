# Settings

Performance and graphics settings live in one file, `settings.cfg` in the data
folder (`data_dir`, `VICTORY_DATA_DIR`), and can be changed from a menu in the
running game. `victory run` writes the file the first time, with every setting
and its default as a comment.

```
# a comment
ambient_level = 0.8        # brighter interiors
pipeline_wait_ms = 500
unified_memory = on
```

Lines are `key = value`; `#` starts a comment; keys the runtime does not know
are named in the log and ignored, as are values a setting cannot take (a
number out of range is held to the range).

## Where a value comes from

Each setting stands for one `VICTORY_*` switch. For each, in this order:

1. the switch set in the environment by you (`VICTORY_AMBIENT=1 ...`);
2. the setting's line in `settings.cfg`;
3. the default.

At the start of a run, before anything reads a switch, the runtime sets the
switches of every setting you did not set yourself, so the rest of the runtime
reads them as it always did. A setting whose switch you set in the environment
is shown in the menu as held by the environment and cannot be changed there.

A launcher that exports defaults of its own names those variables in
`VICTORY_SETTINGS_DEFAULTED` (separated by commas); they then count as
defaults, not as set by you, and the file decides. The runtime adds the
switches it set itself to that list, for a title that starts the runtime
again.

## Live or at the next start

- **live**: applies in the running game: at once from the menu, within a
  second of saving the file (it is read again twice a second).
- **restart**: read once when the game starts. The menu marks a changed one
  with `* restart` until then.

## Presets

`preset` (first in the menu) sets several settings at once. `custom`, the
default, sets nothing: a file without a `preset` line runs as before. The
presets cover the same settings: `render_resolution`, `render_scale`,
`upscale_mode`, `level_of_detail` and every `game_*` setting but
`game_rt_quality`. No preset touches ray tracing (`ray_tracing`,
`game_rt_quality`): it stays as you set it. Nor does one touch frame generation, which stays its own switch.

- **balanced**: the defaults: `render_resolution` 1920x1080, `render_scale`
  1.0, `upscale_mode` performance, `level_of_detail` 1.00, every covered
  `game_*` setting `game`.
- **performance**: `render_resolution` 1920x1080, `render_scale` 0.75,
  `upscale_mode` performance; `level_of_detail` 0.40, `game_motion_blur`
  off, `game_particle_shadows` off, `game_volumetric_march` low; and, at the
  title's own values on this console (so that nothing else turns them up),
  `game_screen_shadows` 0, `game_tree_tessellation` off, `game_sun_shadows`
  medium (the title's medium sun shadow map, 1280 px, is its smallest),
  `game_local_shadows` low, `game_grass_shadows` low,
  `game_volumetric_light` low, `game_trees` low; the others `game`.
- **ultra_perf**: the cheapest of everything, looks aside, at performance's
  upscaling (`render_resolution` 1920x1080, `render_scale` 0.75,
  `upscale_mode` performance): performance's values, and `level_of_detail`
  0.15, `game_texture_lod` 0.5, `game_mip_bias` 1.0, `game_sharpen` off,
  `game_vrs` on.

Measured at the deck with a still camera (release builds, three runs of
each, a restart each; game RAM: the title process's resident memory):

| preset | ms a frame | draws a frame | game RAM |
|---|---|---|---|
| balanced | 40.5 | 5,400 | 3.0 GB |
| performance | 36.5 (-4) | 4,500 | 2.95 GB |
| ultra_perf | about 36 (-4.5) | 4,400 | 2.86 GB |

Level of detail is what the frame time follows (it cuts draws, and frames
are bound by the CPU's recording of draws): 0.50 gave nothing measurable
against 1.00, 0.40 gave -4 ms, 0.15 a further -0.5 to -0.9 ms against
0.30. Card memory is full (its 4 GB) in all three: the title fills what it
is given. The other game settings changed no frame time in this scene.

How a preset and its settings go together:

1. **Chosen** in the menu, or by changing the `preset` line while the game
   runs, a preset sets every setting it covers, as if each were changed by
   hand: each line is written to the file, live ones apply at once and the
   others show `* restart`.
2. **A covered setting changed** afterwards to another value than the
   preset's (in the menu, or in the file while the game runs) turns `preset`
   to `custom`; the other values stay. Setting it back does not choose the
   preset again: a preset is only ever chosen.
3. **At the start of a run** (and when the file is read again with its
   `preset` line unchanged), a covered setting without a line (or whose value
   it cannot take) gets the preset's value; one with a line keeps it. If such
   a line differs from the preset's value, `preset` is `custom`, and the file
   is rewritten to say so: `preset = custom`, plus the preset's values in
   lines of their own for the covered settings that had none, so that the
   values in effect stay the same. So `preset = performance` alone in a file
   runs with all of performance's values; with `game_trees = high` too, the
   trees are high, the rest is performance's, and the preset is `custom`. To
   switch presets by editing the file while the game is not running, take
   out the covered lines (or pick the preset in the menu).
4. **The environment** wins as ever: a covered switch set in the environment
   is neither changed by a preset nor turns it `custom`. A `VICTORY_PRESET`
   set in the environment fills the covered settings without a line and never
   turns `custom`.

A launcher that reads a setting from the file by itself (`upscale_mode`)
sees only the lines written: rule 3 fills values in the runtime alone.
Both presets have `upscale_mode` at its default, so that makes no difference.

## The settings

| Key | Switch | Values | Default | Applies |
|-----|--------|--------|---------|---------|
| `preset` | `VICTORY_PRESET` (sets the settings below; see Presets) | custom, balanced, performance, ultra_perf | custom | live |
| `ambient_level` | `VICTORY_AMBIENT` | 0 to 2 (0: off) | 0.30 | live |
| `ambient_with_rt` | `VICTORY_AMBIENT_WITH_RT` | on, off | on | live |
| `reflect_with_rt` | `VICTORY_REFLECT_WITH_RT` | on, off | on | live |
| `reflect_hold` | `VICTORY_AMBIENT_REFLECT` | 0.1 to 4 | 2.0 | live |
| `reflect_floor_hold` | `VICTORY_AMBIENT_REFLECT_SCREEN` | 0.05 to 2 | 0.50 | live |
| `ambient_shade` | `VICTORY_AMBIENT_SHADE` (strength) | 0 to 1 | 1.0 | live |
| `fullscreen` | `VICTORY_FULLSCREEN` | on, off | on | live |
| `hud` | `VICTORY_HUD` | on, off | on | live |
| `upscale_mode` | `VICTORY_UPSCALE_MODE` (a launcher's `--console`) | performance, quality | performance | restart |
| `upscaler` | `VICTORY_UPSCALER` | fsr4, fsr3.1, fsr1, bilinear | fsr4 | live |
| `sharpness` | `VICTORY_SHARPNESS` | 0 to 1 (0: none) | 0.25 | live |
| `fps_limit` | `VICTORY_FPS_LIMIT` | display, off, 18, 24, 30, 40, 45, 60, 90, 120, 144, title | display | live |
| `vsync` | `VICTORY_VSYNC` | on, off | off | live |
| `display_mode` | `VICTORY_DISPLAY_MODE` | 3840x2160, 3200x1800, 2560x1440, 1920x1080, 1600x900, 1280x720 | 1920x1080 | restart |
| `present_size` | `VICTORY_PRESENT_SIZE` (auto, window, render) | auto, window, render | auto | live |
| `render_resolution` | `VICTORY_OUTPUT` | native, 2560x1440, 1920x1080, 1664x936, 1280x720 | 1920x1080 | restart |
| `render_scale` | `VICTORY_RENDER_SCALE` | title, 0.5, 0.6, 0.75, 0.85, 1.0 | 1.0 | restart |
| `series_x_upscaler` | `VICTORY_SERIES_X_UPSCALER` | on, off | off | restart |
| `perf_graph` | `VICTORY_PERF_GRAPH` | off, on, full | on | live |
| `display` | `VICTORY_DISPLAY` | 0 to 8 | 1 | live |
| `frame_generation` | `VICTORY_FRAME_GENERATION` | none, 1x, 2x (`on`, `3x`, `4x` read as 2x; `off` as none) | none | live |
| `frame_gen_mode` | `VICTORY_FRAME_GEN_MODE` | swapchain, direct | swapchain | live |
| `frame_gen_resolution` | `VICTORY_FRAME_GEN_RESOLUTION` (1080, 900, 720, screen) | screen, 1080p, 900p, 720p | 1080p | live |
| `frame_gen_async` | `VICTORY_FRAME_GEN_ASYNC` | on, off | on | live |
| `frame_gen_pacing` | `VICTORY_FRAME_GEN_PACING` | default, power, catchup | power | live |
| `frame_gen_min_fps` | `VICTORY_FRAME_GEN_MIN_FPS` | 0 to 60 (0: off) | 0 | live |
| `frame_gen_debug` | `VICTORY_FRAME_GEN_DEBUG` | on, off | off | live |
| `unified_memory` | `VICTORY_UMA` (auto: auto, on: 2, off: 0) | auto, on, off | auto | restart |
| `card_buffers` | `VICTORY_CARD_BUFFERS` | on, off | on | restart |
| `texture_no_wait` | `VICTORY_TEXTURE_NO_WAIT` | on, off | on | live |
| `pipeline_wait_ms` | `VICTORY_PIPELINE_WAIT_MS` | 0 to 12000 | 500 | live |
| `texture_stage_ms` | `VICTORY_TEXTURE_STAGE_MS` | 50 to 2000 | 250 | live |
| `texture_stage_mb` | `VICTORY_TEXTURE_STAGE_MB` | 32 to 1024 | 256 | live |
| `texture_catchup` | `VICTORY_TEXTURE_CATCHUP` | on, off | on | live |
| `driver_background` | `VICTORY_D3D12_BACKGROUND` | on, off | on | restart |
| `audio_ahead_ms` | `VICTORY_AUDIO_AHEAD_MS` | 0 to 500 | 0 | live |
| `audio_buffer_ms` | `VICTORY_AUDIO_BUFFER_MS` | 0 to 200 (0: as the title asks) | 0 | restart |
| `runtime_nice` | `VICTORY_RUNTIME_NICE` (Linux nice of our threads; auto: 19 with <= 8 CPUs, else 0; the switch takes any 0-19) | auto, 0, 5, 10, 15, 19 | auto | restart |
| `level_of_detail` | `VICTORY_LOD_LEVEL` (writes the title's lodScale global) | 0.1 to 1 | 1.00 | live |
| `skip_intro` | `VICTORY_AUTO_ENGAGE` (and the launcher's `-skipToIIS`) | on, off | on | restart |
| `auto_restart` | `VICTORY_AUTO_RESTART` (see The menu) | on, off | off | live |
| `mouse_keyboard` | `VICTORY_MNK` | on, off | off | live |
| `mouse_bindings` | `VICTORY_MNK_BINDINGS` | default, or a file path | default | live |
| `kbm_controls` | `VICTORY_KBM_GTA` | on, off | on | live |
| `mouse_sensitivity` | `VICTORY_MOUSE_SENS` | 0.1 to 5 | 1.0 | live |
| `mouse_invert_y` | `VICTORY_MOUSE_INVERT_Y` | on, off | off | live |
| `ray_tracing` | `VICTORY_BVH_BUILDER` | on, off | on | restart |
| `game_texture_lod` | `VICTORY_GAME_TEXTURE_LOD` | game, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0 | game | live |
| `game_mip_bias` | `VICTORY_GAME_MIP_BIAS` | game, -1.0, -0.5, 0.0, 0.5, 1.0, 2.0, 3.0 | game | live |
| `game_motion_blur` | `VICTORY_GAME_MOTION_BLUR` | game, on, off | game | live |
| `game_motion_blur_scale` | `VICTORY_GAME_MOTION_BLUR_SCALE` | game, 0.25, 0.5, 0.75, 1.0 | game | live |
| `game_screen_shadows` | `VICTORY_GAME_SCREEN_SHADOWS` | game, 0, 1, 2, 3 | game | live |
| `game_particle_shadows` | `VICTORY_GAME_PARTICLE_SHADOWS` | game, on, off | game | live |
| `game_tree_tessellation` | `VICTORY_GAME_TREE_TESSELLATION` | game, on, off | game | live |
| `game_sharpen` | `VICTORY_GAME_SHARPEN` | game, on, off | game | live |
| `game_vrs` | `VICTORY_GAME_VRS` | game, on, off | game | live |
| `game_sun_shadows` | `VICTORY_GAME_SUN_SHADOWS` | game, low, medium, high, ultra | game | restart |
| `game_local_shadows` | `VICTORY_GAME_LOCAL_SHADOWS` | game, low, medium, high, ultra | game | live |
| `game_grass_shadows` | `VICTORY_GAME_GRASS_SHADOWS` | game, low, medium, high, ultra | game | live |
| `game_volumetric_light` | `VICTORY_GAME_VOLUMETRIC_LIGHT` | game, low, medium, high, ultra | game | live |
| `game_volumetric_march` | `VICTORY_GAME_VOLUMETRIC_MARCH` | game, low, medium, high, ultra | game | live |
| `game_trees` | `VICTORY_GAME_TREES` | game, low, medium, high, ultra | game | live |
| `game_rt_quality` | `VICTORY_GAME_RT_QUALITY` | game, low, medium, high (`ultra` crashed the game at start; read as low) | game | live |

What they do:

- **Lighting.** `ambient_level` and `ambient_shade` steer the stand-in for
  indirect light that is used while the title's ray tracing does not run
  (`crates/victory-gpu/src/ambient.rs`): the light's level, and how much
  darker creases and corners are.
- **Display.** `fullscreen` fills the monitor without a frame from the start
  (Alt+Enter and F11 still switch it at any time). `hud` shows or hides the
  figures in the window's caption (frame rate, GPU, CPU, memory, draws).
  `display_mode` is the television the title is told it is plugged into;
  below 3840x2160 it is an experiment.
  `render_resolution` (`VICTORY_OUTPUT`) makes the title render and output
  at one of its own modes in place of the size its saved settings hold, and
  `render_scale` (`VICTORY_RENDER_SCALE`) replaces its own upscaler's 2/3
  render scale; both patch the title's code at load, only where its bytes
  are the expected ones (`crates/victory-loader/src/resolution.rs`), and are
  off (`native`, `title`) by default.
  `series_x_upscaler` makes the title, told it is a Series X, render through
  its FidelityFX upscaler path as a Series S does (its renderer selection
  and that path's render size patched at load, each only over the expected
  bytes; `crates/victory-loader/src/resolution.rs`): the scene is drawn at
  `render_scale` of the output (`title`: 2/3) and FSR 4 upscales it, which
  also hands frame generation the depth and motion vectors it needs there.
  The frame without the interface is copied in front of the title's
  interface composite and handed to frame generation
  (`crates/victory-gpu/src/framegen/hudless.rs`). After the foxhound fork,
  which ported it from DexNom's. Off by default; Series S needs nothing.
  `perf_graph` (the menu's "Performance overlay") draws a box at the top
  left of the window, its figures four times a second:
  - the frame rate now (large; green from 25 fps, yellow from 14, orange
    below) and its average over the frames in the graph (`AVG`);
  - the title's render size and the window's (`1280X720>2560X1440`; one
    size when they are the same), draws a frame, and ms a frame waiting
    for the card to run our submissions (`GPU`);
  - the frame time (`FRAME`, ms), ms a frame preparing submissions
    (`SUB`), the frame rate of the slowest 1% of the frames in the graph
    (`1%`) and the longest of them (`MAX`, ms);
  - frame generation: `FRAME GEN OFF`, or its multiplier, the frames a
    second rendered (our presents; the large figure is this one too) and
    the frames a second shown, rendered and generated (`~` before it: an
    estimate, rendered times the multiplier, until frames shown are counted);
  - a bar a frame, newest at the right, taller is slower (green to 38 ms,
    yellow to 72, orange to 115, red past), with lines at 60, 30 and 15 fps
    where they fit and the time a full bar stands for under them;
  - `GPU`: the card's name and how busy it was; `VRAM`: the card's own
    memory in use and its budget, and the PC's memory shared with the card
    in use (`SHR`), as the system counts them for the run;
  - of the preparing, ms a frame of title memory copies (`CP`) and of
    texture updates (`TX`), and ms copying back what shaders wrote (`BK`);
  - `CPU`: the processor's name and use, and a bar for each logical core;
  - `VICTORY`: the run's private memory (`PRIV`) and working set (`WS`),
    draws dropped a frame (no host pipeline yet, `DROP`);
  - `RAM`: the PC's memory in use and in all, and the commit charge (`CMT`).

  A figure the system does not give is left out. The settings menu, when
  open, is drawn instead of the box.
- **Frame rate.** The title asks for a frame every 33.3 ms (the console's
  30 frames a second) and waits on the runtime's frame clock for each one.
  `fps_limit` sets that clock's interval instead: `display` is the
  monitor's refresh rate (60 if the system does not say), `off` no limit,
  `title` what the title asked for. The title's 30 is a setting of its
  own: its timers step by the time a frame took but never by less than
  1/30 s (so faster frames ran the game fast), and a limiter of its own
  held it to 30 frames a second some 30 s in. So the runtime gives the
  title the limit's rate as it starts (`display`: the monitor's; `off`:
  its own "no limit"): game time then keeps to the wall clock at any
  frame rate up to it. That part takes a restart: a limit raised in a
  running game stays held to the rate it started with (a limit lowered
  applies at once). `title` leaves the title its 30, and
  `VICTORY_TITLE_FPS=off` leaves it alone with any limit (the old
  behaviour; `VICTORY_TITLE_FPS=<n>` gives it a rate outright). The waits
  sleep, and spin only for the last millisecond and a half. `vsync` has
  each present wait for the display.
- **Upscaling.** The title renders at sizes of its own choosing, which
  depend on the console it is told it runs on, so `upscale_mode` picks the
  console (`victory run --console`; a launcher reads the setting and passes
  it):
  - `performance`: as a Series S the title renders 1280x720 and has its
    FidelityFX upscaler make a 1920x1080 frame of it. The runtime runs that
    upscaler on the host (below), and scales the finished frame to the
    window when it is shown.
  - `quality`: as a Series X it renders 2560x1440, resolves it over time and
    scales it to 3840x2160 by itself; the frame is scaled to the window only
    if the window is of another size.

  The title has no other sizes: there is no native, balanced or custom
  mode to offer.

  `upscaler` says what scales. `fsr4`: the title's upscaler is AMD's own
  Direct3D 12 library, run with the title's colour, depth, motion vectors
  and camera jitter; it picks FSR 4 where the card allows it and FSR 3.1
  otherwise. The frame to the window goes through FSR 1 (edge-adaptive
  upsampling and sharpening). `fsr3.1`: the same, with the library asked
  for its FSR 3.1 (3.1.6 in SDK 2.4) instead: about 1 ms of the card's time
  less a frame than FSR 4.1.2 on a Strix Halo at 720p to 1080p, a little
  softer. A change between `fsr4` and `fsr3.1` while running makes the
  other's context on its first frame and starts a new history.
  `VICTORY_FSR_VERSION` (start of a version's name, `3.1`, `2.3`) picks the
  version `fsr4` runs. `fsr1`: a plain filter stands in for the
  title's upscaler (no anti-aliasing: a fallback), FSR 1 to the window.
  `bilinear`: plain filters for both. `sharpness` sets the sharpening of
  both. The menu's green line says what runs now.

  AMD's libraries are not part of this source. Put
  `amd_fidelityfx_loader_dx12.dll` and `amd_fidelityfx_upscaler_dx12.dll`
  from the FidelityFX SDK's `Kits/FidelityFX/signedbin` folder (SDK 2.4
  has FSR 4.1.2) in a folder `fsr` next to `victory.exe`, or name their
  folder in `VICTORY_FSR_DIR`; `fsr3.1` uses the same two. Without them
  `fsr4` and `fsr3.1` are `fsr1`. Under Proton
  the library offers FSR 4 on an integrated Radeon only with
  `FSR4_UPGRADE=1` in the environment (GE-Proton 11); it needs no driver
  library, since the SDK's own FSR 4 is newer than the one Proton would
  fetch. `victory.exe upscaler-check --device` (or `--present`, with frame
  generation) checks the libraries without the title (docs/upscaler-check.md).
- **Frame generation.** `frame_generation` is how many frames are shown
  for each one the title renders, with AMD's FSR frame generation making
  the ones between and AMD's frame-generation swap chain showing them
  paced (`crates/victory-gpu/src/framegen.rs`). `none`: off. `2x`: a made
  frame between each two of the title's. `1x`: the swap chain and frame
  generation run (the frame's preparation and the pacing) but nothing is
  made: their cost alone. There is no `3x` or `4x`: the swap chain of the
  SDK (2.3.0) shows one made frame between two, and FSR 3.1's provider makes
  one. A file's `on`, `3x` and `4x` from before read as `2x`, and `off` as
  `none`. It needs the `fsr4` (or `fsr3.1`) upscaler and a title that
  upscales (`upscale_mode` `performance`): it is fed the depth, motion
  vectors and camera data the title hands its upscaler. Put
  `amd_fidelityfx_framegeneration_dx12.dll` from the same SDK beside the
  two libraries above. The swap chain is AMD's from the start only when
  frame generation is asked for (anything but `none`) then, or with
  `VICTORY_FRAME_GEN_SWAPCHAIN=1` (`0`: never); every value applies in the
  running game. From `none` the system's swap chain is replaced by AMD's
  at the next present (everything in flight settled first, as for a
  resize; tried once per value if it cannot be made), and back at `none`
  for 30 frames the system's returns, so that `none` is a way out if
  AMD's swap chain shows nothing. The library picks FSR 3.1's
  interpolation, or FSR 4's on cards that have it. The title's interface plane and the settings
  menu go on a texture of their own that the swap chain lays over every
  frame it shows, so they are not moved with the picture. While it runs,
  `fps_limit` `display` is the monitor's rate divided by the frames shown
  for each one rendered (half at `2x`). `frame_gen_async` works the frames out on a
  compute queue of their own, beside the next frame's work.
  `frame_gen_resolution` is the most lines frame generation works at:
  while it runs on a window taller than that, AMD's swap chain's buffers
  are of that height (the window's shape kept: 1728x1080 on a 3072x1920
  screen at `1080p`), the title's frame is scaled to that size, frame
  generation, the interface's texture and the menu and overlay are made at
  it, and the system stretches every presented frame, made or rendered, to
  the window (`DXGI_SCALING_STRETCH`; under Proton vkd3d-proton's present
  blit). The interface and the overlay are drawn at the smaller size and
  come out at about their usual size, a little softer. `screen`: the
  window's own size, as before. A change resizes the swap chain's buffers
  as a window resize does.
  `frame_gen_mode` `direct` leaves AMD's swap chain out: we dispatch
  frame generation ourselves (AMD's frame-generation context alone, fed
  as above) into a texture of ours and present the made frame and then
  the title's on the system's swap chain, from a presenting thread of
  ours (`crates/victory-gpu/src/framegen/direct.rs`): the made frame at
  the midpoint between the title's last present and the predicted next
  one, the title's frame half the measured interval after it, and with
  `vsync` each on a refresh of its own. The made frame is dropped when a
  newer frame of the title's is already waiting or async compute has not
  made it in time. The interface, the menu and the overlay are laid
  over both frames by us. `frame_gen_async` puts the generation on a
  compute queue of ours. `frame_gen_resolution` applies as with AMD's
  swap chain. `frame_gen_pacing` applies too: `default` sleeps and spins
  the last millisecond, `power` only sleeps, `catchup` spins with a
  smaller margin and gets back to the title's own times sooner when
  behind. `frame_gen_min_fps` (direct mode alone) makes no frames while
  the title renders fewer frames a second than it (a made frame holds the
  title's back half an interval, felt at a low rate), and makes them
  again a tenth above it; `0` (the default) always makes them. Switches
  for comparing: `VICTORY_FRAME_GEN_DIRECT_PACE=legacy` (the made frame at
  once, dropped when the title's comes early),
  `VICTORY_FRAME_GEN_VSYNC_ALIGN=0` (with `vsync`, presents not aimed at
  refreshes), `VICTORY_FRAME_GEN_RING_FENCE=0` (the depth and motion
  copies written in plain turn, even while a generation may read them).
  Turned to `direct` while AMD's swap chain presents, the
  system's replaces it after 30 frames; back to `swapchain`, AMD's is
  made again. A call of the library that fails turns frame generation
  off (logged once) until `frame_generation` is `none` and back. Beside
  the frame-rate line, `frame generation (direct):` counts the frames
  presented, the made frames dropped (and why), the title's frames
  superseded by newer ones before they were shown, those shown without a
  made frame for `frame_gen_min_fps`, how far the made frames were off
  their time, the generation's time on the card and the presenting
  thread's waits.
  `frame_gen_pacing` tunes how the frames are spaced: `power` lets the
  pacing sleep where it would spin (less processor time, less precise),
  `catchup` finds its way back to a higher rate sooner after a heavy
  stretch. `frame_gen_debug` draws AMD's marks on the frames it makes
  (coloured bars at the sides, and a mark where it starts afresh).
- **Performance.** `unified_memory` lets an APU's GPU read title memory in
  place; it needs the patched driver or the preloaded shim, both of which
  the launcher sets up, so the launcher reads this one from the file itself.
  With the patched RADV built (`docs/unified-memory.md`), the launcher
  exports `VICTORY_UNIFIED=1` and `VICTORY_UMA=0` outright unless the line
  says `off`, and what follows about the shim does not apply. `auto` (the default) is on under Wine when the
  shim is loaded into the process and off otherwise; the runtime tells by
  the shim's counters file. `on` asks for it without the shim too (the host
  then hands back copies), and `off` turns it off. The switch takes the same
  words: `VICTORY_UMA` unset or `auto`, `2` (`1`: the page pool only), `0`. `card_buffers` keeps buffer copies in the card's
  memory. `texture_no_wait` reads textures without waiting for title memory
  to hold still (a texture may show a frame late). `pipeline_wait_ms` is the
  most one frame waits for pipelines still being built: lower is smoother
  while shaders compile, and objects appear a moment later. `texture_stage_ms`
  and `texture_stage_mb` bound the time and the bytes a frame spends bringing
  in textures, and `texture_catchup` raises that pace while a long queue is
  due; the three apply from the next frame's texture pass. `texture_stage_mb`
  at its default (192) leaves the bytes to the card's memory. `driver_background` off stops the driver recompiling shaders in the
  background (an experiment). `runtime_nice` (Linux, under Wine) gives our
  own threads and the drivers' that Linux nice, so that the title's threads
  run first: with 4 busy cores the title's sound mixer otherwise misses its
  10 ms blocks and the game's sound cuts out many times a second. `auto`
  (the default) does it, at 19, only when the process sees 8 logical
  processors or fewer; on a bigger desktop other programs would outrank our
  threads. 0 leaves every thread at nice 0. `audio_ahead_ms` decodes XMA voices that far past
  the ring the title reads them from (0: as it reads; no gain was measured).
  `audio_buffer_ms` keeps that much of the title's output queued at the host
  (0: one block per period, as the title does it; no gain was measured).
- **Start.** `skip_intro` skips the intro films and presses A on the first
  screen. The films are skipped by an argument the launcher passes; without a
  launcher only the A press applies.
- **Controls.** Mouse and keyboard; the full guide and the default
  bindings are in [controls.md](controls.md).
  `mouse_keyboard` on: the keys and mouse buttons drive the pad by the
  bindings, beside any controller (their readings merged, each axis the one
  pushed further), and the mouse is captured while the game has the focus:
  the cursor hidden and kept at the window's centre, its movement turning the
  right stick (`mouse_sensitivity`, `mouse_invert_y`). The settings menu
  (F9), losing the focus, F2 or `` ` `` / `~`, and Esc or P (the title's
  pause menu and map) free it; a click on the window or F2 captures it
  again. `mouse_bindings` is `default` (the built-in keys) or a bindings
  file (relative: in the data folder; written with the defaults if it is
  not there), read again within a second of a change.
  `kbm_controls` (on by default, from the Belobug/VIctory-Belobug-AMD fork,
  PR #295) is the older half of it: with `mouse_keyboard` off, the
  keyboard's stand-in pad (the pad the title sees while no controller is
  connected, or always with one pad) still uses the bindings, and the
  mouse looks only while F2 or `~` has turned mouse look on. Both off: the
  stand-in pad's own keys (W/A/S/D, I/J/K/L, Z and C triggers, Q/E
  shoulders). None of the default keys is one of the runtime's own (F3
  overlay, F9 menu, F10, F11 and Alt+Enter fullscreen); while the settings
  menu is open the title gets none of them, mouse included. Under Proton
  the warp is `SetCursorPos` (no raw input, no `ClipCursor`); a desktop that
  refuses pointer warps turns mouse look off again at once (the log says
  so).
- **Ray tracing (unstable).** `ray_tracing` runs the title's structure
  builder (`docs/ray-tracing.md`). Nothing is lit by rays yet, and a run
  with it on may hang or crash: leave it off unless you are working on it.
- **Game graphics.** The title's own graphics tunables. Each setting is
  named after the field it sets (in brackets in its help). `game`, the
  default of every one, leaves the title alone; a setting put back on
  `game` gives the title its own value again.

  On this dump the title's settings file (`settings/settings.xml` in its
  storage folder) reaches none of them: the title runs with its console
  values whatever the file says (measured: every field of its settings
  collection keeps the console's value). So the runtime writes them in
  the title's memory as it runs (`crates/victory-gpu/src/titleknobs.rs`,
  GTA VI Series X 1.0.2.1 only): the field in the title's settings
  collection (which parts of the title read as they run) and every value
  the title's settings apply works out from it (the shadow, tree and
  volumetric values it hands on). Before it writes anything, each of them
  must hold what the title makes of its own value, or the setting is left
  alone and the log says so once; after that it writes only over the
  title's value or its own. The log says
  `VICTORY_GAME_TREES: the title's settings found (its own value 0)`.
  All but `game_sun_shadows` are live (the title reads them each frame);
  the sun shadow map is made at the start, so it takes a restart.

  What was seen with a still camera at the deck (one setting at a time, a
  phase each): `game_trees` high or ultra makes distant trees go (an
  island's woods turn to a few single trees: wrong, hence experimental);
  the others change no frame time beyond the scene's own noise and nothing
  seen in that scene (shadows, fog, blur and the like show in other
  places, or in motion). `game_mip_bias` reaches textures loaded after the
  change. The values of the "(experimental)" settings are the title's
  quality levels (`low` to `ultra`); none of them turns ray tracing off.

  Removed: `game_lod_scale` (the title's lodScale is `level_of_detail`),
  and, for doing nothing on this dump: the title reads `grassLod`, `decorationResolutionShift`,
  `anisotropicFiltering`, `waterReflectionResX/Y`, `ssroSampleCount`,
  `fsrSharpen`, `shadowLongShadows`, `reflectionQuality`,
  `waterReflectionQuality` and `scalingMode` from neither the file nor
  memory as it runs (written into its settings collection while it ran:
  no change), and `smallCullThreshold` changes nothing when written.
  Their switches (`VICTORY_GAME_GRASS_LOD` and so on) still write the file,
  as before (`crates/victory-settings/src/title_graphics.rs`).

The defaults are the ones the project's launcher has used on an AMD APU under
Proton. The frame-rate switches that are still experiments (`VICTORY_LATE_WAIT`,
`VICTORY_RELAY` and the like) are not settings; set them in the environment.

## The menu

| | Keyboard | Controller |
|-|----------|------------|
| open, close | F9 (Esc or Backspace also close) | View + Menu held for a third of a second (B also closes) |
| pick a setting | Up, Down | D-pad up, down |
| change it | Left, Right; Enter or Space for the next value | D-pad left, right; A for the next value |
| its default | Delete | X |

A change is written to `settings.cfg` at once. Live settings apply at once;
the others show `* restart`. A setting held by the environment is greyed.

With `auto_restart` on, closing the menu (F9, Esc or B from the list of
sections) while a restart setting is changed restarts the game: the menu
shows "Restarting to apply: ..." for two seconds, then the runtime ends the
title as a closed window does and writes `restart.request` into the data
folder (beside `settings.cfg`), and its exit code is 75. A launcher that
finds the file deletes it and starts the game again with the same
environment, without rebuilding (`tools/linux/play.sh` and the VIctory
Launcher, and `Play-VIctory.cmd` and `scripts\play.ps1` on exit code 75; at most five
restarts in two minutes). The title is not asked to save: progress since its
last autosave is lost. Off (the default), nothing restarts by itself.
`VICTORY_TEST_AUTORESTART=<seconds>` tries it without a keyboard: that far into
the run the menu opens, `game_trees` is set to `low` and the menu closes.

While the menu is open the title gets no input: pads read as at rest and no
keys are down, and the key or button that closed the menu is not passed on
either. So that the two buttons of the controller combination do not reach
the title on their way down, View and Menu each reach it a tenth of a second
late at all times.

The menu is copied onto the frame the title presents (an opaque panel in the
middle, from a built-in 5 by 7 dot font), so it shows at the title's own frame
rate: where the title takes a second a frame, so does the menu's picture. The
window's caption shows the picked setting and its value at once. Closed, the
menu costs a frame nothing.

## Adding a setting

Every setting is one entry of the table `SETTINGS` in
`crates/victory-settings/src/lib.rs`; the file's comments, the menu, the
checking of values and the precedence all come from it.

1. Add an entry where it belongs in the table (the order is the file's and
   the menu's; entries with the same `section` must be next to each other):

   ```rust
   Setting {
       key: "indirect_card_mb",              // the file's key: lower case and `_`
       label: "Indirect card budget (MB)",   // the menu's name, at most 27 letters
       env: "VICTORY_INDIRECT_CARD_MB",      // the switch it sets
       kind: Kind::Number { min: 0.0, max: 512.0, step: 16.0, decimals: 0 },
       default: "64",                        // written as the file would write it
       live: false,                          // true only with step 3
       section: "Performance",               // an existing heading, or a new one
       help: "One sentence for the file and the menu, at most 86 letters.",
   },
   ```

   The kinds: `Kind::Toggle { on: "1", off: "0" }` (`ON_OFF` for short; give
   the switch's own two texts if they differ), `Kind::Number { min, max,
   step, decimals }`, `Kind::Choice(&[("name", "switch text"), ...])`, and
   `Kind::Colour(&[("name", "r,g,b"), ...])`. The default is what the switch
   does when unset: at the start of a run the setting's value is put into the
   environment, so a default that differs from the code's changes behaviour.
2. Add its row to the table in this file (a test compares key, switch,
   default and live or restart).
3. Only for `live: true`: where the switch is read, read it again when
   settings change. In place of a `OnceLock` over `std::env::var`:

   ```rust
   static BUDGET: victory_settings::Cached = victory_settings::Cached::new();
   let mb = BUDGET.get("VICTORY_INDIRECT_CARD_MB", |v| v.and_then(|v| v.parse().ok()).unwrap_or(64));
   ```

   `Cached::get` hands the closure the switch's text now (the setting's
   value, else the environment's) and keeps the `u64` it returns until a
   setting changes; it is an atomic load otherwise. For other types use
   `victory_settings::var(name)` when `victory_settings::generation()` has
   moved (`crates/victory-gpu/src/ambient.rs` does). A crate that reads a
   live setting depends on `victory-settings`. A restart setting needs no
   change where it is read.
4. If a launcher exports a default for the switch, it must name the
   variable in `VICTORY_SETTINGS_DEFAULTED` (the project's launcher: use its
   `default NAME value` in place of `export NAME=${NAME:-value}`), or the
   file and the menu cannot change it.

The unit tests of `victory-settings` check the entry (default is a value,
key and switch unique, label and help fit the menu, the row here). The menu
shows 22 lines of headings and settings at a time and moves with the picked
one, so the list can grow.

Not for settings: switches that change how shaders are translated (the
shader cache is warmed ahead of a run, without the settings file), and
debugging switches.

## Launchers

A launcher decides what must be decided before the runtime starts: whether to
use the patched driver or preload the unified-memory shim
(`unified_memory`: the Linux launcher uses it only for `on`; then it picks the patched RADV if
it is built, exporting `VK_DRIVER_FILES`, `VICTORY_UNIFIED=1` and
`VICTORY_UMA=0` outright and not as defaults, else preload the shim and
leave the switch to the runtime; for `auto`, no line, or `off`, neither), and
whether to pass the argument that skips the intro films (`skip_intro`). It
reads those lines (and `upscale_mode`) from the same file, with the same order of
precedence, and names the defaults it exports in
`VICTORY_SETTINGS_DEFAULTED`.
