# Visual fixes

The picture fixes in v1 and v2 of this fork, what each one fixed, and how to turn it off
to compare. Fixes are on by default unless noted. Measured on an AMD Strix Halo APU
(Radeon 8060S) under Linux with GE-Proton, vkd3d-proton and RADV; they are not specific
to that hardware unless said.

## After v2

- **FSR 3.1 as an upscaler choice.** `upscaler = fsr3.1` (F9 Display > Upscaler, live) asks
  AMD's library for FSR 3.1 instead of FSR 4: about 1 ms of the card's time less a frame,
  a little softer. `fsr4` stays the default.

## v4

- **Characters' faces and arms no longer come out as a pale mask or blocks of colour.**
  Seen in cutscenes and on people in the street: a face pale grey like stone, or covered
  in blocks of every colour; forearms in coloured patches; and, far more often and
  unnoticed, characters simply without their tattoos, make-up and marks. The title bakes
  each character's decorations on the card and copies the result into a small texture of
  its own, then draws the character with it in the same frame. Our lists are recorded side
  by side, and the list that drew the character often recorded an upload of that texture
  from title memory before the copy was recorded; submitted behind the copy's list, the
  upload ran over what the bake had just put there. Title memory never holds those texels:
  zeros there removed the decorations, another texture's bytes there made the mask or the
  blocks. In one run of the fixed scene 13 of 21 such textures were overwritten this way.
  Now the upload of a texture object of the title's own is left to the prelude of its
  list's submission, where the order is known, and is not made once a copy into the texture
  has been recorded. `VICTORY_OWN_UPLOADS_LATE=0` turns this off.
  A warning stays for an upload that still runs behind such a copy ("it runs over what
  the copy put there"): none in the runs with the fix, 5 in a run with it off.
  Not what caused it, as first thought: a bake reading its sources too early (the
  warning for that, `VICTORY_BAKE_LOG`, never fired for a slot that kept its view), or a
  source placed nowhere (`VICTORY_BAKE_NO_MEMORY`, kept: it happens, twice in one run).

## v2

### Lighting and sky

- **Night lighting no longer goes flat, and people indoors are lit.** With the ray-tracing
  structure builder running and every ray a miss (how v1 draws the night sky), v1 raised all
  indirect light by a constant amount. At night that flattened the scene into one brown
  level: no glow from lamps, no shadows, a flat sky. Turning the raise off entirely left
  people and props indoors near black. Now, while the builder runs, only the diffuse light is
  raised, at a lower level; the surfaces' own light and the light scattered in the air are
  left alone.
  Settings (Lighting section, both live): `ambient_with_rt` (on; off gives the dark
  interiors back) and `ambient_level` (0.30).
- **The reflection holds really do run with the builder on.** The pass that measures the
  light around, which the holds wait for, had stopped with the builder on, so indoors glossy
  floors and tiles showed white specks and glass a blue-green star of glare (the open sky's
  light, then bloom). The measuring pass runs again whenever the holds do.
  `reflect_with_rt = off` (`VICTORY_REFLECT_WITH_RT=0`, live) shows the picture without it.

### Glass

- **Glossy glass no longer sparkles with rainbow noise.** Glass materials (`PS_Textured_Eight`)
  drop pixels in a 2x2 dither and then sum their probe lighting over each 2x2 quad, reading
  the dropped neighbours. On the console a dropped pixel keeps running as a helper until the
  end; the translation let it leave at once, so its neighbours read undefined values. The
  glass then wrote NaN or near-infinite colours, which depth of field and bloom turned into
  rainbow and red confetti and starbursts, only at some distances. Dropped pixels now keep
  running for their quad.
  `VICTORY_LIVE_QUADS=0` turns this off. From Serph91P (950a2c0c9, 6acc9c728).

### Textures

- **Foliage no longer shows grey squares while streaming.** The 1x1 grey stand-in shown
  while a texture loads had alpha 0x80, so alpha-tested leaves and foliage cards drew it as
  solid grey quads. At 0x7F the cut-out discards it.
  `VICTORY_NEUTRAL_CUTOUT=0` restores the old value. From crossducking/RAZDA4A-XEN.
- **Textures that stayed grey now finish loading.** A texture slot whose view could not be
  made when it flipped (its host copy was gone, or its memory moved) was dropped from the
  list, so it stayed on the stand-in (or empty) until the title wrote that slot again. It is
  now retried on the next texture pass.
  `VICTORY_FLIP_REQUEUE=0` turns this off. From Op-lite/victory-scarlett.
- **Small textures packed side by side stop overwriting each other.** Two small textures
  within 4 KiB of each other were treated as replacing one another, even when their bytes
  did not overlap, and were rebuilt over and over. They now clash only if they overlap.
  `VICTORY_SPANS_PACKED=0` turns this off. From Op-lite/victory-scarlett.
- **Textures read through an alias copy are no longer stale.** A view of such a texture
  could be taken as ready by an epoch test and read the copy as it was, while the source
  texture had changed. Those views are now checked again.
  `VICTORY_LIST_ALIAS_EXACT=0` turns this off. From Op-lite/victory-scarlett.
- **Textures with the 64 KiB layouts now have a layout.** D3D12 layouts 2 and 3 (64 KiB
  undefined and standard swizzle) used to get none; they now map to SW_64KB_D and SW_64KB_S,
  the same as the console's XG.
  `VICTORY_LAYOUT_64KB=0` turns this off. From Op-lite/victory-scarlett.

### Depth and render targets

- **Depth tests read the right depth plane.** When a list's shaders wrote a depth texture's
  twin, the pass copying it into the depth plane waited until the list closed. Draws in
  between (for example the tiled lighting testing the material-class plane) read the old
  plane. The pass now runs before the next draw or dispatch that uses it.
  `VICTORY_PLANE_NOW=0` turns this off. From Op-lite/victory-scarlett.
- **Draws no longer render into the wrong target.** Render-target and depth views came from
  a 1024-slot ring shared by all recording threads. Under load the ring could wrap onto a
  view before it was recorded, so a command used someone else's target. Each view now holds
  its own slot until recorded.
  `VICTORY_CPU_VIEWS_HELD=0` brings back the ring. Upstream issue #2844.
- **A freed view heap no longer leaves views behind.** A heap made later at the same
  address used to inherit the old heap's run of by-address views.
  `VICTORY_RELEASE_HEAP_MEMORY=0` turns this off. Upstream issue #2234.

### Stability

- **Probable fix for the device loss at world load with frame generation on.** The
  presenting thread waits for the generated frame with a time limit. When a wait timed out,
  its fence event fired later anyway, so a following wait returned early. When frame
  generation went inactive at world entry, its texture was freed while the GPU still wrote
  it: a GPU page fault and DXGI error 0x887A0005. Each wait now checks the fence after
  waking.
  `VICTORY_FRAME_GEN_FENCE_RECHECK=0` turns this off. Not yet reproduced, so the fix is
  unproven. If a loss still happens, keep the log block "when the host device went".
- **A leak of placed-view shapes is closed.** The same placed view counted as a new shape
  whenever the words its kind does not use held other garbage: about 110 new shapes a
  second, about 3 with the fix. Without it the table of shapes filled after hours of play,
  every placed view then leaked, memory grew and the frame rate fell.
  `VICTORY_PLACED_PAD_IGNORE=0` and `VICTORY_OWNERLESS_VIEWS=0` turn the two halves off.
  From trustno1-coder/VIctory-NVIDIA, by way of Op-lite and ryuki.

### Known risks in v2

- Very glossy transparent materials (a clock's glass, a blender jug) can show red-orange
  sparks or blocky coloured noise. It predates v2 and no lighting setting changes it; the
  cause is being looked for.

- `VICTORY_LEGACY_MUL_PLAIN` (on, for speed) writes the console's legacy multiplies as plain
  multiplies. 0 × infinity then gives NaN instead of 0. The test scenes looked the same by
  day and night, but a shader that relies on the old rule would show black or bright pixels
  or flashes. `VICTORY_LEGACY_MUL_PLAIN=0` restores the old rule.
- Early depth is forced on every eligible pixel program (since v1). Another fork saw the
  opening cutscene go wrong with that (black top, pink tattoos, darker scenes, trembling
  sea). If you see that, try `VICTORY_EARLY_DEPTH=named`.

## v1

### Sky and lighting

- **The night sky is drawn.** The console's ray-tracing structure builder runs while every
  ray is treated as a miss. Without the builder the night sky was black. `ray_tracing = off`
  or `VICTORY_RT_MISS=0` changes it.
- **Reflections are held to the light around them**, including see-through surfaces and the
  pass after the screen-space resolve (the glaze on floors). Before, reflections could glow
  far brighter than their surroundings.
  `VICTORY_AMBIENT_REFLECT`, `VICTORY_REFLECT_SEE_THROUGH=0`, `VICTORY_REFLECT_SCREEN=0`.
- **Bloom no longer blows out.** An infinite colour becomes a bounded value
  (`VICTORY_NAN_GUARD_MAX`, default 64), and an infinite alpha becomes 1 or 0.
- A magenta filter on the ambient stand-in removes violet probe garbage
  (`VICTORY_AMBIENT_MAGENTA`).

### Textures and views

These fixes were ported from other forks:

- Placed views over host-written textures.
- Raw views kept inside their buffers.
- Texture format 191.
- 16-bit loads that straddle a boundary.
- Denormals in the legacy multiply.
- Textures read as zeros are looked at again sooner.

### Presentation

- **Frames are scaled no larger than the display mode** when the window is a whole multiple
  of it (`present_size`). This avoids blur from scaling up and back down.
- **Frame generation is paced.** The runtime presents generated frames from its own thread
  on its own clock, a cushion behind the title's frames, and with vsync it locks to whole
  refreshes. This reduces stutter; some jitter remains when the base frame rate swings.
  See [frame-generation.md](frame-generation.md).
