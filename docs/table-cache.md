# Descriptor tables made once for every list

`VICTORY_TABLE_CACHE=1` (off by default; `=verify` checks every use). Code:
`crates/victory-gpu/src/table_cache.rs` (the cache, its counters and tests),
`descriptor/host.rs` (`TemplateRun`, `TemplateSlot`, `HostHeap::template_slot`,
`HostHeap::apply_template`), `draw.rs` (`State::table_template`,
`State::template_table`, `State::verify_template`).

**Measured: not used.** At the fixed scene it was slower in every form:
105 ms a frame with the default window of 1 frame, 53.6 ms with
`VICTORY_TABLE_CACHE_KEY=views`, 259 ms with a window of 8 frames, against
about 46 to 50 ms without it. Only 0.4 to 7.5 % of the tables looked up were
found, so nearly every table paid for the lookup and was then made the old
way. It stays in the tree, off, as a record of the design
([performance.md](performance.md), "Measured in this release").

## Why

Translating the title's lists costs about 190 ms of thread time a frame; 85 to
140 ms of it is making the slots of descriptor tables that are new to their
list (`docs/performance.md`, "At about 26 frames per second"). A list
makes a table once, but the next list that binds the same title table makes
it again: `make_listed` copies about 60,000 slots a frame. One long list takes
about 22 ms to translate every other frame, which is what makes the frames
come in pairs with both waits for flights gone (`VICTORY_REFRESH_ON_CARD=1`).

## What is kept: the table as made, not its slots

A table is made afresh in dynamic slots when its last slot lies past the
host heap, or when the shader reads a constant buffer through it. Here the
host view heap holds every title slot, so it is always the second: nearly
every such table holds a constant buffer view. That slot shows memory of the
list's own (scratch filled at its submission, or the destination of a copy at
its place in that list). So no two lists may read one run of dynamic slots,
and a cache that shared runs would have to leave out almost every table.

What is kept is a *template*: the table as made on the host, in a heap of
descriptors the card does not see. Per slot: its descriptor and raw twin,
its word of the table of strides, whether its twin shows, the host resource
it views (held while the template lives), what the shader reads it as, and
for a constant buffer only its address and size (its descriptor is left
null). A list that binds the table:

1. takes its own run of dynamic slots, as before;
2. copies the template into it with one `CopyDescriptorsSimple` (two with raw
   twins) and writes the per-slot words (twin marks, strides, what each slot
   holds);
