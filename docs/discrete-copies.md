# Copies on a discrete card: where the frame goes, and `VICTORY_CARD_GATHER`

On a card with memory of its own (and on an APU run without unified
memory) every byte the title and the card share is copied: title memory
into host copies before a submission, what shaders wrote back into title
memory after it. This file says which copies those are at the test scene,
what they cost, and what was changed. Measured 2026-11-30 on a Radeon AI
PRO R9700 (RDNA 4, 32 GB, PCIe 5.0 x16, resizable BAR on, Mesa 26.2.3
RADV, GE-Proton) and on the Strix Halo APU with `VICTORY_UMA=0
VICTORY_XMEM=0 VICTORY_UNIFIED=0`, which behaves the same way; the test
save, frame generation off.

## Where the time was

The frame line said `46.0 ms/frame (28.7 preparing: copies 10.7 ms 46.8 MB
...; 8.0 on the GPU; 21.4 copying back 1.0 MB)`. Copying back 21 ms for one
megabyte: the time is waiting, not bytes.

- A flight (a submission sent ahead) ends with a compute pass of ours that
  hashes every 64 KiB piece shaders were declared to write in copies that
  lie in the card's memory, and writes one flag per piece into memory the
  CPU maps. The thread that lands flights reads the flags and then sent
  **a list of its own that copies the flagged pieces down, and waited for
  it**. That list went to the drawing queue, behind every flight sent
  meanwhile. 4.1 to 4.4 such fetches a frame, 3.7 to 6.1 MB, were waited
  for 19 to 23 ms a frame. The fetch itself is 0.24 ms of the card.
- Flights land in order, so everything behind such a fetch waited with
  it: 8.7 landings a frame where some 20 flights could each land when the
  card has run them; the title's fences were set 10 to 12 ms after the
  card had run their flights; and the submitting thread stood 7 to 8 ms a
  frame because 256 lists were in the air.
- The card is not the limit: its own passes for us are 1.5 ms a frame for
  the compare, 1.1 ms for the sends, by `VICTORY_GPU_PASSES=1`.

## Which memory it is

`VICTORY_COPY_WHO=1` counts, per host copy, what goes in and comes out
(`crates/victory-gpu/src/who.rs`). At the test scene, per frame (the APU
without unified memory, the gather on; the R9700's figures are the same to
a tenth):

| Title memory | Kind | Title's CPU writes (refreshed, sent up) | Declared written by shaders | Compared | Flagged, brought down | New bytes |
|---|---|---|---|---|---|---|
| the 32-bit graphics heap, `+0xae00000` (174 MB; at `0xd080000` or `0xea60000`) | copy in the card's memory | 23.9 MB, 20.9 MB up in 20,300 ranges | 5.5 GB (the whole buffer, some 32 times) | 11,153 pieces on the card (four times the buffer) | 96 pieces, 5.7 MB | 0.20 MB |
| `+0x3200000` (50 MB), write-combined | copy in the card's memory | 3.6 MB in 12 ranges | 4.9 GB, left on the card (`VICTORY_WC_NO_BACK`) | none | none | none |
| `0x1ccabb900+0x177000`, `0x1ccc32900+0x177000`, `+0x5ac5ac` (write-combined) | copies in the card's memory | 0.7 to 0.8 MB each | none, or left on the card | none | none | none |
| some 30 title buffers of 0.6 to 1 MB (`0x1be1f7af0+0xf0000`, `+0xf0000`, `+0xe6000`, ...) | copies in the PC's memory | 0.1 MB | 30 MB | 35 MB looked through on the CPU against snapshots | 290 pieces | 0.75 MB |
| windows outside buffers (`0x1cd400000+0x2000000`, ...) | card memory the CPU maps | 3 MB | none | none | none | none |
| about 970 more copies | either | 23 MB together | | | | |

All copies together: 56 MB refreshed, 29 MB sent up in 22,400 ranges, 11,223
pieces compared on the card and 35 MB on the CPU, 386 pieces flagged,
5.7 MB brought down, 0.95 MB new.

