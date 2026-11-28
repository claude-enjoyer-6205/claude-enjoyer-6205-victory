# Profiling the title: its GPU passes and its threads

Two tools show how the title itself spends a frame, beside what the runtime
adds:

1. **GPU pass timing** (`VICTORY_GPU_PASSES=1`): GPU timestamps between the
   title's passes and around our own work, summed per frame and logged every
   few seconds, longest first.
2. **The title's CPU breakdown**: the sampling profiler (`VICTORY_PROFILE`)
   now also reports the title's own threads: by function of the title, by
   thread name, and by the last three title functions on the stack, and how
   much of those threads' time is the title's code, the runtime's calls and
   waits. A helper script maps the reported addresses onto the title
   executable's function table offline.

Both work in a release build, and both are off unless asked for.

## 1. GPU pass timing

### Running it

Set `VICTORY_GPU_PASSES=1` in the launcher's environment, go to the scene
and wait. The first line says the timestamp rate and the switches:

```
GPU passes (VICTORY_GPU_PASSES=1): timestamps at 100.000 MHz, at most 2048 a frame in the title's lists, a report every 10 s of the 30 that took longest
```

If the device has no timestamps (`GetTimestampFrequency` fails or is 0),
a warning says so and nothing is timed.

Switches:

| Switch | Default | What |
|---|---|---|
| `VICTORY_GPU_PASSES` | off | `=1` turns the timing on. |
| `VICTORY_GPU_PASSES_EVERY` | 10 | Seconds between reports. |
| `VICTORY_GPU_PASSES_TOP` | 30 | Passes listed per report. |
| `VICTORY_GPU_PASSES_CAP` | 2048 | Stamps per frame in the title's lists (64 to 4096). |

Not together with `VICTORY_GPU_TIMING` (diagnostics builds), which sends
each list on its own and times every command: with it, only the passes
inside the title's lists are timed, not what lies between lists.

### What is stamped

- **Inside each host list the title records**, a stamp where a *pass*
  begins:
  - the first draw after the render targets change (a different set of
    formats and sizes);
  - a draw after a dispatch, or a dispatch after a draw;
  - a dispatch after a barrier (a compute run between barriers);
  - the list's first barrier or clear (what comes before its first pass);
  - and one at the list's end.
- **Around our own work inside the title's lists**: the clamps of indirect
  arguments (single and batched), our passes for upscaling recorded into a
  title list, and what we record when a list closes (textures put back,
  twin copies, scratch buffers).
- **Between lists, in each submission**: a list of ours holding only a
  stamp, at the start of every `ExecuteCommandLists` and after each list
  that is ours: a list's prelude (texture transitions, twin copies,
  untiling), the card's steps ahead of the lists, the compare of copies in
  the card's memory, the bottom-of-pipe tail.
- **Outside the title's submissions**: the frame shown by frame generation
  (its compose and copy, on the presenting queue), and the relay's fetch of
  what shaders wrote to copies in the card's memory.

Not timed: frame generation's own work on its compute queue, the copy
queues, and the tile-mapping queue (the stamp lists are direct-queue lists).

The stamps are resolved into memory the CPU reads inside the lists
themselves and read after their submission has finished and two frames
have begun (or a quarter of a second has passed). Nothing waits for them.

### Reading the report

The first line is the summary:

```
GPU passes over 10.0 s, 208 frames (48.1 ms a frame): timed 42.10 ms a frame; the title 35.50 ms (73.8%), of which outside its passes 1.20 ms and in lists without stamps 0.30 ms; ours 6.60 ms (13.7%); diagnostics 0.00 ms. Stamps were rationed in 0 frames, 0 spans could not be read, 0 submissions were given up on
```

- *timed*: the card's time from the first stamp to the last of every
  submission call, summed per frame. Idle time between submissions is not
  in it. Compare it with the frame time to see how busy the card is.
- *the title*: the title's passes plus its work outside them (commands
  before a list's first pass and between lists: copies, clears, barriers)
  plus lists that got no stamp at all.
- *ours*: everything labelled `ours:` (below).
- *rationed*: frames in which a stamp was refused (see Overhead). If this
  is not 0, raise `VICTORY_GPU_PASSES_CAP` or read the numbers knowing that
  some passes were merged into the one before.
- *could not be read*: spans whose stamp was missing (a list never
  submitted, or a stamp overwritten). Should be 0 or close to it.

Then the passes, longest first:

