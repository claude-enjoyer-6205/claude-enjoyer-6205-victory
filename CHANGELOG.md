# Changelog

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