So the copy-back on the card is one buffer: the title's 32-bit graphics
heap, which its CPU and its shaders both write, all over, every frame.
That buffer is also what unified memory removes on the APU (see
`docs/unified-memory.md`, "The 32-bit heap and copying back").

Not looked at: whether the title's CPU reads what comes back. The 0.2 MB
of new bytes a frame are too few to matter either way once they cost no
wait.

Resizable BAR is on for the R9700 (BAR 0 is 32 GB, every memory type of
the card's heap is host-visible), and the launcher exports
`VICTORY_WINDOWS_BAR_MB=6144` for this tree whatever `VICTORY_UMA` says,
so windows outside buffers already lie in card memory the CPU maps there
(the log has `card memory the CPU maps supported=true`).

## `VICTORY_CARD_GATHER=1`: the pieces come down with their flight

The compare's shader has a second form (`CARD_GATHER` in `host.rs`; the
plain one is untouched). The first thread of a piece's group, having
found the piece flagged, takes a slot of a buffer in the PC's memory that
the flight has to itself (an interlocked add on its first dword), notes
which piece the slot holds, and the group's 64 threads copy the piece into
the slot as they hashed it. The landing finds the pieces where it found
the flags: no list, no wait.

- A flight has `VICTORY_CARD_GATHER_SLOTS` slots (94: 6 MiB). A piece
  flagged with none left is counted and fetched as before; so is every
  piece of a flight that found no buffer (`VICTORY_CARD_GATHER_MB`, 192, is
  the most there are: they lie in memory shared with the card, which is
  not paged out).
- The merge is the same (`Shadow::land_card`); what it is told differs.
  A slot holds the piece as the flight's own compare saw it, so the title
  bytes the card had received are those of the sends the flight ran
  behind, exactly (`CardPlan::sent_as`); a fetch brought whatever later
  flights had written too. Of a piece two flights of one landing flagged,
  the later flight's slot is merged.
- A piece fetched on the copy queue could be caught while a later flight
  was at it (`VICTORY_FETCH_CHECK`); a slot cannot, it is written in the
  flight's own list.
- Only for submissions sent ahead with the relay, and not together with
  `VICTORY_RELAY_COPY=1`.

The line `pieces brought down with their flight per frame` says how many
pieces and bytes, the most pieces one flight flagged, and how many
landings still fetched.

### Measured

Radeon AI PRO R9700, the same build on both sides, frame generation off,
median ms a frame of a run's last twelve frame lines:

| | Without | `VICTORY_CARD_GATHER=1` |
|---|---|---|
| R9700, idle camera | 47.9, 48.2 | 42.0, 40.7 |
| R9700, still camera (`VICTORY_BENCH_STILL=1`) | 47.2 | 41.4 |
| APU without unified memory, still camera | 54.2, 56.5 | 48.6, 48.8, 47.7 |

(The R9700's runs had 62 slots a flight, the APU's 94; no piece was left
without a slot in either. With 30 slots one flight a frame ran out, one
fetch a frame came back and the APU's frame was 48.5 ms in a build whose
frame without the switch was not measured.)

Per frame, without and with: waits for fetches 21.5 ms and 0; landings 8.7
and 16.7; the landing thread 32.7 ms and 12.3 ms at it ("copying back" 22
and 7 ms on the frame line); the submitting thread's settles for lists in
the air 8.4 ms and 0; a fence set 11.7 ms and 1.1 ms after the card had
run its flights; the frame's last fence 73 ms and 60 ms after the title's
present call. The card is busy 61 % and 71 % of the time.

The picture at the still camera is the same. R9700: a region of the wall
differs by the noise of the two JPEG files (RMSE 0.0085, means 0.156 and
0.154), the whole picture's mean is 0.148 and 0.149; what differs is the
pose of the character, who moves. APU, shots taken 40 and 50 s into the
world: the wall region RMSE 0.007 and 0.008, the whole picture 0.021 and
0.046, means 0.1518 and 0.1519; two runs with the switch differ by more
(0.021 and 0.10).

