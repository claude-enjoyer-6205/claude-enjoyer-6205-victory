# Plan: title memory read and written in place on unified memory

All paths are relative to the repository root. Claims about the runtime cite
file:line at the time of writing; line numbers have moved since. Claims about
vkd3d-proton, Mesa/RADV, amdgpu and udmabuf are not backed by source in this
repository: they are marked **(verify)**, and Stage 0 is meant to check them.

Hardware: an AMD APU with integrated graphics and unified memory,
under Linux with Proton (vkd3d-proton on Mesa RADV).

---

## 0. Summary

**Where we are.** The card can already reach title memory in place, but only in
two places:

- **the page pool**, through `VICTORY_UMA=2` and the udmabuf shim
  (`crates/victory-gpu/src/inplace.rs:227-251`, `tools/uma-shim/uma_shim.c:8-41`);
- **the 32-bit graphics heap**, through renderer port 1
  (`crates/victory-gpu/src/port.rs:1-60`), off in the launcher.

Everything else still goes through the copy machinery: host copies, write
watch, guards, refreshes, copy-back, landing, relay and texture staging. That
is the 23 ms or more per frame of coherence upkeep on the submitting thread.

**Why the old general mode (`VICTORY_INPLACE=1`) ran at about 4 fps.** It opened
the title's *private* memory with `OpenExistingHeapFromAddress1`:

1. vkd3d-proton turns that into a host-pointer import, which RADV turns into an
   amdgpu userptr buffer.
2. The kernel re-walks every userptr page at every submission, about 1.8 ms per
   GB per submission (`docs/performance.md`, `inplace.rs:246-248`,
   `inplace.rs:151-153`). At about 30 submissions a frame and gigabytes
   imported, that alone costs seconds a frame.
3. Opening a heap from an address also locks every page and stops the title
   from freeing or protecting them (`inplace.rs:13-17`, `:33-36`, `:85-89`).
4. Level 2 originally assumed every submission was waited for
   (`inplace.rs:76-83`), so it clashed with the late wait. That part was fixed
   later by declaring in-place shader writes to the flights.

udmabuf avoids the per-submission walk, because its pages are pinned once
(`uma_shim.c:24-29`). But udmabuf only takes memfd pages, and under Wine only
*sections* are memfds.

**The core idea.** Make all GPU-visible title memory section-backed (memfd)
memory that the card imports once, in a few large pieces:

- private allocations the title marks as GPU memory move into a runtime-owned
  **arena section**;
- the page pool stays as it is;
- port 1 stops using private pages;
- if vkd3d-proton accepts it, the title's address space is mirrored to the card
  with **64 KiB tile mappings onto the imported section heaps**. D3D12's 64 KiB
  tile is exactly the console's 64 KiB physical page. Every title buffer,
  window and raw-address access then becomes a fixed address calculation, with
  no copy, no refresh and no tracking.

**Textures stay host copies.** The console's layouts (GFX10.3) cannot become
host images. But untiling moves to the GPU, reading the title's bytes in place.
That removes the CPU detile, the staging memory and most of the change
tracking.

**Expected result** (estimates, each checked by its stage):

