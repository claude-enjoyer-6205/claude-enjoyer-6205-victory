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
default, sets nothing: a file without a `preset` line runs as before. The two
presets cover the same settings: `render_resolution`, `render_scale`,
`upscale_mode` and every `game_*` setting but
`game_rt_quality`. No preset touches ray tracing (`ray_tracing`,
`game_rt_quality`): it stays as you set it. Nor does one touch frame generation, which stays its own switch.

- **balanced**: the defaults: `render_resolution` 1920x1080, `render_scale`
  1.0, `upscale_mode` performance, every covered
  `game_*` setting `game`.
- **performance**: `render_resolution` 1920x1080, `render_scale` 0.75,
  `upscale_mode` performance; `level_of_detail` 0.50,
  `game_small_cull` 2.0, `game_grass_lod` 0.5, `game_grass_shadows` low,
  `game_trees` low, `game_tree_tessellation` off, `game_sun_shadows` medium
  (the title's medium sun shadow map is smaller than its low one: 1280
  against 1536 px), `game_local_shadows` low, `game_particle_shadows` off,
  `game_long_shadows` off, `game_volumetric_light` low,
  `game_volumetric_march` low, `game_reflections` low,
  `game_water_reflections` low, `game_water_reflection_size` 256x128,
  `game_screen_shadows` 0, `game_ssro_samples` 1, `game_motion_blur` off,
  `game_decoration_shift` 1; the other covered `game_*` settings `game`.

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
| `preset` | `VICTORY_PRESET` (sets the settings below; see Presets) | custom, balanced, performance | custom | live |
| `ambient_level` | `VICTORY_AMBIENT` | 0 to 2 (0: off) | 0.30 | live |
| `ambient_with_rt` | `VICTORY_AMBIENT_WITH_RT` | on, off | on | live |
| `reflect_with_rt` | `VICTORY_REFLECT_WITH_RT` | on, off | on | live |
| `reflect_hold` | `VICTORY_AMBIENT_REFLECT` | 0.1 to 4 | 2.0 | live |
| `reflect_floor_hold` | `VICTORY_AMBIENT_REFLECT_SCREEN` | 0.05 to 2 | 0.50 | live |
| `ambient_shade` | `VICTORY_AMBIENT_SHADE` (strength) | 0 to 1 | 1.0 | live |
| `fullscreen` | `VICTORY_FULLSCREEN` | on, off | on | live |
| `hud` | `VICTORY_HUD` | on, off | on | live |
| `upscale_mode` | `VICTORY_UPSCALE_MODE` (a launcher's `--console`) | performance, quality | performance | restart |
| `upscaler` | `VICTORY_UPSCALER` | fsr4, fsr1, bilinear | fsr4 | live |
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
| `frame_generation` | `VICTORY_FRAME_GENERATION` | none, 1x, 2x, 3x, 4x (`on`, `off` read as 2x, none) | none | live |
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
| `level_of_detail` | `VICTORY_LOD_LEVEL` (writes the title's lodScale global) | 0.3 to 1 | 1.00 | live |
| `skip_intro` | `VICTORY_AUTO_ENGAGE` (and the launcher's `-skipToIIS`) | on, off | on | restart |
| `kbm_controls` | `VICTORY_KBM_GTA` | on, off | on | live |
| `mouse_sensitivity` | `VICTORY_MOUSE_SENS` | 0.1 to 5 | 1.0 | live |
| `mouse_invert_y` | `VICTORY_MOUSE_INVERT_Y` | on, off | off | live |
| `ray_tracing` | `VICTORY_BVH_BUILDER` | on, off | on | restart |
| `game_lod_scale` | `VICTORY_GAME_LOD_SCALE` | game, 0.5, 0.6, 0.8, 1.0, 1.2, 1.5 | game | restart |
| `game_grass_lod` | `VICTORY_GAME_GRASS_LOD` | game, 0.25, 0.5, 0.75, 1.0, 1.5 | game | restart |
| `game_texture_lod` | `VICTORY_GAME_TEXTURE_LOD` | game, 0.5, 0.75, 1.0, 1.5, 2.0 | game | restart |
| `game_decoration_shift` | `VICTORY_GAME_DECORATION_SHIFT` | game, 0, 1, 2 | game | restart |
| `game_small_cull` | `VICTORY_GAME_SMALL_CULL` | game, 0.5, 1.0, 2.0, 4.0 | game | restart |
| `game_mip_bias` | `VICTORY_GAME_MIP_BIAS` | game, -1.0, -0.5, 0.0, 0.5, 1.0 | game | restart |
| `game_anisotropic` | `VICTORY_GAME_ANISOTROPIC` | game, 0, 2, 4, 8, 16 | game | restart |
| `game_motion_blur` | `VICTORY_GAME_MOTION_BLUR` | game, on, off | game | restart |
| `game_motion_blur_scale` | `VICTORY_GAME_MOTION_BLUR_SCALE` | game, 0.25, 0.5, 0.75, 1.0 | game | restart |
| `game_water_reflection_size` | `VICTORY_GAME_WATER_REFLECTION_SIZE` | game, 256x128, 512x256, 1024x512 | game | restart |
| `game_ssro_samples` | `VICTORY_GAME_SSRO_SAMPLES` | game, 1, 2, 4 | game | restart |
| `game_screen_shadows` | `VICTORY_GAME_SCREEN_SHADOWS` | game, 0, 1, 2, 3 | game | restart |
| `game_particle_shadows` | `VICTORY_GAME_PARTICLE_SHADOWS` | game, on, off | game | restart |
| `game_long_shadows` | `VICTORY_GAME_LONG_SHADOWS` | game, on, off | game | restart |
| `game_tree_tessellation` | `VICTORY_GAME_TREE_TESSELLATION` | game, on, off | game | restart |
| `game_sharpen` | `VICTORY_GAME_SHARPEN` | game, on, off | game | restart |
| `game_fsr_sharpen` | `VICTORY_GAME_FSR_SHARPEN` | game, 0.0, 0.2, 0.4, 0.6, 0.8, 1.0 | game | restart |
| `game_vrs` | `VICTORY_GAME_VRS` | game, on, off | game | restart |
| `game_sun_shadows` | `VICTORY_GAME_SUN_SHADOWS` | game, low, medium, high, ultra | game | restart |
| `game_local_shadows` | `VICTORY_GAME_LOCAL_SHADOWS` | game, low, medium, high, ultra | game | restart |
| `game_grass_shadows` | `VICTORY_GAME_GRASS_SHADOWS` | game, low, medium, high, ultra | game | restart |
| `game_reflections` | `VICTORY_GAME_REFLECTIONS` | game, low, medium, high, ultra | game | restart |
| `game_water_reflections` | `VICTORY_GAME_WATER_REFLECTIONS` | game, low, medium, high, ultra | game | restart |
| `game_volumetric_light` | `VICTORY_GAME_VOLUMETRIC_LIGHT` | game, low, medium, high, ultra | game | restart |
| `game_volumetric_march` | `VICTORY_GAME_VOLUMETRIC_MARCH` | game, low, medium, high, ultra | game | restart |
| `game_trees` | `VICTORY_GAME_TREES` | game, low, medium, high, ultra | game | restart |
| `game_rt_quality` | `VICTORY_GAME_RT_QUALITY` | game, low, medium, high, ultra | game | restart |
| `game_render_scale` | `VICTORY_GAME_RENDER_SCALE` | game, full, 3/4, 2/3, 1/2 | game | restart |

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
  upsampling and sharpening). `fsr1`: a plain filter stands in for the
  title's upscaler (no anti-aliasing: a fallback), FSR 1 to the window.
  `bilinear`: plain filters for both. `sharpness` sets the sharpening of
  both. The menu's green line says what runs now.

  AMD's libraries are not part of this source. Put
  `amd_fidelityfx_loader_dx12.dll` and `amd_fidelityfx_upscaler_dx12.dll`
  from the FidelityFX SDK's `Kits/FidelityFX/signedbin` folder (SDK 2.4
  has FSR 4.1.2) in a folder `fsr` next to `victory.exe`, or name their
  folder in `VICTORY_FSR_DIR`. Without them `fsr4` is `fsr1`. Under Proton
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
  made: their cost alone. `3x` and `4x` are held to `2x` (logged once):
  the swap chain of the SDK (2.3.0) shows one made frame between two, and
  FSR 3.1's provider makes one. A file's `on` and `off` from before still
  read as `2x` and `none`. It needs the `fsr4` upscaler and a title that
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
  for each one rendered (half at `2x`; a third, a quarter at `3x`, `4x` if
  they were not held to `2x`). `frame_gen_async` works the frames out on a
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
  background (an experiment).
- **Start.** `skip_intro` skips the intro films and presses A on the first
  screen. The films are skipped by an argument the launcher passes; without a
  launcher only the A press applies.
- **Controls.** `kbm_controls` swaps the keyboard's stand-in pad (the pad
  the title sees while no controller is connected, or always with one pad)
  for a PC-style keyboard and mouse layout, from the
  Belobug/VIctory-Belobug-AMD fork (PR #295;
  `crates/victory-hle/src/modules/gameinput.rs`, `PC_BUTTONS`). Off: the
  stand-in pad's own keys (W/A/S/D, I/J/K/L, Z and C triggers, Q/E
  shoulders). On:

  | Key or button | Pad | | Key or button | Pad |
  |---|---|-|---|---|
  | W/A/S/D | left stick | | Tab | LB |
  | mouse (in mouse look), I/J/K/L | right stick | | Q | RB |
  | left mouse button | RT | | Ctrl (left, right) | L3 |
  | right mouse button | LT | | C, Caps Lock, H, middle button | R3 |
  | Shift (left, right), Enter | A | | E, Right arrow | d-pad right |
  | Space, X | X | | M, Up arrow | d-pad up |
  | R, Backspace | B | | Z, Down arrow | d-pad down |
  | F | Y | | G, Left arrow | d-pad left |
  | Esc, P | Menu | | V | View |

  F2 or `` ` `` / `~` (the key left of 1 on a US layout) turns mouse look
  on and off: the cursor is hidden over the window and put back at its
  centre each poll (8 ms), and how far it moved turns the right stick,
  smoothed (`mouse_sensitivity`; `mouse_invert_y` flips up and down). Esc,
  P, losing the focus, a controller taking the stand-in pad's place and the
  settings menu (F9) each turn it off and show the cursor. A mouse button
  counts only when pressed over the window's client area (or in mouse
  look), not one held from outside and dragged in. None of these keys is
  one of the runtime's own (F3 overlay, F9 menu, F10, F11 and Alt+Enter
  fullscreen); while the settings menu is open the title gets none of
  them, mouse included. Under Proton the warp is `SetCursorPos` (no raw
  input, no `ClipCursor`); a desktop that refuses pointer warps turns
  mouse look off again at once (the log says so).
- **Ray tracing (unstable).** `ray_tracing` runs the title's structure
  builder (`docs/ray-tracing.md`). Nothing is lit by rays yet, and a run
  with it on may hang or crash: leave it off unless you are working on it.
- **Game graphics.** The title's own graphics tunables, from the title's
  settings file (`settings/settings.xml` in its storage folder,
  `<data>/<title id>/storage`). Each setting is named after the field it
  sets (in brackets in its help). `game`, the default of every one, leaves
  the field as the title has it. The title reads the file once, at its
  start, so every one applies at the next start.

  Before the title starts (`crates/victory-settings/src/title_graphics.rs`,
  called from `apps/victory/src/run.rs` once the storage folder is known),
  the runtime writes each value that is not `game` into the file: in the
  field's line, or in a new line at the end of its section (`<graphics>`
  or `<advancedGraphics>`, the one the title reads the field from). Every
  other line stays byte for byte. The first change keeps the title's own
  file as `settings.xml.victory-orig`, and `settings.xml.victory-applied`
  notes what was written. A setting put back on `game` gives its field the
  title's own value again (or takes out the line the runtime added), as
  long as the field still holds what the runtime wrote: if the title's own
  menu has changed it since, the title's value stays. Before the title's
  first start there is no file, and nothing is written until the next. The
  log says what was done in one line:
  `game settings  lodScale=0.800000, ...; restored grassLod`.

  The settings marked "(experimental)" are quality levels (`low` to `ultra`,
  written `Low` to `Ultra` as the title names them) that the title does not
  write to its file; whether it reads them from there, and whether its own
  presets put them back, has not been seen. `game_render_scale` writes the
  title's names of render scales (`Mode2o3` for 2/3); which of them the
  field takes is inferred. `game_vrs` is off in the title's file and has not
  been tried with this runtime. None of the values turns ray tracing off. What the numbers
  of `game_texture_lod` and `game_screen_shadows` do has not been measured.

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