```
GPU pass  1:   6.12 ms  12.7% | title | rays | CS 1a2b3c4d5e6f7a8b | [ray-tracing resolve] CS_RaytracingResolve | 1.0 a frame, 0 draws, 3 dispatches a frame
GPU pass  2:   4.80 ms  10.0% | title | draws | VS 0123... PS 4567... | RGBA16F 1920x1080 + RG16F 1920x1080 + D32S8 1920x1080 | - | 1.0 a frame, 1450 draws, 0 dispatches a frame
GPU pass  9:   1.10 ms   2.3% | title | draws | VS 0602c2384acbb3b2 PS a78d088fa55aa495 | RGBA8 1920x1080 | [interface composite] | ...
GPU pass 12:   0.90 ms   1.9% | ours | ours: a list's prelude (texture transitions, twin copies, untiling) | - | 40.0 a frame, ...
```

Fields:

1. milliseconds a frame (the sum of every time the label occurred, divided
   by the frames), and that as a share of the frame time;
2. whose: `title`, `ours`, `other`;
3. the label, which stays the same from run to run (compare runs by it):
   - the kind: `draws`, `mesh draws`, `compute`, `rays` (a compute pass
     whose program tests rays against the title's ray-tracing structures,
     `image_bvh*_intersect_ray`), `BVH build` (a stage of the title's
     structure builder);
   - the first pipeline's shader stages and hashes (`VS`/`PS`, `CS`, `MS`);
   - for draws, the render targets: each colour target's format and size,
     then the depth target's;
4. a name, where one is known: in brackets a name the runtime gives
   (`[interface composite]`, `[decoration bake]`, `[ray-tracing resolve]`,
   `[screen probes]`, `[volumetric fog]`, `[FSR]`, `[radiance cache]`,
   `[ray-tracing structure build]`, `[shadows]`), then the program names the
   shaders' own build left in them, if any. `-` if none;
5. how often the label began a pass per frame, and the draws and
   dispatches counted in it per frame.

A pass's label is its *first* pipeline's: a compute run between barriers,
or a set of draws into one set of targets, may use many pipelines. Draws
with the same first pipeline and targets in different lists, or several
times in a list, are one line.

Then one line with our own work alone (`GPU passes of ours a frame: ...`)
and the ten title lists that took longest, each known by its first pass:

```
GPU list  1:  14.30 ms  29.7% | 1.0 lists a frame, 2900 draws, 120 dispatches a frame | first pass: draws | VS ... PS ... | ...
```

### How to read a time

A GPU timestamp is written once all the work before it has finished. A
pass's time is from the end of the work before it to the end of its own:
consecutive passes overlap on the card, and each is charged what it adds
at the end. The times of a submission add up to its whole time, so the
shares are fair; but a short pass that runs beside a long one shows as
nearly nothing, and a pass that waits for the one before (a barrier) shows
that wait. The stamps themselves stop such overlap at each stamp, so the
timed total can be a little above the frame without them.

Commands before a list's first barrier, clear or draw, and between lists,
count as "outside its passes". Clears and copies after a pass, before the
next draw, count in that pass.

### Overhead

- Per stamp, one `EndQuery` in a list (and, per list, one resolve of the
  list's stamps when it closes); per submission call, two or more
  one-stamp lists more in `ExecuteCommandLists`.
- Per draw or dispatch while on: a lock of the list's own record (never
  contended) and a comparison. A new pass looks up its label in a table
  (made the first time a pipeline and target set is met).
- Per render-target change while on: the targets' descriptions read and a
  table looked up.
- Memory: 69,632 timestamps and their read-back buffer (544 KiB), and 4,096
  one-stamp lists made once at the first use.
- The stamps are rationed per frame (`VICTORY_GPU_PASSES_CAP`): past half,
  our own work inside the title's lists is no longer stamped apart (it
  counts in the title's pass around it); past three quarters, compute runs
  are no longer split at barriers; past all of it, no new pass begins
  (what follows counts in the pass before). One-stamp lists for
  submissions are limited to 512 a frame; past that, a submission's lists
  are timed inside but not between.
- Off (the default): one cached flag read per draw and per list event.

Expected cost on the card: a few tenths of a millisecond a frame at
2,000 stamps (each stamp makes the card finish the work before it). Judge
small differences with the pass timing off.

## 2. The title's CPU breakdown

### Running it

