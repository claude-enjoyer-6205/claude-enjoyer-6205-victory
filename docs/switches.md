# Runtime switches: inventory

Every `VICTORY_*` environment variable read in `crates/` and `apps/`, what it
does, its default, and whether anything still needs it. Variables read only by
the launcher script, never by the runtime, are not listed.

How the table was made: each read site was looked at in the code; the
**Settings** column says whether `crates/victory-settings` exposes the switch
(menu and settings file); **Launcher** is the value the development
launcher script exported (`tools/linux/play.sh` carries the measured core
of that set); **Docs** is the switch's status in `docs/performance.md`
(rank or table named), or which other doc mentions it. Rank numbers are
those of the day the inventory was taken and may have moved since; line
numbers of read sites likewise. No run was made for
this inventory: "measured" always refers to an earlier run recorded in the
docs, a commit message or a comment at the read site.

Classes:

- **a**: live and used: a real behaviour or tuning choice, including the
  many on-by-default switches whose `=0` brings back an older path;
- **b**: diagnostic or debug only: logging, counters, dumps, tests,
  benchmarks, profiling, self-checks;
- **c**: dead: its other path is unreachable, identical, or recorded as
  slower or broken, and nothing sets it;
- **d**: superseded: another switch took its place, or it acts only in a
  mode that another switch replaced;
- **e**: unknown.

## Summary

| Class | Count |
|---|---|
| a, live | 313 |
| b, diagnostic | 127 |
| c, dead | 36 (10 removed on this branch, 26 left as candidates) |
| d, superseded | 9 (4 removed on this branch) |
| e, unknown | 0 |
| **total** | **485** |

Of the 313 live switches, 63 are exposed by the settings crate and about 29
are set by the launcher. About 93 are on-by-default switches whose only job
is `=0`: "as before", a rollback to the path a fix replaced. About 43 of the
diagnostic ones only serve tests or benchmarks. Three names are not runtime
switches at all: `VICTORY_TRANSLATOR` (a compile-time hash set by
`build.rs`) and `VICTORY_A` / `VICTORY_B` / `VICTORY_NONE_SUCH` (strings in a
unit test).

### Removed on this branch (class c, one commit each)

| Switch | Evidence it was worse | Nothing set it |
|---|---|---|
| `VICTORY_ASK_EARLY` | run cpu-2: submissions' askings 12-18 ms a frame with it, 9 without; turned off in `3ead56e1` | yes |
| `VICTORY_BVH_SIZES_WAIT` | run light-15: 109 ms against 90 a frame, and sizes still stale (`docs/ray-tracing.md`) | yes |
| `VICTORY_SEND_BAR` | runs card-3 / card-1: submitting thread 8-9 ms against 3 a frame, "a loss" | yes |
| `VICTORY_COPY_ASK` | run 60: asking first was a seventh of the submitting thread's time | yes |
| `VICTORY_GUARD_ASK` | run 58: the question was most of 68 ms a frame of guards | yes |
| `VICTORY_COMMITTED_QUERY` | runs 75/76: texture pass 208-264 ms, write-watch waits 46-172 ms a frame | yes |
| `VICTORY_MAPPED_BY_PAGE` | run 81: pass over the heap's views 90-160 ms a frame | yes |
| `VICTORY_LATE_WAITS` | run 58: 17 ms of every 730 ms frame | yes |
| `VICTORY_HEAP_SPREAD` (`=0`) | run record-1: a 115 ms spike every sixteenth frame | yes |
| `VICTORY_JOIN_SUBMITS` | rank 22 (was 21): 50.3 -> 56.5 ms a frame, the card idle 10 -> 22 ms; `host/join.rs` gone, its submission counters kept in `host/submits.rs`, and the fences' "watched" record that only it read | yes |

### Biggest simplification opportunities

1. **Promote the launcher's measured set into the code's defaults.** Ranks
   7-10 and 37 of the optimizations doc (`VICTORY_THIN=1`,
   `VICTORY_JOIN_PARTS=8`, `VICTORY_FILL_TITLE=1`, `VICTORY_CARD_STEPS=2`,
   `VICTORY_SYNC_IN_PLACE=1`), the three renderer ports
   (`VICTORY_PORT_GUARD`, `_JOURNAL`, `_DESCRIPTORS`), `VICTORY_TEXTURE_NO_WAIT`,
   `VICTORY_WINDOWS_BAR_MB=6144` and `VICTORY_WIDE_REFRESH=1` are all wins
   that are off in the code and on only through the launcher. A run started
   any other way gets the slow path. Making them code defaults would empty
   most of the launcher's switch block. Done on this branch:
   `VICTORY_FILL_TITLE` and `VICTORY_SYNC_IN_PLACE` on in code,
   `VICTORY_JOIN_PARTS` 8 whenever `VICTORY_THIN` is on, and
   `VICTORY_WINDOWS_BAR_MB` 6144 whenever unified memory is on.
   `VICTORY_WIDE_REFRESH` was already on by default (four or more cores).
   Left: `VICTORY_THIN`, `VICTORY_CARD_STEPS` and `VICTORY_TEXTURE_NO_WAIT`
   (their files were under other work; the last is on through the settings
   default anyway) and the three ports (measured only in the launcher's
   comment, not in the optimizations doc).
2. **Retire the rollback switches.** About 88 switches exist only to bring
   back the path a fix replaced (`=0`: "as before"). Once a fix has held for
   a while, the switch and the old path can go together. The ones whose old
   path is already recorded as slower or broken are listed below as
   candidates; they are the place to start.
3. ~~**The join of submissions**~~ (`VICTORY_JOIN_SUBMITS`, measured slower,
   rank 22): removed on this branch; the "submissions per frame" line stays
   (`host/submits.rs`).
4. **Superseded modes** (class d): `VICTORY_INDIRECT_WINDOW` (about 150
   lines, replaced by `VICTORY_INDIRECT_BATCH`), `VICTORY_SHOW_AFTER` (about
   110 lines, replaced by `VICTORY_SHOW_NEW_LATER`), `VICTORY_KEEP_SNAPSHOTS`
   (turns off the relay, which is the default), `VICTORY_WIDE_MERGE` (only on
   the path without the relay), `VICTORY_CARD_WINDOWS_MB` (replaced by
   `VICTORY_WINDOWS_BAR_MB`). This branch removed `VICTORY_KEEP_SNAPSHOTS`
   (with `VICTORY_KEEP_SNAPSHOTS_MB`), `VICTORY_WIDE_MERGE` and
   `VICTORY_CARD_WINDOWS_MB`. `VICTORY_INDIRECT_WINDOW` and
   `VICTORY_SHOW_AFTER` stay: the base fork's own launchers in the repo
   (`Play-VIctory.cmd`, `scripts/play.ps1`) still set them to 1.
5. **Diagnostic switches behind the `diagnostics` feature.** Many class-b
   switches are read in release builds too. Gating their reads behind the
   feature would shrink the release build's switch surface without losing
   them.

### Defaults that contradict the launcher or the docs

| Switch | Code default | Launcher | Settings / docs | Problem |
|---|---|---|---|---|
| `VICTORY_UMA` | 0 | 2 only if the settings file says `unified_memory = on`, else 0 | settings default `on`, with a comment saying off is better with the ports (62.8 against 84.5 ms); doc rank 9 says "on by default in the launcher" | three different answers; with no settings file the launcher runs it off while its own comment says "on by default". Worse: the settings default (`on`) was exported over the launcher's defaulted 0, so such a run had level 2 without the shim. Resolved on this branch: code and settings both `auto`, level 2 under Wine with the shim's counters file present, else 0. The launcher still preloads the shim only for an explicit `on` line (see the report) |
| `VICTORY_INPLACE_LEAD` | 1 | `off` unless ports 1/5 | doc: default 1 | on in code costs 29-37 ms a frame (launcher comment) and is only needed with ports 1 and 5, which stay off |
| `VICTORY_PIPELINE_WAIT_MS` | 500 | 2000 | settings default 500; doc rank 13 says 2 s "in the launcher and in the settings file" | settings and launcher disagree; the file wins over the launcher's default |
| `VICTORY_SYNC_IN_PLACE` | ~~off~~ on (this branch) | 1 | doc rank 38: measured on; rank 48 (a duplicate row) said opt-in | resolved: code default on |
| `VICTORY_FILL_TITLE`, `VICTORY_CARD_STEPS`, `VICTORY_THIN`, `VICTORY_JOIN_PARTS`, ports 2/6/7 | off / 1 | on | measured wins (ranks 7-10, launcher comments) | only the launcher turns them on. This branch: `FILL_TITLE` on in code, `JOIN_PARTS` 8 whenever `THIN` is on; `THIN` and `CARD_STEPS` left (files under other work); ports 2/6/7 left (measured only in the launcher comment, not in the optimizations doc) |
| `VICTORY_TEXTURE_NO_WAIT` | off | 1 | settings default on | the code default is the slow one, but every `run` goes through the settings crate, whose default (`on`) is exported first, so only a run without settings is on the slow path; `texture.rs` left (under other work) |
| `VICTORY_WIDE_BACK` | on | 1 | - | the doc comment at `shadow.rs:1442` says "off by default"; the code says on |

### Switches that interact badly

- `VICTORY_INPLACE` (private memory in place) is recorded 3x slower (rank 33)
  and is still reachable; `VICTORY_INPLACE_MB` acts only through it. With
  the late wait (`VICTORY_LATE_WAIT=3`) the card trails the title by up to
  two frames, which is why `VICTORY_INPLACE_LEAD` exists; note C of the
  optimizations doc says the current tree's unified-memory comment still
  assumes every submission is waited for.
- `VICTORY_ASYNC_SUBMIT` is implied by `VICTORY_THIN`, which the launcher
  sets, so on its own it matters only with `VICTORY_THIN=0`.
- `VICTORY_SAFE_COPY=0` silently turns `VICTORY_SYNC_IN_PLACE` off.
- `VICTORY_GUARD_HOT` acts only with `VICTORY_PORT_GUARD`;
  `VICTORY_PORT_PRIVATE` only with `VICTORY_PORT_CONSTANTS`, which the
  launcher keeps off because meshes stretch.
- The launcher sets `VICTORY_LATE_WAIT` and `VICTORY_CARD_BUFFERS` only when
  unified memory is on, so a launcher run without a settings file (unified
  memory off, see above) also leaves those to the code's defaults.

### Candidates left for a human decision

Class c switches that were not removed, with the reason:

- **Recorded slower, but in an excluded area or entangled:**
  `VICTORY_INPLACE` / `VICTORY_INPLACE_MB` (in-place
  stages); `VICTORY_GUARD_HOT` (renderer port #6).
- **Old path recorded slower, but the switch doubles as a safety fallback:**
  `VICTORY_CLZERO_ASK` (the remembered path has a documented crash case),
  `VICTORY_PATCH_CLZERO`, `VICTORY_PATCH_WAITS` (code patching off-switches),
  `VICTORY_MAP_RUNS`, `VICTORY_MAP_LEAN`, `VICTORY_TEXTURE_GUARD`,
  `VICTORY_WRITE_SKIP`, `VICTORY_HEAP_SYNC_ASIDE`, `VICTORY_VIEW_COPY`,
  `VICTORY_ASK_ONCE` (class a, `=0` slower).
- **Kept on purpose to investigate:** `VICTORY_TEXTURE_COPY` (its comment
  says it stays to tell whether the copy lost the device).
- **Alternative recorded as broken, not slower:** `VICTORY_DSTORAGE_HALF`
  (corrupts memory), `VICTORY_LIBRARY_HANDLE=0` (zeroes the library's
  pages), `VICTORY_UNWATCHED_FRAMES>1` (stale geometry, card stopped),
  `VICTORY_ROOT_VIEW_MB` (meshes without bodies), `VICTORY_COPY_OVER_TITLE`,
  `VICTORY_ROOT_SRV_DIRECT` (device removed), `VICTORY_UNWIND_CHECKS=0`
  (crash under the profiler), `VICTORY_ONE_PAD=0`, `VICTORY_RT_RESOLVE=0` and
  `VICTORY_ACTIVATE_RAYS=0` (faces missing; ray tracing stays on).
- **Weak:** `VICTORY_PLACED_ORDER` (the case never came up in three runs),
  `VICTORY_SEND_CHANGED` (broken, redone as `VICTORY_COPY_COMPARE`),
  `VICTORY_WINDOWS_OWN` (safety option, costs 3.3 GB again).
- **Superseded alias:** `VICTORY_HOST_MAX_WAVE` (same effect as
  `VICTORY_HOST_WAVE` for `translate`; removing it breaks the old name).
- **Not read by the runtime:** `VICTORY_READ_WATCH` appears only in a
  comment (`texback.rs`); `VICTORY_UMA_SHIM` is read only by the preloaded
  shim's C source in `tools/uma-shim`.

The compiler also already reports dead code unrelated to switches:
`host/indirects.rs` (its types and functions are never used),
`resource.rs`'s `placed_filler_twins`, and a `Title` variant in `host.rs`.

## Added for v1.0

Switches added after the inventory below was taken. They are not counted in
the summary. Defaults were read from the code at the place named. Measured
results are in [performance.md](performance.md), "Measured in this release".

| Switch | Read at | Default | What it does |
|---|---|---|---|
| `VICTORY_RT_MISS` | shader/src/emit/mod.rs | off (`1`: on) | the ray-tracing node test hits nothing, so every traversal ends at its root; with `VICTORY_BVH_BUILDER=1` the night sky is right and the ambient stand-in stays on. In the shader cache key ([ray-tracing.md](ray-tracing.md)) |
| `VICTORY_FRAME_GEN_DIRECT_PACE` | gpu/src/framegen/direct.rs | `steady` | pacing of frame generation in direct mode: `steady` (a clock of the runtime's own), `midpoint`, `legacy` ([frame-generation.md](frame-generation.md)) |
| `VICTORY_FRAME_GEN_CUSHION` | gpu/src/framegen/direct.rs | 30 (15 with `frame_gen_pacing = catchup`) | the steady clock's distance behind the title's frames, in percent of the frame interval, 0 to 75 |
| `VICTORY_FRAME_GEN_VSYNC_ALIGN` | gpu/src/framegen/direct.rs | on (`0`: off) | with vsync, each present is aimed at a refresh of its own and a tick is whole refreshes |
| `VICTORY_PERF_GRAPH` (`perf_graph`) | settings/src/graph.rs | `on` | the performance overlay: `off`, `on` (compact: one line and a strip), `full` (also GPU, CPU cores and memory) |
| `VICTORY_FPS_LIMIT` (`fps_limit`) | settings | `display` | new values `18` and `24`: rates whose half interval is whole refreshes at 144 Hz, for frame generation with vsync |
| `VICTORY_WAIT_MASK` | gpu/src/list.rs | on (`0`: off) | `Wait32BitValueX` compares only the bits of its mask; off compares the whole value, as before |
| `VICTORY_STATE_LOWERING` | gpu/src/host.rs | on (`0`: off) | console resource states are lowered to ones the PC runtime takes (undefined bits dropped, write states alone); off keeps only the old cut |
| `VICTORY_BARRIER_FLAGS` | gpu/src/list.rs | on (`0`: off) | barriers go to the host with only the flags it takes; off lets aliasing and unordered-access barriers keep the title's |
| `VICTORY_SAMPLER_HEAP_CAP` | gpu/src/descriptor/host.rs | on (`0`: off) | a title sampler heap larger than the PC limit gets a host heap of 2048; off asks for its full size, which the host refuses |
| `VICTORY_GAMEINPUT_OUTPUT` | hle/src/modules/gameinput.rs | on (`0`: off) | GameInput's device output queries answer as the API does ("none" instead of `E_NOTIMPL`) |
| `VICTORY_DSTORAGE_PRIORITY_CHECK` | hle/src/modules/dstorage.rs | on (`0`: off) | DirectStorage queue priorities outside LOW..REALTIME are rejected; off takes the nearest class |
| `VICTORY_STAGED_ASK_ALL` | gpu/src/texture.rs | off (`1`: on) | the texture pass asks the kernel whether every staged texture's memory is there, as before; off asks only for textures at a title address |
| `VICTORY_QUEUE_HOST_TEXTURES` | gpu/src/descriptor/host.rs | on (`0`: off) | views of textures the host wrote are queued for the texture pass, as before; `0` leaves them out (measured: no gain) |
| `VICTORY_SEND_WIDE_KB` | gpu/src/host/send.rs | 256 | from how many KiB a submission's copies are spread over the helper threads; `0`: from 4 MiB, as before |
| `VICTORY_COPY_WIDE` | gpu/src/safecopy.rs | on (`0`: off) | safe copies under 8 KiB go 32 bytes at a time instead of one `rep movsb` |
| `VICTORY_KEEP_BUFFER_VIEWS` | gpu/src/descriptor/host.rs | on (`0`: off) | a slot showing a read-only buffer view keeps it until a draw makes the new one; off makes it null at once (acts under `VICTORY_KEEP_VIEWS`) |
| `VICTORY_MERGE_ONCE` | gpu/src/shadow.rs | off (any value but `0`: on) | a page merged under shader writes in part is not read and compared again until the title writes it |
| `VICTORY_WIDE_HELP` | gpu/src/shadow.rs | off (any value but `0`: on) | the submitting thread, while it waits for refreshes, takes the pieces long refreshes were cut into |
| `VICTORY_REFRESH_SPLIT_KB` | gpu/src/shadow.rs | unset (as before) | from how many KiB a refresh's copying is cut into pieces for the helper threads (64 at least) |
| `VICTORY_DYNAMIC_WAIT_MS` | gpu/src/descriptor/host.rs | 0 (no wait) | how long a descriptor table with no free dynamic slots waits before its draw is dropped |
| `VICTORY_DYNAMIC_WAIT_AIR_MS` | gpu/src/descriptor/host.rs | 400 | the longer wait allowed while lists in the air hold the slots needed (only with the wait above) |
| `VICTORY_DYNAMIC_RESERVE` (also read as `VICTORY_DYNAMIC_WAIT_RESERVE`) | gpu/src/descriptor/host.rs | 32768 (`0`: none) | slots a list of a later frame leaves to the frame being sent (only with the wait above) |
| `VICTORY_TABLE_CACHE` | gpu/src/table_cache.rs | off (`1`: on, `verify`: on and checked) | descriptor tables made once for every list that binds them; measured slower, not used ([table-cache.md](table-cache.md)) |
| `VICTORY_TABLE_CACHE_FRAMES` | gpu/src/table_cache.rs | 1 (0 to 8) | frames a template is used after the one it was made in |
| `VICTORY_TABLE_CACHE_SLOTS` | gpu/src/table_cache.rs | 262144 (4096 to 4194304) | descriptors of the heap templates are kept in |
| `VICTORY_TABLE_CACHE_KEY` | gpu/src/table_cache.rs | by first slot | `records`: templates found by a hash of the table's records; `views`: also with constant buffers alike |

## Added for v3.0

Switches added, or whose default changed, for v3.0. Defaults were read from
the code. Measured results are in [performance.md](performance.md),
"Measured for v3.0".

| Switch | Read at | Default | What it does |
|---|---|---|---|
| `VICTORY_LINE_PACE` | gpu/src/host/pacing.rs (live, also in `VICTORY_AB`) | on (`0`: off) | a present the line of submissions comes to sooner than a part of the recent mean is held until then (even frame pacing) |
| `VICTORY_LINE_PACE_PART` | gpu/src/host/pacing.rs | 0.9 (0.3 to 1.0) | that part |
| `VICTORY_PACING_LOG` | gpu/src/host/pacing.rs | off (`1`: on) | a line per frame: the overlay's frame time with the submitting thread's held lists, heaps, card, idle and the title's wait at its present |
| `VICTORY_LOD_LEVEL` | gpu/src/lodknob.rs (setting `level_of_detail`, live) | 1.0 | the title's lodScale; now 0.1 to 1.0 (was 0.3) |
| `VICTORY_GAME_*` | gpu/src/titleknobs.rs, settings/src/title_graphics.rs (settings `game_*`) | `game` | now written in the title's memory as it runs (live, sun shadows at restart); 12 the title never reads are no longer settings, their switches still write settings.xml |
| `VICTORY_PRESET` | settings/src/lib.rs (setting `preset`, live) | custom | new value `ultra_perf`; `performance` now sets level of detail 0.40 |
| `VICTORY_UPSCALER` | gpu/src/upscale.rs (setting `upscaler`, live) | fsr4 | new value `fsr3.1`: AMD's library asked for FSR 3.1 |
| `VICTORY_FSR_VERSION` | gpu/src/upscale.rs | unset (the library's choice) | the start of the name of the upscaler version `fsr4` runs (`3.1`, `2.3`) |
| `VICTORY_FSR_ALT` | gpu/src/upscale.rs (only as a name in `VICTORY_AB`) | — | the A/B phases run `fsr3.1` |
| `VICTORY_AUTO_RESTART` | settings/src/lib.rs (setting `auto_restart`, live) | off (`1`: on) | closing the menu with a restart setting changed ends the game with `restart.request` and exit code 75, for the launchers to start it again |
| `VICTORY_TEST_AUTORESTART` | settings/src/lib.rs | unset | seconds into the run at which the menu changes a restart setting and closes (a test) |
| `VICTORY_MNK` | hle/src/modules/gameinput.rs (setting `mouse_keyboard`, live) | off (`1`: on) | mouse and keyboard drive the pad, merged with any controller |
| `VICTORY_MNK_BINDINGS` | hle/src/modules/gameinput/bindings.rs (setting `mouse_bindings`, live) | `default` | a bindings file ([controls.md](controls.md)) |
| `VICTORY_MNK_TEST` | hle/src/modules/gameinput/bindings.rs | unset | keys, buttons and mouse movement injected by the second (a test) |
| `VICTORY_RUNTIME_NICE` | hle/src/modules/audio/first.rs (setting `runtime_nice`, restart) | `auto`: 19 with 8 logical processors or fewer, else 0 | Linux nice of our and the drivers' threads under Wine; the title's and the audio threads stay 0 ([audio-dropouts.md](audio-dropouts.md)) |
| `VICTORY_AUDIO_AHEAD_MS` | hle/src/modules/audio.rs (setting `audio_ahead_ms`, live) | 0 | XMA voices decoded that far ahead of their rings; no gain measured |
| `VICTORY_AUDIO_BUFFER_MS` | hle/src/modules/audio/host.rs (setting `audio_buffer_ms`, restart) | 0 | the title's shared-mode output buffer lengthened; no gain measured |
| `VICTORY_AUDIO_STATS` | hle/src/modules/audio.rs | on (`0`: off) | an `audio:` line of counters every 10 s |
| `VICTORY_AUDIO_HOST_WRAP` | hle/src/modules/audio/host.rs | off (`1`: on) | the title's output client wrapped for the output counters |
| `VICTORY_TKNOB_POKE` | gpu/src/titleaudit.rs (diagnostics build) | unset | writes fields of the title's settings collection (a probe) |

## Added for v2.0

Switches added, or whose default changed, for v2.0. Defaults were read from
the code. Measured results are in [performance.md](performance.md),
"Measured for v2.0"; the picture fixes are described in
[visual-fixes.md](visual-fixes.md). Rows for some of them are in the
inventory below too.

| Switch | Read at | Default | What it does |
|---|---|---|---|
| `VICTORY_AMBIENT_WITH_RT` | gpu/src/ambient.rs (setting `ambient_with_rt`, live) | on (`0`: off) | the diffuse light is raised while the structure builder runs too, at `ambient_level` |
| `VICTORY_AMBIENT` | gpu/src/ambient.rs (setting `ambient_level`, live) | 0.3 (was 0.6) | the stand-in's level |
| `VICTORY_REFLECT_WITH_RT` | gpu/src/ambient.rs (setting `reflect_with_rt`, live) | on (`0`: off) | the reflection holds, and the measuring of the light around they need, run while the structure builder runs |
| `VICTORY_AMBIENT_REFLECT` | gpu/src/ambient.rs (setting `reflect_hold`, now live) | 2 | the most a reflection holds, times the light around |
| `VICTORY_AMBIENT_REFLECT_SCREEN` | gpu/src/ambient.rs (setting `reflect_floor_hold`, now live) | 0.5 | the same for the screen-space resolve (floors, tables) |
| `VICTORY_UNIFIED` | gpu/src/um.rs | off in the runtime; `1` exported by `tools/linux/play.sh` when the patched RADV is built | driver-mapped unified memory: `1` on if the driver passes the probe, `auto` the same but quiet, standing back for a `VICTORY_UMA` level ([unified-memory.md](unified-memory.md)) |
| `VICTORY_UNIFIED_LOW_HEAP` | hle/src/modules/xmem.rs | on (`0`: off) | the title's 32-bit graphics heap is a stretch of the driver's |
| `VICTORY_UNIFIED_OWN_BUFFERS` | gpu/src/um.rs | 1 (`2`: windows too, `0`: off) | a title buffer in place is a buffer of its own on the card |
| `VICTORY_UNIFIED_CARD_COPIES` | gpu/src/host/place.rs | off (`1`: on) | title buffer copies into unified memory done by the card; not measured |
| `VICTORY_UNIFIED_CHECK` | gpu/src/um.rs | 0 | MB a second of unified memory compared, card against title (a check, slow) |
| `VICTORY_UNIFIED_VRAM` | gpu/src/um.rs | off | discrete cards only |
| `VICTORY_UMA` | gpu/src/inplace.rs | auto; `0` exported outright by the launcher with the patched RADV, `2` as a default with the shim alone | the page pool path; unchanged, but no longer what the launcher prefers |
| `VICTORY_INDIRECT_BATCH` | gpu/src/draw.rs | 2 (was 1) | `2`: dispatches do not end a batch of clamped indirect arguments; `1`: they do; `0`: no batches |
| `VICTORY_TEXTURE_ALLOCATION_INFO` | gpu/src/pool.rs | on (`0`: off) | the host's allocation info asked once per texture description and kept (at most 8,192) |
| `VICTORY_TEXTURE_FIRST_FIT` | gpu/src/pool.rs | off (`1`: on) | a pool block with no room for a length is not walked again for a longer one |
| `VICTORY_TEXTURE_REUSE` | gpu/src/resource.rs | off (`1`: on) | a host copy let go idle is kept one more turn of the sweep |
| `VICTORY_MEMCMP_SSE2` | gpu/src/memcmp.rs | on under Wine, off on Windows (`0`, `1`) | a 16-byte SSE2 `memcmp` of the runtime's own in place of the C runtime's |
| `VICTORY_CCD` | gpu/src/cores.rs | `near` (was off) | threads sorted by last-level cache on a processor with two of one size: `near`, `far` (or `1`), `off` |
| `VICTORY_LEGACY_MUL_PLAIN` | shader/src/emit/mod.rs | on (`0`: off) | legacy multiplies written as plain multiplies, without the zero-factor test: 0 × infinity is NaN. In the shader cache key |
| `VICTORY_ALLOC` | gpu/src/alloc.rs | `system` | `mimalloc`: the runtime's blocks from mimalloc instead of the process heap; read once at the first allocation |
| `VICTORY_RETIRE_KEEP` | gpu/src/host.rs | off (`1`: on) | retire batches keep their memory; measured as nothing |
| `VICTORY_DSTORAGE_CACHE_MB` | hle/src/modules/dstorage.rs | unset (off) | MB of DirectStorage's decoded results kept, in two generations; `1536` is the value that was run |
| `VICTORY_STORE_BESIDE` | gpu/src/titlewrite.rs | on (was off; `0`: off) | faulting stores into guarded pages emulated beside the guards |
| `VICTORY_REFRESH_COALESCE` | gpu/src/host.rs | on (was off; `0`: off) | card copies' changed ranges coalesced before they go up |
| `VICTORY_LATE_WAIT` | gpu/src/host.rs | 3 with the relay | `default` or empty now mean unset; they were read as stage 0 |
| `VICTORY_FRAME_GEN_FENCE_RECHECK` | gpu/src/framegen/direct.rs | on (`0`: off) | direct frame generation's fence waits check the fence after every wake |
| `VICTORY_PLACED_PAD_IGNORE` | gpu/src/descriptor.rs | on (`0`: off) | placed views leave out the words their kind does not use: one shape per view (the leak fix) |
| `VICTORY_OWNERLESS_VIEWS` | gpu/src/descriptor.rs | 1048576 (`0`: keep all) | cap on table entries of views no resource releases |
| `VICTORY_PLANE_NOW` | gpu/src/host.rs | on (`0`: off) | a depth plane behind its twin gets its pass before the next draw or dispatch |
| `VICTORY_LIST_ALIAS_EXACT` | gpu/src/draw.rs | on (`0`: off) | aliased-texture views of new tables are checked again |
| `VICTORY_FLIP_REQUEUE` | gpu/src/descriptor/host.rs | on (`0`: off) | a slot whose view cannot be made at its flip is made due again |
| `VICTORY_SPANS_PACKED` | gpu/src/descriptor/host.rs | on (`0`: off) | small packed textures make each other stale only where they overlap |
| `VICTORY_LAYOUT_64KB` | gpu/src/resource.rs, hle/src/modules/xg.rs | on (`0`: off) | D3D12 64 KiB layouts 2 and 3 get the console's SW_64KB_D and SW_64KB_S |
| `VICTORY_CPU_VIEWS_HELD` | gpu/src/host.rs | on (`0`: off) | render-target and depth views hold their slot until recorded (upstream #2844) |
| `VICTORY_RELEASE_HEAP_MEMORY` | gpu/src/descriptor.rs | on (`0`: off) | a view heap let go of takes its by-address views with it (upstream #2234) |
| `VICTORY_LAND_ATOMIC`, `VICTORY_MERGE_AVX2` | gpu/src/land.rs, gpu/src/shadow.rs | on (`0`: off) | pool threads take a batch's numbers from one counter; an AVX2 pass over equal blocks in merges |
| `VICTORY_SAMPLERS_MADE` | gpu/src/pipeline/library.rs | off (`1`: on) | static-sampler pipelines kept out of the pipeline library |
| `VICTORY_GPU_BACK_MAX_KB` | gpu/src/shadow.rs | unset (off) | shader writes to ranges over N KiB left uncopied back (an experiment) |
| `VICTORY_CODE_TABLE_AFTER` | shader/src/emit/lower.rs | off (`1`: on) | a program's code table may start past its instructions (upstream #2143) |
| `VICTORY_SUBMIT_CORE` | gpu/src/cores.rs | off (`<n>`, `auto`) | the submitting thread on a core of its own; measured as nothing |
| `VICTORY_CARD_MAPPED_CACHE`, `VICTORY_HEAP_SWEEP_INCREMENTAL`, `VICTORY_BURY_ASYNC`, `VICTORY_SWEEP_ASYNC` | gpu/src/host.rs, draw.rs, host/card_steps.rs | off (`1`: on) | four speed switches measured as nothing or worse |
| `VICTORY_EARLY_DEPTH` | shader/src/emit/lower.rs | unset (every eligible program, as before) | new values: `named` (only the pixel programs named in `VICTORY_EARLY_DEPTH_FOR`: container hashes or their beginnings, comma-separated) and `rule` (those and the ones that write views); `0`: none. In the shader cache key |
| `VICTORY_PLACED_HASH` | gpu/src/resource.rs | off (`1`: on) | placed textures found in a hash map kept beside the ordered one |
| `VICTORY_XASYNC_CANCEL` | hle/src/modules/xasync.rs | unset | `provider`: `XAsyncCancel` only asks the provider, which completes the call |
| `VICTORY_FRAME_TIMES_FILE` | gpu/src/host/frame_times.rs | unset | a CSV file every present's time is written to |

Launcher-only variables (read by `tools/linux/play.sh`, never by the
runtime): `VICTORY_XMEM=0` (do not use the patched RADV),
`VICTORY_RADV_ICD`, `VICTORY_BUILD_PROFILE`, `VICTORY_BUILD_BOX`,
`VICTORY_BUILD_CMD`, `VICTORY_NO_REBUILD`, `VICTORY_SKIP_INTRO`,
`VICTORY_CONSOLE`, `VICTORY_GAME`, `VICTORY_EXE`, `VICTORY_MEM_CAP_GB`.

## Inventory

Sorted by area (crate/module of the read site), then by name. "was" in
**Read at** marks a switch removed on this branch.

| Area | Switch | Read at | Default | Settings | Launcher | Docs | Class | What it does | Note |
|---|---|---|---|---|---|---|---|---|---|
| app/main | `VICTORY_HOST_WAVE` | apps/victory/src/main.rs:213 | none (host's own) |  |  |  | b | translate tool: assume host waves at most N lanes | offline translate subcommand option (covers run and --warm) |
| app/main | `VICTORY_VIEW_LIMIT` | apps/victory/src/main.rs:209 | none |  |  |  | b | translate tool: assume capped view heap | offline translate option |
| app/run | `VICTORY_CRASH_SAVE` | apps/victory/src/run.rs:241 | none |  |  |  | b | dumps listed title ranges to files on crash | debugging aid |
| app/run | `VICTORY_POKE` | apps/victory/src/run.rs:292 | none |  |  |  | b | writes bytes into title data (diagnostics build) | diagnostics feature only |
| app/run | `VICTORY_SKIP_CPU_CHECK` | apps/victory/src/run.rs:8 | off |  |  |  | a | =1 skips the host CPU requirement check | escape hatch |
| app/run | `VICTORY_TIMER_LOG` | apps/victory/src/run.rs | off |  |  |  | b | =1 logs the title's timers once a second and frame pacing bands every 5 s (diagnostics build) | checks game time against the wall clock (foxhound bacb402) |
| app/run | `VICTORY_TITLE_FPS` | apps/victory/src/run.rs | auto (the fps_limit rate) |  |  | mentioned: settings.md | a | the title's own frame rate patched at load: <n> outright, off leaves the title its 30 | game time correct above 30 fps (foxhound bacb402, 45f6250) |
| app/run | `VICTORY_WATCH` | apps/victory/src/run.rs:261 | none |  |  |  | b | logs title words when they change (diagnostics build) | diagnostics feature only |
| app/translate | `VICTORY_DUMP_MATCH` | apps/victory/src/translate.rs:532 | none |  |  |  | b | dumps shader containers matching text to dir | translate tool dump |
| app/translate | `VICTORY_FAIL_DUMP` | apps/victory/src/translate.rs:561 | none |  |  |  | b | dumps first containers of each translation failure | translate tool dump |
| app/translate | `VICTORY_HOST_MAX_WAVE` | apps/victory/src/translate.rs:257 | none (host's own) |  |  |  | d | translate tool: assume host waves at most N lanes | superseded by VICTORY_HOST_WAVE (main.rs:213), which sets the same set_host_max_wave for both translate run and --warm before translate::run is called; cut translate.rs:255-259 (4 lines), clean |
| app/translate | `VICTORY_HOST_RDNA` | apps/victory/src/translate.rs:261 | off |  |  |  | b | translate tool: translate as for AMD RDNA host | offline translate tool option |
| app/translate | `VICTORY_PAIRS` | apps/victory/src/translate.rs:274 | none |  |  |  | b | translate tool: vertex+pixel shader pairs to link | offline translate tool |
| app/translate | `VICTORY_TRANSLATE_ONLY` | apps/victory/src/translate.rs:507 | all |  |  |  | b | translate only listed container hashes | translate tool filter |
| app/translate | `VICTORY_WARM_SECONDS` | apps/victory/src/translate.rs:183 | no limit |  |  |  | b | stop translate --warm after N seconds | offline translate tool (launcher uses shaders/warm subcommands) |
| core/config | `VICTORY_CACHE_DIR` | core/src/config.rs:88 | config file or default cache dir |  | cache path |  | a | cache directory path | launcher exports it |
| core/config | `VICTORY_CONFIG` | core/src/config.rs:125 | none (default config path) |  |  |  | a | explicit config file path |  |
| core/config | `VICTORY_DATA_DIR` | core/src/config.rs:91 | config file or default data dir |  | data path | mentioned: architecture.md, settings.md | a | data directory path | launcher exports it |
| core/config | `VICTORY_GAME_DIR` | core/src/config.rs:95 | config file or none |  | game path |  | a | game directory path | launcher exports it |
| core/config | `VICTORY_TEST_TITLES` | core/src/config.rs:82 | config file list |  |  |  | b | title paths used by integration tests | test inputs |
| core/logging | `VICTORY_LOG` | core/src/logging.rs:21 | caller default (launcher: info) |  | info |  | b | tracing log filter | logging |
| formats/bcpack | `VICTORY_BCPACK_CASES` | formats/src/bcpack.rs:1577 | none |  |  |  | b | reference chunk dir for ignored bcpack test | test-only (#[ignore] reference_chunks) |
| formats/bcpack | `VICTORY_BCPACK_TABLES` | formats/src/bcpack.rs:1576 | none |  |  |  | b | format tables file for ignored bcpack test | test-only (#[ignore] reference_chunks) |
| formats/xma | `VICTORY_XMA_REFERENCE` | formats/src/xma.rs:1788 | none |  |  |  | b | ignored test: reference decoder files | test-only |
| formats/xma | `VICTORY_XMA_STREAMS` | formats/src/xma.rs:1743 | none |  |  |  | b | ignored test: saved XMA streams | test-only |
| gpu/ab | `VICTORY_A` | gpu/src/ab.rs:123 | n/a |  |  |  | b | placeholder switch name inside ab.rs unit test string | test-only literal in parse() test; not a real switch |
| gpu/ab | `VICTORY_AB` | gpu/src/ab.rs:26 | off |  |  |  | b | diagnostic A/B toggling of named switches while running | crate::ab diagnostics harness (seconds,switches list) |
| gpu/ab | `VICTORY_B` | gpu/src/ab.rs:123 | n/a |  |  |  | b | placeholder switch name inside ab.rs unit test string | test-only literal |
| gpu/ab | `VICTORY_NONE_SUCH` | gpu/src/ab.rs:129 | n/a |  |  |  | b | nonexistent name asserted in ab test | test-only literal |
| gpu/ambient | `VICTORY_AMBIENT` | gpu/src/ambient.rs:101 | off | yes |  | correctness (constant mode) | a | ambient light fill: constant level or estimate (settings menu) | settings entry; estimate mode broke heads, constant is default form |
| gpu/ambient | `VICTORY_AMBIENT_AIR` | gpu/src/ambient.rs:124 | 0 (off) |  |  | mentioned: ray-tracing.md | a | bound air scattering to multiple of ambient light | ray-tracing.md:161 tuning knob |
| gpu/ambient | `VICTORY_AMBIENT_SETTLE` | gpu/src/ambient.rs:150 | 250,3 |  |  |  | a | how fast ambient mean follows frames (ms, jump) | tuning for estimate mode |
| gpu/ambient | `VICTORY_AMBIENT_SHADE` | gpu/src/ambient.rs:201 | 1,0.6 | yes |  | mentioned: ray-tracing.md, settings.md | a | ambient crease shading strength and metres (settings) | settings entry ambient_shade |
| gpu/book | `VICTORY_BOOK` | gpu/src/book.rs:77 | on when DRED or slot check active |  |  |  | b | book of card memory ownership for crash reports | diagnostic book; only active with DRED/VICTORY_SLOT_CHECK |
| gpu/book | `VICTORY_SLOT_CHECK` | gpu/src/book.rs:86 | off |  |  |  | b | check every view slot | self-check |
| gpu/capture | `VICTORY_CAPTURE` | gpu/src/capture.rs:15 | none |  |  |  | b | folder to save presented frames | capture/dump tooling |
| gpu/capture | `VICTORY_CAPTURE_FRAMES` | gpu/src/capture.rs:25 | powers of two |  |  |  | b | which frames VICTORY_CAPTURE saves | capture tooling |
| gpu/capture | `VICTORY_CAPTURE_WORLD` | gpu/src/capture.rs:120 | off |  |  |  | b | capture first frame with 500+ draws | capture tooling |
| gpu/capture | `VICTORY_CAPTURE_WORLD_ALSO` | gpu/src/capture.rs:43 | none |  |  |  | b | extra frame offsets for world capture | capture tooling |
| gpu/capture | `VICTORY_DUMP_TARGETS` | gpu/src/capture.rs:361 | off |  |  |  | b | save every render target of captured frames | capture tooling |
| gpu/copystat | `VICTORY_BARRIER_TEST` | gpu/src/copystat.rs:275 | off |  |  |  | b | drop barrier waits (groups/indirect) for timing only | comment: for timing only, unsafe results; used list.rs:2252, indirect.rs:520 |
| gpu/copystat | `VICTORY_COPY_MODE` | gpu/src/copystat.rs:179 | guarded |  |  |  | b | copies plain or skipped, for timing | only read under feature=diagnostics (host.rs:9040, shadow.rs:2110) |
| gpu/copystat | `VICTORY_MEMORY_MAP` | gpu/src/copystat.rs:532 | on (diagnostics builds) |  |  | mentioned: findings.md | b | walk address space for memory-map log line | copystat diagnostics only |
| gpu/cores | `VICTORY_FAST_CORES` | gpu/src/cores.rs:48 | 2 |  |  |  | a | pin frame-critical threads to fast cores (0/1/2) | 96f2f32e; on hybrid CPUs |
| gpu/cores | `VICTORY_SUBMIT_CORE` | gpu/src/cores.rs | off | | | | a | `<n|auto>`: the submitting thread (`victory-submit`) on one logical processor, the runtime's kept threads off its physical core (`SetThreadAffinityMask`) | A/B live; another tree measured -10 ms a frame, not measured here |
| gpu/cores | `VICTORY_CCD` | gpu/src/cores.rs:367 | near | | | | a | `near`: the many list-translating threads on the last-level caches without processor 0, the submitting thread and the helpers on the cache with it, beside the title; `far` (or `1`): every placed thread away from it. Only with two or more caches of one size. Under Wine by `SetThreadAffinityMask` (CPU set selection is a stub there), on Windows by CPU sets | from libsmqg-hle 31e5615; A/B live (`near` there without a value); not with `VICTORY_SUBMIT_CORE`; A/B here: near -1.5 ms median / -1.2 mean, n=12 (2026-11-28), default since |
| gpu/descriptor | `VICTORY_DYNAMIC_SLOTS` | gpu/src/descriptor/host.rs:1566 | DYNAMIC<<2 (4x 2^18) |  |  |  | a | max dynamic table slots in host view heap | tuning; smaller ran out (play-1125-0127) |
| gpu/descriptor | `VICTORY_HEAP_SYNC` | gpu/src/descriptor.rs:170 | on |  |  |  | a | sync title descriptor heaps into host heaps | =0 disables core sync (would break rendering); arguably debug kill-switch |
| gpu/descriptor | `VICTORY_HEAP_SYNC_ASIDE` | gpu/src/descriptor.rs:185 | on |  |  |  | c | heap sync on its own thread beside preparing | =0 old in-front path measured 13 ms/frame of submit thread (play-1125-0203, doc descriptor.rs:178; 53c5256b). Removal: fn + in-front branch, moderate (~20-40 lines), mostly clean; HEAP_SYNC_EARLY depends on aside thread |
| gpu/descriptor | `VICTORY_HEAP_SYNC_EARLY` | gpu/src/descriptor.rs:197 | 4 ms |  |  |  | a | aside heap-sync thread round interval without submissions | tuning (f6db4793); 0 = none |
| gpu/descriptor | `VICTORY_KEEP_SHOWN` | gpu/src/descriptor/host.rs:4789 | 1 |  |  |  | a | slot keeps showing old texture until new is uploaded (0/1/2) | live mode choice |
| gpu/descriptor | `VICTORY_KEEP_VIEWS` | gpu/src/descriptor/host.rs:4713 | on |  |  |  | a | slot keeps old placed view until new one made | =0 nulls at once as before; rollback switch |
| gpu/descriptor | `VICTORY_LENT_HEAP` | gpu/src/descriptor.rs:833 | on |  |  | mentioned: ray-tracing.md | a | lend title view heap to lists without one | =0 drops such dispatches (ray-tracing.md:102); rollback switch |
| gpu/descriptor | `VICTORY_QUEUE_MARKS` | gpu/src/descriptor/host.rs | on |  |  | on, not measured (rank 49) | a | texture queue notes that change nothing skip its lock | foxhound 2ad55e6; =0 takes the lock every time |
| gpu/descriptor | `VICTORY_SPANS_QUICK` | gpu/src/descriptor/host.rs | off |  |  | opt-in, not measured (rank 52) | a | writes of non-placed views skip the placed spans' lock | foxhound 96dfd9b (Belobug a284ca7) |
| gpu/descriptor | `VICTORY_SYNC_FINE` | gpu/src/descriptor.rs | off |  |  | opt-in, not measured (rank 52) | a | heap-records round in jobs of 2 pages / 64 records | foxhound 96dfd9b (Belobug a284ca7) |
| gpu/descriptor | `VICTORY_LIST_VIEWS` | gpu/src/descriptor/host.rs:6283 | on |  |  |  | a | list makes each table-held view once | 4e77a879 recording-time fix; toggled! rollback |
| gpu/descriptor | `VICTORY_QUICK_MIRROR` | gpu/src/descriptor/host.rs:4874 | on |  |  |  | a | lock-free check of already-made slot | 53c5256b; rollback switch |
| gpu/descriptor | `VICTORY_RAW_VIEWS` | gpu/src/descriptor/host.rs:1490 | on |  |  |  | a | raw twins of buffer views for computed-index reads | 1f58d913; rollback switch |
| gpu/descriptor | `VICTORY_RAW_VIEW_CLAMP` | gpu/src/descriptor/host.rs:25 | on |  |  | correctness table (raw views of root buffers) | a | raw views of root buffers kept inside their host buffer: a range past the end shortened, a start past it or not on 16 bytes a null view | from zocram4cc/victory-linux-perf d104a889 (trustno1 aec85ef); =0 the range as asked; rollback switch |
| gpu/descriptor | `VICTORY_SHOW_AFTER` | gpu/src/descriptor/host.rs:292 | off |  |  | mentioned: findings.md | d | show new texture in slot after its upload ran | superseded by VICTORY_SHOW_NEW_LATER (on; 4cd2d133: SHOW_AFTER covered only some paths); findings.md:57 still cites it. Removal ~100-120 lines: show_after, texture_slot_show_after+mirror_after (host.rs:2300-2380), late field/stats (host.rs:281,342), ... |
| gpu/descriptor | `VICTORY_SHOW_NEW_LATER` | gpu/src/descriptor/host.rs:307 | on |  |  |  | a | hold slot of fresh texture until earlier lists finish | device-loss fix (4cd2d133); A/B diag |
| gpu/descriptor | `VICTORY_SLOT_HOLDS` | gpu/src/descriptor/host.rs:3158 | on |  |  |  | a | dynamic CBV slot holds its buffer | device-loss fix (n02); rollback switch |
| gpu/descriptor | `VICTORY_STALE_TEXTURES` | gpu/src/descriptor/host.rs:881 | start rule |  |  |  | a | when newer views make older placed views stale | 0 never, overlap = rule until run 188; rollback values |
| gpu/descriptor | `VICTORY_SYNC_IN_PLACE` | gpu/src/descriptor.rs:728 | on (`=0` off; off without AVX2 or with SAFE_COPY=0) |  | 1 | on (rank 38) | a | compare heap records in place with AVX2 | code default since this branch: 47.9-48.8 vs 49.9-51.0 ms |
| gpu/descriptor | `VICTORY_TABLED_TEXTURES` | gpu/src/descriptor/host.rs:967 | off (=1 keeps old) |  |  |  | a | table-read slots leave index-picked texture queue | =1 old behaviour; rollback switch, not measured |
| gpu/descriptor | `VICTORY_TEXTURE_AWAY_MS` | gpu/src/descriptor/host.rs:2249 | 3000 ms |  |  | earlier tree (correctness) | a | keep slot texture through unmapped memory | performance.md |
| gpu/descriptor | `VICTORY_TWIN_EXACT` | gpu/src/descriptor/host.rs:4471 | on |  |  | correctness table (trees for single frames) | a | a raw twin of a buffer view not on 16 bytes begins at the view's own dword instead of a null view | from zocram4cc/victory-linux-perf b66b0bdd (avatarmanz PR #437); seen working on RADV only at the source; =0 null views; rollback switch |
| gpu/descriptor | `VICTORY_VIEW_BYTES` | gpu/src/descriptor/host.rs:1326 | on |  |  |  | a | off-element buffer views get own byte copy | 240ea7a2; =0 leaves them null; rollback |
| gpu/descriptor | `VICTORY_VIEW_COPY` | gpu/src/descriptor/host.rs:3646 | on |  |  |  | c | make views in CPU heap then copy in | =0 old in-place path measured 3x slower (149 vs 51 ns) and gave torn descriptors/device losses (02f36e44). Removal ~3 lines (descriptor/host.rs:3646-3648) + fallback branch of callers, clean |
| gpu/descriptor | `VICTORY_VIEW_EXTENT` | gpu/src/descriptor/host.rs:3817 | on |  |  |  | a | refresh buffer view in the copy its slot shows | rollback switch |
| gpu/descriptor | `VICTORY_PLACED_PAD_IGNORE` | gpu/src/descriptor.rs (`placed_pad_ignore`) | on |  |  |  | a | placed views leave out the filler of the resource description and the view words their kind does not use (one shape per view, not one per garbage) | leak fix from trustno1 4eead67/144aca0 via ryuki d1dee3c67; `=0` restores |
| gpu/descriptor | `VICTORY_OWNERLESS_VIEWS` | gpu/src/descriptor.rs (`ownerless_cap`) | 1048576 |  |  |  | a | cap on table entries of CBV/placed views no resource releases, oldest freed first | leak fix from trustno1 89fd936 via ryuki d1dee3c67; `=0` keeps all |
| gpu/descriptor | `VICTORY_VIEW_INLINE` | gpu/src/descriptor.rs:1140 | on |  |  |  | a | CBV and placed views named whole in records | rollback switch |
| gpu/draw | `VICTORY_BAKE_EXACT` | gpu/src/draw.rs:198 | on |  |  |  | a | bake draws take textures exactly as title memory holds them | =0 old path gave specks on faces (run n01); rollback switch for a fix |
| gpu/draw | `VICTORY_BAKE_LOG` | gpu/src/draw.rs (bake_log) | on |  |  | diagnostics (visual-fixes.md, Open) | b | one line a bake with each source and its state (the first 4,096); sources the title fills are fingerprinted and looked at again 2, 10, 60 and 300 frames after the bake, a change is warned of | =0 off; about 48 KiB read per source and look |
| gpu/draw | `VICTORY_BAKE_NO_MEMORY` | gpu/src/draw.rs (bring_bake_sources) | on |  |  | unproven (visual-fixes.md, Open) | a | a bake's source that is a view of a texture placed nowhere (address 0): a slot still showing the texture it held before is made null for the bake | =0 leaves the slot showing the old texture; not run, not measured |
| gpu/draw | `VICTORY_BAKE_SOURCES` | gpu/src/draw.rs:2542 | on |  |  | performance.md correctness table | a | before a decoration bake, every texture slot its constants and decoration records name is uploaded on the bake's own list if not what title memory holds | from foxhound b3d49db; =0 only the pass before the bake, as before (specks on skin possible) |
| gpu/draw | `VICTORY_BAKE_TEXTURES_MS` | gpu/src/draw.rs:182 | 1500 ms |  |  |  | a | time budget of early texture pass before character bakes | tuning knob |
| gpu/draw | `VICTORY_BIND_CACHE` | gpu/src/draw.rs:1189 | on |  |  |  | a | skip re-setting identical render targets | =0 sets them every time (ca1d519f); rollback switch |
| gpu/draw | `VICTORY_CARD_ACCOUNTING` | gpu/src/draw.rs:2432 | off |  |  |  | b | periodic log of card memory accounting | logging only; the base fork's notes list it among diagnostics |
| gpu/draw | `VICTORY_EARLY_TEXTURES_MS` | gpu/src/draw.rs:182 | 12 ms |  |  |  | a | time budget of early texture runs per frame | tuning knob |
| gpu/draw | `VICTORY_FULL_CARD_PASS` | gpu/src/draw.rs:777 | on |  |  |  | a | full card: hold back slots needing new copy, continue pass | =0 old behaviour stalls at 257th slot (not timed); rollback switch |
| gpu/draw | `VICTORY_HEAP_RECHECK` | gpu/src/draw.rs:792 | on |  |  |  | a | re-look at index-picked textures after upload | fix for colourless skin/hair (a803c87c); rollback switch |
| gpu/draw | `VICTORY_HEAP_SPREAD` | was gpu/src/draw.rs:628 | on |  |  |  | c **removed** | spread heap slot rechecks over 16 passes | =0 old path measured ~115 ms spike every 16th frame (run record-1, doc draw.rs:620). Removal: fn + one branch, ~10 lines, clean |
| gpu/draw | `VICTORY_HEAP_TEXTURES` | gpu/src/draw.rs:2514 | on |  |  |  | a | upload textures shaders pick by index | =0 disables whole pass (debug kill-switch; would break textures) |
| gpu/draw | `VICTORY_INDIRECT_BATCH` | gpu/src/draw.rs:373 | 2 |  |  | mentioned: replay.md | a | clamp indirect args in batches (2: dispatches don't end batch) | 03759624: 86.1->77.7 ms (1), 84.6->75.3 ms (2); 2 default since 2026-11-28 (A/B -2.7 ms n=10; 36.1 vs 39.3 ms, same picture); 1 = dispatches end batches; 0 = old slower path |
| gpu/draw | `VICTORY_INDIRECT_WINDOW` | gpu/src/draw.rs:341 | off |  |  |  | d | clamp runs of single indirect records in windows | superseded by VICTORY_INDIRECT_BATCH (03759624, on by default): batch path runs first and clears window (draw.rs:4300-4307); window only reached with BATCH=0 or failed batch open; doc draw.rs:325 says it still clamped 5,068/frame one at a time. Removal ... |
| gpu/draw | `VICTORY_LIST_SLOTS` | gpu/src/draw.rs:4726 | none |  |  |  | b | list slots of draws by pixel shader hash | diagnostic listing |
| gpu/draw | `VICTORY_MESH_TEST` | gpu/src/draw.rs:533 | off |  |  |  | b | experiment: skip mesh draws or rasterise one pixel | hang-diagnosis experiment |
| gpu/draw | `VICTORY_READY_ONCE` | gpu/src/draw.rs:4613 | on |  |  |  | a | skip re-readying unchanged tables | a1bdba4c recording-time win; toggled! rollback |
| gpu/draw | `VICTORY_RECHECK_SOON` | gpu/src/draw.rs:206 | on |  |  |  | a | recheck silently changed texture next frame (not after 4) | 7130d521; rollback switch |
| gpu/draw | `VICTORY_REUPLOAD_WHEN_FULL` | gpu/src/draw.rs:785 | on |  |  |  | a | refresh on-card textures even when card full | 310c6eb6; rollback switch |
| gpu/draw | `VICTORY_ROOT_UAV_MB` | gpu/src/draw.rs:1869 | unlimited |  |  |  | b | cap bytes of root UAV view/refresh/copy-back | debug limit knob; no recorded use; tiny (draw.rs:1868-1874) |
| gpu/draw | `VICTORY_ROOT_VIEW_MB` | gpu/src/draw.rs:844 | unlimited |  |  |  | c | cap bytes of root SRV refresh | only reintroduces a size limit documented as broken (old 1 MiB: meshes without bodies, exploded triangles; comment draw.rs:838-842). Removal ~7 lines draw.rs:843-849, clean |
| gpu/draw | `VICTORY_SCISSOR_TEST` | gpu/src/draw.rs:524 | off |  |  |  | b | experiment: widen scissors to whole target | run-85 walls experiment |
| gpu/draw | `VICTORY_TEXTURE_CATCHUP` | gpu/src/draw.rs:2657 | on | yes |  | mentioned: settings.md | a | triple texture budget during backlog | settings menu entry |
| gpu/draw | `VICTORY_TEXTURE_STAGE_MB` | gpu/src/draw.rs:2528 | auto from memory (settings) | yes |  | mentioned: settings.md | a | per-frame texture upload bytes | settings menu entry |
| gpu/draw | `VICTORY_TEXTURE_STAGE_MS` | gpu/src/draw.rs:2650 | 250 ms | yes |  | mentioned: settings.md | a | texture pass time span | settings menu entry |
| gpu/draw | `VICTORY_THREAD_DIMENSIONS` | gpu/src/draw.rs:4450 | on |  |  |  | a | thread-count dispatches treated as threads | correctness fix (runs light-1..9); rollback switch |
| gpu/draw | `VICTORY_QUEUE_BATCH` | gpu/src/draw.rs | on |  |  | on, not measured (rank 50) | a | texture pass tells the queue 16 slots at a time | foxhound abf1020; =0 one at a time |
| gpu/draw | `VICTORY_UNWATCHED_FRAMES` | gpu/src/draw.rs:996 | 1 |  |  |  | c | refresh unwatched memory every N frames | >1 is the old path documented as broken (stale geometry, card stopped; comment draw.rs:987-992). Removal ~20 lines draw.rs:993-1013 + unwatched map param, clean |
| gpu/draw | `VICTORY_WRITE_SKIP` | gpu/src/draw.rs:274 | on |  |  |  | c | declare UAV ranges written only if shader stores | =0 old path measured 3.97 GB/frame, 0.77 s snapshot+compare (run 28, comment draw.rs:266). Removal ~8 lines, clean |
| gpu/dxgi | `VICTORY_DISPLAY_MODE` | gpu/src/dxgi.rs:238 | 1920x1080 | yes |  | mentioned: settings.md | a | display resolution reported/used (settings) | settings entry display_mode |
| gpu/faultbook | `VICTORY_FAULT_BOOK` | gpu/src/faultbook.rs:87 | none |  |  |  | b | file for fault book snapshots | diagnostics dump |
| gpu/faultbook | `VICTORY_FAULT_BOOK_AT` | gpu/src/faultbook.rs:88 | 150,210,270 s |  |  |  | b | times of fault book snapshots | diagnostics dump |
| gpu/ffx | `VICTORY_FSR_DIR` | gpu/src/ffx.rs:292 | exe dir/fsr |  | fsr path if present | mentioned: settings.md | a | folder of FidelityFX libraries | launcher exports it |
| gpu/frame | `VICTORY_FPS_LIMIT` | gpu/src/frame.rs:48 | title (display via settings) | yes |  | mentioned: settings.md | a | frame rate limit (settings) | settings entry fps_limit |
| gpu/frame | `VICTORY_LATE_WAITS` | was gpu/src/frame.rs:231 | off |  |  |  | c **removed** | =1 sleeps to next tick on late event waits | =1 is the old path documented as costing 17 ms of every 730 ms frame (comment frame.rs:225-229, run 58). ~3 lines (OnceLock + condition term) at frame.rs:229-232; clean cut |
| gpu/framegen | `VICTORY_FRAME_GENERATION` | gpu/src/framegen.rs:357 | none | yes |  | mentioned: settings.md | a | frame generation multiplier (settings) | settings entry |
| gpu/framegen | `VICTORY_FRAME_GEN_ASYNC` | gpu/src/framegen.rs:408 | off unset (settings default on) | yes |  | mentioned: settings.md | a | frame generation on async compute queue (settings) | settings entry |
| gpu/framegen | `VICTORY_FRAME_GEN_DEBUG` | gpu/src/framegen.rs:414 | off | yes |  | mentioned: settings.md | b | draw FSR frame-gen debug tear lines | settings entry but debug overlay only |
| gpu/framegen | `VICTORY_FRAME_GEN_MODE` | gpu/src/framegen.rs:378 | swapchain | yes |  | opt-in, not measured (rank 23) | a | frame gen via AMD swap chain or direct (settings) | performance.md rank 23, opt-in direct |
| gpu/framegen | `VICTORY_FRAME_GEN_PACING` | gpu/src/framegen.rs:424 | default (settings: power) | yes |  | mentioned: settings.md | a | frame gen pacing mode (settings) | settings entry |
| gpu/framegen | `VICTORY_FRAME_GEN_RESOLUTION` | gpu/src/framegen.rs:435 | 1080 | yes |  | on, not measured (rank 22) | a | frame gen working height (settings) | rank 22 |
| gpu/framegen | `VICTORY_FRAME_GEN_CUSHION` | gpu/src/framegen/direct.rs (cushion) | 30 (15 with catchup) |  |  | mentioned: settings.md | a | direct frame gen: how far the steady clock runs behind the frames, percent of the interval | evenness against delay |
| gpu/framegen | `VICTORY_FRAME_GEN_ONLY` | gpu/src/framegen/direct.rs (only) | none |  |  | mentioned: settings.md | b | 3x/4x: present frames of one kind alone (ours, amd, title) | for shots of made frames |
| gpu/framegen | `VICTORY_FRAME_GEN_OURS_ALONE` | gpu/src/framegen/direct.rs (ours_alone) | off |  |  | mentioned: settings.md | b | 3x/4x: AMD's frame not made, every frame between ours from the title's two | comparison |
| gpu/framegen | `VICTORY_FRAME_GEN_READY_CLOCK` | gpu/src/framegen/direct.rs (ready_clock) | on |  |  | mentioned: settings.md | a | direct 2x paced as 3x/4x are, behind the times the card has the frames ready | `0`: paced as before; see performance.md |
| gpu/framegen | `VICTORY_FRAME_GEN_WARP_LEAN` | gpu/src/framegen/warp.rs (lean) | 1 |  |  | mentioned: settings.md | b | 3x/4x frames of ours: lean to the nearer picture where the two differ (0 to 1) | tuning |
| gpu/framegen | `VICTORY_FRAME_GEN_WARP_VIEW` | gpu/src/framegen/warp.rs (view) | 0 |  |  | mentioned: settings.md | b | 3x/4x frames of ours: show the motion (1) or where the pictures differed (2) | debug view |
| gpu/framegen | `VICTORY_FRAME_GEN_SWAPCHAIN` | gpu/src/framegen.rs:525 | none (follow setting) |  |  | mentioned: settings.md | a | force AMD frame-gen swap chain always or never | override for Proton black-window issue; settings.md:213 |
| gpu/host | `VICTORY_BATCH_POOL` | gpu/src/host.rs:1228 | on |  |  | on (memory) | a | shared pool for indirect-clamp scratch buffers | kill-switch; doc line 216: 4.2 GB -> 50 MB; =0 restores per-list buffers |
| gpu/host | `VICTORY_BENCH_HOLES` | gpu/src/host.rs:11749 | on |  |  |  | b | bench test uses views with holes | test/bench only |
| gpu/host | `VICTORY_BURY_LAG` | gpu/src/host.rs:518 | 64 (16 with limited host RAM) |  |  |  | a | submissions kept before dropping what waited on them | tuning number |
| gpu/host | `VICTORY_CARD_AWAKE` | gpu/src/host/awake.rs:66 | off |  |  | mentioned: replay.md | a | keep GPU clocks up with a busy compute loop | opt-in experiment (5f86fa30); turns mode for in-run A/B; no result recorded in docs |
| gpu/host | `VICTORY_CARD_GATHER` | gpu/src/host.rs (card_gather) | on where title memory is copied (no unified memory: a card of its own, or `VICTORY_UMA=0` without `VICTORY_UNIFIED`), off with unified memory |  |  | discrete-copies.md | a | the pieces a flight's compare flags are copied by that compare into a buffer in the PC's memory the flight has to itself; the landing merges out of it, no fetch list and no wait | R9700: 47.9/48.2/47.2 -> 42.0/40.7/41.4 ms; `=0` fetches as before; not with `VICTORY_RELAY_COPY=1` |
| gpu/host | `VICTORY_CARD_GATHER_SLOTS` | gpu/src/host.rs (card_gather) | 94 |  |  | discrete-copies.md | a | pieces a flight has room for (64 KiB each: 6 MiB a flight); the rest are fetched | 30 was too few: one flight a frame flags ~51 at the test scene |
| gpu/host | `VICTORY_CARD_GATHER_MB` | gpu/src/host.rs (gather::most) | 192 |  |  | discrete-copies.md | a | the most MiB of those buffers at once; a flight that finds none has its pieces fetched | pinned memory shared with the card |
| gpu/host | `VICTORY_BAR_WAIT_MS` | gpu/src/host.rs (bar_wait_ms) | 1000 |  |  | discrete-copies.md | a | once a buffer in card memory the CPU maps takes longer than this to make, no more are made in the run (`0`: no limit) | after KLBF Lab 1dc0908 (100 ms there; ordinary waits reach 276 ms here) |
| gpu/host | `VICTORY_CARD_REHASH_RUNS` | gpu/src/host.rs:2297 | off |  |  |  | a | rehash touched pieces in runs, not per range | opt-in; restored by 8c930756 after accidental removal; no measurement found |
| gpu/host | `VICTORY_REFRESH_COALESCE` | gpu/src/host.rs | on (`0`: off) | | | | a | card copies' changed ranges coalesced before they go up: `VICTORY_CARD_SEND_JOIN` (4096 if unset) and `VICTORY_CARD_REHASH_RUNS` together | A/B live; another tree measured -5 ms a frame; about -1 ms here, on since v2.0 |
| gpu/host | `VICTORY_CARD_SPANS` | gpu/src/host/spans.rs:69 | off |  |  |  | b | GPU timestamps around each submission | diagnostics (module doc) |
| gpu/host | `VICTORY_CARD_STEPS` | gpu/src/host/card_steps.rs:79 | 0 (launcher 2) |  | 2 | on, launcher (rank 8) | a | do reads under flights on the card, not CPU; `3` also has the card read copies at their place out of memory in place (doc rank 25, not measured) | doc rank 8: 70-73 -> 65-68 ms |
| gpu/host | `VICTORY_ASK_BESIDE` | gpu/src/host.rs (ask_beside) | on |  |  | Neptune VI v1.0.2 default on | a | the submission's write-watch asking done on the victory-beside thread while card steps/flights/sweep run; redone in place after a landing or a wait for flights | Neptune claims -0.8 ms/frame (9950X3D); not measured here |
| gpu/host | `VICTORY_SNAPSHOTS_BESIDE` | gpu/src/host.rs (snapshots_beside) | on |  |  | Neptune VI v1.0.2 default on | a | snapshots of what shaders may write taken on the victory-beside thread while the card copies are prepared; waited for before the send | Neptune claims -2.2 ms/frame (9950X3D); not measured here |
| gpu/host | `VICTORY_BESIDE_SPIN` | gpu/src/host/beside.rs | 0 |  |  |  | a | microseconds the victory-beside thread waits awake for work before sleeping | tuning; Neptune's default |
| gpu/host | `VICTORY_CARD_STEPS_LEAN` | gpu/src/host/card_steps.rs (lean) | off (launcher 1) |  | 1 | Neptune VI v1.0.2 launcher | a | card-step fills note their slot when gathered; slots made per thread under one heaps hold, retired in one go | not measured here |
| gpu/host | `VICTORY_CARD_STEPS_BESIDE` | gpu/src/host/card_steps.rs (beside) | off (launcher 1) |  | 1 | Neptune VI v1.0.2 launcher | a | card-step slots made by victory-slots threads (`VICTORY_BESIDE_THREADS`, 4) beside the submission, waited for before the send; implies LEAN's gathering | not measured here |
| gpu/host | `VICTORY_CARD_STEPS_JOIN` | gpu/src/host/card_steps.rs (join) | off |  |  | Neptune VI v1.0.2, off there too | a | nearby places read by card steps copied in one run | not measured there or here |
| gpu/host | `VICTORY_COPIES_IN_PLACE` | gpu/src/host/place.rs:43 | on |  |  |  | a | buffer copies done at their place in lists | kill-switch |
| gpu/host | `VICTORY_COPY_ASK` | was gpu/src/host.rs:9061 | off |  |  |  | c **removed** | VirtualQuery destination before kernel copy (old way) | only selects old path; comment host.rs:9054-9060: the ask was a seventh of submitting thread's time (run 60) and the kernel copy says the same on failure. Removable ~5 lines host.rs:9058-9066; clean |
| gpu/host | `VICTORY_D3D12_BACKGROUND` | gpu/src/host.rs:949 | driver default (=0 disables) | yes |  | mentioned: settings.md | a | disable D3D12 background shader recompilation | settings-exposed experiment; run 54 observation, default left |
| gpu/host | `VICTORY_D3D12_DEBUG` | gpu/src/host.rs:879 | off |  |  |  | b | D3D12 debug layer | diagnostics builds; also shader emit host |
| gpu/host | `VICTORY_D3D12_DRED` | gpu/src/host.rs:1807 | off |  |  | mentioned: replay.md | b | device-removed breadcrumbs (on/light/faults) | diagnostics builds only |
| gpu/host | `VICTORY_D3D12_GBV` | gpu/src/host.rs:890 | off |  |  |  | b | GPU-based validation | diagnostics |
| gpu/host | `VICTORY_D3D12_WARP` | gpu/src/host.rs:928 | off |  |  |  | b | software WARP adapter | diagnostics builds only |
| gpu/host | `VICTORY_DECLARE_ONCE` | gpu/src/host.rs:4133 | on |  |  |  | a | declared shader writes gathered once per submission | kill-switch |
| gpu/host | `VICTORY_DIRECT_WRITES` | gpu/src/host.rs:9252 | on |  |  |  | a | write-back into title memory without VirtualQuery | kill-switch; run 24 old path 1.2-1.9 s/frame |
| gpu/host | `VICTORY_FENCE_EARLY` | gpu/src/host/signals.rs:211 | off |  |  |  | a | set fence signals when card done, before landing (probe) | opt-in probe, needs relay; partly overlaps SIGNAL_EARLY_INPLACE; no measurement found |
| gpu/host | `VICTORY_FETCH_CHECK` | gpu/src/host/torn.rs:35 | off |  |  |  | b | hash fetched pieces to catch torn fetches | self-check; off until a run shows catches |
| gpu/host | `VICTORY_FILL_TITLE` | gpu/src/host.rs:3088 | on (`=0` off) |  | 1 | on (rank 7) | a | small fills of title-written memory skip flight wait | doc rank 7: 70-73 -> 66-68 ms; code default since this branch |
| gpu/host | `VICTORY_FILL_TITLE` | gpu/src/host.rs:3057 | off (launcher 1) |  | 1 | on, launcher (rank 7) | a | small fills of title-written memory skip flight wait | doc rank 7: 70-73 -> 66-68 ms; code default should arguably be on |
| gpu/host | `VICTORY_FRESH_OPEN` | gpu/src/host.rs | on |  |  | on, not measured (rank 51) | a | new host lists left open for the title's reset | foxhound a7b8667; =0 closed at once |
| gpu/host | `VICTORY_HEAP_SYNC_FIRST` | gpu/src/host.rs | off |  |  | opt-in, not measured (rank 52) | a | heap-records round begun as a submission takes the lock | foxhound 66f7e54; ignored with VICTORY_PORT_JOURNAL=1 |
| gpu/host | `VICTORY_GPU_EOP_WRITES` | gpu/src/host/diet.rs:62 | off |  |  | mentioned: in-place-plan.md | a | card writes bottom-of-pipe values into title memory | stage 4 diet opt-in, unmeasured |
| gpu/host | `VICTORY_GPU_READBACK` | gpu/src/host/diet.rs:93 | off |  |  | mentioned: in-place-plan.md | a | texture-to-buffer readback done in place on card | stage 4 diet opt-in, unmeasured |
| gpu/host | `VICTORY_GPU_TEXBACK` | gpu/src/host/diet.rs:99 | off |  |  | mentioned: in-place-plan.md | a | texbacks tiled into title memory by compute pass | stage 4 diet opt-in, unmeasured |
| gpu/host | `VICTORY_GPU_TIMING` | gpu/src/host.rs:1886 | off |  |  |  | b | time each list separately, log slow ones | diagnostics; also forces late wait off (host.rs:2547) |
| gpu/host | `VICTORY_GPU_PASSES` | gpu/src/host/passes.rs | off |  |  | profiling-the-title.md | b | GPU timestamps between the title's passes and around ours; top passes logged | release builds too |
| gpu/host | `VICTORY_GPU_PASSES_CAP` | gpu/src/host/passes.rs | 2048 |  |  | profiling-the-title.md | b | stamps per frame in the title's lists | with VICTORY_GPU_PASSES |
| gpu/host | `VICTORY_GPU_PASSES_EVERY` | gpu/src/host/passes.rs | 10 s |  |  | profiling-the-title.md | b | seconds between pass reports | with VICTORY_GPU_PASSES |
| gpu/host | `VICTORY_GPU_PASSES_TOP` | gpu/src/host/passes.rs | 30 |  |  | profiling-the-title.md | b | passes per report | with VICTORY_GPU_PASSES |
| gpu/host | `VICTORY_HEAP_PASS_ASIDE` | gpu/src/host/aside.rs:47 | on |  |  |  | a | heap pass work on its own thread | kill-switch |
| gpu/host | `VICTORY_HUD` | gpu/src/host.rs:9665 | on | yes |  | mentioned: settings.md | a | fps text in window title | settings-exposed |
| gpu/host | `VICTORY_INDIRECT_CARD_BUDGET` | gpu/src/host.rs:1877 | on |  |  |  | a | indirect clamp budget charged once per group | kill-switch (doc rank 15 port) |
| gpu/host | `VICTORY_INPLACE_ALL` | gpu/src/host/diet.rs:106 | off |  |  | mentioned: in-place-plan.md | b | gauge counting remaining CPU steps and landings | counts only |
| gpu/host | `VICTORY_INPLACE_LEAD` | gpu/src/host/lead.rs:41 | 1 (launcher off unless ports 1/5) |  | off (unless ports 1/5) | default 1 (correctness); launcher turns off | a | present waits for card to finish previous frame | launcher: costs 29-37 ms, only needed with ports 1/5 (which stay off, stretched meshes); code default 1 is the slow choice outside launcher |
| gpu/host | `VICTORY_INPLACE_LEAD_RING_OUTSIDE` | gpu/src/host/lead/ring.rs | on (with `VICTORY_INPLACE_LEAD=ring`) |  |  |  | a | ring lead also guards constant buffers read in place outside port 1's heap (their 64 KiB blocks of the last two frames, title views below 4 GiB, at most 256 runs / 64 MB) | kill-switch: `0` makes such a present wait as lead 1, as before |
| gpu/host | `VICTORY_JOIN_COPIES` | gpu/src/host.rs:4109 | off |  |  | base-fork set measured slower (rank 31) | a | join contiguous title buffer copies into one kernel copy | opt-in; in base fork's set measured slower as a whole (doc rank 31), not alone |
| gpu/host | `VICTORY_JOIN_LISTS` | gpu/src/host.rs:3407 | 48 |  |  |  | a | max lists per group of parts prepared as one (VICTORY_JOIN_PARTS) | tuning |
| gpu/host | `VICTORY_JOIN_PARTS` | gpu/src/host.rs:3406 | 8 with VICTORY_THIN, else 1 (`=1` off) |  | 8 | on (rank 10) | a | submission parts prepared as one | doc rank 10, measured as a pair with THIN, so it follows THIN |
| gpu/host | `VICTORY_JOIN_SUBMITS` | was gpu/src/host/join.rs:56 (removed) | off |  |  | off: measured slower (rank 21) | c | joined submissions in one ExecuteCommandLists and one signal | doc rank 21: 50.3 -> 56.5 ms per frame, off: measured slower. Removable most of host/join.rs (312 lines) + hooks host.rs:3372,5518,5541,6130-6133,6204; join.rs also holds stats so partial cut, moderate effort |
| gpu/host | `VICTORY_KEEP_FREED` | gpu/src/host.rs:372 | on |  |  |  | a | keep freed memory for reuse | kill-switch |
| gpu/host | `VICTORY_LATE_WAIT` | gpu/src/host.rs:2550 | 3 when relay on (launcher 3) |  | 3 (with UMA) | on (rank 4) | a | submissions sent without waiting (stage 0-3) | doc rank 4: 157 -> 113 ms; stages 1/2 are older forms |
| gpu/host | `VICTORY_LATE_WAIT_LISTS` | gpu/src/host.rs:2776 | 256 |  |  |  | a | max lists in flight | tuning |
| gpu/host | `VICTORY_LATE_WAIT_WRITES` | gpu/src/host.rs:2786 | on |  |  |  | a | submissions with EOP writes may fly too | kill-switch |
| gpu/host | `VICTORY_LAZY_PRELUDE` | gpu/src/host.rs:1364 | on |  |  |  | a | list prelude made at submit, not with list | kill-switch |
| gpu/host | `VICTORY_PANEL` | gpu/src/host/panel.rs:39 | off |  |  | mentioned: findings.md | b | on-screen info panel of switches and costs | informational overlay |
| gpu/host | `VICTORY_PLACED_ORDER` | gpu/src/host/card_steps.rs:103 | off |  |  |  | c | cut submission behind a placed copy instead of refusing | 780f9cc6: off, the case did not come up in three runs (only tests behind it). Removable placed_order() + cut_for branch card_steps.rs:94-104,~470-500 and plan arg, ~40 lines; moderate (threaded through plan()) |
| gpu/host | `VICTORY_REFRESH_AHEAD` | gpu/src/host.rs:8242 | on (needs WIDE_REFRESH, LIGHT_REFRESH) |  |  |  | a | refresh ranges ahead of the steps that read them | kill-switch; 6.5 ms saved |
| gpu/host | `VICTORY_REFRESH_FRONT` | gpu/src/host.rs:8261 | off (on when JOIN_PARTS>1) |  |  |  | a | refresh whole submission in one go up front | implied on by launcher JOIN_PARTS=8 |
| gpu/host | `VICTORY_RELAY_COPY` | gpu/src/host.rs:2671 | off |  |  |  | a | relay fetches on the copy queue | opt-in; ignored tests require it; measured at no change (performance.md rank 35) |
| gpu/host | `VICTORY_JOIN_CALLS` | gpu/src/host.rs | off |  |  | performance.md rank 33 | a | the parts prepared as one go to the host in one call | opt-in; measured at no change |
| gpu/host | `VICTORY_PLACED_CONSTANTS` | gpu/src | off |  |  | performance.md | a | constants in a placed copy's destination copied on the card at their place (needs CARD_STEPS=3) | opt-in; measured at no change |
| gpu/host | `VICTORY_REFRESH_ON_CARD` | gpu/src | off |  |  | performance.md | a | bytes written in place brought into other host copies by a list of ours, no wait | opt-in; measured at no change |
| gpu/host | `VICTORY_WARM_AHEAD` | gpu/src | off |  |  | performance.md | a | a waiting submission refreshes ahead of its wait | opt-in; measured at no change |
| gpu/host | `VICTORY_THIN_SUBMITTED_FIRST` | gpu/src | off |  |  | performance.md | a | translation threads take submitted recordings first | opt-in; measured at no change |
| gpu/host | `VICTORY_RETIRE_BATCH` | gpu/src | on |  |  | performance.md | a | translation threads retire slot resources in batches (`=0`: one by one) | on by default |
| gpu/manyread | `VICTORY_MANY_READ` | gpu/src/manyread.rs | on |  |  | performance.md | a | the views' and copies' tables behind a lock that spreads its readers (`=0`: one lock) | on by default; measured (translation time) |
| gpu/list | `VICTORY_THIN_CHUNK` | gpu/src/list/thin.rs | 1024 |  |  | performance.md | a | words handed to the translation threads at a time | tunable; measured at no change |
| gpu/pool | `VICTORY_BUFFER_POOL` | gpu/src/pool.rs | off |  |  | performance.md rank 34 | a | mapped buffers cut from 64 MiB blocks (`=1`: from 32 KiB, `=<n>`: from n KiB) | opt-in; measured at no change |
| gpu/host | `VICTORY_SCRATCH_POOL` | gpu/src/host.rs:2005 | on |  |  |  | a | shared scratch chunk pool | kill-switch |
| gpu/host | `VICTORY_SEND_BAR` | was gpu/src/host/send.rs:135 | off |  |  |  | c **removed** | send buffers in card memory via BAR | comment send.rs:126-132: card copies 5.4 -> 0.4 ms but submitting thread 8-9 ms vs 3 (run card-3 vs card-1), a loss: off. Removable ~10 lines send.rs:123,133-136,149; clean |
| gpu/host | `VICTORY_SEND_OWN` | gpu/src/host/send.rs:27 | on |  |  |  | a | each submission reads its own sent bytes | kill-switch (18c01292) |
| gpu/host | `VICTORY_SIGNAL_EARLY_INPLACE` | gpu/src/host/diet.rs:77 | off |  |  | mentioned: in-place-plan.md | a | early fence signals for flights with nothing to land | stage 4 diet opt-in, unmeasured |
| gpu/host | `VICTORY_SLOW_FRAMES` | gpu/src/host/slow.rs:126 | on |  |  |  | b | slow-frame phase log lines | logging |
| gpu/host | `VICTORY_SWEEP` | gpu/src/host.rs:440 | on |  |  |  | a | once-a-second release of unreferenced copies | kill-switch |
| gpu/host | `VICTORY_TEST_ROUNDS` | gpu/src/host.rs:11429 | 120 |  |  |  | b | test iteration count | test only |
| gpu/host | `VICTORY_TEXTURE_KEEP` | gpu/src/host.rs:184 | on |  |  |  | a | keep textures longer when VRAM has room | kill-switch; second read resource.rs:2037 (0/1 both disable there) |
| gpu/host | `VICTORY_TRAIL` | gpu/src/host.rs:557 | on |  |  |  | b | keep trail of recent events for device-loss reports | diagnostic trail |
| gpu/host | `VICTORY_UNDER_WORDS` | gpu/src/host/send.rs:60 | on (with SEND_OWN) |  |  |  | a | under-writes found by words not bytes | kill-switch; 4-14 ms saved |
| gpu/host | `VICTORY_UPCOPY_CHECK` | gpu/src/host/upcheck.rs:33 | off |  |  | mentioned: replay.md | b | check card copies against CPU side | self-check, not for timed runs |
| gpu/host | `VICTORY_VSYNC` | gpu/src/host.rs:10348 | off | yes |  | mentioned: settings.md | a | present waits for display | settings-exposed |
| gpu/host | `VICTORY_WAIT_RESIDENT` | gpu/src/host.rs:225 | on |  |  |  | a | wait for new memory to be resident before use | kill-switch; fixed device losses (run n08) |
| gpu/host | `VICTORY_WALLS_TRACE` | gpu/src/host.rs:4173 | off |  |  |  | b | trace readbacks and failed file reads | tracing (also dstorage) |
| gpu/host | `VICTORY_WIDE_FILLS` | gpu/src/host.rs:8600 | on (needs WIDE_REFRESH) |  |  |  | a | fills done on several threads | kill-switch |
| gpu/host | `VICTORY_WIDE_MERGE` | was gpu/src/host.rs:2316 (removed) | off |  |  |  | d | merge card-fetched pieces on several threads | only on the non-relay merge path (comment host.rs:2314; use host.rs:5426); relay is on by default and has its own landing threads (VICTORY_LAND). ~40 lines host.rs:5426-5470; clean |
| gpu/host | `VICTORY_WIDE_REFRESH` | gpu/src/host.rs:8170 | by core count (launcher 1) |  | 1 | on, earlier tree (rank 6) | a | refreshes on several threads | live |
| gpu/host | `VICTORY_WIDE_TEXTURES` | gpu/src/host.rs:8618 | on (needs WIDE_REFRESH) |  |  |  | a | texture refreshes on several threads | kill-switch |
| gpu/indirect | `VICTORY_BENCH_CS` | gpu/src/indirect.rs:974 | none (built-in compare shader) |  |  |  | b | alternate compute shader file for ignored bench test | #[ignore] test bench only |
| gpu/indirect | `VICTORY_BENCH_N` | gpu/src/indirect.rs:1776 | 3 |  |  |  | b | repetitions of new_blocks_under_readers bench | #[ignore] test only |
| gpu/indirect | `VICTORY_BENCH_S` | gpu/src/indirect.rs:1199 | 5 s (30 s in block bench) |  |  |  | b | bench duration in seconds | #[ignore] tests only |
| gpu/indirect | `VICTORY_BENCH_THREADS` | gpu/src/indirect.rs:1910 | 4 |  |  |  | b | thread count of block-making bench | #[ignore] test only |
| gpu/indirect | `VICTORY_BENCH_WARP` | gpu/src/indirect.rs:1026 | off |  |  |  | b | run GPU benches on WARP software adapter | #[ignore] tests only |
| gpu/indirect | `VICTORY_BLOCK_WAY` | gpu/src/indirect.rs:1773 | none (all ways) |  |  |  | b | pick one block-making way in bench | #[ignore] test only |
| gpu/indirect | `VICTORY_INDIRECT_REST` | gpu/src/indirect.rs:301 | off |  |  | mentioned: findings.md | a | oversized indirect record empties rest of list budget | opt-in experiment (449830f6, findings.md:94); off keeps later draws |
| gpu/indirect | `VICTORY_INDIRECT_WIDE` | gpu/src/indirect.rs:280 | on (AMD only) |  |  |  | a | allow 2^20 dispatch groups on AMD instead of 65535 | fix for lost tiles; rollback switch |
| gpu/inplace | `VICTORY_GPU_ARENA` | gpu/src/inplace/arena.rs:57 | off |  |  | opt-in, not measured (rank 20) | a | title GPU allocations as views of one section (arena) | opt-in, needs UMA=2+shim; doc rank 20: not measured |
| gpu/inplace | `VICTORY_GPU_ARENA_IMPORT_MB` | gpu/src/inplace/arena.rs:172 | 8192 |  |  | mentioned: in-place-plan.md | a | arena import size cap | tuning of GPU_ARENA (opt-in) |
| gpu/inplace | `VICTORY_GPU_ARENA_STRIDE_MB` | gpu/src/inplace/arena.rs:158 | 1792 |  |  | mentioned: in-place-plan.md | a | arena window stride | tuning of GPU_ARENA (opt-in) |
| gpu/inplace | `VICTORY_INPLACE` | gpu/src/inplace.rs:97 | 0 (off) |  |  | measured slower, do not use (rank 33) | c | open private title memory in place (userptr) | doc rank 33: 73-74 -> 217-260 ms per frame, Opt-in, off. Do not use. Removable: private branch of place_for inplace.rs:166-172,175 and private place path 217-240 (place_part if only used here) ~40-80 lines; open() is shared with ports/probe so not a ... |
| gpu/inplace | `VICTORY_INPLACE_MB` | gpu/src/inplace.rs:105 | 4096 |  |  |  | d | cap on private memory placed in place | only reached on the VICTORY_INPLACE private path (inplace.rs:217); goes with INPLACE |
| gpu/inplace | `VICTORY_INPLACE_PROBE` | gpu/src/inplace.rs:67 | 0 |  |  | mentioned: in-place-plan.md | b | in-place probe tests and memory census | probe/census |
| gpu/inplace | `VICTORY_INPLACE_PROBE_MB` | gpu/src/inplace.rs:1867 | 64 |  |  |  | b | probe memory size | probe |
| gpu/inplace | `VICTORY_INPLACE_PROBE_SKIP` | gpu/src/inplace/gates.rs:50 | none |  |  | mentioned: in-place-plan.md | b | probe tests to skip | probe |
| gpu/inplace | `VICTORY_TEST_UMA` | gpu/src/inplace.rs:2177 | off |  |  |  | b | test asserts UMA probe capabilities | test only |
| gpu/inplace | `VICTORY_UMA` | gpu/src/inplace.rs:283 | auto: 2 under Wine with the uma shim loaded and a card that is not a discrete one, else 0 (`0` off, `1`/`2` forced; on a discrete card a warning) | yes (default auto) | 2 if file says unified_memory=on, else 0 | on (rank 9) | a | unified memory: page pool read in place via udmabuf | doc rank 9; settings-exposed |
| gpu/inplace | `VICTORY_UMA_CHUNK_MB` | gpu/src/inplace.rs:294 | 1024 |  |  |  | a | UMA window chunk size | tuning |
| gpu/inplace | `VICTORY_UMA_RANGES_MB` | gpu/src/inplace.rs:385 | 12288 |  |  |  | a | cap on UMA scattered ranges | tuning |
| gpu/land | `VICTORY_LAND` | gpu/src/land.rs:46 | on (needs SAFE_COPY, EXACT_BACK) |  |  |  | a | relay landings on threads of their own | kill-switch |
| gpu/land | `VICTORY_LAND_ANYTIME` | gpu/src/land.rs:475 | on |  |  |  | a | land while a mapping change is under way | kill-switch |
| gpu/land | `VICTORY_LAND_BESIDE` | gpu/src/land.rs:62 | on |  |  |  | a | landings written through our own view | kill-switch |
| gpu/land | `VICTORY_LAND_SKIP` | gpu/src/land.rs:69 | off |  |  |  | a | skip pieces an earlier fetch holds unchanged | opt-in; counted either way; no measurement found |
| gpu/land | `VICTORY_LAND_TAKEN` | gpu/src/land.rs:511 | on |  |  |  | a | landed blocks noted as up to date in copy | kill-switch |
| gpu/land | `VICTORY_LAND_THREADS` | gpu/src/land.rs:54 | cores/4 clamped 1-4 |  |  |  | a | landing thread count | tuning |
| gpu/land | `VICTORY_UNDER_THREADS` | gpu/src/land.rs:336 | 6 |  |  |  | a | threads for under-writes compare | tuning |
| gpu/land | `VICTORY_VIEW_THREADS` | gpu/src/land.rs:351 | 6 records / 4 views |  |  |  | a | thread pool sizes for views and records | tuning |
| gpu/list | `VICTORY_COPY_OVER_TITLE` | gpu/src/list.rs:1151 | zeros (2) |  |  |  | c | what first copy into title texture lands over | both alternatives reproduce documented corruption (comment list.rs:1141-1150): =title gave forehead specks run n04, =0 gave atlas over face runs n01/textures-1. Selector ~6 lines list.rs:1151-1156 plus over==2 test; clean cut (keep zeros/upload branches) |
| gpu/list | `VICTORY_CUT_WRITES` | gpu/src/list.rs:2316 | off |  |  |  | a | cut host list after bottom-of-pipe value writes | opt-in console-exact ordering; off because each part becomes a submission (not measured) |
| gpu/list | `VICTORY_LIST_POOL` | gpu/src/list.rs:282 | on |  |  |  | a | reuse host command lists that have run | revert switch (=0 make new each time as before); likely slower (IDLE_MOST comment) but not measured; ~5 lines list.rs:278-284,309 |
| gpu/list | `VICTORY_READ_BACK` | gpu/src/list.rs:1244 | on |  |  |  | a | texture-to-footprint copies read back to title | kill switch (=0 off) |
| gpu/list | `VICTORY_THIN` | gpu/src/list/thin.rs:58 | off (launcher 1) |  | 1 | on, launcher (rank 10) | a | record list calls, translate on runtime threads | rank 10; launcher default on |
| gpu/list | `VICTORY_THIN_THREADS` | gpu/src/list/thin.rs:303 | 8 |  |  |  | a | thread count for thin translation | tuning |
| gpu/list | `VICTORY_WAIT_ASK` | gpu/src/list.rs:2113 | off |  |  |  | a | treat waits on uncommitted memory as met | opt-in safety check, not measured |
| gpu/memory | `VICTORY_BVH_SIZES_WAIT` | was gpu/src/memory.rs:823 | off |  |  | mentioned: ray-tracing.md | c **removed** | wait for BVH compacted-size queries before title continues | doc comment memory.rs:804-820: Off: it does not help; run light-15 109 ms vs 90 per frame, still 33/154 stale sizes. Removable ~50 lines memory.rs:800-847 (SIZES, sizes_wait, asks_size, asked_sizes) + use at memory.rs:930 + caller of asked_sizes in host; ... |
| gpu/memory | `VICTORY_BVH_TRACE` | gpu/src/memory.rs:1097 | off |  |  | mentioned: ray-tracing.md | b | trace BVH memory values | tracing |
| gpu/memory | `VICTORY_MEMORY_DUMP` | gpu/src/memory.rs:1203 | none |  |  | mentioned: ray-tracing.md | b | folder to dump BVH memory | dump |
| gpu/picked | `VICTORY_PICKED_MB` | gpu/src/picked.rs:76 | 32 |  |  |  | a | slice size for picked-view writes | only acts with VICTORY_PICKED_WRITES>0 |
| gpu/picked | `VICTORY_PICKED_WRITES` | gpu/src/picked.rs:60 | 0 (off) |  |  |  | a | writes through heap-picked views come back (stages 1/2) | opt-in correctness feature b1da7281; upcheck test requires it |
| gpu/pipeline | `VICTORY_ACTIVATE_RAYS` | gpu/src/pipeline/make.rs:71 | on (pass runs) |  |  | on; =0 breaks faces (correctness) | c | =0 leaves out CS_ScreenProbes_ActivateRays pipelines | performance.md: leaving these out gave heads without faces and purple surfaces; now run by default and RT stays on. Shared with RT_RESOLVE: left_out() make.rs:68-~82 plus call at make.rs:115, ~20 lines, clean cut |
| gpu/pipeline | `VICTORY_BVH_BUILDER` | gpu/src/pipeline.rs:333 | off | yes |  | mentioned: ray-tracing.md, settings.md | a | run the RT structure builder stages (settings menu) | settings entry; ray-tracing.md:94 |
| gpu/pipeline | `VICTORY_BVH_QUARANTINE` | gpu/src/pipeline.rs:307 | off |  |  | mentioned: ray-tracing.md | a | builder stores never come back to title memory | only meaningful with VICTORY_BVH_BUILDER=1 (opt-in, not superseded) |
| gpu/pipeline | `VICTORY_EARLY_ALL` | gpu/src/pipeline/library.rs:817 | off |  |  |  | a | start every title pipeline at creation to warm cache | opt-in cache-warming; default uses recorded early list |
| gpu/pipeline | `VICTORY_LIBRARY_HANDLE` | gpu/src/pipeline/library.rs:95 | on |  |  |  | c | keep library file handle open while mapped | =0 is old path known to zero mapped pages after a same-run save (comment library.rs:89-92). holds() ~5 lines library.rs:93-97, uses at :145 and log :321; clean cut (pass true) |
| gpu/pipeline | `VICTORY_LIBRARY_LOCK` | gpu/src/pipeline/library.rs:432 | off |  |  |  | a | =1 serialises every pipeline library call as before | revert switch to old global lock; not measured; ~8 lines one_call() if removed |
| gpu/pipeline | `VICTORY_LIBRARY_MAP` | gpu/src/pipeline/library.rs:86 | on |  |  |  | a | map pipeline library file instead of buffers | revert switch (=0 buffers as before); old path also used as fallback |
| gpu/pipeline | `VICTORY_LIBRARY_TRIM` | gpu/src/pipeline/library.rs:375 | on |  |  |  | a | release library file view after idle | memory trim |
| gpu/pipeline | `VICTORY_PC_DXC` | gpu/src/pipeline/host.rs:1088 | Windows SDK dxc |  |  |  | b | path to PC dxc.exe for disassembly/diff tests | dump_dxil and diff_tests only |
| gpu/pipeline | `VICTORY_PIPELINE_BOOK` | gpu/src/pipeline/known.rs:43 | off |  |  |  | a | write down title pipelines for ahead-of-run build | tooling for precompile (b7ab9c49) |
| gpu/pipeline | `VICTORY_PIPELINE_LOWEST` | gpu/src/pipeline/make.rs:515 | on |  |  |  | a | pipeline workers at lowest priority | revert switch (=0 below normal as before) |
| gpu/pipeline | `VICTORY_PIPELINE_SLOW` | gpu/src/pipeline/make.rs:361 | on |  |  |  | a | known-slow pipelines limited to quarter of workers | a30829c4; revert switch |
| gpu/pipeline | `VICTORY_PIPELINE_WAIT_MS` | gpu/src/pipeline/make.rs:197 | 500 ms (launcher 2000) | yes | 2000 | on (rank 13) | a | per-frame wait budget for pending pipelines (settings) | rank 13; settings entry |
| gpu/pipeline | `VICTORY_PIPELINE_WAIT_SHARED` | gpu/src/pipeline/make.rs:278 | on |  |  |  | a | pipeline wait budget shared per frame | revert switch |
| gpu/pipeline | `VICTORY_WINE_EXIT` | gpu/src/pipeline/wine.rs | off |  |  |  | b | `1`: under Wine a host driver compiler crash ends the process as Wine has it; by default it costs the pipeline being made (its worker is parked, another takes its place) | fallback |
| gpu/pipeline | `VICTORY_DRIVER_GUARD` | gpu/src/pipeline/guard.rs | on |  |  |  | b | `0`: a fault inside the host driver while it makes a pipeline ends the run as before; by default it costs that pipeline (structured exception frame around the driver calls), the shaders are saved to `driver-faults/` and the pipeline listed in `driver-faults.txt` beside the pipeline library, not made again until the driver's version changes | fallback |
| gpu/pipeline | `VICTORY_DRIVER_GUARD_TEST` | gpu/src/pipeline/guard.rs | off |  |  |  | b | `<shader hash>,...`: those shaders' compute pipelines are handed to the host with their code at an unmapped address, so the host faults in its own frames: tries `VICTORY_DRIVER_GUARD` where no driver crashes | debug |
| gpu/host | `VICTORY_HOST_WAVE` | gpu/src/host.rs | card's widest |  |  |  | b | `32`: a run translates compute programs for waves of at most 32 lanes on a card that has 64 too (as on NVIDIA); also read by `victory translate` | experiment |
| gpu/pipeline | `VICTORY_PIPELINE_WORKERS` | gpu/src/pipeline/make.rs:498 | auto |  |  |  | a | number of pipeline worker threads | tuning |
| gpu/pipeline | `VICTORY_ROOT_SRV_DIRECT` | gpu/src/pipeline/host.rs:355 | off |  |  |  | c | =1 binds root SRVs as unbounded root descriptors | =1 restores the path that removes the device on out-of-range mesh fetch (comment host.rs:345-351, upstream PR #493). bounded_root_srvs() host.rs:353-356, uses draw.rs:1768, draw.rs:1893 branch, host.rs:530; ~20-40 lines incl. the unbounded branch at ... |
| gpu/pipeline | `VICTORY_RT_RESOLVE` | gpu/src/pipeline/make.rs:71 | on (pass runs) |  |  | on; =0 breaks faces (correctness) | c | =0 leaves out CS_RaytracingResolve pipelines | performance.md: leaving out broke heads and surfaces; RT stays on. Removed together with ACTIVATE_RAYS (left_out() make.rs:68-~82, ~20 lines, clean) |
| gpu/pipeline | `VICTORY_SCREEN_WAIT_MS` | gpu/src/pipeline/make.rs:209 | 10000 ms |  |  |  | a | wait budget for screen passes' pipelines | a9896686 |
| gpu/pipeline | `VICTORY_DISPATCH_WAIT_MS` | gpu/src/pipeline/make.rs | 5000 ms (a deadline per frame, overlapping waits share it) |  |  | on (correctness) | a | wait budget for dispatches' pipelines still being made; 0: dispatches take the draws' budget, as before | a dispatch of CS_ClearCulledMeshletOffsets dropped in the first world frame of a run with an empty pipeline library left the characters without skin for the run (tc-verify, 2026-11-27) |
| gpu/pipeline | `VICTORY_SHADER_SAVE` | gpu/src/pipeline.rs:154 | off |  |  |  | b | dump original and translated shaders to dir | dump |
| gpu/pipeline | `VICTORY_SKIP_PIPELINES` | gpu/src/pipeline.rs:498 | none |  |  |  | b | omit draws using listed shader hashes | debug bisect tool |
| gpu/pool | `VICTORY_BLOCKS_IDLE_S` | gpu/src/pool.rs:53 | 30 s |  |  | on, not measured (rank 17) | a | free empty texture pool blocks after idle seconds | optimizations doc row 17 (not measured); 0 = never |
| gpu/pool | `VICTORY_POOL_SMALL` | gpu/src/pool.rs | on (4 KiB placement) |  |  |  | a | =0 places small pooled textures at 64 KiB multiples | foxhound 185bc4c (Belobug c278f0d); suspected device-loss cause, unproven |
| gpu/pool | `VICTORY_RIPE_BLOCKS` | gpu/src/pool.rs:128 | 12 |  |  |  | a | texture pool blocks made ahead | 3b73cb0e tuning; 0 = old |
| gpu/pool | `VICTORY_STAGING_IDLE_S` | gpu/src/pool.rs:70 | 30 s |  |  | on, not measured (rank 17) | a | free empty staging blocks after idle seconds | optimizations doc row 17 |
| gpu/pool | `VICTORY_TEXTURE_POOL` | gpu/src/pool.rs:111 | on |  |  |  | a | pool texture allocations in blocks | 9fea7434; kill-switch |
| gpu/popwatch | `VICTORY_POP_ALL` | gpu/src/popwatch.rs:314 | off |  |  |  | b | pop watch records all frames | diagnostic |
| gpu/popwatch | `VICTORY_POP_FOLDER` | gpu/src/popwatch.rs:295 | none |  |  |  | b | pop watch output folder | diagnostic |
| gpu/popwatch | `VICTORY_POP_WATCH` | gpu/src/popwatch.rs:46 | none |  |  | mentioned: in-place-plan.md | b | time windows to watch for texture pops | diagnostic |
| gpu/port | `VICTORY_PORT_CONSTANTS` | gpu/src/port.rs:88 | off |  | read; kept off | off: meshes stretched (correctness) | a | renderer port 1: constants heap read in place | opt-in; launcher keeps off (characters' meshes stretched 2026-11-26) and gates INPLACE_LEAD on it; broken, not dead |
| gpu/port_cbv | `VICTORY_PORT_CBV_PLACE` | gpu/src/port_cbv.rs:58 | on (with port 5) |  |  |  | a | port 5: in-place title constant buffers given to card | only acts with VICTORY_PORT_CBV=1, which launcher keeps off (meshes stretched, 2026-11-26); A/B diag |
| gpu/port_descriptors | `VICTORY_PORT_DESCRIPTORS` | gpu/src/port_descriptors.rs:60 | off (launcher 1) |  | 1 |  | a | renderer port 2: patched descriptor stores report slots | launcher on: 62.8 vs 68.3 ms with ports (the launcher script) |
| gpu/port_descriptors | `VICTORY_PORT_DESCRIPTORS_CHECK` | gpu/src/port_descriptors.rs:274 | 16 pages |  |  |  | a | port 2 fallback pages scanned per frame | tuning |
| gpu/port_descriptors | `VICTORY_PORT_DESCRIPTORS_EVERY` | gpu/src/port_descriptors.rs:267 | 8 frames |  |  |  | a | port 2 fallback check interval | tuning |
| gpu/port_descriptors | `VICTORY_PORT_DESCRIPTORS_SCAN` | gpu/src/port_descriptors.rs:283 | 120 frames |  |  | correctness, not confirmed | a | port 2 full-scan frames after unreported record | performance.md |
| gpu/profile | `VICTORY_PROFILE` | gpu/src/profile.rs:90 | off |  |  | diagnostic profiler | b | built-in sampling profiler schedule | profiler |
| gpu/profile | `VICTORY_PROFILE_GROUP` | gpu/src/profile.rs:102 | 6 |  |  |  | b | profiler grouping | profiler |
| gpu/profile | `VICTORY_PROFILE_STACK` | gpu/src/profile.rs:101 | 32 KiB |  |  |  | b | profiler stack copy size | profiler |
| gpu/profile | `VICTORY_PROFILE_WALK` | gpu/src/profile.rs:100 | on |  |  |  | b | profiler stack walking | profiler |
| gpu/queue | `VICTORY_ASYNC_SUBMIT` | gpu/src/queue/behind.rs:811 | off (but on whenever VICTORY_THIN=1) |  |  | opt-in, not measured (rank 15) | d | submissions prepared and sent by runtime thread | on() = ASYNC_SUBMIT==1 OR thin::wanted(); launcher exports VICTORY_THIN=1 so explicit switch is redundant; only matters with THIN=0. Also ab::pick diag at behind.rs:806 and queue.rs:1098. Env read removable (~2 lines) keeping THIN-implied path; the ... |
| gpu/queue | `VICTORY_CUT_WAITS` | gpu/src/queue.rs:114 | on |  |  |  | a | cut lists into host lists at memory-value waits | revert-to-old kill switch (=0); not measured |
| gpu/queue | `VICTORY_GPU_LOAD_MS` | gpu/src/queue.rs:882 | 0 |  |  |  | a | fake GPU time in title's timestamp pairs | opt-in experiment on title's GPU timing heuristics; 0 is identity; not documented as measured |
| gpu/queue | `VICTORY_QUEUE_WAIT` | gpu/src/queue.rs:76 | on |  |  |  | a | hold submissions list by list behind waits | revert switch; gates SPLIT/CUT_WAITS |
| gpu/queue | `VICTORY_SPLIT_WAITS` | gpu/src/queue.rs:95 | on |  |  |  | a | run submissions part by part at waits | revert switch |
| gpu/queue | `VICTORY_SUBMIT_DEPTH` | gpu/src/queue/behind.rs:780 | 64 |  |  |  | a | max runs queued in async submit line | tuning of async submit (on via THIN) |
| gpu/queue | `VICTORY_SUBMIT_FRAMES` | gpu/src/queue/behind.rs:788 | 1 |  |  |  | a | presents allowed in async submit line | tuning of async submit |
| gpu/queue | `VICTORY_WAIT_FORCE` | gpu/src/queue.rs:124 | on |  |  |  | a | present runs what queues still hold | =0 is diagnostic (find cross-present waits) |
| gpu/replay | `VICTORY_RECORD` | gpu/src/replay/record.rs:61 | off |  |  | mentioned: replay.md | b | record frames for replay | replay tooling |
| gpu/replay | `VICTORY_RECORD_ALWAYS` | gpu/src/replay/record.rs:67 | off |  |  | mentioned: replay.md | b | record lists from start | replay tooling |
| gpu/replay | `VICTORY_RECORD_AT` | gpu/src/replay/record.rs:62 | trigger file only |  |  | mentioned: replay.md | b | when replay recording starts | replay tooling |
| gpu/replay | `VICTORY_RECORD_FRAMES` | gpu/src/replay/record.rs:63 | 1 |  |  | mentioned: replay.md | b | frames to record | replay tooling |
| gpu/replay | `VICTORY_REPLAY_GBV` | gpu/src/replay/play.rs:3422 | off |  |  |  | b | GPU-based validation in replay | replay debug |
| gpu/replay | `VICTORY_REPLAY_PEEK` | gpu/src/replay/play/diverge.rs:975 | off |  |  |  | b | peek at divergences in replay | replay debug |
| gpu/residency | `VICTORY_SHARED_TRIM` | gpu/src/residency.rs:125 | on |  |  | on, not measured (rank 16) | a | trim caches when shared memory nearly full | rank 16 |
| gpu/resource | `VICTORY_ALIAS_COPY` | gpu/src/resource.rs:1421 | on (all shapes) |  |  |  | a | find aliased textures of all levels/layers to copy from | =0 none, =1 one-level only: both old paths broke sky light (run 88); rollback-to-broken, removable but small |
| gpu/resource | `VICTORY_CARD_ROOM_FOR_TARGETS_MB` | gpu/src/resource.rs:1729 | 3072 MB (max 8192) |  |  |  | a | card memory kept for render targets vs texture queue | tuning (run 193 rationale) |
| gpu/resource | `VICTORY_DEPTH_TWINS` | gpu/src/resource.rs:463 | on |  |  |  | a | colour twin for depth textures also written by UAV | 8044d214 once made it opt-in; now on unless 0 |
| gpu/resource | `VICTORY_HELD_LEVELS` | gpu/src/resource.rs:1243 | on (off with levels on demand) |  |  |  | a | host copies hold only viewed mip levels | 8d79927a; old path re-uploaded other textures' bytes |
| gpu/resource | `VICTORY_LAZY_TEXTURES` | gpu/src/resource.rs:1487 | on |  |  |  | a | host texture copies made on first use | =0 eager creation as before; rollback switch |
| gpu/resource | `VICTORY_PLACED_FILLER` | gpu/src/resource.rs:3032 | off |  |  | on (memory) | a | keep filler words in placed-view shape key (old) | rollback (performance.md, not measured); old path bloats shapes; small, removable rollback (5 call sites) |
| gpu/resource | `VICTORY_TEXTURE_BUDGET_MB` | gpu/src/resource.rs:1681 | none (system budget) |  |  |  | a | fixed byte cap for index-picked texture copies | override of budget rule |
| gpu/resource | `VICTORY_TEXTURE_ROOM_PERCENT` | gpu/src/resource.rs:1768 | 90 (50-97) |  |  |  | a | share of card budget for index-picked textures | tuning |
| gpu/resource | `VICTORY_TEXTURE_SWEEP` | gpu/src/resource.rs:2020 | on (partial 8192) |  |  |  | a | let go idle host texture copies; whole = all each time | 0 none, whole = old full sweep (2dfba4db); rollback values |
| gpu/safecopy | `VICTORY_SAFE_COPY` | gpu/src/safecopy.rs:383 | on |  |  | on (rank 6, 37) | a | in-process fault-tolerant copies instead of kernel calls | doc rank 6; kill-switch |
| gpu/shader_cache | `VICTORY_SHADER_FRESH` | gpu/src/shader_cache.rs:57 | off |  |  |  | a | retranslate cache entries of earlier builds in a run | dev cache policy (fxceless's notes) |
| gpu/shader_cache | `VICTORY_SHADER_KEY` | gpu/src/shader_cache.rs:50 | version |  |  |  | a | key shader cache by source hash instead of version | dev cache policy |
| gpu/shader_cache | `VICTORY_TRANSLATOR` | gpu/src/shader_cache.rs:45 | build hash |  |  |  | b | compile-time translator source hash (env! from build.rs) | not a runtime switch: set by crates/victory-gpu/build.rs:44; drop from switch audit |
| gpu/shadow | `VICTORY_CARD_ALL` | gpu/src/shadow.rs:379 | off |  |  |  | a | every title buffer copy gets a card side, however small | opt-in correctness/experiment; also read by an ignored test (upcheck.rs:954); no measurement found |
| gpu/shadow | `VICTORY_CARD_BUFFERS` | gpu/src/shadow.rs:170 | on (launcher 1 with UMA; settings card_buffers) | yes | 1 (with UMA) | on; =0 measured slower (rank 29) | a | big buffer copies get a side in card memory | doc rank 29: =0 measured slower; settings-exposed |
| gpu/shadow | `VICTORY_CARD_BUFFERS_MB` | gpu/src/shadow.rs:229 | from VRAM budget |  |  |  | a | max card-buffer size limit | tuning |
| gpu/shadow | `VICTORY_CARD_BUFFERS_MIN_KB` | gpu/src/shadow.rs:236 | unset (MIN_MB rules) |  |  | base-fork set measured slower (rank 31) | a | min card-buffer size in KiB | tuning; =64 was in base fork's set measured slower as a whole (doc rank 31), not alone |
| gpu/shadow | `VICTORY_CARD_BUFFERS_MIN_MB` | gpu/src/shadow.rs:228 | from VRAM budget |  |  |  | a | min card-buffer size limit | tuning |
| gpu/shadow | `VICTORY_CARD_HASH_LEN` | gpu/src/shadow.rs:4699 | on |  |  |  | a | card hash covers buffer length, not whole card copy | kill-switch |
| gpu/shadow | `VICTORY_CARD_ROOM_FOR_BUFFERS` | gpu/src/shadow.rs:288 | on |  |  |  | a | reserve card room for buffer copies at world load | on since after run 199 |
| gpu/shadow | `VICTORY_CARD_WINDOWS_MB` | was gpu/src/shadow.rs:461 (removed) | 0 (none) |  |  |  | d | windows outside buffers as two-sided card copies, MB cap | superseded by VICTORY_WINDOWS_BAR_MB (launcher 6144), which is tried first (shadow.rs:485-497); was the earlier tree's launcher choice (84ad13ce). Card-window path ~40 lines shadow.rs:440-480 |
| gpu/shadow | `VICTORY_COPY_COMPARE` | gpu/src/shadow.rs:6270 | off |  |  |  | a | refresh puts in only changed 4 KiB pieces | opt-in (7f313ad5), no measurement found; successor to SEND_CHANGED idea |
| gpu/shadow | `VICTORY_EXACT_BACK` | gpu/src/shadow.rs:2133 | on |  |  |  | a | shader writes put back run by run | kill-switch; required by VICTORY_LAND |
| gpu/shadow | `VICTORY_IDLE_BUFFERS` | gpu/src/shadow.rs:3071 | on |  |  | on, not measured (rank 18) | a | free copies of buffers nothing names | kill-switch; doc rank 18 |
| gpu/shadow | `VICTORY_KEEP_SNAPSHOTS` | was gpu/src/shadow.rs:2741 (removed) | off |  |  |  | d | keep snapshots between submissions | turns the relay off (shadow.rs:933 relay() && !keeps()); unsafe assumption per comment; relay (default) superseded it. Uses at shadow.rs:3424,3715,3754 plus pool ~60-100 lines |
| gpu/shadow | `VICTORY_KEEP_SNAPSHOTS_MB` | was gpu/src/shadow.rs:2752 (removed) | 256 |  |  |  | d | kept snapshot cap | only with KEEP_SNAPSHOTS |
| gpu/shadow | `VICTORY_LAND_ECHO` | gpu/src/shadow.rs:2070 | on |  |  |  | a | skip re-sending pages only a landing changed | kill-switch (toggled!) |
| gpu/shadow | `VICTORY_MEMORY_CARD_MB` | gpu/src/shadow.rs:5676 | 4096 |  |  | mentioned: ray-tracing.md | a | cap on memory placed in card-shared buffers | tuning |
| gpu/shadow | `VICTORY_QUICK_FIND` | gpu/src/shadow.rs:5231 | on |  |  |  | a | hash cache for buffer lookups | kill-switch (toggled!) |
| gpu/shadow | `VICTORY_REFRESH_CHECK` | gpu/src/shadow.rs:4191 | off |  |  |  | b | sample-check refreshes against title memory | self-check |
| gpu/shadow | `VICTORY_RELAY` | gpu/src/shadow.rs:933 | on, stage 2 (off in tests) |  |  | base-fork set measured slower (rank 31) | a | relay thread lands flights; 0 off, 1 stage 1 | value 1 (stage 1) lost walls in >half of runs (comment host.rs:2647); 0 disables |
| gpu/shadow | `VICTORY_ROOT_REACH_MS` | gpu/src/shadow.rs:5762 | 1000 |  |  |  | a | cache time for committed-reach answers | tuning |
| gpu/shadow | `VICTORY_ROOT_WINDOW_MB` | gpu/src/shadow.rs:5726 | 32 |  |  |  | a | root view window size cap | tuning |
| gpu/shadow | `VICTORY_SEND_CHANGED` | gpu/src/shadow.rs:2113 | off |  |  |  | c | send only changed dwords to card copies | 6ae06963: off by default, run tile1-0 lost light and geometry with it (broken); idea redone as COPY_COMPARE (7f313ad5). Removable send_changed() shadow.rs:2085-2116 + its arm at 4422 + test branches host.rs:11440,11725; changes_only path stays; moderate |
| gpu/shadow | `VICTORY_SNAPSHOT_POOL` | gpu/src/shadow.rs:1298 | 1024 |  |  |  | a | snapshot buffers kept in pool | tuning |
| gpu/shadow | `VICTORY_UNDER_FUSED` | gpu/src/shadow.rs:2222 | on |  |  | on, not measured (rank 36) | a | fused compare-and-take under flight writes | kill-switch; doc rank 36 |
| gpu/shadow | `VICTORY_UNDER_WIDE` | gpu/src/shadow.rs:2293 | on |  |  |  | a | under-writes compared on several threads | kill-switch (toggled!) |
| gpu/shadow | `VICTORY_WIDE_BACK` | gpu/src/shadow.rs:1464 | on (launcher 1) |  | 1 | on, earlier tree (rank 6) | a | copy-back compares on several threads | kill-switch |
| gpu/shadow | `VICTORY_WIDE_SPIN` | gpu/src/shadow.rs:1483 | 0 (off) |  |  |  | a | helper threads spin-wait up to N us | opt-in tuning; no measurement found (e) |
| gpu/shadow | `VICTORY_WIDE_THREADS` | gpu/src/shadow.rs:1505 | cores/4 clamped 2-6 |  |  |  | a | wide helper thread count | tuning |
| gpu/shadow | `VICTORY_WINDOWS_BAR_MB` | gpu/src/shadow.rs:510 | 6144 with unified memory (UMA level > 0), else 0 (`=0` none) |  | 6144 | on (memory table) | a | windows in card memory filled via BAR, MB cap | shared 15.1 -> 12.0 GB; code default under UMA since this branch |
| gpu/shadow | `VICTORY_WINDOWS_OWN` | gpu/src/shadow.rs:537 | off |  |  |  | c | windows get two sides for in-flight consistency | comment shadow.rs:530-534: off, takes window bytes again (3.3 GB) and protects against writes the title does not make; weak c (safety option, no failure seen). Removable ~10 lines shadow.rs:472,530-538; clean |
| gpu/shadow | `VICTORY_WINDOW_KB` | gpu/src/shadow.rs:5532 | 4096 |  |  |  | a | window grid size | tuning |
| gpu/shadow | `VICTORY_WINDOW_TAILS` | gpu/src/shadow.rs:5571 | off |  |  |  | a | windows as cell tails instead of whole cell | opt-in; pays only with WINDOW_KB below 4096 (default 4096), so inert alone |
| gpu/texback | `VICTORY_TEXTURE_BACK` | gpu/src/texback.rs:34 | on (4 kinds) |  |  | mentioned: findings.md | a | copy GPU-written textures back for CPU reads | findings.md:53; spec list or 0 |
| gpu/texture | `VICTORY_BENCH_FILE` | gpu/src/texture.rs:2410 | none |  |  |  | b | file path for read benchmarks (texture and dstorage tests) | test benches only (texture.rs test, dstorage.rs read_bench) |
| gpu/texture | `VICTORY_COMMITTED_QUERY` | was gpu/src/texture.rs:1849 | off |  |  |  | c **removed** | use VirtualQuery to test mapped memory (old way) | old path measured slower: pass 208-264 ms, write-watch waits 46-172 ms (runs 75/76, doc comment texture.rs:1837). Removal: by_query fn + committed_by_query (texture.rs:1837-1846, 1899-1914) + 2 branches (1828, 1942) ~35 lines, clean cut |
| gpu/texture | `VICTORY_EXACT_NO_WAIT` | gpu/src/texture.rs:461 | on |  |  | performance.md rank 44 | a | an exact refresh (a bake's source) that finds title memory being remapped reads the texture whole through the kernel, and waits only if a page is away | from foxhound 3cb7b8f; =0 always waits, as before |
| gpu/texture | `VICTORY_MAPPED_BY_PAGE` | was gpu/src/texture.rs:1944 | off |  |  |  | c **removed** | measure mapped texture bytes per 4K page | old path measured slower: pass 90-160 ms/frame (run 81, comment texture.rs:1955). Removal ~6 lines texture.rs:1943-1949, clean |
| gpu/texture | `VICTORY_MAPPED_BY_VIEWS` | gpu/src/texture.rs:1934 | on |  |  |  | a | mapped bytes from runtime's view record instead of host query | c27a8ec8; rollback switch |
| gpu/texture | `VICTORY_PRELUDE_UPLOAD` | gpu/src/texture.rs:946 | on |  |  |  | a | upload changed textures in list prelude | fix for video flicker; rollback switch |
| gpu/texture | `VICTORY_TEXTURE_COPY` | gpu/src/texture.rs:471 | off |  |  |  | c | read mapped textures via kernel copy, not in place | old path measured slower (0.6 vs 0.3 ms/MB, 90-105 vs 20-40 ms/frame, runs 72/73) and lost device; kept only to test that loss (comment texture.rs:459). Removal ~20 lines (fn + branch texture.rs:1531-1545), clean |
| gpu/texture | `VICTORY_TEXTURE_EVENT_DIRTY` | gpu/src/texture/events.rs:32 | off |  |  | diagnostic count (rank 34) | b | count texture change events vs dirty detection | counting only (in-place-plan.md:504) |
| gpu/texture | `VICTORY_TEXTURE_FILL` | gpu/src/texture.rs:407 | on |  |  |  | a | fill never-filled staging from present pages | fix for zeroed levels; rollback switch |
| gpu/texture | `VICTORY_TEXTURE_GPU_UNTILE` | gpu/src/texture/untile.rs:77 | off |  |  | opt-in, not measured (rank 34) | a | untile textures on GPU from in-place memory | opt-in, not measured (performance.md row 34); needs UMA=2 |
| gpu/texture | `VICTORY_TEXTURE_GUARD` | gpu/src/texture.rs:1448 | on |  |  |  | c | guard texture pages, hash every 8th frame | =0 old path measured 229 MB and 51 ms/frame (run 58, comment texture.rs:1435). Removal: condition only (~2 lines + alt branch), clean |
| gpu/texture | `VICTORY_TEXTURE_HOT` | gpu/src/texture.rs:140 | on |  |  |  | a | hash recently changed textures every check | fix for video flicker; rollback switch |
| gpu/texture | `VICTORY_TEXTURE_NO_WAIT` | gpu/src/texture.rs:389 | off (launcher/settings 1) | yes | 1 | on (rank 2) | a | texture refresh doesn't wait for remap lock | settings menu; optimizations row 2 |
| gpu/texture | `VICTORY_TEXTURE_ONCE` | gpu/src/texture.rs:691 | on |  |  |  | a | one-shot staging skips write watch and guards | 2dfba4db; rollback switch |
| gpu/texture | `VICTORY_TEXTURE_SAME` | gpu/src/texture.rs:1772 | on |  |  |  | a | skip uploads of unchanged host copies | 8d79927a; rollback switch |
| gpu/texture | `VICTORY_UPLOAD_AHEAD` | gpu/src/texture/ahead.rs:46 | off |  |  | base-fork set measured slower (rank 31) | a | first texture uploads on own copy queue | opt-in (350c6864); in base fork's set measured slower as a whole (doc rank 31), not alone |
| gpu/texture | `VICTORY_UPLOAD_AHEAD_WHOLE` | gpu/src/texture/ahead.rs:234 | on |  |  | correctness table (failed conversions) | a | with `VICTORY_UPLOAD_AHEAD`, a job whose staging buffer holds no whole picture ends without a copy and leaves the texture to the lists | from zocram4cc/victory-linux-perf 76dff62a (avatarmanz PR #419); =0 copied all the same; acts only with the opt-in upload ahead |
| gpu/texture | `VICTORY_ALIAS_HOST_WRITTEN` | gpu/src/texture.rs:741 | on |  |  | correctness table (baked atlases) | a | a view placed over a texture the host copied into is read from that texture (`resource::alias_of`), block-compressed ones too | from zocram4cc/victory-linux-perf c8379a91 (Legendary 65498fd); =0 filled from title memory; rollback switch |
| gpu/texture | `VICTORY_UAV_RECHECK` | gpu/src/texture.rs:765 | on |  |  | correctness table (baked atlases) | a | a card write (unordered access, once a list; copies) of a texture a placed view reads tells the texture pass its memory changed | from zocram4cc/victory-linux-perf c8379a91 (Legendary 54ebfc1); =0 not told; rollback switch |
| gpu/texture | `VICTORY_OWN_UPLOADS_LATE` | gpu/src/texture.rs (own_uploads_late) | on |  |  | correctness (visual-fixes.md, After v3.1) | a | the upload from title memory of a texture object of the title's own that a draw samples is left to its list's prelude at submission, and left out once a copy into the texture is recorded (a bake's result was overwritten by an upload recorded before the copy and submitted behind it) | =0 recorded in the list, as before; 40.2 vs 42.0 ms a frame on/off, one run each on a loaded machine |
| gpu/tiles | `VICTORY_LEVELS_MIN_KB` | gpu/src/tiles.rs:120 | parse_floor default (~1 MB) |  |  |  | a | min texture size for levels-on-demand tiling | only acts with VICTORY_LEVELS_ON_DEMAND=1 (opt-in); dies with it |
| gpu/tiles | `VICTORY_LEVELS_ON_DEMAND` | gpu/src/tiles.rs:81 | off |  |  | base-fork set measured slower (rank 31) | a | tiled textures given memory level by level | opt-in; part of base-fork set measured slower as a whole (performance.md row 31) but not alone; the base fork's notes: still off |
| gpu/tiles | `VICTORY_TILES_TEST_CARD` | gpu/src/tiles.rs:800 | off |  |  |  | b | tiles tests on real card instead of WARP | test only |
| gpu/timeline | `VICTORY_TIMELINE` | gpu/src/timeline/record.rs:467 | off |  |  |  | b | record timeline file | diagnostic |
| gpu/timeline | `VICTORY_TIMELINE_AT` | gpu/src/timeline/record.rs:473 | 60 s |  |  |  | b | timeline start | diagnostic |
| gpu/timeline | `VICTORY_TIMELINE_FRAMES` | gpu/src/timeline/record.rs:474 | 3 |  |  |  | b | timeline frames | diagnostic |
| gpu/titlewrite | `VICTORY_COPY_BESIDE` | gpu/src/titlewrite.rs:70 | off |  |  |  | a | hook title memcpy/memmove/memset to write beside guards | opt-in (f19e55b8); A/B-able via VICTORY_AB; no measurement in docs |
| gpu/titlewrite | `VICTORY_SAME_RECORDS` | gpu/src/titlewrite.rs:185 | on |  |  |  | a | skip descriptor copies that change nothing | kill-switch (toggled!) |
| gpu/titlewrite | `VICTORY_STORE_BESIDE` | gpu/src/titlewrite.rs | on (`0`: off) |  |  |  | a | emulate faulting stores beside guards | on since v2.0: in-process A/B -5.4 ms a frame (diagnostics build, 13 neighbour differences, every one negative) |
| gpu/titlewrite | `VICTORY_WRITE_SITES` | gpu/src/titlewrite.rs:273 | none |  |  |  | a | file of write sites: recorded by gpu, patched at load by loader | opt-in code patching (victory-loader write_sites.rs:288 applies) |
| gpu/upload | `VICTORY_UPLOAD_LOW` | gpu/src/upload.rs:42 | on |  |  | mentioned: ray-tracing.md | a | list upload memory below 2^40 arenas | ray-tracing.md:102; revert switch |
| gpu/upscale | `VICTORY_PRESENT_STRAIGHT` | gpu/src/upscale.rs:648 | off |  |  |  | a | straight alpha for overlay planes instead of premultiplied | compositing choice, used framegen.rs:1018, upscale.rs:682 |
| gpu/upscale | `VICTORY_SHARPNESS` | gpu/src/upscale.rs:90 | 0.25 | yes |  | mentioned: settings.md | a | upscaler sharpness (settings) | settings entry |
| gpu/upscale | `VICTORY_UPSCALER` | gpu/src/upscale.rs:76 | fsr4 | yes |  | mentioned: settings.md | a | upscaler choice (settings) | settings entry |
| gpu/upscale | `VICTORY_UPSCALE_PACKED` | gpu/src/upscale.rs:454 | off |  |  | forces packed route, not run (correctness) | b | force packed R9G9B9E5 fallback route in scaler | test override; performance.md says forced route not run |
| gpu/upscale | `VICTORY_FSR_VERSION` | gpu/src/upscale.rs (fsr_version) | unset (library's choice: 4.1.2) |  |  | mentioned: settings.md | a | start of the name of the upscaler version AMD's library runs for `upscaler` `fsr4` (`3.1`, `2.3`; it offers 4.1.2, 3.1.6, 2.3.4); the `fsr3.1` setting asks for 3.1 itself | Strix Halo, 720p to 1080p, one run by phases (`VICTORY_AB=10,VICTORY_UPSCALER,VICTORY_FSR_ALT`, twice): the upscaling pass 2.0-2.2 ms of the card's time a frame with 4.1.2, 0.74 ms with 3.1.6, next to nothing with the plain filter (`VICTORY_UPSCALER=fsr1`); frame 37.6/36.9 ms (4.1.2), 36.1/34.8 (3.1.6), 35.5/34.0 (plain). Diagnostics: `VICTORY_FSR_ALT` in `VICTORY_AB` turns the upscaler to `fsr3.1` in its phases |
| gpu/watch | `VICTORY_ASK_EARLY` | was gpu/src/watch.rs:829 | off (2 ms if set without a number) |  |  |  | c **removed** | thread asks write watch ahead of submissions | turned off in 3ead56e1 (the early asking is off); doc comment: run cpu-2 submissions' askings none the cheaper (12-18 ms vs 9). Removable ~130 lines watch.rs:805-935 (early, note_hot, ask_early, HOT/EARLY statics) + diag line host.rs:8095; clean cut |
| gpu/watch | `VICTORY_ASK_ONCE` | gpu/src/watch.rs:958 | on |  |  |  | a | ask write watch once per submission, not per range | kill-switch; on since run 81 (375-450 vs 573-647 ms); =0 old per-range path slower |
| gpu/watch | `VICTORY_GUARD_ASK` | was gpu/src/watch.rs:2606 | off |  |  |  | c **removed** | always ask Windows about view memory (old way) | only selects old path; comment watch.rs:2597-2605: the question was most of 68 ms/frame of guards (run 58). Removable ~3 lines watch.rs:2603-2606; clean |
| gpu/watch | `VICTORY_GUARD_HOLES` | gpu/src/watch.rs:2829 | on |  |  |  | a | guards look past holes in view ranges | kill-switch |
| gpu/watch | `VICTORY_GUARD_HOT` | gpu/src/watch.rs:2281 | 0 (off) |  |  | opt-in, measured slower (rank 30) | c | hot blocks rest longer before re-guard (port 6) | measured worse: run guard-6 45.6 -> 47.8 ms (88b63a2c, comment watch.rs:1368); same idea slower in earlier tree (doc rank 30). Removable ~70 lines watch.rs:2255-2345 (Opened.hot, hot_rest, its use in rest/open) + ab pick + HOT_IN_TEST; clean |
| gpu/watch | `VICTORY_GUARD_REST` | gpu/src/watch.rs:2207 | on, 3000 us |  |  | no measurable change (rank 25) | a | how long an opened block stays writable | doc rank 25: longer values no change; 3 ms default kept |
| gpu/watch | `VICTORY_HOLE_MEMORY` | gpu/src/watch.rs:3078 | on |  |  | on, no measurable change (rank 24) | a | remember uncommitted blocks briefly | doc rank 24: no frame change but fewer queries |
| gpu/watch | `VICTORY_KNOWN_HOLES` | gpu/src/watch.rs:1909 | on (needs LIGHT_REFRESH) |  |  |  | a | remember holes of streamed view ranges | kill-switch; 111 ms lock waits before |
| gpu/watch | `VICTORY_LIGHT_REFRESH` | gpu/src/watch.rs:1334 | on |  |  |  | a | skip refreshing view memory nothing wrote | kill-switch; gates KNOWN_HOLES, REFRESH_AHEAD |
| gpu/watch | `VICTORY_OPEN_ONE_VIEW` | gpu/src/watch.rs:2185 | on |  |  |  | a | a write fault opens only the written view | kill-switch (toggled!) |
| gpu/watch | `VICTORY_PAGE_PARTS` | gpu/src/watch.rs:54 | on |  |  |  | a | refresh only written 4 KiB parts of a page | kill-switch (3ead56e1) |
| gpu/watch | `VICTORY_PAGE_WRITES` | gpu/src/watch.rs:3301 | guards (bit 1) |  |  |  | a | handling of writes guards miss (bits) | live mode; bit 1 default since run 199 |
| gpu/watch | `VICTORY_PORT_GUARD` | gpu/src/watch.rs:1383 | off (launcher 1) |  | 1 |  | a | renderer port 6: shared guards lock, per-block claims | launcher: ports 62.8 vs 68.3 ms |
| gpu/watch | `VICTORY_PORT_GUARD_PLAN` | gpu/src/watch.rs:1405 | on (with PORT_GUARD) |  |  |  | a | port 6 refresh planning on helper threads | kill-switch under port 6 |
| gpu/watch | `VICTORY_PORT_JOURNAL` | gpu/src/watch.rs:469 | off (launcher 1) |  | 1 |  | a | renderer port 7: write journal/heap records at submit | launcher on; measured faster (watch.rs:462 doc) |
| gpu/watch | `VICTORY_TAKE_PARTS` | gpu/src/watch.rs:1295 | on |  |  |  | a | take only written parts of a page | kill-switch (toggled!) |
| gpu/watch | `VICTORY_VIEW_GUARD` | gpu/src/watch.rs:2876 | on |  |  |  | a | guard a block together with its other views | kill-switch |
| gpu/who | `VICTORY_COPY_WHO` | gpu/src/who.rs | off |  |  | discrete-copies.md | b | with the frame-rate line, the host copies that cost most by the title memory they hold: refreshed, sent up, declared, left on the card, compared, flagged, brought down, new bytes | attribution; a lock per count while on |
| gpu/wc | `VICTORY_WC_NO_BACK` | gpu/src/wc.rs:87 | 1 |  |  | performance.md rank 10 | a | shader writes in copies of write-combined title memory stay in the copy (1: copies with a card side; 2: every copy) | foxhound 50c15a1; opt-in, not measured here |
| gpu/wc | `VICTORY_WC_NO_BACK_MIN_KB` | gpu/src/wc.rs:108 | 1024 |  |  | performance.md rank 10 | a | only copies of at least this many KiB (1024 at the source) | foxhound 2f81d0c; every size made cutscenes near black at the source |
| hle/host | `VICTORY_HOST_LOCK_CHILD` | hle/src/host.rs:174 | unset |  |  |  | b | marks loader-lock test child process | test-only |
| hle/image_watch | `VICTORY_IMAGE_WATCH` | hle/src/image_watch.rs:51 | off |  |  |  | b | watches listed words of the title image for changes | debug watch |
| hle/modules | `VICTORY_AUTO_ENGAGE` | hle/src/modules/gameinput.rs:314 | off (launcher: on via skip_intro) | yes | 1 (intro skipped) | mentioned: settings.md | a | presses past the title's press-A screen automatically | settings skip_intro; launcher defaults it on |
| hle/modules | `VICTORY_BENCH_STILL` | hle/src/modules/gameinput.rs:606 | off |  |  |  | b | =1 nudges the right stick right then left (50 ms each) every 5 s, merged under real input, so the title's cinematic idle camera never starts and the view stays where the save loads; `VICTORY_BENCH_STILL_AMP` sets the deflection (default 0.3) | benchmarks: without it the idle camera cycles angles (~60 s loop) and draws/frame swing 5k-13k |
| hle/modules | `VICTORY_DISPLAY` | hle/src/modules/lifecycle.rs:371 | 0 (settings default 1) | yes |  | mentioned: settings.md | a | which monitor the window goes to | settings display, live |
| hle/modules | `VICTORY_DSTORAGE_HALF` | hle/src/modules/dstorage.rs:1305 | off |  |  |  | c | =1 auto-submits DirectStorage queue at half capacity | =1 restores documented data-corrupting path (requests run on unfilled page lists; commit 68e10e57, doc dstorage.rs:1292-1302). Cut: half_submits fn + if-block (dstorage.rs:1292-1306, 1345-1348) ~20 lines, clean |
| hle/modules | `VICTORY_DSTORAGE_IO` | hle/src/modules/dstorage.rs:301 | handles |  |  |  | a | DirectStorage file read strategy: one/handles/overlapped/direct | 'one' measured 185 vs 990 MB/s (fbc18308) so that value is dead-ish; overlapped/direct unmeasured alternatives |
| hle/modules | `VICTORY_DSTORAGE_LOG` | hle/src/modules/dstorage.rs:715 | off |  |  |  | b | logs every DirectStorage request and mapping cost to file | log |
| hle/modules | `VICTORY_DSTORAGE_RETRIES` | hle/src/modules/dstorage.rs:1667 | 12 |  |  |  | a | retries of failed page-destination writes | tuning; 0 = as before (fxceless's notes) |
| hle/modules | `VICTORY_DSTORAGE_STAGING_MB` | hle/src/modules/dstorage.rs:236 | 256 MB |  |  |  | a | floor for DirectStorage staging buffer size | tuning (e05d4633) |
| hle/modules | `VICTORY_DSTORAGE_TRACE` | hle/src/modules/dstorage.rs:1057 | 0 |  |  |  | b | per-batch or per-request DirectStorage trace level | trace |
| hle/modules | `VICTORY_FULLSCREEN` | hle/src/modules/lifecycle.rs:435 | off (settings default on) | yes |  | mentioned: settings.md | a | borderless fullscreen window | settings fullscreen, live |
| hle/modules | `VICTORY_KBM_GTA` | hle/src/modules/gameinput.rs:142 | off (settings default on) | yes |  | mentioned: settings.md | a | PC keyboard/mouse control table for the title | settings kbm_controls, live |
| hle/modules | `VICTORY_KEYS` | hle/src/modules/gameinput.rs:1692 | none |  |  |  | b | scripted timed key presses | test automation |
| hle/modules | `VICTORY_MAP_LEAN` | hle/src/modules/xmem.rs:1253 | on |  |  |  | c | =0 restores redundant split/commit syscalls in page mapping | =0 restores path measured 200-400 us a page (commit 49d71266). Cut: lean() and its && in xmem.rs:652,1979,1990,2147,2309 (~10 lines); the non-lean branches stay as they are also taken when lean conditions fail, so cut is clean but small |
| hle/modules | `VICTORY_MAP_RUNS` | hle/src/modules/xmem.rs:2173 | on |  |  |  | c | =0 maps title pages one by one, not in runs | =0 restores page-by-page mapping measured 13% of main thread (41808180). Cut: runs_on() + branches xmem.rs:1455-1459,1593,1693,2359,2767 ~15 lines; plain map() still needed as fallback, so only the switch goes |
| hle/modules | `VICTORY_MAP_THREADS` | hle/src/modules/xmem.rs:1864 | 8 (auto: by load) |  |  |  | a | threads mapping title pages side by side | tuning; diagnostics build alternates 1/8 |
| hle/modules | `VICTORY_MOUSE_INVERT_Y` | hle/src/modules/gameinput.rs:163 | off | yes |  | mentioned: settings.md | a | inverts mouse-look Y | settings, live |
| hle/modules | `VICTORY_MNK` | hle/src/modules/gameinput.rs (`mnk`) | off | yes |  | mentioned: settings.md, controls.md | a | mouse and keyboard play: bindings, mouse captured while playing, merged with host pads | settings mouse_keyboard, live |
| hle/modules | `VICTORY_MNK_BINDINGS` | hle/src/modules/gameinput/bindings.rs (`current`) | built-in | yes |  | mentioned: settings.md, controls.md | a | mouse and keyboard bindings file (vibr fork's name) | settings mouse_bindings, live |
| hle/modules | `VICTORY_MNK_TEST` | hle/src/modules/gameinput/bindings.rs (`script`) | none |  |  | mentioned: controls.md | b | injected keys, mouse buttons and mouse movement, pad readings logged | test automation |
| hle/modules | `VICTORY_MOUSE_SENS` | hle/src/modules/gameinput.rs:149 | 1.0 | yes |  | mentioned: settings.md | a | mouse-look sensitivity | settings, live |
| hle/modules | `VICTORY_ONE_PAD` | hle/src/modules/gameinput.rs:424 | on |  |  |  | c | =0 shows each host pad as its own device | =0 restores documented bug: controller-disconnected screen when pad switched on, duplicate players (gameinput.rs:413-420, ffdde86e). Cut: one_pad() + Hub's per-pad mode (gameinput.rs:417-425,677 plus Hub branch); size unchecked, likely not a one-liner. Weak c |
| hle/modules | `VICTORY_PORT_PRIVATE` | hle/src/modules/xmem.rs:1481 | on (only with PORT_CONSTANTS=1 under Wine) |  |  | mentioned: in-place-plan.md | a | port 1: fresh 32-bit heap pages become private memory | only reachable with VICTORY_PORT_CONSTANTS=1, which launcher keeps off (breaks characters); effectively dormant |
| hle/modules | `VICTORY_RELAUNCHED_FROM` | hle/src/modules/lifecycle.rs:578 | unset (internal) |  |  |  | a | inherited handle of the process a relaunch replaces | internal IPC for relaunch |
| hle/modules | `VICTORY_SAVE_CHILD` | hle/src/modules/xgamesave.rs:1050 | unset |  |  |  | b | save crash-test child root | test-only |
| hle/modules | `VICTORY_SAVE_OP` | hle/src/modules/xgamesave.rs:1050 | unset |  |  |  | b | save crash-test operation | test-only |
| hle/modules | `VICTORY_SAVE_STOP` | hle/src/modules/xgamesave.rs:998 | unset |  |  |  | b | save crash-test stop step | test-only (crash_point hook in non-test code is a no-op when unset) |
| hle/modules | `VICTORY_SECTION_WINDOW` | hle/src/modules/xmem.rs:605 | on |  |  |  | a | =0 maps a view per DirectStorage write | A/B escape hatch; old path argued costlier (lock contention) but no number given; candidate c if a measurement turns up |
| hle/modules | `VICTORY_SOFT_VIEWS` | hle/src/modules/xmem/soft.rs:64 | `copies` under Wine, else off |  |  | performance.md rank 2; in-place-plan.md | a | `copies`: the GPU's page-mapping copies' views kept in the runtime's books alone (no host map/unmap) until touched; `pool`: the title's own mapping calls'; `1`: both | from foxhound fb838e8; turned down per range where title memory would be opened in place at its address (UMA=2 ranges); never in port 1's heaps or the arena; measured: the default under Wine |
| hle/modules | `VICTORY_STREAM_NOTICE` | hle/src/modules/xmem.rs:794 | on |  |  | mentioned: in-place-plan.md | a | tells GPU side which pages DirectStorage wrote | correctness (stale textures otherwise); =0 diagnostic |
| hle/modules | `VICTORY_STREAM_PRIORITY` | hle/src/modules/xmem.rs:1267 | on |  |  |  | a | lifts title's streaming thread above normal while mapping | A/B escape hatch, unmeasured (49d71266) |
| hle/modules | `VICTORY_TITLE_PRIORITIES` | hle/src/modules/kernel.rs:431 | remap (on) |  |  |  | a | =0 keeps the title's own thread priorities | A/B escape hatch, unmeasured (0d065d35) |
| hle/modules | `VICTORY_WINDOW_MAX` | hle/src/modules/lifecycle.rs:188 | none |  |  |  | a | caps window size WxH | fxceless's notes |
| hle/modules | `VICTORY_AUDIO_AHEAD_MS` | hle/src/modules/audio.rs | 0 | yes |  | settings.md | a | XMA voices decoded ahead of their rings, refilled on the title's take | settings menu entry |
| hle/modules | `VICTORY_AUDIO_STATS` | hle/src/modules/audio.rs | on |  |  |  | b | `audio:` counters every 10 s (takes, drained rings, decoder gaps); 0 off | diagnostics |
| hle/modules | `VICTORY_RUNTIME_NICE` | hle/src/modules/audio/first.rs | auto (19 with <= 8 CPUs, else 0) | yes |  | settings.md, audio-dropouts.md | a | Linux nice of our and the drivers' threads under Wine, the title's stay 0 (its sound mixer keeps up on 4 cores) | settings menu entry |
| hle/modules | `VICTORY_AUDIO_BUFFER_MS` | hle/src/modules/audio/host.rs | 0 | yes |  | audio-dropouts.md | b | title's WASAPI output kept that far ahead (event set again) | no gain measured |
| hle/modules | `VICTORY_AUDIO_HOST_WRAP` | hle/src/modules/audio/host.rs | off |  |  | audio-dropouts.md | b | wrap the title's WASAPI client for the `audio:` output counters (zero blocks, empty buffer) | diagnostics |
| hle/modules | `VICTORY_XMA_DUMP` | hle/src/modules/audio.rs:667 | none |  |  |  | b | dumps first 32 XMA inputs (diagnostics build) | diagnostics feature only |
| hle/modules/audio | `VICTORY_AUDIO_CAPTURE` | hle/src/modules/audio/capture.rs:69 | off |  |  |  | b | spawns a recorder child writing game audio to named file | debug audio recorder; also logs Sleep(1) timing |
| hle/modules/audio | `VICTORY_AUDIO_CAPTURE_OF` | hle/src/modules/audio/capture.rs:49 | unset (internal) |  |  |  | b | pid of process to record, set for recorder child | internal parent-to-child handoff of AUDIO_CAPTURE |
| hle/modules/xmem | `VICTORY_GPU_ARENA_ALL` | hle/src/modules/xmem/arena.rs:385 | off |  |  | mentioned: in-place-plan.md | a | puts CPU-only allocations into the GPU arena too | sub-knob of opt-in unmeasured VICTORY_GPU_ARENA (in-place-plan.md:415) |
| hle/modules/xmem | `VICTORY_GPU_ARENA_GB` | hle/src/modules/xmem/arena.rs:281 | 32 GB |  |  | mentioned: in-place-plan.md | a | size of the GPU arena section | sub-knob of opt-in VICTORY_GPU_ARENA (in-place-plan.md:414) |
| hle/runtime | `VICTORY_EFFICIENCY_MODE` | hle/src/runtime.rs:251 | off (opt out of efficiency mode) |  |  |  | a | =1 lets Windows throttle the process in background | behaviour choice (51d3f4da) |
| hle/runtime | `VICTORY_PROCESS_PRIORITY` | hle/src/runtime.rs:284 | above normal |  |  |  | a | normal/0 leaves process at normal priority | A/B escape hatch, unmeasured (c278c677) |
| loader/console_insn | `VICTORY_CLZERO_ASK` | loader/src/console_insn.rs:28 | off (remember answers) |  |  |  | c | =1 queries Windows memory info at every emulated instruction | =1 restores path measured 25-78% thread time in VirtualQuery (runs 29/30, doc comment console_insn.rs:17-23); and PATCH_CLZERO makes clzero emulation rare anyway. Cut: remembers() fn + 3 call sites (console_insn.rs:16-29,324,362,370) ~15 lines, clean |
| loader/console_insn | `VICTORY_PATCH_CLZERO` | loader/src/console_insn.rs:76 | on |  |  |  | c | =0 emulates clzero loops by exception every time | =0 restores path measured 25,000 exceptions/s (run cpu-5, 13ffc283). Cut: patches_clzero() + 2 guards (console_insn.rs:72-79,438,633) ~10 lines, clean |
| loader/console_insn | `VICTORY_PATCH_WAITS` | loader/src/console_insn.rs:57 | on |  |  |  | c | =0 emulates monitorx/mwaitx by exception every pass | =0 restores path measured 28,000 exceptions/s (run cpu-6, 13ffc283/21323661). Cut: patches_waits() + 2 guards (console_insn.rs:53-60,413,577) ~10 lines, clean |
| loader/crash | `VICTORY_UNWIND_CHECKS` | loader/src/crash.rs:673 | on |  |  |  | c | =0 uses old unchecked stack walk | =0 restores walk documented to crash the game after ~4 min of VICTORY_PROFILE. Cut: switch fn crash.rs:670-674 and the checks:bool parameter through unwind_into (crash.rs:125,658,684-701, stacks.rs:135) ~20-30 lines, mostly clean |
| loader/resolution | `VICTORY_OUTPUT` | loader/src/resolution.rs:54 | native (settings default 1920x1080) | yes |  | mentioned: settings.md | a | title render resolution | settings render_resolution |
| loader/resolution | `VICTORY_RENDER_SCALE` | loader/src/resolution.rs:77 | title (settings default 1.0) | yes |  | mentioned: settings.md | a | title's dynamic render scale floor | settings render_scale |
| loader/resolution | `VICTORY_SERIES_X_UPSCALER` | loader/src/resolution.rs (asked_series_x_upscaler), gpu/src/framegen/hudless.rs | off | yes |  | mentioned: settings.md | a | Series X: title's FidelityFX path (renderer 7) through host FSR 4; frame generation's frame without the interface | settings series_x_upscaler; after foxhound (from DexNom) |
| loader/resolution | `VICTORY_SERIESS_RENDER_SCALE` | loader/src/resolution.rs (asked_series_s_render_scale) | off | yes |  | mentioned: settings.md | a | Series S: the FidelityFX path's render size follows `VICTORY_RENDER_SCALE` (by itself a fixed 2/3 of the output) | settings seriess_render_scale; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_LOD` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at the level of detail distance multipliers and their update (title+0x1df5071, +0x3e574ee), written at load over the expected call only | settings seriess_lod; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_AI_TIMESLICING` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at the AI timeslicing setting's handler (title+0x402a777), written at load over the expected call only | settings seriess_ai_timeslicing; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_PED_SKIN` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at ped skin processing (title+0x27cc8b7), written at load over the expected call only | settings seriess_ped_skin; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_DEEP_SURFACE` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at the terrain deep surface scale (title+0x15efd6e), written at load over the expected call only | settings seriess_deep_surface; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_HALF_RES` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at a render target halved on Series S (title+0x1edc0df, +0x1edc0e9), written at load over the expected call only | settings seriess_half_res; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_TEXTURE_CAP` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at the 1024 cap of textures made at run time (title+0x19445e0), written at load over the expected call only | settings seriess_texture_cap; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_HALF_SCALE` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at a value halved on Series S (title+0x3774642), written at load over the expected call only | settings seriess_half_scale; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_VISUAL_KEYS` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at visual settings read under Series S names (title+0x577afa4), written at load over the expected call only | settings seriess_visual_keys; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_VISUALSETTINGS` | loader/src/seriess.rs (OVERRIDES) | off | yes |  | mentioned: settings.md | a | Series S: the Series X branch at the visual settings' `.xbs` suffix (the platform number's caller at title+0x501acf4), written at load over the expected call only | settings seriess_visualsettings; Series S profile only |
| loader/seriess | `VICTORY_SERIESS_SITES` | loader/src/seriess.rs (asked_sites) | off |  |  |  | b | =<offset>,<offset>: the Series X branch at single console checks of the title's 70 (quality, resolution, feature, other; memory, pools, streaming and console data are refused) | for trying a place out; the map is seriess-map.md beside the tunables notes |
| settings | `VICTORY_CONSOLE_PATH` | settings/src/lib.rs (CONSOLE_PATH) | series_s | yes |  | mentioned: settings.md | a | no switch of the runtime's: the settings' one name for `VICTORY_UPSCALE_MODE` and `VICTORY_SERIES_X_UPSCALER` together (series_s, series_x, x_with_fsr); set in the environment it only holds the menu's line | settings console_path |
| loader/stacks | `VICTORY_STACKS` | loader/src/stacks.rs:27 | none |  |  |  | b | prints all thread stacks at listed times | debug |
| loader/threads | `VICTORY_EXIT_CHILD` | loader/src/threads.rs:407 | unset |  |  |  | b | marks test child process for exit test | test-only |
| loader/thunks | `VICTORY_TRAP_LOG` | loader/src/thunks.rs:160 | unset |  |  |  | b | trap test child crash-log path | test-only |
| other | `VICTORY_READ_WATCH` | (no read site; texback.rs:7 comment only) | n/a |  |  |  | c | historic CPU-read watch of texture memory | no read anywhere in tree; only a run note in crates/victory-gpu/src/texback.rs:7 (from fxceless, 23925a4a). Nothing to cut except comment mention |
| other | `VICTORY_TEST_D3D_DEBUG` | gpu/tests/replay.rs:1598 | off |  |  | mentioned: replay.md | b | D3D debug layer in replay test | test-only |
| other | `VICTORY_UMA_SHIM` | tools/uma-shim/uma_shim.c:119 | udmabuf |  |  |  | a | LD_PRELOAD shim mode: udmabuf/userptr/off | read by the C shim, not Rust |
| settings/graph | `VICTORY_PERF_GRAPH` | settings/src/graph.rs:146 | off (settings default on) | yes |  | mentioned: settings.md | a | frame-time overlay graph | settings perf_graph, live (user-facing overlay) |
| settings/lib | `VICTORY_NOT_A_SETTING` | settings/src/lib.rs:1415 | n/a | yes |  |  | b | test literal for unknown settings lookup | not a switch; unit-test assertion only |
| settings/lib | `VICTORY_SETTINGS_DEFAULTED` | settings/src/lib.rs:733 | empty | yes | list of defaulted vars | mentioned: settings.md | a | names of env switches that are launcher defaults | settings precedence (settings.md:33) |
| settings/lib | `VICTORY_UPSCALE_MODE` | settings/src/lib.rs:121 | performance | yes | performance / quality | mentioned: settings.md | a | FSR upscale preset: 1080p performance or 1440-2160p quality | no Rust read; read by the launcher script to pick console profile |
| settings/title_graphics | `VICTORY_GAME_ANISOTROPIC` | settings/src/title_graphics.rs:131 | game (title's value) | yes |  | mentioned: settings.md | a | writes anisotropicFiltering into title settings file | settings Game graphics; applied in apps/victory/src/run.rs:108 |
| settings/title_graphics | `VICTORY_GAME_DECORATION_SHIFT` | settings/src/title_graphics.rs:118 | game (title's value) | yes |  | mentioned: settings.md | a | writes decorationResolutionShift into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_FSR_SHARPEN` | settings/src/title_graphics.rs:180 | game (title's value) | yes |  | mentioned: settings.md | a | writes fsrSharpen into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_GRASS_LOD` | settings/src/title_graphics.rs:110 | game (title's value) | yes |  | mentioned: settings.md | a | writes grassLod into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_GRASS_SHADOWS` | settings/src/title_graphics.rs:195 | game (title's value) | yes |  | mentioned: settings.md | a | writes shadowGrassShadows level into title settings file | experimental: unverified whether title honours it |
| settings/title_graphics | `VICTORY_GAME_LOCAL_SHADOWS` | settings/src/title_graphics.rs:189 | game (title's value) | yes |  | mentioned: settings.md | a | writes localShadowQuality into title settings file | experimental: unverified whether title honours it |
| settings/title_graphics | `VICTORY_GAME_LOD_SCALE` | settings/src/title_graphics.rs:109 | game (title's value) | yes |  | opt-in (rank 19) | a | writes lodScale detail distance into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_LONG_SHADOWS` | settings/src/title_graphics.rs:168 | game (title's value) | yes |  | mentioned: settings.md | a | writes shadowLongShadows into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_MIP_BIAS` | settings/src/title_graphics.rs:129 | game (title's value) | yes |  | mentioned: settings.md | a | writes manualMipBias into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_MOTION_BLUR` | settings/src/title_graphics.rs:136 | game (title's value) | yes |  | mentioned: settings.md | a | writes motionBlur toggle into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_MOTION_BLUR_SCALE` | settings/src/title_graphics.rs:138 | game (title's value) | yes |  | mentioned: settings.md | a | writes motionBlurScale into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_PARTICLE_SHADOWS` | settings/src/title_graphics.rs:162 | game (title's value) | yes |  | mentioned: settings.md | a | writes shadowParticleShadows into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_REFLECTIONS` | settings/src/title_graphics.rs:201 | game (title's value) | yes |  | mentioned: settings.md | a | writes reflectionQuality into title settings file | experimental: unverified whether title honours it |
| settings/title_graphics | `VICTORY_GAME_RENDER_SCALE` | settings/src/title_graphics.rs:237 | game (title's value) | yes |  | mentioned: settings.md | a | writes scalingMode into title settings file | experimental, value names inferred; overlaps VICTORY_RENDER_SCALE (memory patch) but different mechanism |
| settings/title_graphics | `VICTORY_GAME_RT_QUALITY` | settings/src/title_graphics.rs:231 | game (title's value) | yes |  | mentioned: settings.md | a | writes bvhQuality into title settings file | experimental |
| settings/title_graphics | `VICTORY_GAME_SCREEN_SHADOWS` | settings/src/title_graphics.rs:156 | game (title's value) | yes |  | mentioned: settings.md | a | writes directionalScreenSpaceShadowQuality into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_SHARPEN` | settings/src/title_graphics.rs:179 | game (title's value) | yes |  | mentioned: settings.md | a | writes sharpenEnabled into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_SMALL_CULL` | settings/src/title_graphics.rs:124 | game (title's value) | yes |  | mentioned: settings.md | a | writes smallCullThreshold into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_SSRO_SAMPLES` | settings/src/title_graphics.rs:150 | game (title's value) | yes |  | mentioned: settings.md | a | writes ssroSampleCount into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_SUN_SHADOWS` | settings/src/title_graphics.rs:183 | game (title's value) | yes |  | mentioned: settings.md | a | writes directionalShadowQuality into title settings file | experimental |
| settings/title_graphics | `VICTORY_GAME_TEXTURE_LOD` | settings/src/title_graphics.rs:112 | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_Global into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_TREES` | settings/src/title_graphics.rs:225 | game (title's value) | yes |  | mentioned: settings.md | a | writes treeQuality into title settings file | experimental |
| settings/title_graphics | `VICTORY_GAME_TREE_TESSELLATION` | settings/src/title_graphics.rs:174 | game (title's value) | yes |  | mentioned: settings.md | a | writes treeTessellationEnabled into title settings file | settings Game graphics |
| settings/title_graphics | `VICTORY_GAME_VOLUMETRIC_LIGHT` | settings/src/title_graphics.rs:213 | game (title's value) | yes |  | mentioned: settings.md | a | writes volumetricsLightingQuality into title settings file | experimental |
| settings/title_graphics | `VICTORY_GAME_VOLUMETRIC_MARCH` | settings/src/title_graphics.rs:219 | game (title's value) | yes |  | mentioned: settings.md | a | writes volumetricsRaymarchQuality into title settings file | experimental |
| settings/title_graphics | `VICTORY_GAME_VRS` | settings/src/title_graphics.rs:181 | game (title's value) | yes |  | mentioned: settings.md | a | writes vrsEnabled into title settings file | experimental |
| settings/title_graphics | `VICTORY_GAME_WATER_REFLECTIONS` | settings/src/title_graphics.rs:207 | game (title's value) | yes |  | mentioned: settings.md | a | writes waterReflectionQuality into title settings file | experimental |
| settings/title_graphics | `VICTORY_GAME_WATER_REFLECTION_SIZE` | settings/src/title_graphics.rs:144 | game (title's value) | yes |  | mentioned: settings.md | a | writes waterReflectionResX/Y into title settings file | settings Game graphics |
| gpu/titleknobs | `VICTORY_GAME_AMBIENT_LIGHTING_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes ambientLightingQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_GLOBAL_ILLUMINATION_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes globalIlluminationQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_LIGHTING_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes lightingQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_REFLECTION_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes reflectionQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_MIRROR_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes mirrorQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_SUBSURFACE_SCATTER_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes subsurfaceScatterQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_ALPHA_TRANSMISSION` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes alphaTransmission into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TIMECYCLE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes timecycleQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_SHADOW_SOFT_SHADOWS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes shadowSoftShadows into the title's settings collection | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_SHADOW_ALPHA_SHADOW_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes shadowAlphaShadowQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_SHADOW_ALPHA_TINTED_SHADOWS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes shadowAlphaTintedShadows into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_SHADOW_LONG_SHADOWS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes shadowLongShadows into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TERRAIN_SHADOW_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes terrainShadowQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WORLD_HEIGHT_SHADOW_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes worldHeightShadowQuality into the title's settings collection | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_RT_DIRECTIONAL_SHADOWS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes rtDirectionalShadows into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_RT_LOCAL_SHADOWS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes rtLocalShadows into the title's settings collection | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_RT_LOD_LIGHT_SHADOWS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes rtLODLightShadows into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_RT_DYNAMIC_SHADOWS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes rtDynamicShadows into the title's settings collection | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_TEXTURE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes textureQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEXTURE_STREAMING_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes textureStreamingQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_MAX_TEX_UPGRADES_PER_FRAME` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes maxTexUpgradesPerFrame into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_ANISOTROPIC_FILTERING` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes anisotropicFiltering into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_PED_MAX_TEXTURE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes pedMaxTextureQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_PED_PROP_MAX_TEXTURE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes pedPropMaxTextureQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_VEHICLE_MAX_TEXTURE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes vehicleMaxTextureQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WEAPON_MAX_TEXTURE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes weaponMaxTextureQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_MAT_HIGH` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_Mat_High into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_MAT_MED` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_Mat_Med into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_MAT_LOW` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_Mat_Low into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_BUILDINGS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_Buildings into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_OBJECTS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_Objects into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_HD` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_HD into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_ORPHAN_HD` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_OrphanHD into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_LOD` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_LOD into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_SLOD1` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_SLOD1 into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_SLOD2` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_SLOD2 into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_SLOD3` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_SLOD3 into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TEX_LOD_SCALE_SLOD4` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes texLodScale_SLOD4 into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_SMALL_CULL_THRESHOLD` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes smallCullThreshold into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_TERRAIN_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes terrainQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_IMPOSTER_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes imposterQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_VEHICLE_LOD_BIAS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes vehicleLodBias into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_VEHICLE_HD_COUNT` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes vehicleHDCount into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TESSELLATION` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes tessellation into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_HAIR_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hairQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_HAIR_SIMULATION_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hairSimulationQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_HAIR_GPU_MEMORY_BUDGET` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hairGpuMemoryBudget into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_FUR_DISPLAY_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes furDisplayQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_DECORATION_RESOLUTION_SHIFT` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes decorationResolutionShift into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_DECAL_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes decalQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_DEEPSURFACE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes deepsurfaceQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_POM_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes POMQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_DAMAGE_MODELS_ENABLED` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes damageModelsEnabled into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_PARTICLE_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes particleQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_PARTICLE_LIGHTING_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes particleLightingQuality into the title's settings collection and the globals its apply derives | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_VOLUMETRICS_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes volumetricsQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_SCATTERING_VOLUME_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes scatteringVolumeQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_VOLUMETRICS_RAYMARCH_RESOLUTION_UNCLAMPED` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes volumetricsRaymarchResolutionUnclamped into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_LIGHTING_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterLightingQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_REFLECTION_RES_X` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterReflectionResX into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_REFLECTION_RES_Y` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterReflectionResY into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_REFLECTION_SSR` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterReflectionSSR into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_REFLECTION_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterReflectionQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_REFRACTION_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterRefractionQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_SIMULATION_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterSimulationQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_SURFACE_WAVE_SIM_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterSurfaceWaveSimQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_WATER_TESSELLATION_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes waterTessellationQuality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_MOTION_BLUR_LIMIT` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes motionBlurLimit into the title's settings collection | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_SHARPEN_INTENSITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes sharpenIntensity into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_LENS_FLARES_SCREEN_RES_DIV_EXPONENT` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes lensFlaresScreenResDivExponent into the title's settings collection | settings Game settings (advanced); live |
| gpu/titleknobs | `VICTORY_GAME_SSRO_SAMPLE_COUNT` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes ssroSampleCount into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TAA` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes taa into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_MAP_MSAA` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes mapMSAA into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_ASYNC_COMPUTE_ENABLED` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes asyncComputeEnabled into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TRANSFER_QUEUES_ENABLED` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes transferQueuesEnabled into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_HDR` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hdr into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_HDR_INTENSITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hdrIntensity into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_HDR_PEAK_BRIGHTNESS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hdrPeakBrightness into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_HDR_BLACK_LEVELS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hdrBlackLevels into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_HDR_FILMIC_MODE` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes hdrFilmicMode into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_GAMMA` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes gamma into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_DESIRED_FPS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes desiredFPS into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_VSYNC` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes vSync into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_TRIPLE_BUFFERED` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes tripleBuffered into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_PED_DENSITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes pedDensity into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_VEHICLE_DENSITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes vehicleDensity into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AI_BEHAVIOR` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes behavior into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AI_COMPONENTS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes components into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AI_MOTION` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes motion into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AI_TIMESLICING` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes timeslicing into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_PHYSICS_QUALITY` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes quality into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AUDIO_VOICE_BUDGET` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes voiceBudget into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AUDIO_AMBISONIC_BUDGET` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes ambisonicBudget into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AUDIO_ENVIRONMENT_GROUPS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes environmentGroups into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AUDIO_ENVIRONMENT_METRICS` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes environmentMetrics into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleknobs | `VICTORY_GAME_AUDIO_LOW_FREQUENCY_SOUND_UPDATE` | gpu/src/titleknobs.rs (KNOBS) | game (title's value) | yes |  | mentioned: settings.md | a | writes lowFrequencySoundUpdate into the title's settings collection | settings Game settings (advanced); restart |
| gpu/titleseq | `VICTORY_TKNOB_SEQ` | gpu/src/titleseq.rs | none |  |  |  | b | test writes into the title's settings collection and globals in timed phases, each phase's frame times and draws logged | diagnostics; release builds too |
| shader/emit | `VICTORY_BVH_BOUNDS` | shader/src/emit/mod.rs:225 | on |  |  | mentioned: fork-ray-tracing.md, in-place-plan.md | a | bound RT structure builder accesses near root views | fork-ray-tracing.md:97; in-place-plan R7 keep it |
| shader/emit | `VICTORY_BVH_FENCES` | shader/src/emit/mod.rs:216 | on |  |  | mentioned: fork-ray-tracing.md | a | fences around builder buffer atomics | fork-ray-tracing.md:95; cache-keyed |
| shader/emit | `VICTORY_CONSOLE_DXC` | shader/src/emit/diff_tests.rs:655 | none (tests skip) |  |  |  | b | console dxc path for translator diff tests | test-only |
| shader/emit | `VICTORY_D16_BITS` | shader/src/emit/lower.rs:1399 | on |  |  |  | a | d16 integer image loads keep 16 bits | ported Scarlett fix (6829e023); tests red with it off (9081ce70) |
| shader/emit | `VICTORY_DESC_WHY` | shader/src/emit/lower.rs:6769 | off |  |  |  | b | prints why descriptor access is not scalar | eprintln diagnostic |
| shader/emit | `VICTORY_DIFF_ONLY` | shader/src/emit/diff_tests.rs:778 | all cases |  |  |  | b | runs only the named diff-test case | test-only |
| shader/emit | `VICTORY_DXIL` | shader/src/emit/validator.rs:122 | Windows Kits search |  |  |  | b | path of dxil.dll validator | validator only used by tests and translate --validate |
| shader/emit | `VICTORY_EARLY_DEPTH` | shader/src/emit/lower.rs:1392 | on |  |  |  | a | declare early depth test where console had it | ported Scarlett fix; revert switch |
| shader/emit | `VICTORY_EMIT_DUMP` | shader/src/emit/diff_tests.rs:793 | none |  |  |  | b | dumps diff-test DXIL to dir | test-only |
| shader/emit | `VICTORY_F16_NEAREST` | shader/src/emit/lower.rs:1111 | off |  |  |  | a | round f16 ops to nearest like console | opt-in exactness, comment: untried in game, adds instructions |
| shader/emit | `VICTORY_FIRSTLANE_OWN` | shader/src/emit/lower.rs:9243 | off |  |  |  | a | approximate first-lane read with host wave's own lane | opt-in shortcut so RT builder scans translate; waterfall (ffe310e) is a separate arm, does not replace it |
| shader/emit | `VICTORY_FIRST_HALF` | shader/src/emit/lower.rs:1792 | on |  |  |  | a | retry translation dropping unread first-half interpolants | revert switch; only in second translation pass |
| shader/emit | `VICTORY_GROUP_SYNC` | shader/src/emit/mod.rs:204 | 2 (every barrier waits) |  |  |  | a | which group barriers wait: 2 all, 1 uniform only, 0 none | 1 is NVIDIA hang workaround; 0 is a one-run diagnostic giving wrong results; in shader cache key |
| shader/emit | `VICTORY_HELPER_OWN` | shader/src/emit/mod.rs:181 | on |  |  |  | a | helper lanes own handling in translation | cache-keyed revert switch |
| shader/structure | `VICTORY_LIVE_QUADS` | shader/src/structure.rs:470 | on |  |  |  | a | killed pixel lanes go on with their live quad (s_wqm) until the export | cache-keyed revert switch; =0: killed lanes leave at the kill, as before 950a2c0c9 (glass NaN/rainbow noise back) |
| shader/emit | `VICTORY_MESH_OUTPUT_STRICT` | shader/src/emit/lower.rs:4889 | off |  |  |  | b | refuse mesh shaders over 32 KiB outputs | experiment, comment: refuse if one hangs |
| shader/emit | `VICTORY_NAN_GUARD` | shader/src/emit/lower.rs:1405 | on |  |  |  | a | NaN guard in translated shaders | ported Neptune/Scarlett fix; tests red off |
| shader/emit | `VICTORY_NAN_GUARD_MAX` | shader/src/emit/lower.rs:1422 | 64 |  |  |  | a | what the NaN guard makes an infinity (0: dropped like a NaN; 65504: as first ported) | 65504 lit giant bloom/lens flares round neon and lamps at night; in shader cache key |
| shader/emit | `VICTORY_NAN_GUARD_ALPHA` | shader/src/emit/lower.rs:1433 | on |  |  |  | a | NaN guard: a colour target's infinite alpha becomes 1 (+inf) or 0 (-inf); =0: as its colour | an alpha of 64/65504 scaled blended glass, cups and bottles into bloom; in shader cache key |
| shader/emit | `VICTORY_ONE_LATCH` | shader/src/emit/mod.rs:339 | on |  |  | on (correctness) | a | single loop latch block (dxil-spirv recursion workaround) | performance.md |
| shader/emit | `VICTORY_PORT_CBV` | shader/src/emit/shader.rs:228 | off |  | read; kept off | off: meshes stretched (correctness) | a | renderer port 5: constant buffer views in place | opt-in; launcher keeps it off (breaks characters); in shader cache key |
| shader/emit | `VICTORY_PROBE` | shader/src/emit/probe_tests.rs:15 | none |  |  |  | b | ignored test tool: probe DXIL folder on card | test tool |
| shader/emit | `VICTORY_RAW_TYPED_LOADS` | shader/src/emit/lower.rs:1157 | on under Wine |  |  | on under Wine (correctness) | a | typed loads read raw to dodge RADV barrier bug | fixes torn faces (performance.md) |
| shader/emit | `VICTORY_RDNA_FLOAT` | shader/src/emit/mod.rs:267 | all bits |  |  | mentioned: findings.md | a | which console float ops map to one RDNA op | tuning; findings.md:75 (0.8 ms) |
| shader/emit | `VICTORY_REF_PS` | shader/src/emit/mod.rs:1873 | built-in |  |  |  | b | test: reference pixel shader file | test-only |
| shader/emit | `VICTORY_REF_VS` | shader/src/emit/mod.rs:1874 | stub VS |  |  |  | b | test: reference vertex shader file | test-only |
| shader/emit | `VICTORY_SHADER_CENSUS` | shader/src/emit/bitcode/census.rs:63 | off |  |  |  | b | counts translated module contents to file | census |
| shader/emit | `VICTORY_SHADER_LOOP_LIMIT` | shader/src/emit/mod.rs:169 | lower::LOOP_LIMIT |  |  |  | b | shader loop iteration limit override | only read in diagnostics builds |
| shader/emit | `VICTORY_SHADER_OPT` | shader/src/emit/mod.rs:247 | default pass set |  |  | mentioned: findings.md | a | which shader clean-up passes run | 0 = off costs ~20 ms GPU (fxceless's notes); 127 no gain (findings.md:73) |
| shader/emit | `VICTORY_SHADER_SOURCE_HASH` | shader/src/emit/mod.rs:309 | build-time |  |  |  | a | compile-time hash of translator source for cache key | not a runtime switch: env! set by build.rs |
| shader/emit | `VICTORY_SHADER_SWITCHES` | shader/src/emit/mod.rs:312 | build-time |  |  |  | a | compile-time list of switches folded into cache key | not a runtime switch: env! set by build.rs |
| shader/emit | `VICTORY_STRICT_JOINS` | shader/src/emit/lower.rs:13088 | off |  |  |  | b | refuse programs with unmarked join values | comment: set by offline pack listing to count them; 40 programs stop with it |
| shader/emit | `VICTORY_WARP` | shader/src/emit/diff_tests.rs:1189 | off |  |  |  | b | diff tests on WARP: skip wave64 cases | test-only |
| shader/emit | `VICTORY_WAVE_DEEP_SKIPS` | shader/src/emit/mod.rs:636 | on |  |  |  | a | wave64 retry form without skips | translation policy, cache-keyed |
| shader/emit | `VICTORY_WAVE_LOCAL` | shader/src/emit/mod.rs:537 | on |  |  |  | a | each host wave as own wave; =idiom exact only | translation policy |
| shader/emit | `VICTORY_WAVE_OWN_BITS` | shader/src/emit/lower.rs:1124 | on |  |  |  | a | wave64 own-bits lowering | translation policy |
| shader/emit | `VICTORY_WAVE_WHY` | shader/src/emit/lower.rs:1621 | off |  |  |  | b | prints why a program keeps 64-lane waves | eprintln diagnostic |
| shader/emit | `VICTORY_WAVE_WIDE` | shader/src/emit/mod.rs:609 | off (on for 2 known scene kernels) |  |  |  | a | console wave as two host waves with barriers | off after device loss runs 121-124 (fxceless's notes); 2 digests default on; also gates mod.rs:716 retry |
| shader/resource | `VICTORY_SPILL_STRICT` | shader/src/resource.rs:2320 | on |  |  |  | a | strict lane-move spill following | ported Scarlett fix; tests red off |
