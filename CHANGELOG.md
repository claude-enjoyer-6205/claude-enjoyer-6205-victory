# Changelog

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
