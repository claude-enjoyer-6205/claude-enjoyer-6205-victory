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
`upscale_mode`, `level_of_detail`, every "Game graphics" setting but
`game_rt_quality`, and the advanced game settings `max_perf` lowers (the
other presets keep those at `game`). No preset turns ray tracing's builder
off (`ray_tracing`), and only `max_fps` lowers `game_rt_quality`. Nor does one touch frame generation, which stays its own switch.

What a preset changes is mostly the picture. On the machine these were
measured on (an APU, 2026-11-30) a frame of the test scenes is 36 to 38 ms
under every preset, of which the card is busy 2 to 3 ms and the runtime's
own preparation on the CPU 22 to 24 ms: the lower presets gain most where
the card is the limit (a heavier scene, a slower card, a larger screen).


A preset set in the environment (`VICTORY_PRESET=performance`) sets every
setting it covers for that run, over the file's lines (the file stays as it
is); a covered setting's own switch set there still holds that setting.
- **original_s**: the game's own settings as a Series S runs it: every
  game setting at `game`, `level_of_detail` 1.00, `render_scale` title (the
  title's own scale), `upscale_mode` performance (the Series S path:
  1280x720 to 1080p). Only the game's settings are original: ray tracing's
  builder (which draws the night sky), the ambient and reflection stand-ins
  and the upscaling to the screen are the runtime's, and stay as they are
  set.