The sampling profiler is unchanged: `VICTORY_PROFILE=<start s>,<seconds>[,<samples a second>]`
(for example `VICTORY_PROFILE=150,20`), with `VICTORY_PROFILE_WALK`,
`VICTORY_PROFILE_STACK` and `VICTORY_PROFILE_GROUP` as before. Its report in
the log now ends with lines on the title:

```
profile: title: image victory-image-<hash>.dll at 0x...; 14 of its threads sampled, 61234 samples: title code 52.1%, the runtime's code 14.0%, waiting in the runtime's calls 21.3%, waiting in the system's calls 9.8%, the system's code 2.8%
profile: title thread [Render]: 1 threads, busy 96% of one core (processor time), 4800 samples: title code 40.2%, ...
profile: title function T+0x1a2b30: 4.12% of the title's threads' samples
profile: title calls out of T+0x0c3f00 in waiting in the runtime's calls: 6.40%
profile: title stack T+0x1a2b30 <- T+0x1a2000 <- T+0x0f1230: 2.10%
```

- A thread counts as the title's if any of its samples found the title's
  code at the top of its stack or among its callers. Thread kinds are the
  thread names (as the title sets them) without trailing digits.
- *busy*: the thread kind's processor time over the profile, in % of one
  core (from the system's thread times, not from the samples).
- The five shares split the samples of those threads:
  - *title code*: the instruction is in the title's image;
  - *the runtime's code*: in the runtime (its implementations of the
    console's calls, or our own work on that thread);
  - *waiting in the runtime's calls*: in a system wait, with the runtime's
    code between it and the title's first frame (an HLE call that blocks);
  - *waiting in the system's calls*: in a system wait called without the
    runtime in between;
  - *the system's code*: at work in a system library or the driver.
- *title function*: samples at the title's code, by the start of the
  function the instruction lies in, from the title image's function table
  (`.pdata`). `T+0x...` is the function's start as an offset into the
  image, which is the offset into the title's executable. An address with
  no table entry (a leaf function) is given as itself, marked so.
- *calls out of*: samples outside the title's code, by the title function
  nearest the top of the stack (the one that made the call).
- *stack*: the innermost three title functions on the stack.

Limits: a sample at the runtime's own code has no stack walked (that keeps
the profiler cheap), so time inside the runtime's calls is counted by
thread, not by the title function that called. A wait reached through the
runtime is, as above.

### Mapping addresses offline

The addresses can be mapped with a small script of your own (none ships in
this repository). The one used for the figures below reads a run's log and
the title's executable (read only, at run time; nothing of it is copied
anywhere).

Every `T+0x...` and every raw `victory-image-<hash>.dll!+0x...` (the other
profile lines' chains) becomes `T:<function start>[+offset]`, from the
executable's `.pdata` (chained entries followed to the function's first
part). Where the strings a function refers to (RIP-relative loads of
addresses in the image's data, in the function and the functions it calls
directly) contain words of a subsystem (streaming, animation, physics,
script, audio, rendering, ...), the function gets `{guess: <subsystem>}`.
That is a guess only: the executable carries few strings, so most
functions get none, and a word in a message says little about who prints
it.

## A way to use them together

1. A release build, the fixed scene, one run with `VICTORY_GPU_PASSES=1`:
   the passes and lists that cost most on the card, and the share that is
   ours.
2. Another run without it, with `VICTORY_PROFILE`: what the title's threads
   do while the card works, and whether the frame waits on a thread of the
   title's (busy near 100% of a core), on our calls, or on the card.
3. Compare runs by labels (GPU) and function starts (CPU), not by rank: the
   ranks move with noise.

## What they showed at the fixed scene (2026-11-27)

Release build, the fixed scene (an interior, 4,400 to 4,600 draws a frame,
ray tracing on, 1280x720 drawn and upscaled), 42 to 47 ms a frame. Title
addresses are offsets in its 1.0.2.1 executable.

### No limit at 33.3 ms in the title

- The three reads of the title's frame-rate setting are patched in every
  run (`frame rate: ... 3 of 3 reads of its setting patched`); with
  `fps_limit = off` the title's rate is 0, its frame time 1,000 us, its
  own limiter (+0x120530) allows a frame every millisecond and the frame
  clock sleeps 0.0 ms a frame. The settings file's `vSync` and
  `tripleBuffered` are not what holds it either: the settings' apply
  functions read only the rate and `tripleBuffered`.
- Frames do not gather at 33.3 ms or its multiples. Of seven runs' frame
  times by bucket, five have one hump (half of the frames at 40 to 45 ms,
  nearly all between 35 and 50); two have two humps, at 30 to 35 and at 50
  to 60 ms, with the same mean: short and long frames by turns.