3. makes its constant buffer slots itself, exactly as the old path does
   (`State::constant_slot`: in place, at a copy's place, or scratch);
4. does its own readable work for the slots its draw reads, with the
   per-recording memo of what is up to date, and marks and flips the table's
   title slots for itself.

Saved per slot: the list's two view lookups, its descriptor copy, and the
view made from its record when the recording had not made it yet. Not saved:
the run of dynamic slots, readable work, the per-slot lock of what a slot
holds.

## How a template is found and when it is not used

Key: the title heap, the table's first title slot, its slot count
(`VICTORY_TABLE_CACHE_KEY=records`: a hash of the table's records in place of
the first slot, so the same records written at another place in each list
find the template too; a template does not depend on where the table lies).
A template is used only if all of these hold:

- **The records are the same.** The 12 bytes of each of the table's records
  are read from title memory at the bind (as the old path reads them) and
  compared with the ones it was made from. This is exact and does not
  depend on renderer port 2: port 2's marks and the heap-sync rounds tell of
  the same writes, later (a round takes the marks), so they are not used to
  decide.
- **No host-side change since.** A count of changes goes up when the texture
  pass remakes the title slots of textures whose shown levels changed (levels
  on demand, or a host copy grown to more levels: templates show the levels or
  copy of before, as the title slots do until then) and when a title heap
  goes. Templates made before are dropped.
- **Made in this frame or the one before** (`VICTORY_TABLE_CACHE_FRAMES`,
  0 to 8, 1 by default). A list made the old way keeps the views it made for
  its whole recording, so it already lags host-side changes by about a frame;
  the window keeps the templates to that.

## The cases kept apart

| Case | How |
|---|---|
| Tables with constant buffers | The slot is null in the template and named; each list makes it its own way, with the old path's code. Counted: constant buffer slots made by each list. |
| Per-list counts of dynamic slots | No run is shared: each list takes, holds and gives back its own run as before. The template is the CPU's alone (the card never reads it); a list's slots hold what they view themselves, so a template may go as soon as the cache drops it. |
| Per-list readable work | Each list makes the slots its draw reads readable itself, with the per-recording memo of what is up to date (`listed_ready`, `note_ready`). |
| Textures shown later (`SHOW_NEW_LATER`) | Those flips are of title slots. Each list marks the table's title slots and asks for its own flips (`mirror_after` with its own list), as the old path does. The dynamic slots show the texture at once, as made the old way. |
| Port 2 and the heap-sync rounds | They leave a table's title slots to the draws that read them (the `tabled` stamps). A list that uses a template stamps them as the old path does. |
| Records changed between lists | Compared at every use (above). |
| Host copies changed since | A slot the draw reads whose view is gone is made null in the list's own run; one whose buffer view is now brought up to date in another host copy is made again there the old way. Either drops the template. Slots the draw does not read are not looked at: they hold the resource they were made from. |
| Lifetime, lists retiring at different times | Each list's run is its own, given back when it has run. A template holds its slots' resources; a list's slots hold them once copied, and retire them when made again. Templates leave the cache by age at the first use of each frame, after a host-side change, and with their heap. |

No class of table is left out for correctness. Tables are made the old way
only for want of room: the template heap full, a table over 4,096 slots, or
no template heap.

## Switches and counters

- `VICTORY_TABLE_CACHE`: `1` on; `verify` copies from the template, then makes
  the table the old way over the same slots (the list keeps that one) and
  compares each slot (host resource, stride word, twin): slower than either,
  for checking.
- `VICTORY_TABLE_CACHE_FRAMES` (1): frames after the one it was made in that a
  template is used.
- `VICTORY_TABLE_CACHE_SLOTS` (262,144): descriptors of the template heap.
- `VICTORY_TABLE_CACHE_KEY=records`: templates found by the records' hash, not
  the first slot (for when "none made" dominates the misses).

The frame line `descriptor tables made once for every list` gives per frame:
tables copied from a template and the share of lookups; slots not made one by
one; constant buffer slots made by each list; misses by reason (none made,
records rewritten, host change, older than the window); tables made the old
way for want of room; templates put in, made twice, dropped by cause (records,
host change, age, heap gone, a slot made again); slots made again in a list's
own run (view gone, other host copy); host changes; templates and slots held.
With `verify`: tables checked and those with a slot unlike the old way's,
which must be 0. With `VICTORY_THIN_OPTIME=1` two new parts time copying
from templates (with the list's own work) and making them.

## Risks

- **Slots the draw does not read are not checked.** One whose resource the
  title released keeps showing that resource (held, so no fault); the old
  path would make it null.
- **Host changes not counted.** A buffer's host copy replaced between two lists
  within the window shows the old copy in slots the draw does not read; a
  read slot is caught. A texture's host copy replaced without its levels being
  remade would show the old copy until the window ends.
- **More work where the cache does not hit.** A miss reads the records and
  makes the template, then copies it: a little more than the old path. If the
  hit share is low the switch costs time.
- **The template heap.** 262,144 descriptors (8 to 16 MB) by default; when
  full, tables go the old way until the next frame's sweep.
- **The per-recording memo across threads.** As with the old path, a list
  translated by several threads makes the same slot readable once per thread.

## How to test

Fixed scene, release build of this tree, the same memory state for every
run, frame generation off, ray tracing on; the same build on both sides (the
switch off is the old path). Two runs a side, the sides taken in turn:

1. `VICTORY_TABLE_CACHE=verify`, once: the frame line's verify part must say
   0 slots unlike the old way's; note the share copied from a template.
2. `VICTORY_TABLE_CACHE` unset against `VICTORY_TABLE_CACHE=1`.
3. `VICTORY_REFRESH_ON_CARD=1` against `VICTORY_REFRESH_ON_CARD=1
   VICTORY_TABLE_CACHE=1` (both waits for flights gone; stage 3 and the
   placed constants are on by default with the one wait).

Watch the median ms a frame, the HUD's 1 % low, and the two lines of times
between presents by bucket (`frames by the time from one present to the
next` and `presents' copies run by the card`): frames in pairs show as many
under 20 ms beside many at 50 to 80 ms, even frames as one hump. With
`VICTORY_THIN_OPTIME=1` (one run a side) the translation's "bind: tables"
part should fall and the two new parts show what the cache costs.
