# Driver-mapped unified memory (`VICTORY_UNIFIED`)

Ported from lobomfz/VIctory-xmem (`patches/mesa.patch`,
`crates/victory-gpu/src/um.rs` and its hooks). In the runtime it is off
unless asked for (`VICTORY_UNIFIED` unset or `0`); `1` or `auto` turn it on
where the driver allows it (see [Auto](#auto)). **On an AMD APU the
launcher asks for it by itself** once the patched driver below is built:
`tools/linux/play.sh` then exports `VK_DRIVER_FILES`, `VICTORY_UNIFIED=1`
and `VICTORY_UMA=0` ([linux-proton.md](linux-proton.md)). So the short
version is: run `tools/linux/build-radv-unified.sh` once, then play.

**It is optional, and for APUs only** (v4.0). Without the patched driver
the launcher and the runtime fall back to copying title memory, which is
what every stock Mesa does and what was tested with one
(`unified_memory = auto`, the default: 46 ms a frame at the test scene
against 40 ms with the patched driver, on the same APU). On a discrete
card the launcher never takes this path, whatever the setting or the
environment says, even with the patched driver installed: the port's
measurements are from an APU, where the card's memory is the processor's.
The launcher's Detected list and the script's first line say which way was
taken.

Measured (one AMD Strix Halo APU, GE-Proton, the fixed test scene, two runs
each, median frame time): 40.9 / 40.6 ms with `VICTORY_UNIFIED=1
VICTORY_UMA=0` and the patched driver, against 46.0 / 49.7 ms on the page
pool path (`VICTORY_UMA` with the uma shim): about 17 % more frames. A later
two pairs, with the other v2.0 defaults in: 39.5 / 39.0 against 44.3 /
43.1 ms (−4.5 ms a frame). One machine, one scene; not a claim for other
hardware.

## Building the patched driver

The path needs RADV with `tools/linux/patches/mesa-unified.patch`
(VIctory-xmem's `patches/mesa.patch`, unchanged; its origin and licence are
in the note at its top) on upstream Mesa 26.3.1. The build goes into a
prefix: `~/.local/share/victory/radv-unified` (under `$XDG_DATA_HOME`)
unless you pass `--prefix`, and that default is where the launcher looks
(`VICTORY_RADV_ICD=<ICD file>` tells it of another). The system Mesa is
not touched, and the driver is picked per run with `VK_DRIVER_FILES`. 64-bit only (the game is 64-bit; no
32-bit driver is needed).

```sh
tools/linux/build-radv-unified.sh
# --prefix DIR (default ~/.local/share/victory/radv-unified), --src DIR (Mesa checkout, default PREFIX/src/mesa), --jobs N, --dry-run
```

The script fetches tag `mesa-26.3.1` from gitlab.freedesktop.org (a
shallow fetch), applies the patch once, and builds RADV alone:

```sh
meson setup BUILD SRC --prefix PREFIX --libdir lib64 --buildtype release -Db_ndebug=true \
  -Dvulkan-drivers=amd -Dgallium-drivers= -Dplatforms=x11,wayland -Dllvm=disabled \
  -Dgles1=disabled -Dgles2=disabled -Dopengl=false -Dgbm=disabled -Dglx=disabled -Degl=disabled \
  -Dvideo-codecs= -Dvulkan-layers= -Dtools=
ninja -C BUILD && meson install -C BUILD
```

and prints the `VK_DRIVER_FILES` line to use:
`PREFIX/share/vulkan/icd.d/radeon_icd.x86_64.json` (its `library_path` is
absolute). Build dependencies are listed at the top of the script (Fedora
package names); building inside a toolbox or distrobox works, the library
links only against libraries a desktop has (check with `ldd`).

## Checking the driver

```sh
ICD=PREFIX/share/vulkan/icd.d/radeon_icd.x86_64.json
VK_DRIVER_FILES=$ICD vulkaninfo --summary
#   deviceName = AMD Radeon ... (RADV ...)
#   driverInfo = Mesa 26.3.1 (git-fec8830e9c)   <- the patched build (a release build says "Mesa 26.3.1")
```

`tools/um-probe/alias_probe.c` does natively what `um.rs`'s `load()` does
under Wine: allocates exportable `HOST_VISIBLE | HOST_COHERENT |
HOST_CACHED` memory, maps it, shows part of it at an address of its own with
`vkMapMemory2` + `VkMemoryAliasInfoRADV`, checks that a write through the
driver's mapping reads back at that address and the other way round,
declares an alias space (`VK_MEMORY_ALIAS_SPACE_BIT_RADV`) and unmaps the
alias.

```sh
gcc -O1 -I SRC/include tools/um-probe/alias_probe.c -o alias_probe -ldl
VK_DRIVER_FILES=$ICD ./alias_probe   # patched: PROBE PASS
./alias_probe                        # stock Mesa: PROBE FAIL (out != at)
```

Stock Mesa ignores the alias struct and hands back its own mapping
(`out==at:0`): `PROBE FAIL`. That is the case `um.rs` detects at start
(`the driver does not show card memory at an address of ours; copies as
before`), so a run without the patched driver falls back to copies.

Under Wine, the ignored test `um::tests::driver_shows_a_pool_where_asked`
(victory-gpu) does the same through winevulkan with the runtime's own code
(`um::on`, `pool`, `alias`, `holds`, `unalias`):

```sh
VK_DRIVER_FILES=$ICD VICTORY_UNIFIED=1 VICTORY_UMA=0 WINEPREFIX=... \
  PROTON/files/bin/wine target/x86_64-pc-windows-msvc/release/deps/victory_gpu-*.exe \
  --ignored --exact um::tests::driver_shows_a_pool_where_asked
```

With GE-Proton 11 it passes with the patched driver (so winevulkan passes
`VkMemoryAliasInfoRADV` through on `vkMapMemory2`); with a stock driver
`um::on()` is false (the fallback). Neither covers
`OpenExistingHeapFromAddress` landing in the alias space (the card's side);
the runtime logs that at start, and `VICTORY_UNIFIED_CHECK` compares it.

## Auto

`VICTORY_UNIFIED` takes three values (`crate::um::Asked`):

- unset, `0`, or anything else: off. No Vulkan device of ours is made and
  nothing changes. **The default.**
- `1`: on if the driver passes the probe; if it does not, a warning and
  copies as before.
- `auto`: the same probe, said at info level only when it fails, so it is
  safe to leave set with a stock driver. It stands back (stays off) when
  `VICTORY_UMA` asks for the page pool by number (`1`, `2`).

The probe at start (`um::load`): an AMD GPU (discrete first, else
integrated), a Vulkan 1.4 device with `VK_KHR_external_memory_win32`, a
64 KiB pool shown at an address of ours with `VkMemoryAliasInfoRADV` and a
write through the driver's mapping read back there, then the title's
address space declared as an alias space. The patch adds no extension name
to ask for, so the probe is the detection. A stock RADV ignores the struct
(the address comes back wrong) and other drivers are not tried; when the
probe fails, its device, instance and memory are destroyed again.

With either `1` or `auto` on and `VICTORY_UMA` unset or `auto`, the page
pool's auto mode stands back (`inplace::uma::level` logs `unified memory
(VICTORY_UMA) auto: off, driver-mapped unified memory (VICTORY_UNIFIED) is
on`), since both place the same memory. An explicit `VICTORY_UMA=1`/`2`
with `VICTORY_UNIFIED=1` is still a warning (both on, as asked);
`VICTORY_UMA=0` remains the documented way to run it.

Should `auto` be the runtime's own default? Not yet. A stock driver
costs only a short probe at start (one Vulkan device made and destroyed),
so `auto` is safe there; but with the patched driver it changes where all
title graphics memory lives, and the risks below (GTT budget, Wine unaware
of the driver's mappings) have been seen on one machine and one scene only.
The runtime's default stays `0`. Since v2.0 the launcher sets
`VICTORY_UNIFIED=1` (with `VICTORY_UMA=0`) when the patched ICD is built
where the build script puts it: building that driver is the opt-in. Since
v4.0 it does so only on an AMD APU (`unified_memory = auto` or `on`); on
any other card it exports `VICTORY_UNIFIED=0` and `VICTORY_UMA=0`.

## What it does

`crates/victory-gpu/src/um.rs` (from VIctory-xmem's `um.rs`) opens its own
Vulkan device through `vulkan-1.dll` (winevulkan) and picks an AMD GPU:
a discrete card first, else an integrated one (VIctory-xmem takes discrete
cards only). It allocates title graphics memory from the driver as
exportable `HOST_VISIBLE | HOST_COHERENT | HOST_CACHED` memory (type 5 on
this APU) in pools, and asks the patched RADV to show a pool (or part of
one) at the title's own address (`vkMapMemory2` with
`VkMemoryAliasInfoRADV`: Mesa maps the BO's dma-buf there with
`MAP_FIXED`). The title's address space for this, `SPACE` = 4 MiB to
128 GiB, is declared to the driver once (`VK_MEMORY_ALIAS_SPACE_BIT_RADV`);
for each 3.75 GiB piece of it one D3D12 buffer is opened with
`OpenExistingHeapFromAddress1` (vkd3d-proton imports it as host memory;
the patched winsys answers that from the alias space with BOs that follow
the aliases through `AMDGPU_VA_OP_REPLACE`), so the card reads and writes
title memory at a fixed offset of that buffer, with nothing copied.
`radv_amdgpu_um_flush` brings those mirror mappings up to date before a
submission.

At start it probes the driver: it shows a 64 KiB pool at an address of its
own and checks a write through the driver's mapping reads back there. With
the system Mesa this fails and the log says `unified memory: the driver
does not show card memory at an address of ours; copies as before`;
nothing else changes.

Where it is used (all no-ops unless `um::on()`):

- `victory-hle` `xmem.rs`: graphics memory stays inside `SPACE`; commits
  of a page or more at an address of our choosing, `XMemAlloc` blocks of a
  page or more, the title's own plain `VirtualAlloc` commits and every
  `XMemAllocatePhysicalPages` pool are driver memory; physical-page views
  are shown by the driver (`show_unified`) and hidden again on unmap; soft
  views (`VICTORY_SOFT_VIEWS`, `copies` by default under Wine) refuse
  driver pages, which are mapped instead. Host sections and private memory
  still mapped elsewhere are `foreign` and stay copied.
- `victory-gpu`: `title_memory::Copies::place` asks `um::place_for` first
  (title buffers and windows in place); write watch is not asked of driver
  memory (`um::blind`); `is_view`/`readable_view` take it as a view; the
  ray-tracing memory directory gives small buffers in it the in-place
  buffer; `um::line()` every 10 s and `um::check` at rest.

Not ported (see the commit messages): VIctory-xmem's `records.rs`
(`records::mirrored` is not called; 47551da's faces-fix interaction only
matters if records are ported), records-gated binding (`draw.rs:1757`,
`:1783`, `:2199`, `descriptor/host.rs:4159`, `:4200`), raw twins
(`raw_align`), raw views' `reach`/`phase_buffer`, the in-place destination
of `host/place.rs` (`card_only`), the page planner of `queue.rs:1232`, the
VRAM path (`VICTORY_UNIFIED_VRAM`, `dedicated_vram` in `host.rs:9287` and
`texture.rs`: off on an integrated GPU) and `patches/vkd3d.patch` (larger
descriptor heaps without ReBAR; we use GE-Proton's vkd3d-proton).

## Running it

Switches:

| Switch | Default | What |
|---|---|---|
| `VICTORY_UNIFIED` | off (`0`) | `1`: driver-mapped unified memory, if the driver passes the probe (a warning if not); `auto`: the same, quiet when it does not and standing back for an explicit `VICTORY_UMA=1`/`2` ([Auto](#auto)) |
| `VICTORY_UNIFIED_CHECK` | 0 | MB per second of unified memory compared, card against title, at rest (a correctness check, slow) |
| `VICTORY_UNIFIED_LOW_HEAP` | on | the title's 32-bit graphics heap (a placeholder reserved with kind 0x42000, 185 MB below 4 GiB) is a stretch of the driver's, so the title buffer over it is in place. `0`: as before, that buffer is a host copy in the card's memory. Read once at start (the reservation is made then); not one of `VICTORY_AB`'s live switches |
| `VICTORY_UNIFIED_OWN_BUFFERS` | 1 | `1`: a title buffer in place is a buffer of its own on the card, placed at the title buffer's first 64 KiB page (as the page pool path's is), so views count their elements from where the title does. `2`: windows outside buffers too. `0`: as before, everything is the one buffer over its 3.75 GiB piece. Read once at start; a placement keeps its buffer |
| `VICTORY_UNIFIED_CARD_COPIES` | off | `1`: a title buffer copy whose destination is unified memory in place is done by the card at its place in the list (VIctory-xmem's `card_only`). Off: on the CPU at submission, waiting for flights that write source or destination. Asked at every copy: one of `VICTORY_AB`'s live switches in diagnostics builds |
| `VICTORY_UNIFIED_VRAM` | off | discrete cards only; ignored on this APU |
| `RADV_LAZY_L2_WRITEBACK` | on in the patched driver | the patch's other half: buffer L2 write-backs deferred to where a later access needs them. `0`: as upstream. Read by the patched driver only, for every app it drives |

`VICTORY_UNIFIED=1` should run with `VICTORY_UMA=0` (or `unified_memory =
off` in the settings file, which exports `VICTORY_UMA`): both place the
same memory, and the page pool's windows (`tools/uma-shim`) would map
sections whose handles are not host sections. With `VICTORY_UMA` unset or
`auto` the page pool stands back by itself once unified memory is on; an
explicit level with `VICTORY_UNIFIED=1` is warned about. Leave `VICTORY_PAGE_LIST`, `VICTORY_GPU_ARENA` and
`VICTORY_INPLACE_PROBE` off with it (not tried together). The uma shim
(`LD_PRELOAD`) is not needed.

`tools/linux/play.sh` sets the three lines below by itself when the patched
driver is in the default prefix, and refuses to when `VICTORY_UMA` is 1 or
more or `VICTORY_PORT_CONSTANTS=1` (those views of title memory are
read-only mirrors under the patched driver, and a shader's write there
loses the device). `VICTORY_XMEM=0` keeps it from doing so.

Environment for a run by hand (added to whatever the launcher already sets;
the patched driver is passed into the Proton environment):

```sh
VK_DRIVER_FILES=PREFIX/share/vulkan/icd.d/radeon_icd.x86_64.json
VICTORY_UNIFIED=1        # or auto
VICTORY_UMA=0
# optional, for a correctness pass (slow, not for timing): VICTORY_UNIFIED_CHECK=64
```

(`VK_ICD_FILENAMES` is the older name of `VK_DRIVER_FILES`; set one.)

What to look for in the log:

- `unified memory: title graphics memory is the card driver's own, shown to
  the title where it asks` with `integrated=true`: on.
- `unified memory: the card reads and writes title memory where the title
  has it` with a base and GPU address: a piece of `SPACE` opened in D3D12.
- every 10 s: `unified memory: N MB in RAM, 0 MB in VRAM in P pools shown
  at V places; ... title buffers and windows in place, ... of 64 KiB or
  more left to copies`.
- `unified memory: the driver does not show card memory ...` or `...
  does not take the title's address space`: not on (unpatched driver, or
  winevulkan dropped the struct); copies as before.
- `title memory the driver could not back` / `not opened on the card`:
  unified memory stopped taking more memory (GTT exhausted, or the import
  refused); what was asked from then on is copied.

## The 32-bit heap and "copying back" (2026-11-28)

First runs at the test scene: the page pool path 48.2 / 52.2 ms a frame, the patched driver
alone 46.8, unified memory 53.6 / 52.6, with "copying back" up from 5-8 ms
to 24-26 ms. The cause was in the port, not the driver: the title's 32-bit
graphics heap was not told to `um::span` (`XMemVirtualAlloc` only told
placeholders asked for with the 64 KiB page bits), so `um::place_for`
logged `title memory outside the unified stretches ... start=0xca60000
len=182452224` and the title buffer over the heap, which the page pool path
has in place (`1 title buffers 174 MB`), became `a buffer's host copy is in
the card's memory`. That buffer is the one shaders write: per frame 5,582
pieces compared on the card, 55 fetched with 22.5 ms of waits (0 and 0
before), the relay "waited ... 23-25 ms for fetches of card copies' pieces"
(2-5 before), settles for "lists in the air" 14.8 ms on the submitting
thread (0.2), 16 MB sent up in 8,208 ranges (1 MB in 464). 27 pools in all,
so the pool count per submission is not it, and the patched driver alone
was the fastest of the runs. `VICTORY_UNIFIED_LOW_HEAP` (on by default)
tells the stretch; with it the log has `unified memory: the title's 32-bit
graphics heap is a stretch of the driver's` and no `outside the unified
stretches` line for `0xca60000`. The line now says why (`foreign`,
`spanned`). The measurement at the top is with the switch on (its default).

## "On the GPU" with the heap in place (2026-11-28, series-um2)

With `VICTORY_UNIFIED_LOW_HEAP` the frame line's copies fell to 3-4 ms and
"copying back" to 0, but "on the GPU" rose from 14-15 to 23-28 ms. The card was not slower: by its clock it was
66 % busy in both runs (17.5 ms a frame with nothing of ours queued), and
"on the GPU" is what is left of the frame after preparing and copying back.
The time was the submitting thread standing for flights: 24 ms a frame
(15), in 10.6 settles a frame (1.0), all for "a refresh of another host
copy of what flights write in place"; 32 flights a frame (18), the card
idle in 11 stretches a frame (3).

Those host copies were views' own bytes (`shadow::exact`): `buffer views
off their copy's elements ... 2446 asked for per frame` (0.1 before). A
view's first element is counted from its buffer's first byte, and a
placement in unified memory was the one buffer over its 3.75 GiB piece, so
the distance was from the piece's base, not from the title buffer's start;
views on elements of the heap's buffer were off them for every stride that
does not divide that distance, got copies of their own, and each refresh of
one reads memory flights write in place. `VICTORY_UNIFIED_OWN_BUFFERS`
(1 by default) places title buffers in buffers of their own, as the page
pool path does. The 10 s line counts them.

The memory type is not it: the pools are type 5 (`0x000e`, cached, heap 0),
and on an APU the card reaches system memory through its page tables the
same way whether the CPU's mapping is cached (`0x000e`) or write-combined
(`0x0006`); the type changes the CPU's side only (write-combined memory is
slow to read back, and the title's CPU reads this memory). No pool type
switch was added.

Left: the title's 23 buffer copies a frame, which the page pool path does
at their place in the lists (22 read by the card out of memory in place),
are all done on the CPU at submission with unified memory, their
destinations being in place too. None was first in the way in that run,
but they wait whenever flights write their source.
`VICTORY_UNIFIED_CARD_COPIES=1` lets the card do them; off by default, not
run with the title.

The measurement at the top has `VICTORY_UNIFIED_OWN_BUFFERS` at its default (1) and
`VICTORY_UNIFIED_CARD_COPIES` off; card copies are not measured.

## A/B

Run the same fixed scene in this order, with everything else the
launcher's:

1. system Mesa, `VICTORY_UMA` as usual (baseline);
2. system Mesa, `VICTORY_UMA=0` (the baseline without the page pool, so
   the next steps compare against the right thing);
3. patched Mesa (`VK_DRIVER_FILES=...`), `VICTORY_UNIFIED` unset,
   `VICTORY_UMA=0`: the driver change alone (lazy L2 write-back); repeat
   with `RADV_LAZY_L2_WRITEBACK=0` to see it as upstream;
4. patched Mesa, `VICTORY_UNIFIED=1`, `VICTORY_UMA=0`.

Compare 4 against 3 for the unified memory path and against 1 for the
whole. Keep the `unified memory:` 10 s lines with the frame times. Only
the patched driver build differs between 2 and 3.

## Risks

- **GTT budget.** All driver memory comes from the GTT heap (type 5, heap
  0). The title's physical-page pools are large (it asks for about 6 GiB
  at once) and they are allocated whole, not committed page by page as a
  section is; with the system's RAM shared with the game itself, an
  allocation can fail. Then `refuse()` stops unified memory taking more
  and later memory is copied as before, but what is already driver memory
  stays so, and a later failing allocation of the title's (not ours) is
  possible under memory pressure. The launcher's `MemoryMax` cap does not
  see GTT allocations the same way as anonymous memory.
- **Pool count per submit.** Every pool is a BO the kernel must validate
  in each submission that can reach it; the mirror buffers reach all of
  `SPACE`, so every live pool rides along in every submission. Many small
  pools (one per `XMemAlloc` block of a page or more, one per backed
  `VirtualAlloc`) make submissions slower in the kernel; the 10 s line
  gives the pool count.
- **Wine is unaware of the `MAP_FIXED` mappings.** Mesa maps the driver's
  pages over memory Wine thinks is its own committed private memory. Wine's
  write watch (it write-protects pages) and `VirtualProtect`/`VirtualQuery`
  act on the mapping without knowing it is a dma-buf, which is why the
  runtime does not ask the write watch about driver memory and resets it
  after a mapping. Anything that frees or remaps such a range behind the
  runtime's back (a `VirtualFree` the hooks do not see, Wine's own
  reservations) would leave the GPU reading pages that are no longer the
  title's. Placeholder splits and joins (`MEM_PRESERVE_PLACEHOLDER`,
  `MEM_COALESCE_PLACEHOLDERS`) act on ranges the driver mapped.
- The patched driver's lazy L2 write-back is on for everything it drives
  (`RADV_LAZY_L2_WRITEBACK=0` to turn it off).
- Proton's container (pressure-vessel, if used) may not expose a custom
  ICD's dependencies; run the way the launcher runs Proton and check
  the log line above.
- `auto` takes the probe as the whole detection: a future driver that
  passes it but behaves differently would be taken as well.