- the submitting thread loses most of its 23+ ms of coherence upkeep per frame;
- the memory line loses about 7 GB of copies (host copies 3 GB, windows 3.3 GB,
  staging 0.6 GB) and gains pinned title memory (sized by stage 2's census);
- about 20–26k lines of victory-gpu code are no longer needed on this platform.
  They can be deleted only if discrete-GPU support moves out of the tree;
  otherwise they become the "copies" fallback.

---

## 1. Inventory: what title memory the card touches

**Key:** P = page pool (sections, views mapped by `XMemMapPhysicalPages`);
V = private memory from `XMemVirtualAlloc`; L = the 32-bit graphics heap (part
of P, special-cased by port 1).

Background for the table:

- Private GPU memory is reserved with `MEM_WRITE_WATCH` whenever the runtime
  picks the address (`crates/victory-hle/src/modules/xmem.rs:130-139`).
- Under Wine the page pool is a `SEC_COMMIT` section (`xmem.rs:654-671`), mapped
  into placeholders with `MapViewOfFile3` (`xmem.rs:1842-1880`).
- A placed resource opened over title memory must be a buffer with
  `ALLOW_CROSS_ADAPTER`. Textures must be row-major with one level.
- Tile mappings into such a heap removed the device on the software adapter
  (`inplace.rs:28-33`, `:626-633`).

| # | Memory | Where | Handled today | What blocks in-place | Fix (stage) |
|---|---|---|---|---|---|
| 1 | Vertex/index buffers, typed/raw buffer views, root SRV/UAV | V mostly; P for streamed meshes | Host copy per title buffer (`shadow.rs:1-16`, `:5056-5124`). Ranges a submission reads are refreshed from write-watched or guarded 64 KiB pages (`watch.rs:1-26`). Shader writes are copied back (`shadow.rs:3187-3281`). Big buffers also get a card-side copy (`shadow.rs:5081-5097`). P runs go in place with UMA (`inplace.rs:150-225`). | V is private (anonymous) memory: userptr only, walked at every submission. It is also write-watched, and write watch exists only for private memory. | Arena section for GPU-flagged V (S2). Buffers become placed buffers in arena windows (`Shadow::placed`, `shadow.rs:2964`). |
| 2 | Windows outside buffers (title's own allocators, root views without a length) | V and P | 4 MiB-grid host copies (`shadow.rs:5127-5147`), with card copies (`:5283-5330`), in place where `place_for` succeeds (`:5492`). 777 windows / 3.3 GB in-world. | Same as 1 | Same as 1. With the address mirror (S5) a window is just an offset. |
| 3 | Constant buffers | Mostly the ring in L (174 MB) | Every CBV a table names is copied on the CPU into upload memory at 256 B granularity (`port_cbv.rs:5-12`, `Step::Fill` at `host.rs:2342-2344`), about 23,000 a frame. Fills that read memory a flight may write wait for it, or are done on the card (`host/card_steps.rs`). | D3D12 needs CBVs on 256 B, the console allows 16 B. The title rewrites its ring without waiting on fences (`host/lead.rs:5-23`). | Port 5's raw constant reads plus the present lead (`host/lead.rs`). Ports 1 and 5 on, with L over udmabuf (S1). |
| 4 | The 32-bit graphics heap (constants, skinning output, upload ring) | L | Port 1 off: a card-side copy, about 17 MB a frame sent up, shader writes fetched back and compared, about 6,000 fills a frame. Port 1 on under Wine: fresh pages become **private memory** (`xmem.rs:1253-1319`) and a heap is opened on it (`port.rs:469-485`), so userptr, walked at every submission. | Private memory only because the shim did not exist when port 1 was written (`xmem.rs:1255-1259`). | Keep the section pages (`VICTORY_PORT_PRIVATE=0`), open them through a view of ours (`port.rs:24-29`), and let the shim make a udmabuf (S1). |
| 5 | Descriptor heaps and records | Runtime-allocated heap memory | Host slot `i` is made from title slot `i` when written and checked when read (`descriptor/host.rs:1-6`); port 2 reports written slots. | **Cannot go in place:** host descriptors use another hardware format (GFX11 vs GFX10.3) and must name host images and addresses. | Keep translating. Buffer descriptors become views into in-place windows, with no host copy refreshed behind them. |
| 6 | Textures the title fills (streamed, copies, movies, glyphs) | P (tiled heap via `CopyPageMappings`, `queue.rs:1171-1234`) and V | Host texture (`resource.rs:1151-1185`). On change, the **CPU** detiles into staging (`texture.rs:1584-1630`), then copies into the host texture. Change found by write watch (V) or hash/guard (P). Memory line: 50k host textures / 4 GB, blocks 3.5 GB, staging 0.6 GB. | The console's GFX10.3 swizzles (`crates/victory-formats/src/texture.rs`); the host cannot make an image with that layout (section 2). | Host copies stay. **GPU untile** from in-place memory replaces CPU detile and staging (S3). Change tracking becomes event-driven. |
| 7 | Render targets, depth, UAV textures written by the card | Host-owned textures | Host renders into its own. Kinds the CPU reads are copied back and **tiled on the CPU** after landing (`texback.rs`). | Layout mismatch | Keep host-owned. Texback becomes a GPU tiling pass writing title memory in place, ordered on the queue (S4). |
| 8 | Readbacks (texture to buffer) | V/P | Copied to a host readback buffer, written to title memory after the list ran (`host.rs:2406-2410`) | 256 B row pitch, 512 B offset rules | `CopyTextureRegion` straight into the in-place buffer when the pitch fits; otherwise a small compute repitch (S4). |
| 9 | Indirect arguments and counts | V/P | Read through host copies, clamped into scratch (`indirect.rs`) | None once the source is in place | Keep the clamp, reading the in-place buffer. |
| 10 | Bottom-of-pipe writes, fence values in memory | V/P | Done on the CPU when the flight lands (`host.rs:2403-2405`, `:2491-2499`) | None | GPU writes the value at end of pipe (`WriteBufferImmediate`), the console's own order (S4). |
| 11 | Ray-tracing structures, builder scratch (raw 40-bit pointers) | V/P | Page directory plus card-side arenas, faulted in next frame (`memory.rs`, `docs/ray-tracing.md`) | Address translation; risk of stray stores | Directory points into in-place windows; arenas go. Keep `VICTORY_BVH_BOUNDS` (risk R7). |
| 12 | Upload heaps the title fills | Runtime memory | Already read in place | None | Unchanged |
| 13 | Title buffer copies (`CopyBufferRegion`) | V/P | On the card between host copies (`host/place.rs`), plus a CPU copy at submission (`host.rs:2340-2341`) | Copies | A plain `CopyBufferRegion` between in-place buffers (S2). |
| 14 | Tiled resources / `CopyPageMappings` | P | Done at once on the CPU by remapping views, out of queue order | Host tile mapping into imported heaps unverified | S5: `CopyTileMappings` / `UpdateTileMappings` on the queue. |

**Import constraints** (apply to the whole table):

- **Heap granularity.** Heaps opened from an address are 64 KiB aligned, which
  matches console pages. VK_EXT_external_memory_host needs only
  `minImportedHostPointerAlignment` (4 KiB on RADV) **(verify)**.
- **Size limits.** One allocation or window stays under 4 GiB
  (`inplace.rs:280-281`), and buffer views are limited by
  `maxStorageBufferRange` (4 GiB on RADV) **(verify)**. Title space is therefore
  covered by overlapping 4 GiB windows, 2 GiB apart, like today's UMA windows
  (`inplace.rs:230-238`).
- **udmabuf.**
  - The memfd must allow `F_SEAL_SHRINK` (the shim adds `MFD_ALLOW_SEALING`).
  - A list holds at most 1024 pieces.
  - `size_limit_mb` must be raised from the default.
  - Creating a udmabuf pins every page of the range **(verify)**.
- **The shim keeps only 16 memfd duplicates** (`uma_shim.c:126`). A few large
  arena sections fit; thousands of small sections would not.
- **Per-submission cost.** Every import is a kernel buffer object in RADV's
  global list, so submission cost grows with the number of imports
  **(verify)**. Prefer a few large imports.

---

## 2. Textures

**Can we alias the title's layout? Not with today's APIs.**

- **The console is GFX10.3.** Title-filled textures use the non-XOR 64 KiB
  `_S`, `_D` and `_R` modes. Render targets and depth use XOR modes that depend
  on the console's pipe and bank configuration.
- **The host is GFX11.5.** Its address library lacks 2D `_S` colour modes, and
  its XOR modes depend on the iGPU's own pipes **(verify against Mesa addrlib)**.
- **D3D12 swizzle options don't help.** vkd3d-proton reports
  `64KB_STANDARD_SWIZZLE` as unsupported **(verify)**, and
  `64KB_UNDEFINED_SWIZZLE` is the driver's own layout, not the console's.
- **Row-major only.** The only placed texture allowed over host memory is
  row-major with one level, which covers only rare linear title textures.
- **DRM format modifiers** are single-level and single-layer, and not reachable
  through D3D12/vkd3d-proton.

**Decision: textures stay host copies, untiled on the GPU from in-place memory.**

- The swizzle math already exists in Rust
  (`crates/victory-formats/src/texture.rs:633-710`, `detile`/`tile`, following
  addrlib). It ports to one compute shader per element size and mode family,
  with mip tails, thick 3D and block-compressed formats.
- **Source:** the title's bytes, read in place. After S5 this goes through the
  mirror; before S5, through section windows plus a per-texture page list
  (`inplace.rs:640-654` already tracks views and pages).
- **Target:**
  - formats with typed UAV store are written to the host texture directly;
  - others go to a linear scratch buffer from a transient GPU pool, then
    `CopyTextureRegion`. This replaces the 0.6 GB of CPU staging.
- **Change detection without write watch or full hashing.** Title texture
  memory is written by four kinds of writer, and the runtime sees the first
  three:
  1. its own streaming writes (`xmem.rs:957-965`, `VICTORY_STREAM_NOTICE`);
  2. GPU copies and UAV writes in the title's lists;
  3. page remaps;
  4. CPU writes by the title (glyphs, movie planes, CPU decompression).

  Only the fourth needs guards, and only over texture ranges. Stage 3 counts
  them first.
- **What it saves:** the 0.6 GB of staging, CPU detile and hash time (part of
  the 18.3 ms of refreshes on the submitting thread; the texture share is
  measured in S0), and texture-refresh lock contention.
- **What it doesn't save:** the 4 GB of host textures and 3.5 GB of blocks
  stay.
- **Card cost:** untiling 100 MB a frame at about 100 GB/s is about 1 ms. The
  card is 37–44% busy today.

---

## 3. Synchronization when everything is in place

**What the title assumes:** console semantics. The card reads memory when it
runs, not when a list is submitted. The title reuses per-frame rings without
waiting on fences, paced only by frame timing (`host/lead.rs:5-23`).

**What the runtime must guarantee:**

1. **The lead bound.** The title's present N returns only once the card has run
   present N−1 (`host/lead.rs`). This replaces the snapshot copies. It must stay
   on whenever anything is in place (`inplace::any`). Measure lead 1 against 2;
   2 is expected to be unsafe, because the title writes frame N+2.
   `VICTORY_INPLACE_LEAD=ring` waits for the same fence value later: the
   present returns at once, port 1's heap is read-only until the card gets
   there, and the title's first write into it waits (`host/lead/ring.rs`).
2. **Fence values and end-of-pipe writes never precede the card's writes.** In
   place, nothing needs landing, so values can be set as soon as the host fence
   is reached (`signals::early` is the probe, `host/signals.rs:23-25`). Better:
   the GPU writes the title's value itself at end of pipe.
3. **GPU writes are visible to CPU reads, and CPU writes to GPU reads.**
   - GTT on an APU is snooped and write-back mapped on the CPU, and the
     imported heap is WRITE_BACK / L0 (`inplace.rs:28-29`, `:1310-1320`).
   - GPU writes must be written back from L2 by the time a fence signals. RADV
     does this at end of submission for host-visible memory **(verify)**.
   - Existing probes check both directions (`inplace.rs:1248-1263`,
     `:340-363`). Add one case: GPU store, fence, CPU read, with no explicit
     barrier, 10^5 times.
4. **Ordering inside a submission belongs to the title.** Nothing may read
   title memory on the CPU on the title's behalf at submission time.
   `Step::Copy/Fill/Refresh/GpuWrite/Texture` (`host.rs:2337-2364`) all become
   card-side commands or disappear.
5. **Memory-value waits** stay with the line. The value is real memory and
   needs no landing.

**What becomes unnecessary on this platform:**

| Machinery | Where | Why it goes |
|---|---|---|
| Host copies of buffers and windows, refresh, card-side sends | `shadow.rs` (keep the placed registry), `host/send.rs`, `host/upcheck.rs` | No copy exists |
| Write watch askings (957 a frame over 2.7 GB, 138 ms of thread time) and buffer guards | `watch.rs`, `titlewrite.rs` + `decode.rs`, `faultbook.rs`, most of `safecopy.rs` | Nothing to refresh. A residue stays for texture ranges with CPU writers. |
| Copy-back, byte merges, the late-wait merge | `shadow.rs:3187-3533`, `host.rs:2526-2547` | The card writes title memory itself |
| Landing, relay fetches, card compare plans, torn checks | `land.rs`, relay and card-plan parts of `host.rs`, `host/torn.rs` | Nothing to fetch or merge |
| Card steps for flight-written memory, the fill-title wait | `host/card_steps.rs`, `host.rs:3017-3046` | No CPU step reads title memory at submission |
| Declaring shader writes to flights, picked writes, stale-under-flights | `host.rs:2908-2970`, `:3266-3320`, `picked.rs` | Nothing reads a stale copy |
| Copies-in-place bookkeeping | `host/place.rs` reduces to `CopyBufferRegion` | |
| Card arenas for raw-address memory | most of `memory.rs` | Directory points into in-place windows |
| Texture staging and CPU detile | `texture.rs` staging, staging half of `pool.rs` | GPU untile |
| Port 7 journal, port 2 scan fallback for buffer slots | `port_journal.rs`, parts of `port_descriptors.rs` | The waits it diagnoses are gone |

**What remains:**

- **The late wait / flights as throughput machinery:** send without waiting;
  retire uploads, lists and objects at the host fence.
- **The present lead.**
- **Async submit** (`queue/behind.rs`) and **thin lists** (`list/thin.rs`).
  Neither is about coherence.
- **The heap pass done aside** (`host/aside.rs`), descriptor half only.
- **Card awake** (`host/awake.rs`): it matters less with fewer idle gaps.
- **Descriptor translation, and the indirect clamp.**

---

## 4. Wine/Proton specifics

**vkd3d-proton is not the blocker.** The code already uses vkd3d-proton's
host-pointer heaps (`OpenExistingHeapFromAddress`/`1`, `inplace.rs:598-608`).
The real blockers are:

- Mesa asks for userptr with `AMDGPU_GEM_USERPTR_ANONONLY`, so the kernel
  refuses Wine's file-backed section pages, and vkd3d-proton silently copies
  instead (`uma_shim.c:8-16`, `inplace.rs:333-339`);
- amdgpu re-walks userptr memory at every submission.

**All GPU title memory section-backed, with no Wine patch (stage 2):**

1. **The arena.** `XMemVirtualAlloc` with GPU flags and a runtime-chosen
   address is carved out of one large `SEC_COMMIT` section. Under Wine that is
   a sparse memfd, free until touched. It is reserved once as a placeholder
   range meeting the address rules (4 GiB to 2^40, 2 MiB aligned), and each
   allocation is a view at the matching offset (`MapViewOfFile3` with
   `MEM_REPLACE_PLACEHOLDER`, as in `xmem.rs:1842-1880`).
2. **Imports.** Title address and section offset differ by a constant, so the
   card imports the arena as a few fixed 4 GiB windows.
3. **Commit is free.** Pages are already mapped and the memfd is sparse.
   Decommit cannot return memory through Win32; leave it and count it (R2).
4. **Protection.** `VirtualProtect` on views works in Wine. The card imports
   our own view, so the title's protections do not touch the heap.
5. **Write watch is lost for arena memory.** That is intended; textures are
   covered in section 2.
6. **CPU-only allocations stay private** and write-watched.

**Shim limits:**

- the 16-entry memfd keep list;
- 1024 pieces a list and 256 MiB a hole;
- it must be preloaded into wineserver too;
- it relies on Wine's memfd name `wine-mapping`, so a Proton update could break
  it;
- pinning at creation makes pages resident (R1).

**Small patches that would be simpler, ranked:**

1. **None needed for S1–S3.** The arena rides on the existing shim.
2. **vkd3d-proton: tile mappings into heaps opened from an address.**
   - Needed only for S5.
   - `UpdateTileMappings` → `vkQueueBindSparse` may refuse such heaps, or
     RADV's sparse memory-type mask may exclude the imported type
     **(verify in S0)**.
   - If refused, a patch of a few lines dropping the check is plausible.
3. **Mesa/RADV: native udmabuf import of shared memfd mappings.** RADV would do
   what the shim does. It fixes this for every Wine user on an APU; more work.
4. **Identity GPU addresses** (GPU address equal to CPU address, via BDA
   capture/replay). It removes all address translation, but risks colliding
   with RADV's low 32-bit range, where the title's 32-bit heap sits. Optional,
   last.
5. **A Wine patch backing GPU `VirtualAlloc` with memfds.** A deep change; not
   while the arena works.

---

## 5. Staged migration

**Method for every gate:**

- the fixed-scene A/B of `docs/performance.md`: release build, warm
  shader cache;
- **N ≥ 5 runs per side**, compared by median ms/frame. Noise is ±4–7%, so one
  run cannot show less than about 8%;
- plus the slow-frame phase line (`host/slow.rs`), the memory line, the
  in-place line and the lead line.

Each stage is behind a switch, off until its gate passes.

### Stage 0: feasibility probe (no behaviour change)

**Results (first run, test c skipped, 2026-11-26):**

| Test | Result | Verdict |
|---|---|---|
| a: per-submission cost of imports | sections through views of ours: 1/4/8 GB add -0.009/-0.024/+0.021 ms; private memory (userptr): +1.7/+7.2/+14.8 ms (1.85 ms per GB) | effectively pass: sections cost nothing per submission (the summary said "inconclusive" only because the shim's counters page could not be read from the runtime) |
| b: 200 small vs 2 large imports | +0.038 ms, 0.19 us per extra object | no real growth (R3 clear) |
| d: GPU store, fence, CPU read, no barrier | 100,000 values, 0 wrong | pass (R5 clear) |
| e: GPU untile prototype | 32 bpp and BC1 with mip chains bit-exact; slowest 69.7 GB/s | pass |
| census: private GPU memory by family | 1437 MB in 4101 spans; top three families 65 % + 26 % + 5 % | go for Stage 2 (>= 70 %) |
| c: tile mappings onto imported heaps | not run | open (it can remove the device) |

A later run of Stage 1 (ports 1 and 5 with the 32-bit heap through the shim) reached about 74 ms per frame (baseline 80-82 ms) and then the machine locked up: one CPU spun in the display driver's panel-replay power path (`dmub_srv_wait_for_idle`), the others queued behind it. Whether the run triggered it is not known; Stage 1 and Stage 2 runs wait until the display driver's panel replay is off or the earlier kernel is booted.


Answers the biggest unknowns: is a large section-backed import free per
submission, and do tile mappings onto imported heaps work under
vkd3d-proton/RADV?

**Extend `VICTORY_INPLACE_PROBE`** (`inplace.rs:1271-1306`) with:

- **a.** Imports of 1, 4 and 8 GB, section memory through the shim against
  private memory through userptr, with 100 empty submissions each. Record the
  time per submission.
- **b.** 200 small udmabuf imports against 2 large ones: does submission cost
  grow with the number of objects?
- **c.** A reserved buffer plus `UpdateTileMappings` onto a heap opened from an
  address (udmabuf) and onto an ordinary heap. Check device removal,
  read/write through the mirror, cost per tile, and a batched 10^4-tile call.
- **d.** GPU store → fence → CPU read with no barrier, 10^5 times.
- **e.** A GPU untile prototype for `SW_64KB_D`, 32 bpp and BC1, compared
  bit-exact with `Layout::detile`, plus its throughput.

**Run in-world**, read-only, with `VICTORY_INPLACE_PROBE=1`:

- the census (`inplace.rs:1694-1771`): GPU-used bytes that are private vs page
  pool;
- `note_protection` (`xmem.rs:198-213`): which allocation flag sets are GPU
  memory, their sizes, and whether the title decommits or frees;
- `map_costs`: remap rate in world;
- the texture share of the 18.3 ms of refreshes.

**How to run it** (`crates/victory-gpu/src/inplace/gates.rs`): a release
build with `VICTORY_INPLACE_PROBE=1`, `VICTORY_UMA=2`, and `tools/uma-shim`
(rebuilt: it now keeps counters the probe reads, and lets go of memfds
nothing maps) preloaded into the game and wineserver. The tests run once
at the first sweep and the title waits for them; every line starts with
`in-place probe:`, and a block between `Stage 0 summary` rulers ends them
(`S0a`..`S0e`, a `GATE` or `RESULT` line each). Test (c) runs last because it
may remove the device; `VICTORY_INPLACE_PROBE_SKIP=c` (letters, or `all`)
leaves tests out. The census lines (`census at N s`, `title memory at N s`,
`allocation families at N s`) follow every 30 seconds.

**Go/no-go:**

- **Go to S2** if (a) shows under 0.1 ms per submission with 8 GB or more
  imported through udmabuf, and the census shows at least 70% of GPU-touched
  private bytes in a few allocation families. **No-go:** stop at S1 and S3;
  private memory stays copied.
- **(c) decides S5:** path A (the mirror) or path B (page list).
- **(e) decides S3:** bit-exact and at least 20 GB/s.

### Stage 1: ports 1 and 5 on, with the 32-bit heap through udmabuf

Switch: `VICTORY_PORT_PRIVATE=0` together with ports 1 and 5.

- **Change:** under Wine with the shim, drop the private backing
  (`xmem.rs:1253-1319`), so port 1 opens its stretch through our view of the
  section and the shim makes a udmabuf.
- **Expected:**
  - 17 MB a frame of sends, about 6,000 fills and about 23,000 CBV copies gone;
  - no userptr walk of 185 MB at every submission (estimated about 10 ms a frame
    of kernel time at 30 submissions; to be measured);
  - a lead cost of about 2 ms a frame.
- **Gate:** −5% ms/frame or better, no stretched meshes (watch the lead's
  "gave up" counter), memory line unchanged or lower.
- **Risk:** low. The code exists; only the backing changes.

### Stage 2: an arena section for GPU private memory

Switch: `VICTORY_GPU_ARENA=1`; requires `VICTORY_UMA=2` and the shim.

- **Change:** the allocator from section 4. The card imports arena windows as
  the arena grows. `place_for` gets an "arena" cover kind: window plus offset,
  with no `VirtualQuery` and no per-buffer heap.
- **Expected:**
  - write-watch askings over the 2.7 GB gone (8.9 ms a frame on the submitting
    thread);
  - buffer refreshes and copy-back compares gone (most of the 18.3 ms);
  - flight waits for declared copies gone.
  - Target: submitting thread from about 48 ms to 25 ms or less a frame.
  - Memory: host copies (3 GB) and windows (3.3 GB) fall toward zero, while
    about 2.7 GB of arena memory is pinned. Net about −3 to −4 GB.
- **Gate:** −15% ms/frame; no new visual faults over a 16-minute run; shared
  budget below 90%; "copied private bytes" near 0.

**Status (implemented, not yet measured; off by default).**

- *Switches.* `VICTORY_GPU_ARENA=1`, honoured only with `VICTORY_UMA=2`, the
  shim's counters file for the process and Wine; otherwise one warning and
  off. `VICTORY_GPU_ARENA_GB` (32): the section, halved until the host gives
  it. `VICTORY_GPU_ARENA_ALL=1`: CPU-only allocations go in too.
  `VICTORY_GPU_ARENA_STRIDE_MB` (1792): window stride; windows are two
  strides, under 4 GiB. `VICTORY_GPU_ARENA_IMPORT_MB` (8192): most bytes
  imported at once.
- *Allocator* (`crates/victory-hle/src/modules/xmem/arena.rs`). What goes in:
  `XMemVirtualAlloc` with no address, GPU access bits in the protection
  (`protect & !0x7ff`, as the census reads them), kind bits only
  reserve/commit/top-down, no 32-bit address, no 64 KiB-page placeholder.
  One `SEC_COMMIT` section, reserved once as one placeholder in
  [4 GiB, 2^40) on 2 MiB. An allocation is cut out of the lowest free
  placeholder with room (64 KiB, or 2 MiB for 2 MiB pages) and mapped with
  `MapViewOfFile3` + `MEM_REPLACE_PLACEHOLDER`. Free room is kept as exactly
  the host's placeholders; a release unmaps the view back to a placeholder and
  joins it with free neighbours (`MEM_COALESCE_PLACEHOLDERS`) where the host
  allows.
- *The title's calls on arena memory* go to the arena, never to the host:
  - `VirtualFree` release of a whole allocation: the view goes.
  - Decommit: bytes stop counting as committed. The memory stays (R2,
    counted).
  - Commits through `XMemVirtualAlloc` at an address, or through the title's
    own `VirtualAlloc`, which is now bound to a pass-through that answers
    arena addresses only.
  - `XMemVirtualQuery` reports private memory, reserved or committed as the
    title asked.
  - `XMemMapPhysicalPages` into the arena is refused.
  - Bytes committed again after they were written (room used again,
    recommits) are zeroed first. A reservation's pages are readable before
    commit (the view is mapped whole); nothing legitimate reads them.
- *Card side* (`crates/victory-gpu/src/inplace/arena.rs`). `place_for` asks the
  arena first for ranges that lie whole in it: window `offset / stride`, plus
  offset. Windows are imported only as far as asked, in 256 MiB steps (R1). A
  grown import is a new heap over a new view of ours; old placements keep the
  old heap alive. Each import is checked with the shim's counters: anything
  but a clean udmabuf drops the heap and stops that window growing. What is
  not placed is copied as before; arena memory is view memory, so those
  copies use guards. Placed arena buffers are `Shadow::placed`: they count in
  `inplace::any()` (the present lead sees memory in place), and shader writes
  are declared to the flights through `take_in_place`.
- *What falls back to private, with a reason in the log and the line:*
  - the arena is full;
  - the arena lies outside the flags' address range;
  - kind bits it does not take (the title asking for write watch, size 0);
  - the host refused the cut or the view.
  CPU-only memory is counted apart, since it is not a fallback.
- *What falls back to a copy on the card side:*
  - a range longer than a window;
  - a window that stopped growing;
  - over the import maximum;
  - the card does not see a view of ours (`uma::coherent`).
- *Line, every 30 s* (`GPU arena at N s: ...`):
  - reserved, live allocations and committed MB;
  - imported MB, windows, imports made and refused;
  - allocations served;
  - fallbacks by reason;
  - CPU-only kept private;
  - decommits that kept their memory, bytes zeroed again;
  - placed buffers and windows;
  - card-side turn-downs;
  - host copies of arena memory, of the page pool, and "copied private
    bytes".
- *Not done:*
  - `shadow::exact` copies (views off an element) are still copies.
  - `XMemMapPhysicalPagesScatter` and `map_alias` into the arena are not
    refused (only the plain map is).
  - Placements in a superseded import are not moved to the new one.
  - The views of superseded imports stay mapped (address space only).
  - Textures and descriptor records in arena memory are guarded instead of
    write-watched. Their cost is unmeasured; Stage 3 removes most of the
    texture part.

### Stage 3: GPU untile of title textures

Switch: `VICTORY_TEXTURE_GPU_UNTILE=1`.

- **Change:** the compute untile from section 2, reading in place. CPU staging
  is skipped for in-place textures, and change detection becomes event-driven,
  with guards only for texture ranges that have CPU writers.
- **Expected:**
  - staging 0.6 GB → about 0;
  - texture refresh CPU time → about 0;
  - card time up by 1–3 ms;
  - fewer guarded blocks and less waiting on the guards' lock.
- **Gate:** −5% ms/frame; no black, popping or stale textures (use
  `VICTORY_POP_WATCH`); staging under 100 MB.

**Status (implemented, not yet measured; off by default).**

- **Switches.** `VICTORY_TEXTURE_GPU_UNTILE=1` (needs `VICTORY_UMA=2`
  and the shim, so that the card reads the page pool in place);
  `VICTORY_TEXTURE_EVENT_DIRTY=1` (counting only, independent of it).
- **Where.** `crates/victory-gpu/src/texture/untile.rs` (shader, tables,
  scratch pool, recording, lines), `texture/events.rs` (event counting),
  `inplace/reach.rs` (`card_range`: the card's buffer and a page list for a
  title range, if in place; Stage 2 adds the arena's case there),
  `crates/victory-formats/src/untile.rs` (the index tables and a CPU
  emulation of the shader).
- **How.** A texture in place gets a staging state with no staging buffer.
  Where the CPU path records the copy staging → host copy, the same copy
  is recorded from a scratch buffer of the card's own memory, and the
  list's prelude (same `ExecuteCommandLists`, just before the list) fills
  the scratch with a compute untile reading title memory in place. So the
  copy keeps its place, barriers and states; the texture is never sampled
  before it. Textures found changed at submission with no upload recorded
  are untiled and copied in the prelude itself.
- **Shader.** One per element size (1/2/4/8/16 bytes), one family for every
  non-XOR mode: linear, `_S`, `_D`, 256 B / 4 KiB / 64 KiB, thin and thick 3D,
  mip tails, 2D arrays, BC1–BC7. An element's place is the sum of a column,
  a row and a depth/slice table entry (additive because non-XOR swizzle
  bits never mix), cached per layout; its 64 KiB page goes through a page
  list made at each submission, so out-of-order views are read in place
  too (one section, one window).
- **Write path.** Always scratch + `CopyTextureRegion`: host copies of
  title-filled textures are made without unordered access (that is what
  `title_written` tests), so typed stores into them would need every such
  host copy made differently (and lose compression). Not done.
- **Fallback** to the CPU path per texture, counted by reason: not in the
  page pool, pages spread over sections/windows, unaligned views, window
  refused, no present lead, levels on demand, movie planes, shape, tables
  full, no scratch, no shader. XOR modes have no CPU path either.
- **Ordering relied on.** The card reads title memory when the prelude runs
  (console semantics). It needs the present lead, so the untile runs only
  while `inplace::any()` (else fallback "no present lead"); the CPU path does
  not wait for flights before detiling either, and copy-back does not write
  title-filled textures; the page list is taken at submission, as the CPU
  path read memory then. A texture no longer in place at submission is
  untiled from where it was at recording, counted, and looked at again.
- **Tests.** CPU emulation of the shader vs `Layout::detile`, bit-exact,
  for 8–128 bpp, BC1/BC3/BC5/BC7, chains with tails, 2D arrays, thick 3D
  (`cargo test -p victory-formats untile`, runs natively). The real
  shader on WARP, with pages out of order, in
  `texture::untile::tests` (Windows only).
- **Lines.** Frame-rate line: `GPU untile per frame` (untiles, MB,
  prelude ones, out-of-order ones, moved, fallbacks by reason, scratch,
  tables, staging) and `texture change sources per frame` (checks, changes
  found, would-be updates by streaming / GPU copies and shader writes /
  remaps, changes with no event, events with no change). Memory line:
  `memory, GPU untile`.
- **Not done yet.** Private memory (V) is never in place until Stage 2's
  arena answers in `card_range`.

**Status: change detection by events (implemented, not yet measured; off
by default).**

- **Switch.** `VICTORY_TEXTURE_EVENTS=1`, for textures untiled on the card
  only (CPU-staged textures keep the current detection: they read title
  memory at submission, before the card's writes of the same submission).
  `VICTORY_TEXTURE_EVENTS_LEARN=<frames>` (120) and
  `VICTORY_TEXTURE_EVENTS_NET=<textures a frame>` (4; 0: no safety net).
- **Where.** `texture/events.rs` (the book of events, the CPU-written list,
  the safety net's budget, the line), `Staging::refresh_by_events` in
  `texture.rs`.
- **Events.** A book by 64 KiB page of the newest event of each source,
  numbered under its lock (a check that reads the number has seen every
  event up to it). Streaming: `kernel_will_write`, `title_memory_written`,
  and now the end of `kernel_writing` (`ReadFile`, `fread`, raw
  DirectStorage destinations). GPU: `Shadow::gpu_writes` (every declared
  shader or card write, at submission), buffer copies, texture read-backs
  (at submission, and again where they land), and, after the bytes are
  there, copy-back merges (`put_changed`), title-destination copies
  (`copy_mapped`, which `texback` lands through) and read-backs landed.
  Remaps: `title_memory_remapped`, `title_memory_unmapping`. Untile writes
  host copies, not title memory: nothing to announce.
- **Learning.** A texture is checked as before for its first 120 frames
  (and 4 checks); a change found that no event announced, at that check or
  the one before (a card write is announced at its submission and found a
  check later), puts its address on the CPU-written list. Listed textures
  keep write watch, guards and hashing for the run; past their learning,
  they are the only texture ranges guarded.
- **By events.** Every other texture is marked changed when its range has
  an event since its last check, and at the check after a GPU write's
  event (the card writes after the announcing submission; the next
  prelude runs after it on the queue). No asking, no guard, no read; its
  stored hash is dropped (`unchanged` cannot vouch for it).
- **Safety net.** At most 4 such textures a frame (16 MB, one texture at
  least, each at most every 30 frames) are hashed through the kernel. A
  change marks the texture changed; one no event announced since the
  check before the net's last look moves it to the CPU-written list and
  is logged (the first 16 times).
- **Line.** `textures marked changed by events per frame`: checks by kind
  (events alone, learning, CPU-written, as before for another reason),
  hashes avoided and MB not read, marks by source (streaming, GPU, remap,
  GPU second look, book reset), textures that ended learning clean and
  listed by it, safety-net hashes / MB / changes / catches, and the list's
  size.
- **Risks.** A CPU writer that first writes after a texture's learning is
  stale until the net reaches it (with 2,000 textures in use at 4 a frame,
  up to about 8 s), then listed. Overlapped `ReadFile`s that finish after
  the call are not announced (net). Card writes on another queue than the
  untile's are ordered only by the second look. Large declared shader
  write ranges cost a book entry per 64 KiB page per declaration.

### Stage 4: the synchronization diet

Switch: `VICTORY_INPLACE_ALL=1`, valid only when S1–S3 cover everything.

- **Change:**
  - flights no longer carry copy plans;
  - landing and relay threads are off;
  - fence values and end-of-pipe writes are set at the host fence or by the
    GPU;
  - texback and readbacks become GPU passes;
  - card steps, fill-title and the late-wait merge become unreachable.

  A debug assertion counts any refresh/fill/GPU-write step still produced; it
  must be zero.
- **Expected:** `Host::submit` loses its copy work, and fence latency falls by
  the landing time. −5 to −10% ms/frame.
- **Gate:** −5%; the signal line shows landing ≈ 0.

**Status (built ahead of S1–S3, every part off by default;
`crates/victory-gpu/src/host/diet.rs`):**

- `VICTORY_GPU_EOP_WRITES=1` (or `=copy`): the bottom-of-pipe writes of a
  submission sent ahead are written by the card, in a list of ours behind the
  submission's lists and behind a full barrier: `WriteBufferImmediate`
  (marker-out) for 4-byte values when vkd3d-proton reports it
  (`WriteBufferImmediateSupportFlags`), an 8-byte copy out of an upload
  buffer of ours otherwise. Only when every write of the submission is a
  value into memory in place, nothing else of it needs landing and no flight
  ahead of it still does; otherwise all its writes stay the landing's. The
  line keeps them as `Written::Carded` (memory-value waits are met as
  before; the landing only wakes address waiters). Line: "card-written
  bottom-of-pipe values per frame".
- `VICTORY_SIGNAL_EARLY_INPLACE=1`: a fence signal behind flights is set when
  the host fence passes them (the fence-watch thread) if no flight ahead of
  it left work for a landing that is not done; else the landing sets it as
  before. Flights are counted as leaving nothing / something to land. Lines:
  "fence signals per frame set when the card had run their flights, nothing
  to land" and, in the fence-signal line, the landing time.
- `VICTORY_GPU_READBACK=1`: a texture-to-buffer copy into memory in place
  goes there on the card at its place in the list (straight when the offset
  is on 512 bytes and the rows on 256 or there is one row; else into a
  buffer of ours and a copy per row, up to 1024 rows). Line: "read-backs per
  frame".
- `VICTORY_GPU_TEXBACK=1`: copied-back texture kinds (2D, 4/8/16-byte
  elements) are tiled into title memory in place by a compute pass at the
  list's end, offset tables from `Layout::offset` (a test checks them against
  `Layout::tile`). Line: "textures copied back per frame".
- `VICTORY_INPLACE_ALL=1`: the gauge only (nothing changes): steps still
  made (copies, fills by kind, refreshes and shader-write declarations in
  place or not, texture uploads), submissions waited / sent ahead clean /
  sent ahead needing landing, and the landing work by reason. Line:
  "in-place gauge per frame".
- **Not verified:** whether the card's L2 is written back before a
  marker-out write reaches memory (S0d covers the fence, not a mid-submission
  marker). Until a probe says so, `VICTORY_GPU_EOP_WRITES` may let the title
  see a value before shader writes in place before it. Nothing here was run
  in game yet.
- **Not done:** flights still carry copy plans and landing/relay threads still
  run (they find nothing to do for clean flights); card steps, fill-title and
  the late-wait merge are still reachable; the arena (S2) has no case in
  `diet::in_place_at` yet; the repitch is copies per row, not a compute pass.

### Stage 5: the address mirror (path A) or a page list (path B)

- **Path A** (if S0c passes):
  - one reserved buffer per 4 GiB of title space, 2 GiB apart;
  - `XMemMapPhysicalPages` and `CopyPageMappings` become batched
    `UpdateTileMappings` on the queue, in console order;
  - every title address becomes base plus offset;
  - per-range imports, windows and most shadow lookup go;
  - the ray-tracing directory becomes 256 fixed entries.
- **Path B** otherwise: keep `range_for`, coalesce imports, and give untile and
  raw-address shaders a page list.
- **Expected:** fewer imported objects, no import churn on remaps, lookup time
  gone. −3 to −8%, plus correct remap ordering.
- **Gate:** −3%, or a remap cost below 1 ms a frame in world; load time not
  worse by more than 10%. Streaming does about 100,000 single-page maps, so tile
  mappings must be batched.

**Status, path B (implemented, not yet run or measured; off by default).**
Code: `crates/victory-gpu/src/inplace/pages.rs`. Path A stays
untested (S0c not run).

- *Switches.* `VICTORY_PAGE_LIST=1`, honoured only with `VICTORY_UMA` on.
  `VICTORY_PAGE_LIST_FLIGHTS` (3; 2 to 8): GPU copies of the table.
  `VICTORY_PAGE_LIST_GROUP_MB` (1024): a group's region.
  `VICTORY_PAGE_LIST_GROUP_MEMBERS` (8; at most 14): sections in a group.
  `VICTORY_PAGE_LIST_GROUP_SECTION_MB` (256; 0 turns groups off): the
  biggest section that joins one. `VICTORY_PAGE_LIST_RANGES` (256) and
  `VICTORY_PAGE_LIST_RANGES_MB` (4096): range imports kept.
- *The table.* One entry per 64 KiB title page, over the ray-tracing
  directory's span (2^21 pages, 128 GiB): the number of the import that
  holds the page (a page-pool window, or a group) and the page's byte offset
  in it, two dwords, as `memory.rs` has them. Map and unmap events
  (`title_memory_view`, `views_gone`; also for `CopyPageMappings`, which
  maps through `xmem`) only mark pages pending, in the order `xmem` makes
  them. The submitting thread resolves them at each submission
  (`pages::submit`, right after the submission gets its number). Rust
  callers read one atomic per page (`lookup`, `reach`, `contiguous`); a
  pending page is resolved from the views at once, never from a stale entry.
- *Remap safety.* The table's GPU copies are a ring. A submission gets the
  freshest copy that no flight in the air uses. The copy is brought up to
  date by replaying the changes since it was last used (or rewritten whole
  if the change log was trimmed past it). It then stays that submission's
  until `host::finished` passes it. So an entry a running submission reads
  never changes under it. The old entry still shows the old page, because
  an import holds a section's pages (udmabuf), not the title's mapping. An
  import number is freed only when no entry names it. Rust callers already
  take their page lists at submission and hold the buffer in the list.
- *Users.* `reach::card_range` (the GPU untile) asks the table first: any
  pages of one import, in any order, including pages of several sections in
  one group. On any miss it asks the views as before. `diet::in_place_at`
  falls back to it for pages mapped out of order that still make one run of
  one import. That covers any value inside one page.
- *Fewer imports.* Small sections are views, side by side, in a placeholder
  region of ours (a group) and imported as one. When a section joins, the
  group's import is extended: a new heap over the longer stretch, at most
  once per submission. Its number and every offset stay the same, and the
  old import lives on with whoever holds it. `uma::window_for` answers a
  member from the group, so the member makes no window of its own. Each
  group import is checked with the shim's counters. A group refused on its
  first import gives its members back to windows of their own. One refused
  later takes no more members. Range imports (`uma::range_for`) are kept,
  keyed by the pages they hold. When the title maps the same pages in the
  same order again, here or elsewhere, nothing is imported.
- *Line, per frame* (`page list per frame`):
  - table pages;
  - pages marked by maps and unmaps, and entries applied at submissions;
  - GPU copies given, entries replayed, copies made whole;
  - imports made: windows, groups (refused, sections joined), ranges kept;
  - imports avoided: window asks a group answered, ranges already imported;
  - lookups served: from the table, from the views (pending), ranges, runs;
  - misses by reason: beyond the table, not mapped, no import, in several
    imports, not one run, unaligned, no free copy.

  Memory line: `memory, page list`.
- *Not done:*
  - No shader reads the GPU copies yet. `pages::table_for` gives a
    submission's copy and the buffers its numbers name. The untile still
    takes one buffer and a page list per texture, and it now gets that
    buffer from the table.
  - The ray-tracing directory (`memory.rs`) is not filled from the table.
    Its pages take the structure builder's stores, which must not reach
    title memory (R7). Read-only entries for in-place pages would drop the
    builder's stores into them. So this needs a split between pages that
    are only read and pages the builder builds into.
  - Pages of one section in two windows have entries in two imports, so the
    table misses there and the views answer.
  - A section that goes leaves a hole in its group until the group is
    imported again; slots are not reused.
  - Kept range imports pin their pages until they are evicted or their
    section goes.
  - Pages above 128 GiB of title address space are misses.

### Beside the stages: views kept in the books alone (`VICTORY_SOFT_VIEWS`)

Ported from readmet3xt-lab/foxhound (`fb838e8`), off by default
(`crates/victory-hle/src/modules/xmem/soft.rs`). A view is noted in `xmem`'s
records and told to the GPU side (`title_memory_remapped`,
`title_memory_view`) as mapped, but the host keeps a placeholder there: no
`MapViewOfFile3`, no `UnmapViewOfFile2`. `copies`: the page-mapping copies'
views (a page each); `pool`: the title's `XMemMapPhysicalPages` views (a run
each); `1`: both.

How it composes with what is in place:

- *Page pool windows (`VICTORY_UMA=1`), the page list (S5 path B), the GPU
  untile (S3).* They read the sections' pages through views of ours, found
  from `title_memory_view`, which soft views send as real ones do: they see
  a soft view's bytes, and nothing is made real for them.
- *Ranges opened at the title's addresses (`VICTORY_UMA=2`'s `range_for`,
  `place_part`, every `From::Part` open).* The import would find a
  placeholder and give zeros there. A range with soft views in it is turned
  down (`inplace::soft_in`, counted and logged): copied, its soft views read
  from their pages. A kept page-list import of the same pages in the same
  order still serves (it holds the pages, not the views).
- *Renderer port 1's 32-bit heaps* (`LOW_RESERVATIONS`): never soft (`in_low`).
- *The GPU arena (S2):* refused by every mapping call before anything is
  mapped; never soft.
- *`VICTORY_MAP_RUNS`:* with `copies`, a copy is noted a page at a time (each
  page's own placeholder after the first time, so no call at all) instead of
  a view per run; the title's own calls keep runs. With `pool`, a run is one
  soft view; where its addresses are not one placeholder, it is mapped as
  before (`map_run`). A real run view that a soft copy cuts is unmapped and
  what stays of it mapped again, as before.
- *The guards and the fault handler (`watch.rs`).* A soft block is guarded
  in the books (`protect_here`, `protect_alias`), never with
  `VirtualProtect`. Any fault in a soft view, a read or a write, the title's
  or ours, is taken first by the handler, which has `xmem` map it for real
  (`soft::materialize_for`) and opens what was guarded of it and of the
  page's other views (`title_memory_made_real`), then the access is made
  again. Our writes through the kernel (`copy_mapped` to the title,
  `write_mapped`, `kernel_writing`) make soft views real first; DirectStorage's
  notices (`kernel_will_write` from `pages_written`) do not.
- *Lock order:* every mapping call now takes `title_memory_remapping` before
  `xmem`'s views, so a reader holding `title_memory_reading` that faults into
  a soft view can take the views while a mapping call waits.

### Stage 6: removal or isolation

The copies stack becomes unreachable on this platform when
`VICTORY_INPLACE_ALL=1`. Two options:

- **(a) Isolate it** behind one `TitleMemory` backend (`InPlace` vs `Copies`),
  so discrete GPUs keep `Copies`;
- **(b) Delete it**, if discrete GPUs are dropped.

Approximate size of what goes:

| Code | Lines |
|---|---|
| `shadow.rs` (keep ~800 for the placed registry) | ~5,100 |
| `watch.rs` (keep ~1,500 for texture guards) | ~4,300 |
| `land.rs` + tests | 1,165 |
| `titlewrite.rs` + `decode.rs` | 1,114 |
| `host/card_steps.rs` | 1,343 |
| `host/upcheck.rs` | 1,291 |
| `host/send.rs`, `host/torn.rs`, most of `host/place.rs` | ~900 |
| `picked.rs`, `faultbook.rs`, `port_journal.rs` | 730 |
| most of `safecopy.rs` | ~500 |
| `host.rs` relay, landing, card plans, merges | ~3,000 of 11,719 |
| `memory.rs` arenas | ~900 |
| `texture.rs` staging/detile/hash, `pool.rs` staging half | ~1,500 |
| `descriptor/host.rs` buffer-refresh paths | ~800 |
| **Total** | **~22–26k** (victory-gpu `src` is ~106k) |

Added: the arena in `xmem` (~400 lines), GPU untile shaders and tile-mapping
code (~1,500 lines).

**Status, option (a) begun (not yet built or run; no change in behaviour).**
Design, every method with its call sites, and what is left:
`docs/title-memory-backend.md`. Code: `crates/victory-gpu/src/title_memory.rs`.

- *The boundary.* A trait `TitleMemory` and `backend()`, which gives the
  `Copies` backend (today's runtime, in-place islands included). Its
  methods call what answered before: `any_in_place` (`inplace::any`),
  `is_in_place` (`Shadow::in_place`), `in_place_at` (`diet::in_place_at`),
  `card_range` (`reach::card_range`), `place` (port 1, then
  `inplace::place_for`), `refresh` and `gpu_writes` (the `Shadow` methods).
- *Routed:* the present lead and the GPU untile's in-place questions,
  read-backs/EOP writes/texback lookups, the placement in `make_buffer` and
  `make_window`, and the refreshes and write declarations of `draw.rs`,
  `memory.rs` and `host/place.rs`.
- *Not done:* the decisions that need a build between steps (no copy plan
  in a flight under `InPlace`, texture uploads, read-backs, EOP writes);
  sites in files being changed elsewhere (`host/card_steps.rs`,
  `descriptor.rs` `sync_heaps`, `texture.rs` refresh); the `InPlace`
  backend itself.

---

## 6. Risks, and what we keep

| # | Risk | Consequence | Mitigation |
|---|---|---|---|
| R1 | udmabuf pins every page of an import, including untouched sparse pages **(verify)** | Resident memory and the shared budget fill (most of it in the world today) | Import only allocated arena ranges, grow in 256 MiB steps, count it on the memory line. About 7 GB of copies are deleted first. Check where the reported budget comes from. |
| R2 | The title decommits or frees GPU memory expecting RAM back, or recommits expecting zeros | Leaked RAM; stale bytes | S0 census; zero on recommit; release whole views when an allocation is freed. |
| R3 | Imports add per-submission cost **(verify)** | Gains eaten by kernel time | S0b; keep imports few and large. |
| R4 | vkd3d-proton refuses tile mappings onto imported heaps, or the device is lost | No S5 path A | Path B, or a small vkd3d-proton patch. |
| R5 | Card L2 not written back at fence for imported memory **(verify)** | The CPU reads stale GPU output | S0d. Otherwise an end-of-list release barrier, or the GPU writes the fence value after the flush. |
| R6 | The title rewrites data more than a frame ahead in ways the lead misses | Stretched meshes or flicker | Lead 1 (0 for diagnosis); the "gave up" counter; per-kind copies behind a switch. `VICTORY_INPLACE_LEAD=ring` gives the same bound for port 1's heap at the title's first write into it rather than at its present (`host/lead/ring.rs`), and holds back every title thread, not only the presenting one. |
| R7 | Faulty translated shaders (BVH builder) store into title memory directly | Corrupted title data, crash | Keep `VICTORY_BVH_BOUNDS`; builder UAVs only over named memory; quarantine via a copy-on-write window. |
| R8 | Proton changes memfd naming or sections, or wineserver isn't preloaded | The shim fails; silent copies | Start-up probes already fall back to copies (`inplace.rs:340-363`, `:445-465`). |
| R9 | GPU untile mismatches (mip tails, thick 3D, rare formats) | Wrong textures | Bit-exact tests against `Layout::detile`; CPU fallback per format. |
| R10 | Port 5 changes shader translation | Cache rebuild; translation bugs | Existing code with tests. |
| R11 | The card becomes the limit, so the lead costs throughput | Smaller gains | Measure card busy per stage. |
| R12 | Many tile-mapping operations during streaming | Longer loads | Batch per submission; gate S5 on load time. |

**Fallbacks:**

- **Discrete GPUs and Windows without unified memory:** the whole copies stack,
  unchanged, as the `Copies` backend.
- **Windows on an APU:** `OpenExistingHeapFromAddress` on private memory is not
  known to walk pages at every submission there (unmeasured), so
  `VICTORY_INPLACE=1` may serve without the arena.
- **Linux without the shim or udmabuf:** start-up probes keep everything copied,
  as today.

### Critical files

- `crates/victory-hle/src/modules/xmem.rs`
- `crates/victory-gpu/src/inplace.rs`
- `crates/victory-gpu/src/shadow.rs`
- `crates/victory-gpu/src/host.rs`
- `crates/victory-gpu/src/texture.rs`