On the software adapter: `warp_card_gather_brings_down_the_pieces_it_flags`
(the shader), and `host::upcheck`'s tests of submissions in the air with
`VICTORY_RELAY=2 VICTORY_CARD_GATHER=1`
(`a_result_caught_in_between_is_put_right`, which fails on the copy queue
without `VICTORY_FETCH_CHECK`, and four more).

### What it risks

- The merge now trusts the order of the queue alone for which title bytes
  a piece holds. That is the same reasoning the copy queue's fetch uses
  (`CardPlan::sent_as`), and the tests above are the same ones.
- A driver that is slow to write memory of the PC from a compute shader
  would pay for 5 to 7 MB a frame; RADV is not.
- On by default where title memory is copied (no unified memory), since
  v4.0; off with unified memory, where the heap is in place
  and nothing is compared. Not yet run over a long session, nor on a card
  of another vendor.

## After it

With the wait gone the frame follows the submitting thread: of a 40 ms
frame on the R9700 it is 34 ms at its work (refreshes ahead of shader
writes 8.8 ms, the lists' steps 6.1, copies in the card's memory 3.3,
waiting for the write watch 3.1, title bytes under flights' writes 2.9),
and a fence's turn in our line comes 36 ms after the title asked. Nearly
all of that is the same 174 MB buffer, copied up. The card stands idle
9 ms a frame behind that thread.

A profile of that thread on the APU without unified memory, the gather on
(`VICTORY_PROFILE`, 20 s, 48.8 ms a frame): 53 % of its samples at work,
with no place above 1.4 % of all samples; 42 % in waits: 13 % for the
submission's write-watch asking, done by the thread beside it (about 6 ms
a frame), 11.5 % for the threads that refresh host copies, 3 to 5 % for
the heaps' records, 2 % in the line's pacing.

The asking is `GetWriteWatch` over the spans of the copies a submission
refreshes, twenty times a frame, the heap's 174 MB among them. This Proton
(GE-Proton 11-14) answers it from the kernel (`userfaultfd` write
protection and `PAGEMAP_SCAN`; a run has both file descriptors open), but
holds Wine's one lock for virtual memory (`virtual_mutex`) across the
kernel's scan, and every `VirtualQuery`, `VirtualProtect` and write fault
of any thread waits behind it: 5.3 % of all samples of the 24 busiest
threads were in those calls. Scanning outside that lock is a change to
Wine's `NtGetWriteWatch`, not to this tree; `VICTORY_ASK_ONE_WAVE` and
`VICTORY_ASK_SPREAD` spread the asking over threads and meet in the same
lock.

## Tried beside it, and left

All on the APU without unified memory, the gather on, the still camera;
47.7 to 48.8 ms a frame without them.

- `VICTORY_CARD_BUFFERS_MIN_KB=512` and `=64`: the thirty-odd title
  buffers under 1 MiB that shaders write get a side in the card's memory
  too, so that the card compares them and the gather brings them down
  (the CPU then snapshots 13 MB a frame instead of 25 to 31 and compares
  14 instead of 34). 49.5 ms and 50.5 ms: no gain here. On a card with
  memory of its own every shader access to those buffers crosses the bus
  today, which this would end; not run there.
- `VICTORY_UMA=2` with the udmabuf shim on the R9700 (the page pool in
  place over the bus): 460 ms a frame in another worker's run, the card
  9 % busy, 356 MB of textures a frame. The shim is built and installed
  on that PC; a run with only the heap in place was not made.
- The heap's card side in card memory the CPU maps (a `GPU_UPLOAD` heap
  written straight by the refresh): not built. It would save the last hop
  only (1.1 ms of the card, perhaps 0.5 ms of recording), the CPU side
  must stay as the reference that tells title bytes from shader bytes,
  and a direct write is not in the queue's order.
- `VICTORY_JOIN_CALLS=1` (a flight's parts in one `ExecuteCommandLists`
  call: 60 calls a frame become 19): 49.7 ms. No gain.
- With unified memory the switch does nothing (no piece is compared):
  40.3 ms with it forced on, 40.1 ms without.
