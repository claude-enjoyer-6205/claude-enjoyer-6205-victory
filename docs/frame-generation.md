# Frame generation

`frame_generation = 2x` shows one made frame between each two frames the
title renders, using AMD's FSR 3.1 frame generation. It needs AMD's
FidelityFX DLLs beside `victory.exe` in a folder `fsr`, or in
`VICTORY_FSR_DIR` (`victory.exe upscaler-check --present` tests them:
[upscaler-check.md](upscaler-check.md)). It works on the Series S profile,
and on Series X with `series_x_upscaler = on`, because it takes its depth
and motion vectors where the title's own upscaler runs.

Code: `crates/victory-gpu/src/framegen.rs` and `framegen/direct.rs`. All the
settings are live ([settings.md](settings.md)).

## Two modes

`frame_gen_mode` picks who presents:

- `swapchain` (the default): AMD's frame-generation swap chain makes,
  paces and presents the frames.
- `direct`: the runtime keeps the system's swap chain, dispatches AMD's
  frame-generation context itself and presents both frames from a
  presenting thread of its own.

**Use `direct` under Proton.** With AMD's swap chain the title's own rate
fell from about 20 to about 12.5 frames a second here, at any size: its
present waits on the runtime's queue for its own composition and pacing and
holds each rendered frame. With `direct` the title's thread never waits for
a present. At the fixed scene the rendered frame went from 54.1 to 57.8 ms
with about 35 frames shown a second.

## How a frame goes (direct)

1. On the title's presenting thread the frame is scaled, without the
   interface, into a texture of the runtime's. The interface, the settings
   menu and the overlay go on a texture of their own.
2. The same list carries the library's preparation (depth, motion vectors,
   camera). The generation itself runs on a compute queue beside the title's
   next frame (`frame_gen_async = on`), or in the same list.
3. The frame is handed to the presenting thread and the title's thread goes
   on.
4. The presenting thread lays the interface over the made frame and presents
   it, then lays it over the title's frame and presents that.

A newer frame from the title cuts a wait short: the made frame is dropped
and the title's frame is shown at once. The made frame is also dropped when
the compute queue has not finished it in time. Any call of the library that
fails is logged once and turns frame generation off until the setting is
switched to `none` and back.

## Pacing: a steady clock

The title's frames do not arrive evenly. If each present is timed from the
moment its frame arrived, one late frame makes one long gap and moves every
present after it. So the presents follow a clock of the runtime's own:

- The clock ticks at half the title's running frame interval. The made frame
  goes out at one tick and the title's frame at the next.
- **Cushion.** The clock runs a share of the interval behind the title's
  frames, so a frame that is up to that late costs no uneven gap. Each
  percent is that much more delay between input and picture.
  `VICTORY_FRAME_GEN_CUSHION=<percent>`, 0 to 75; the default is 30 (15 with
  `frame_gen_pacing = catchup`).
- **Gain.** At each frame the clock is pulled toward that frame's own time
  by a share of how far off it is (0.1; 0.25 with `catchup`), so an early or
  late frame moves the presents a little, spread over the frames after it.
- **Clamp.** A tick is never earlier than its frame's arrival and never more
  than one and a half cushions after it, so the title's frame is on screen
  before the next one comes.
- **Re-anchor.** A frame more than a whole interval off the clock (a load, a
  hitch) sets the clock again from that frame. The log counts these.

`VICTORY_FRAME_GEN_DIRECT_PACE` picks another pacing for comparison:
`midpoint` aims the made frame at the midpoint between the title's last
present and the predicted next one; `legacy` presents the made frame at once
and drops it when the title's frame comes early. Unset or `steady` is the
clock above.

`frame_gen_pacing` says how the presenting thread waits: `power` (the
default) only sleeps, `default` sleeps and spins the last millisecond,
`catchup` spins with a smaller margin and follows the title's rate faster.

## Vsync: ticks of whole refreshes

With `vsync = on`, each present is aimed at a display refresh of its own,
and a tick of the clock is rounded to a whole number of refreshes. Why: at
144 Hz and 20 rendered frames a second, half an interval is 3.6 refreshes,
so the made and the rendered frames would stand 3 and 4 refreshes apart in
turn, which shows as judder.

Rounding the tick fixes the spacing only if the title's rate fits. Hold the
title to a rate whose half interval is a whole number of refreshes:
`fps_limit = 18` (4 refreshes a tick at 144 Hz) or `fps_limit = 24` (3
refreshes). Every frame then stands the same number of refreshes apart.
`VICTORY_FRAME_GEN_VSYNC_ALIGN=0` leaves the refreshes out of it.

## Why a variable-refresh display matters

On a fixed-refresh display a frame can only appear at a refresh, so every
present is moved to the next one and the steady clock's even spacing is
rounded to the display's grid, unless the rate is locked as above. With
variable refresh (and `vsync = off`) the display shows each frame when it is
presented, the clock's spacing reaches the eye as it is, and the title does
not have to be held below what it can render.

## Why 3x and 4x are held to 2x

FSR 3.1 makes one frame for each pair of rendered frames: its swap chain has
one slot for a made frame and its provider writes one output. The API has no
way to ask for more. `3x` and `4x` are accepted and run as `2x`, with a
warning in the log. `1x` runs the preparation and the pacing but makes
nothing, to measure their cost alone.

## The log line

Beside each frame-rate line the runtime writes `frame generation (direct):`
with, for that stretch:

- the title's frames and the made frames presented;
- made frames dropped, by cause: not made in time, early (legacy pacing
  only), a newer frame waiting;
- title frames superseded by newer ones before they were shown;
- frames shown without a made frame because of `frame_gen_min_fps`;
- how far off their time made frames were on average;
- **the steady clock set again N times**;
- **depth and motion: N frames with their own capture, N with a frame
  before's, N preparations reset.** A frame presented with an older capture
  has motion vectors that do not match it. A reset starts the library
  afresh, and its made frame is little more than a copy of the frame before,
  which shows as a judder. Both should be near zero in steady play;
- the card's time per generation, and the presenting thread's waits.

A second line, `frame generation (direct), who waits:`, says how long the
title's thread took at the hand-off and how long the presenting thread spent
inside `Present`.

## Other switches

| Setting or switch | Does |
|---|---|
| `frame_gen_resolution` (`screen`, `1080p`, `900p`, `720p`) | the size frames are generated at; smaller is cheaper on the card |
| `frame_gen_min_fps` | no made frames while the title's rate is below this |
| `VICTORY_SWAP_BUFFERS` (2 to 4), `VICTORY_SWAP_TEARING=0`, `VICTORY_FRAME_GEN_TEARING=0` | the swap chain's buffers, and whether presents may tear with vsync off |
| `frame_gen_debug` | the library's debug view |