- **original_x**: the same on the Series X path (`upscale_mode` quality:
  the title's larger render size and its own temporal pass): `console_path`
  series_x, as original_s is series_s. Heavier: 48.1 ms a frame against
  38.2 to 40.2 on the test machine (the Series S worker's runs). Not with
  `frame_generation` 4x until that pair is cleared: it is the suspect for a
  test machine going offline (2026-11-30).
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
- **max_perf**: ultra_perf, and every setting of "Game settings (advanced)"
  that draws less at its lowest value (see there). What decides the people,
  the traffic and the play (densities, AI, physics, damage models) and the
  sound stay the title's. Not measured yet against ultra_perf.
- **max_fps**: max_perf lower still: `render_scale` 0.5 with
  `seriess_render_scale` on (the Series S scene follows it: 960x540, 0 to 3
  ms a frame gained in two runs, softer; off in every other preset, where the scene
  stays 1280x720 whatever `render_scale` says), `level_of_detail`
  0.10, `game_texture_lod` 0.25, `game_mip_bias` 2.0, `game_grass_lod` 0.25,
  and the cheapest of ray tracing: `game_rt_quality` low, `ambient_with_rt`
  and `reflect_with_rt` off (the only preset that covers these; another
  preset chosen after it does not raise them again). The builder
  (`ray_tracing`) stays as it is set: off, it gained no frame here (37.5
  against 37.3 ms a frame) and the night sky, the water and the night's
  lighting went (2026-11-30).
- **max_quality** (removed from the menu on 2026-11-30, a file's `max_quality` reads as `balanced`; was experimental: it may stop the game at its start; start
  it again): the other end: `render_scale` 1.0, `level_of_detail`
  1.00, and the game qualities raised as far as the title starts with them
  together on its Series S path (fresh starts, 2026-11-30): the shadows at
  high (`game_sun_shadows`, `game_local_shadows`, `game_grass_shadows`, soft,
  foliage and terrain shadows; tinted and long shadows and particle shadows
  on, far height shadows 1), the textures at ultra (quality and the four
  caps), tree tessellation on, `game_trees` medium (above it far trees go),
  imposters, tessellation, hair, hair simulation and fur at high, tattoo
  shift 0, grass distance 2. 41.5 ms a frame against balanced's 38.5 to
  38.8, 6,150 draws against 5,650. The title's pools there are small: with
  the lighting group, or the surface, volumetric and water group raised to
  high as well, the title stops 13 s into its start (each of those groups
  starts by itself, at +0 and +2.4 ms: set them by hand, one group at a
  time). At the title's own too: `game_terrain_quality`, the ray-traced sun
  and lamp shadows, texture detail and sharpness, motion blur, VRS. Ray
  tracing as you set it. Of five starts with exactly these values three
  ran (41.5 to 41.8 ms) and two stopped 13 to 16 s in: raised qualities
  written before the title's apply stop it some of the time, and which
  values do it every time is not settled (the groups above were told apart
  with one start each). The presets that lower (`max_perf`, `max_fps`) have
  not stopped in six starts.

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
| `preset` | `VICTORY_PRESET` (sets the settings below; see Presets) | custom, original_s, original_x, balanced, performance, ultra_perf, max_perf, max_fps | custom | live |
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
| `frame_generation` | `VICTORY_FRAME_GENERATION` | none, 2x, 3x, 4x (`on` reads as 2x; `off` and `1x` as none) | none | live |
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
  frame between each two of the title's. `3x` and `4x`: two
  and three frames between, AMD's one and frames of ours about it, always
  dispatched and presented by us (below). `1x` (pacing alone, nothing
  made) is no longer a choice: a file's `1x` reads as `none`, `on` as
  `2x` and `off` as `none`. It needs the `fsr4` (or `fsr3.1`) upscaler and a title that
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
  **`3x` and `4x`.** AMD's frame generation makes the frame halfway
  between two of the title's and no other: FSR 3.1's interpolation moves
  along half the motion, its provider writes one frame, its swap chain
  has one place for a made frame, and the API has nowhere to say where
  between the two a frame stands (SDK 2.3.0 and 2.4.0 alike; FSR 4's
  frame generation makes one frame too and wants a Radeon RX 9000). So
  the other frames are ours (`crates/victory-gpu/src/framegen/warp.rs`):
  a frame at a quarter of the way (`4x`) or a third (`3x`) is made from
  the two pictures nearest it in time of the title's frame before, AMD's
  frame and the title's frame now, each read where the thing at a pixel
  stood at that picture's time along the title's own motion vectors
  (each pixel with the vector of the nearest in depth of its
  neighbours), and the two mixed by how near each is; where they differ
  much (what moves without motion vectors) the nearer one is leaned to.
  A picture is turned down for a pixel where it does not show the
  pixel's thing: where what is seen at that place at the picture's time
  clearly moves otherwise (reckoned from the frame now's motion vectors
  and depth), or something nearer that clearly moves otherwise stood
  over the place then by its own motion; and one whose read passes
  within a few texels of such a thing gives way to one that reads clear
  of it. Beside a figure that stays mid-screen while the camera turns,
  one of the two pictures has the figure where the ground should be
  read, and the other alone is shown; taking the nearer in time wherever
  the two differed, as it was first done, put a second figure beside
  the first there. Only motion more than four tenths apart counts:
  things that move nearly alike (a railing's balusters and what is seen
  between them) are left to the mixing, or the railing is torn between
  the two pictures. At `4x` that is a frame of ours,
  AMD's, a frame of ours, the title's; at `3x` two of ours about AMD's,
  which is made but not shown itself. A frame of ours is one small pass
  over the picture at `frame_gen_resolution`'s size, beside AMD's
  generation once for each of the title's frames as at `2x`. They are
  always dispatched by us, whatever `frame_gen_mode` says (AMD's swap
  chain shows one made frame): turned to `3x` or `4x` while AMD's swap
  chain presents, the system's replaces it as for `direct`, and back at
  `2x` AMD's is made again. The steady clock ticks a third or a quarter
  of the title's interval, behind the time the card has each frame ready
  (the title's frame run and AMD's made behind it), with the cushion of 30
  percent of the interval (15 with `catchup`; `VICTORY_FRAME_GEN_CUSHION`).
  The title's frame is the last of its ticks, so it is shown two thirds
  (`3x`) or three quarters (`4x`) of an interval and the cushion after
  the card has it, where `2x` shows it half an interval after: more
  frames between cost that much more delay to the hand.
  `frame_gen_min_fps` holds as at `2x`: below it the title's frames are
  shown alone. Without the frame before (the first frame, a scene
  started afresh) AMD's frame is shown at each tick; if AMD's frame is
  not made within an interval, the frames between are made from the
  title's two frames alone. With `vsync` a tick is a whole number of
  refreshes, as at `2x`. Switches for comparing and looking:
  `VICTORY_FRAME_GEN_OURS_ALONE=1` (AMD's frame not made at all, every
  frame between ours from the title's two), `VICTORY_FRAME_GEN_WARP_LEAN`
  (0 to 1, how much the nearer picture is leaned to where the two
  differ; 1), `VICTORY_FRAME_GEN_WARP_VIEW` (`1`: the motion in place of
  the picture in frames of ours, `2`: where the two pictures differed,
  and in red, green or yellow where the first, the second or neither
  showed the pixel's thing),
  `VICTORY_FRAME_GEN_ONLY` (`ours`, `amd` or `title`: frames of that
  kind alone are presented, for shots of them), and
  `VICTORY_FRAME_GEN_READY_CLOCK=0` (`2x` dispatched by us is paced by
  the same clock behind the card's times, as `3x` and `4x` are; `0`
  paces it as before. Measured at about 23 frames a second rendered, two
  runs each: its presents 0.9 ms off their interval on average with the
  clock, at home and on a Radeon AI PRO R9700 alike, against 3.7 and
  4.3 ms at home and 2.0 and 2.3 ms on the R9700 without; frames shown
  46.7 and 48.5 a second against 40.0 and 44.3 at home, 46.3 and 47.5
  against 41.1 and 45.8 on the R9700). Beside the frame-rate
  line, `frame generation (direct), frames shown:` says the frames a
  second shown, how far apart and how evenly, how many were ours, and how
  long after its hand-over the card had a frame ready. Other pacings
  (`VICTORY_FRAME_GEN_DIRECT_PACE` `legacy` or `midpoint`) show `2x`.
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
  says `off`, and what follows about the shim does not apply. Only on an
  AMD APU: on a discrete card, or another vendor's, the launcher holds both
  switches off whatever the line says (title memory is copied there), and
  says so; the launcher's Detected list names the way taken
  (`docs/linux-proton.md` has the table). `auto` (the default) is on under Wine when the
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

## Game settings (advanced)

Every other field of the title's own settings collection
(`rage::fwSystemSettingsCollection`: graphics, advanced graphics, video, AI,
audio, population, physics), one setting each, in the menu's folder
**Game settings (advanced)** with a section per topic. Each is `game` by
default: the title's own value, untouched. Any other value is written into
the title's memory from the first frame on (`titleknobs`), as the "Game
graphics" settings are: into the collection's field, and, where the rule of
the title's settings apply is known, into the globals it derives (those are
the ones whose help says so, and they are live). A field the title reads only
as it starts takes the value at the next start (restart). The quality levels
are the title's own: low, medium, high, ultra (0 to 3). The title's HUD and
prompt settings are kept in another object and are not here; nor are the
output's (adapter, resolution, refresh rate) and `frameRateLimit`
(`fps_limit` is that).

What has been measured (2026-11-30, the test save with the camera held
still by `VICTORY_BENCH_STILL`, values written while the title ran, 10 to
12 s each, `VICTORY_TKNOB_SEQ`; noise of the frame time between phases
about 1.7 ms at home, 1.0 ms on the cloud PC):

- Read by the title as it runs, and only ever a cost above its own value:
  `game_vehicle_lod_bias` +1 (+31 ms a frame; -1: +8 ms),
  `game_imposter_quality` ultra (+28 ms), `game_rt_directional_shadows`
  medium (+18.5 ms), `game_rt_local_shadows` medium (+26 ms; the picture
  does not change: rays miss here). The title's own values of these are the
  cheapest already.
- Every other field tried (64 of them, at the value furthest from the
  title's own): no change of frame time or of draws beyond the noise, at
  home and on the cloud PC. For the fields with globals of the apply
  (ambient lighting, terrain, decals, particles, deep surfaces, hair, tinted
  shadows, small object cull) the globals held what was written. Whether the
  others are read at all after the title's start is not known from this: a
  value set before the start is written before the title's apply and is the
  test still to be made (per setting, a start each).
- Set before the title starts (2026-11-30, fresh starts on the test save;
  one start each, and such a stop has since been seen to come and go between
  starts of the same values, so read these as likely, not certain):
  ultra in the lighting, the shadow, or the surface, volumetric and water
  group stops the title 13 s into its start (its own check, as
  `game_rt_quality` ultra does); high in each of them runs. `ultra` is not
  offered for those settings and is read as high. The shadow group at high
  cost about 3 ms a frame (41.6 against 38.5 ms, 6,100 draws against 5,700),
  the surface, volumetric and water group about 2 ms, the lighting group
  nothing measurable; the texture group at ultra nothing.
  `game_terrain_quality` high set from the start stops the title the same
  way (written while it runs it did not): only low, the title's own, is
  offered. Tree tessellation on, tree quality medium, imposters high, hair
  and hair simulation high, tessellation, fur and water tessellation high
  all start.
- The console's own levels are low or medium for nearly everything (the
  help of each setting says which), so there is little below them: the
  `max_perf` preset sets them all to their lowest all the same.

**Lighting**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_ambient_lighting_quality` | `VICTORY_GAME_AMBIENT_LIGHTING_QUALITY` (`ambientLightingQuality`) | game, low, medium, high | game | live |
| `game_global_illumination_quality` | `VICTORY_GAME_GLOBAL_ILLUMINATION_QUALITY` (`globalIlluminationQuality`) | game, low, medium, high | game | restart |
| `game_lighting_quality` | `VICTORY_GAME_LIGHTING_QUALITY` (`lightingQuality`) | game, low, medium, high | game | restart |
| `game_reflection_quality` | `VICTORY_GAME_REFLECTION_QUALITY` (`reflectionQuality`) | game, low, medium, high | game | restart |
| `game_mirror_quality` | `VICTORY_GAME_MIRROR_QUALITY` (`mirrorQuality`) | game, low, medium, high | game | restart |
| `game_subsurface_scatter_quality` | `VICTORY_GAME_SUBSURFACE_SCATTER_QUALITY` (`subsurfaceScatterQuality`) | game, low, medium, high | game | restart |
| `game_alpha_transmission` | `VICTORY_GAME_ALPHA_TRANSMISSION` (`alphaTransmission`) | game, low, medium, high | game | restart |
| `game_timecycle_quality` | `VICTORY_GAME_TIMECYCLE_QUALITY` (`timecycleQuality`) | game, low, medium, high | game | restart |

**Shadows**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_shadow_soft_shadows` | `VICTORY_GAME_SHADOW_SOFT_SHADOWS` (`shadowSoftShadows`) | game, low, medium, high | game | live |
| `game_shadow_alpha_shadow_quality` | `VICTORY_GAME_SHADOW_ALPHA_SHADOW_QUALITY` (`shadowAlphaShadowQuality`) | game, low, medium, high | game | restart |
| `game_shadow_alpha_tinted_shadows` | `VICTORY_GAME_SHADOW_ALPHA_TINTED_SHADOWS` (`shadowAlphaTintedShadows`) | game, on, off | game | live |
| `game_shadow_long_shadows` | `VICTORY_GAME_SHADOW_LONG_SHADOWS` (`shadowLongShadows`) | game, on, off | game | restart |
| `game_terrain_shadow_quality` | `VICTORY_GAME_TERRAIN_SHADOW_QUALITY` (`terrainShadowQuality`) | game, low, medium, high | game | restart |
| `game_world_height_shadow_quality` | `VICTORY_GAME_WORLD_HEIGHT_SHADOW_QUALITY` (`worldHeightShadowQuality`) | game, 0, 0.5, 1 | game | live |

**Ray tracing**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_rt_directional_shadows` | `VICTORY_GAME_RT_DIRECTIONAL_SHADOWS` (`rtDirectionalShadows`) | game, low, medium, high, ultra | game | live |
| `game_rt_local_shadows` | `VICTORY_GAME_RT_LOCAL_SHADOWS` (`rtLocalShadows`) | game, low, medium, high, ultra | game | live |
| `game_rt_lod_light_shadows` | `VICTORY_GAME_RT_LOD_LIGHT_SHADOWS` (`rtLODLightShadows`) | game, on, off | game | restart |
| `game_rt_dynamic_shadows` | `VICTORY_GAME_RT_DYNAMIC_SHADOWS` (`rtDynamicShadows`) | game, on, off | game | live |

**Textures & streaming**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_texture_quality` | `VICTORY_GAME_TEXTURE_QUALITY` (`textureQuality`) | game, low, medium, high, ultra | game | restart |
| `game_texture_streaming_quality` | `VICTORY_GAME_TEXTURE_STREAMING_QUALITY` (`textureStreamingQuality`) | game, low, medium, high, ultra | game | restart |
| `game_max_tex_upgrades_per_frame` | `VICTORY_GAME_MAX_TEX_UPGRADES_PER_FRAME` (`maxTexUpgradesPerFrame`) | game, 1, 2, 5, 10, 20 | game | live |
| `game_anisotropic_filtering` | `VICTORY_GAME_ANISOTROPIC_FILTERING` (`anisotropicFiltering`) | game, 0, 2, 4, 8, 16 | game | restart |
| `game_ped_max_texture_quality` | `VICTORY_GAME_PED_MAX_TEXTURE_QUALITY` (`pedMaxTextureQuality`) | game, low, medium, high, ultra | game | restart |
| `game_ped_prop_max_texture_quality` | `VICTORY_GAME_PED_PROP_MAX_TEXTURE_QUALITY` (`pedPropMaxTextureQuality`) | game, low, medium, high, ultra | game | restart |
| `game_vehicle_max_texture_quality` | `VICTORY_GAME_VEHICLE_MAX_TEXTURE_QUALITY` (`vehicleMaxTextureQuality`) | game, low, medium, high, ultra | game | restart |
| `game_weapon_max_texture_quality` | `VICTORY_GAME_WEAPON_MAX_TEXTURE_QUALITY` (`weaponMaxTextureQuality`) | game, low, medium, high, ultra | game | restart |

**Per-category texture detail**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_tex_lod_scale_mat_high` | `VICTORY_GAME_TEX_LOD_SCALE_MAT_HIGH` (`texLodScale_Mat_High`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_mat_med` | `VICTORY_GAME_TEX_LOD_SCALE_MAT_MED` (`texLodScale_Mat_Med`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_mat_low` | `VICTORY_GAME_TEX_LOD_SCALE_MAT_LOW` (`texLodScale_Mat_Low`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_buildings` | `VICTORY_GAME_TEX_LOD_SCALE_BUILDINGS` (`texLodScale_Buildings`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_objects` | `VICTORY_GAME_TEX_LOD_SCALE_OBJECTS` (`texLodScale_Objects`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_hd` | `VICTORY_GAME_TEX_LOD_SCALE_HD` (`texLodScale_HD`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_orphan_hd` | `VICTORY_GAME_TEX_LOD_SCALE_ORPHAN_HD` (`texLodScale_OrphanHD`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_lod` | `VICTORY_GAME_TEX_LOD_SCALE_LOD` (`texLodScale_LOD`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_slod1` | `VICTORY_GAME_TEX_LOD_SCALE_SLOD1` (`texLodScale_SLOD1`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_slod2` | `VICTORY_GAME_TEX_LOD_SCALE_SLOD2` (`texLodScale_SLOD2`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_slod3` | `VICTORY_GAME_TEX_LOD_SCALE_SLOD3` (`texLodScale_SLOD3`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |
| `game_tex_lod_scale_slod4` | `VICTORY_GAME_TEX_LOD_SCALE_SLOD4` (`texLodScale_SLOD4`) | game, 0.25, 0.5, 1, 2, 4, 8, 16, 32 | game | restart |

**Level of detail**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_grass_lod` | `VICTORY_GAME_GRASS_LOD` (`grassLod`) | game, 0.25, 0.5, 0.75, 1, 1.5, 2 | game | restart |
| `game_small_cull_threshold` | `VICTORY_GAME_SMALL_CULL_THRESHOLD` (`smallCullThreshold`) | game, 0.5, 1, 2, 4 | game | live |
| `game_terrain_quality` | `VICTORY_GAME_TERRAIN_QUALITY` (`terrainQuality`) | game, low (above it the title stops at its start) | game | live |
| `game_imposter_quality` | `VICTORY_GAME_IMPOSTER_QUALITY` (`imposterQuality`) | game, low, medium, high, ultra | game | live |
| `game_vehicle_lod_bias` | `VICTORY_GAME_VEHICLE_LOD_BIAS` (`vehicleLodBias`) | game, -1, -0.5, 0, 0.5, 1 | game | live |
| `game_vehicle_hd_count` | `VICTORY_GAME_VEHICLE_HD_COUNT` (`vehicleHDCount`) | game, 0, 1, 2, 4, 8 | game | restart |
| `game_tessellation` | `VICTORY_GAME_TESSELLATION` (`tessellation`) | game, low, medium, high, ultra | game | restart |

**Characters**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_hair_quality` | `VICTORY_GAME_HAIR_QUALITY` (`hairQuality`) | game, low, medium, high, ultra | game | live |
| `game_hair_simulation_quality` | `VICTORY_GAME_HAIR_SIMULATION_QUALITY` (`hairSimulationQuality`) | game, low, medium, high, ultra | game | live |
| `game_hair_gpu_memory_budget` | `VICTORY_GAME_HAIR_GPU_MEMORY_BUDGET` (`hairGpuMemoryBudget`) | game, low, medium, high, ultra | game | restart |
| `game_fur_display_quality` | `VICTORY_GAME_FUR_DISPLAY_QUALITY` (`furDisplayQuality`) | game, low, medium, high, ultra | game | restart |
| `game_decoration_resolution_shift` | `VICTORY_GAME_DECORATION_RESOLUTION_SHIFT` (`decorationResolutionShift`) | game, 0, 1, 2, 3 | game | restart |

**Surfaces & decals**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_decal_quality` | `VICTORY_GAME_DECAL_QUALITY` (`decalQuality`) | game, low, medium, high | game | live |
| `game_deepsurface_quality` | `VICTORY_GAME_DEEPSURFACE_QUALITY` (`deepsurfaceQuality`) | game, low, medium, high | game | live |
| `game_pom_quality` | `VICTORY_GAME_POM_QUALITY` (`POMQuality`) | game, low, medium, high | game | restart |
| `game_damage_models_enabled` | `VICTORY_GAME_DAMAGE_MODELS_ENABLED` (`damageModelsEnabled`) | game, on, off | game | live |
| `game_particle_quality` | `VICTORY_GAME_PARTICLE_QUALITY` (`particleQuality`) | game, low, medium, high | game | live |
| `game_particle_lighting_quality` | `VICTORY_GAME_PARTICLE_LIGHTING_QUALITY` (`particleLightingQuality`) | game, low, medium, high | game | live |

**Volumetrics**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_volumetrics_quality` | `VICTORY_GAME_VOLUMETRICS_QUALITY` (`volumetricsQuality`) | game, low, medium, high | game | restart |
| `game_scattering_volume_quality` | `VICTORY_GAME_SCATTERING_VOLUME_QUALITY` (`scatteringVolumeQuality`) | game, low, medium, high | game | restart |
| `game_volumetrics_raymarch_resolution_unclamped` | `VICTORY_GAME_VOLUMETRICS_RAYMARCH_RESOLUTION_UNCLAMPED` (`volumetricsRaymarchResolutionUnclamped`) | game, on, off | game | restart |

**Water**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_water_quality` | `VICTORY_GAME_WATER_QUALITY` (`waterQuality`) | game, low, medium, high | game | restart |
| `game_water_lighting_quality` | `VICTORY_GAME_WATER_LIGHTING_QUALITY` (`waterLightingQuality`) | game, low, medium, high | game | restart |
| `game_water_reflection_res_x` | `VICTORY_GAME_WATER_REFLECTION_RES_X` (`waterReflectionResX`) | game, 256, 512, 1024, 2048 | game | restart |
| `game_water_reflection_res_y` | `VICTORY_GAME_WATER_REFLECTION_RES_Y` (`waterReflectionResY`) | game, 128, 256, 512, 1024 | game | restart |
| `game_water_reflection_ssr` | `VICTORY_GAME_WATER_REFLECTION_SSR` (`waterReflectionSSR`) | game, on, off | game | restart |
| `game_water_reflection_quality` | `VICTORY_GAME_WATER_REFLECTION_QUALITY` (`waterReflectionQuality`) | game, low, medium, high | game | restart |
| `game_water_refraction_quality` | `VICTORY_GAME_WATER_REFRACTION_QUALITY` (`waterRefractionQuality`) | game, low, medium, high | game | restart |
| `game_water_simulation_quality` | `VICTORY_GAME_WATER_SIMULATION_QUALITY` (`waterSimulationQuality`) | game, low, medium, high | game | restart |
| `game_water_surface_wave_sim_quality` | `VICTORY_GAME_WATER_SURFACE_WAVE_SIM_QUALITY` (`waterSurfaceWaveSimQuality`) | game, low, medium, high | game | restart |
| `game_water_tessellation_quality` | `VICTORY_GAME_WATER_TESSELLATION_QUALITY` (`waterTessellationQuality`) | game, low, medium, high | game | restart |

**Post-processing**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_motion_blur_limit` | `VICTORY_GAME_MOTION_BLUR_LIMIT` (`motionBlurLimit`) | game, 4, 8, 16, 32 | game | live |
| `game_sharpen_intensity` | `VICTORY_GAME_SHARPEN_INTENSITY` (`sharpenIntensity`) | game, 0, 0.5, 1, 1.5, 2 | game | restart |
| `game_fsr_sharpen` | `VICTORY_GAME_FSR_SHARPEN` (`fsrSharpen`) | game, 0, 0.2, 0.5, 1 | game | restart |
| `game_lens_flares_screen_res_div_exponent` | `VICTORY_GAME_LENS_FLARES_SCREEN_RES_DIV_EXPONENT` (`lensFlaresScreenResDivExponent`) | game, 0, 1, 2, 3 | game | live |
| `game_ssro_sample_count` | `VICTORY_GAME_SSRO_SAMPLE_COUNT` (`ssroSampleCount`) | game, 1, 2, 4, 8 | game | restart |
| `game_taa` | `VICTORY_GAME_TAA` (`taa`) | game, low, medium, high, ultra | game | restart |
| `game_map_msaa` | `VICTORY_GAME_MAP_MSAA` (`mapMSAA`) | game, on, off | game | restart |
| `game_async_compute_enabled` | `VICTORY_GAME_ASYNC_COMPUTE_ENABLED` (`asyncComputeEnabled`) | game, on, off | game | restart |
| `game_transfer_queues_enabled` | `VICTORY_GAME_TRANSFER_QUEUES_ENABLED` (`transferQueuesEnabled`) | game, on, off | game | restart |

**Display**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_hdr` | `VICTORY_GAME_HDR` (`hdr`) | game, on, off | game | restart |
| `game_hdr_intensity` | `VICTORY_GAME_HDR_INTENSITY` (`hdrIntensity`) | game, 0, 25, 50, 75, 100 | game | restart |
| `game_hdr_peak_brightness` | `VICTORY_GAME_HDR_PEAK_BRIGHTNESS` (`hdrPeakBrightness`) | game, 400, 600, 800, 1000, 1500, 2000 | game | restart |
| `game_hdr_black_levels` | `VICTORY_GAME_HDR_BLACK_LEVELS` (`hdrBlackLevels`) | game, 0, 25, 50, 75, 100 | game | restart |
| `game_hdr_filmic_mode` | `VICTORY_GAME_HDR_FILMIC_MODE` (`hdrFilmicMode`) | game, on, off | game | restart |
| `game_gamma` | `VICTORY_GAME_GAMMA` (`gamma`) | game, 5, 10, 15, 20, 25, 30 | game | restart |
| `game_desired_fps` | `VICTORY_GAME_DESIRED_FPS` (`desiredFPS`) | game, 30, 40, 60 | game | restart |
| `game_vsync` | `VICTORY_GAME_VSYNC` (`vSync`) | game, 0, 1, 2 | game | restart |
| `game_triple_buffered` | `VICTORY_GAME_TRIPLE_BUFFERED` (`tripleBuffered`) | game, on, off | game | restart |

**World**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_ped_density` | `VICTORY_GAME_PED_DENSITY` (`pedDensity`) | game, low, medium, high, ultra | game | restart |
| `game_vehicle_density` | `VICTORY_GAME_VEHICLE_DENSITY` (`vehicleDensity`) | game, low, medium, high, ultra | game | restart |
| `game_ai_behavior` | `VICTORY_GAME_AI_BEHAVIOR` (`behavior`) | game, low, medium, high, ultra | game | restart |
| `game_ai_components` | `VICTORY_GAME_AI_COMPONENTS` (`components`) | game, low, medium, high, ultra | game | restart |
| `game_ai_motion` | `VICTORY_GAME_AI_MOTION` (`motion`) | game, low, medium, high, ultra | game | restart |
| `game_ai_timeslicing` | `VICTORY_GAME_AI_TIMESLICING` (`timeslicing`) | game, low, medium, high, ultra | game | restart |
| `game_physics_quality` | `VICTORY_GAME_PHYSICS_QUALITY` (`quality`) | game, low, medium, high, ultra | game | restart |

**Audio**

| Key | Switch (title field) | Values | Default | Applies |
|---|---|---|---|---|
| `game_audio_voice_budget` | `VICTORY_GAME_AUDIO_VOICE_BUDGET` (`voiceBudget`) | game, low, medium, high, ultra | game | restart |
| `game_audio_ambisonic_budget` | `VICTORY_GAME_AUDIO_AMBISONIC_BUDGET` (`ambisonicBudget`) | game, low, medium, high, ultra | game | restart |
| `game_audio_environment_groups` | `VICTORY_GAME_AUDIO_ENVIRONMENT_GROUPS` (`environmentGroups`) | game, low, medium, high, ultra | game | restart |
| `game_audio_environment_metrics` | `VICTORY_GAME_AUDIO_ENVIRONMENT_METRICS` (`environmentMetrics`) | game, low, medium, high, ultra | game | restart |
| `game_audio_low_frequency_sound_update` | `VICTORY_GAME_AUDIO_LOW_FREQUENCY_SOUND_UPDATE` (`lowFrequencySoundUpdate`) | game, on, off | game | restart |

**Console path**

The console the title is told it is decides a great deal by itself: the
title asks "is this a Series S?" at 70 places of its code (the device type;
`crates/victory-loader/src/seriess.rs` lists every one with what it picks
there). Most size memory (budgets, pools, how many of a thing there is room
for) or pick data made for the console; a few lower a quality setting or a
quality value whatever the menu says. This section has the console itself
and a setting for each of those few. All take a restart.

- `console_path` (the menu's **Console**) is one name for two settings that
  already exist, and it follows them and sets them: `series_s` is
  `upscale_mode` `performance` (the default); `series_x` is `upscale_mode`
  `quality` with `series_x_upscaler` off; `x_with_fsr` is `quality` with
  `series_x_upscaler` on. The launchers and the runtime go on reading
  those two, so at a start they win over a `console_path` line that says
  otherwise (the line is put right); chosen in the menu, or changed in the
  file while the game runs, it sets both. On a Series X every one of the 70
  places takes the Series X branch, its memory budgets among them.
- The `seriess_*` settings are for the Series S profile only (on a Series X
  they are left out, said so in the log). Each makes the title take its
  Series X branch at one place, or a few that belong together: the place's
  `call` to the console check is replaced at load by "no" (`xor eax, eax`),
  only where the title's bytes are the expected ones, all of a setting's
  places or none (`seriess: ... Done` in the log for each). The places that
  size memory, pools and streaming, and the ones that pick console data,
  are never written by any of them: the Series X values there are sized for
  a console with more memory.
- `seriess_render_scale`: a Series S renders its scene at a fixed 2/3 of
  the output (1280x720 for 1920x1080) and has FSR make the frame, whatever
  `render_scale` says. On, `render_scale` sizes the scene there too (the
  FidelityFX path's quality mode and scale, as `series_x_upscaler` sets
  them on a Series X). That is for scales below 2/3 (speed): a Series S's
  render targets come from a heap of 297 MB (a Series X's from 710 MB),
  which the scene of 2/3 of 1920x1080 all but fills, and the title stops
  (an `int3` at +0x2473e88) when a larger scene needs more (seen at 0.75:
  1440x810). So a scale that would make the scene larger than 1280x720 is
  left out, said so in the log, and the 2/3 stays; it applies with a
  smaller `render_resolution` (0.75 of 1664x936, 1.0 of 1280x720). For a
  sharper picture than that, the Series X profile is the way.

Measured in the fixed scene (a saved game at night, the camera kept
still, frame generation off, 1920x1080 output; the median of the run's last
twelve frame-rate lines; one run each unless two figures are given, and
runs of the same settings differ by about a millisecond). Two machines,
both limited by the processor's side of a frame there (the card is busy 2
to 7 ms of it), so the scene's size matters little on either:

| | integrated Radeon PC | discrete Radeon card (copy path) |
|---|---|---|
| Series S (scene 1280x720) | 38.2, 39.0, 40.2 ms | 48.0, 48.5 ms |
| Series S, all nine `seriess_*` places at once | 39.5 ms | 48.0 ms |
| Series S, `seriess_visualsettings` alone | 40.0 ms | not run |
| Series S, `seriess_lod` alone | 39.5 ms | not run |
| Series S, `seriess_render_scale`, `render_scale` 0.6 (1152x648) | 38.7 ms | not run |
| Series S, `seriess_render_scale`, `render_scale` 0.5 (960x540) | 36.2, 38.0 ms | 46.2 ms |
| Series S, `seriess_render_scale`, `render_scale` 0.75, 1.0 | left out (0.75: 39.0 ms, as stock) | the title stops at its start (before the limit was put in) |
| Series X, own upscaler, `render_scale` 1.0 (scene 1920x1080) | 48.1 ms | 52.5 ms |
| Series X, own upscaler, `render_scale` title (2/3) | 42.2 ms | not run |
| Series X with FSR (`x_with_fsr`), `render_scale` title (1280x720) | 44.5 ms | 50.7 ms |
| Series X with FSR, `render_scale` 0.5 (960x540) | 42.1 ms | 50.0 ms |

What that says: the nine places together cost nothing that one run can
tell from another (and nothing stopped or broke with all of them on); a
Series S scene of half the output's size buys 0 to 3 ms; the Series X
profile costs 2 to 9 ms a frame, the more the larger its scene, most of
it on the processor's side (its larger budgets and counts: more is drawn,
6,300 to 7,200 draws a frame against 5,600 to 6,300). In the pictures of
that scene the Series X profile is sharper at its full-size scene, and a
Series S scene of half the output's size is softer (hair, far foliage).
The nine places show nothing there that can be told from the difference
between two runs of the same settings (the far lights blink, the
character moves, the hour goes on): it is night, and neither terrain,
crowds nor a long view by day are in it. What each does is known from the
title's code (the list in `seriess.rs`), not from these pictures.

| Key | Switch | Values | Default | Applies |
|---|---|---|---|---|
| `console_path` | `VICTORY_CONSOLE_PATH` (names `upscale_mode` and `series_x_upscaler` together; no switch of the runtime's) | series_s, series_x, x_with_fsr | series_s | restart |
| `seriess_render_scale` | `VICTORY_SERIESS_RENDER_SCALE` | on, off | off | restart |
| `seriess_lod` | `VICTORY_SERIESS_LOD` | on, off | off | restart |
| `seriess_ai_timeslicing` | `VICTORY_SERIESS_AI_TIMESLICING` | on, off | off | restart |
| `seriess_ped_skin` | `VICTORY_SERIESS_PED_SKIN` | on, off | off | restart |
| `seriess_deep_surface` | `VICTORY_SERIESS_DEEP_SURFACE` | on, off | off | restart |
| `seriess_half_res` | `VICTORY_SERIESS_HALF_RES` | on, off | off | restart |
| `seriess_texture_cap` | `VICTORY_SERIESS_TEXTURE_CAP` | on, off | off | restart |
| `seriess_half_scale` | `VICTORY_SERIESS_HALF_SCALE` | on, off | off | restart |
| `seriess_visual_keys` | `VICTORY_SERIESS_VISUAL_KEYS` | on, off | off | restart |
| `seriess_visualsettings` | `VICTORY_SERIESS_VISUALSETTINGS` | on, off | off | restart |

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
(`unified_memory`, on an AMD APU only: for `auto`, no line, or `on` the Linux launcher picks the
patched RADV if it is built, exporting `VK_DRIVER_FILES`, `VICTORY_UNIFIED=1` and
`VICTORY_UMA=0` outright and not as defaults; for `on` without that driver it preloads the shim if
that is built and leaves the switch to the runtime; otherwise, for `off`, and on every card that is
not an APU's, neither, and title memory is copied), and
whether to pass the argument that skips the intro films (`skip_intro`). It
reads those lines (and `upscale_mode`) from the same file, with the same order of
precedence, and names the defaults it exports in
`VICTORY_SETTINGS_DEFAULTED`.