- What is near 33 ms is three times of our own that happen to meet there:
  the card works 33 ms of the frame, the submitting thread 30 to 33 ms, and
  the short frame of a pair is 30 to 35 ms.

### What holds the frame: the title's wait for the frame before

At the end of every frame the title's render thread (+0x43c38a0, its loop)
presents and hands the frame's last fence value to +0x2474740. That keeps
the last two values in a ring of two and waits for the older one
(+0x4fb0ad0): frame N-1 has finished on the card before frame N+1 is
begun. The wait has no event: it watches the fence's completed value in
memory, with `mwaitx` (100 us) and `Sleep(0)` by turns.

- The render thread stands in that wait 51% of the time (22 ms of a
  43.5 ms frame; 35% of its samples in `ZwDelayExecution`, the rest of the
  wait in the title's own loop), waits another 34% (14.6 ms) for its five
  recording threads (+0x43c4140; `WaitForSingleObject` on each, at
  +0x43c3d58), 7% for the frame from the game's update (+0x23cf4c0), and
  works 9% (4 ms) itself.
- So a frame is: the wait for the card, then some 20 ms of recording and
  presenting. With L the time from a present call to that frame's last
  fence being set (63 to 67 ms here) and R the title's own time for a frame
  (about 21 ms), two frames take L + R: 2 x 43 = 64 + 22. Only the sum of
  two frames is held, which is why frames can come as a short and a long
  one by turns.
- Each millisecond off L (our line and the card) or off R (the title's
  recording, our calls in it) is half a millisecond off the frame.
- The wait cannot be made shorter from the title's side. Changed at load to
  wait for frame N-2 instead (two frames on their way), the card's ring
  timed out 49 s into the run, still loading (device removed; the kernel
  reset the ring), with fences landing 225 ms after the present: the title
  writes again memory that the card, reading in place, has not read yet.
  The change was taken out. Waiting for frame N itself would only add L to
  every frame.
- The wait spins: one core is in `Sleep(0)` and `mwaitx` for half of every
  frame (the render thread's processor time: 40% user, 15% kernel). Not
  changed; a wait that sleeps until the runtime sets the fence would free
  it.

### The title's threads

22 threads of the title sampled, together busy 4.7 cores: title code 20%
of their samples, the runtime's code 1.4%, waiting in the runtime's calls
1.6%, the system's code 6.1%, waiting in the system's calls 70.9%.

- 15 job threads (+0x221c1f0), each busy 21 to 30% of a core, idle for the
  rest; 5 recording threads, each idle (+0x43c4140+0xde) for at least 28%.
  No thread of the title is busy more than 55% of a core, and that one is
  the render thread in its spin.
- The runtime's calls are not where the title's threads stand: the largest
  are `XMemMapPhysicalPages` behind the lock of title memory changes
  (0.2%), and the descriptor mirror's locks under the title's descriptor
  copies (+0x4fd2b50, 0.4% in all).
- The system's code under title code is write faults on pages the runtime
  guards: the exception, then `ZwProtectVirtualMemory`. The first place is
  a reference count let go (`lock dec` at +0x4dd1d87, under the job
  threads: 1.6% of the title's samples, a fifth of a core), then
  +0x4e9d290, +0x4e4e3b0 and +0x188430. They are writes that change
  memory, so the look-first patch of `VICTORY_WRITE_SITES` does not take
  them.

### The card

The title's passes are 28 ms of the card's 33 ms (ours 5 ms), in some 300
passes, none large: the ray-tracing resolve 2.6 ms (488 dispatches), ray
binning 1.5 ms, tiled lighting 0.9 ms, the deferred mesh draws 0.9 ms, the
sun's cascades 0.9 ms (1280x5120, 1,760 draws), the irradiance cache's
verify 0.7 ms; lists without stamps 1.9 ms and what lies between passes
1.1 ms.

The "Game graphics" settings, all the lighter ones at once (detail and
grass distance, small-object culling, trees, shadows, volumetrics,
reflections, screen-space occlusion samples, motion blur; ray tracing
left), changed nothing at this scene: 43.8 to 45.2 ms (three runs) against
42.0 to 46.8 ms (three runs), the same 4,400 to 4,600 draws, the same
picture. The file was written (`game settings ...` in the log). Whether the
title takes the quality levels from its file is still not seen; a scene
out of doors and a run with the pass timing on each side would show it.

