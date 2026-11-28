# Title memory backend: `InPlace` against `Copies`

Stage 6 (a) of `docs/in-place-plan.md`: everything the runtime does to give
the card title memory goes through one boundary,
`crate::title_memory::TitleMemory` (`crates/victory-gpu/src/title_memory.rs`).
Two backends sit behind it:

- **`Copies`**: today's runtime, unchanged. Host copies of title buffers and
  windows, write watch and guards, refreshes, copy-back, landing, relay,
  card steps, texture staging. In-place islands (the page pool through
  `VICTORY_UMA`, renderer port 1, the GPU arena, the page list) are part of
  it, as today: `Copies` already decides per range whether the range is in
  place or copied. Discrete GPUs keep it.
- **`InPlace`** (not written yet): for a run where every GPU-visible title
  range is in place (`VICTORY_INPLACE_ALL=1` once S1-S3 cover everything).
  Each method answers from the in-place tables only (placed registry, arena,
  page-pool windows, page list) and never reaches the copy stack. The goal of
  Stage 6 is that with `InPlace` chosen, nothing in the list below
  "Machinery behind `Copies`" is reachable, so that it can later move into a
  module of its own (or out of the tree).

Line numbers are those of the tree the doc was written on;
the status at the end says what has moved since.

## Shape

A trait, not an enum, so that the `Copies` methods are thin calls into the
existing functions and `InPlace` can be added as a second `impl` without
touching the call sites again:

```rust
pub(crate) trait TitleMemory: Sync {
    // Ownership
    fn any_in_place(&self) -> bool;
    fn is_in_place(&self, shadow: &Shadow) -> bool;
    fn in_place_at(&self, at: usize, len: usize) -> Option<diet::InPlace>;
    fn card_range(&self, at: usize, len: usize) -> Result<Reach, Away>;
    // Placing
    fn place(&self, start: u64, len: u64, window: bool, own: bool) -> Option<Placed>;
    // Before a submission
    fn refresh(&self, shadow: &Arc<Shadow>, list: &HostList, address: u64, len: u64);
    // Card writes
    fn gpu_writes(&self, shadow: &Arc<Shadow>, list: &HostList, address: u64, len: u64);
    // Planned (see below): copy_back, texture_upload, read_back, eop_writes
}

pub(crate) fn backend() -> &'static dyn TitleMemory; // `Copies` for now
```

Only methods with a caller exist in the code (the crate builds with
`-D warnings`, and an unused trait method is dead code). The planned ones
are described here with their call sites and get added when their sites
are routed.

The shadow *registry* (`shadow::find`, `find_any`, `peek`, `by_address`,
`exact`, the placed `Shadow`s themselves) is shared by both backends: a
placed `Shadow` is already "title memory shaped as a copy", and binding,
views and root descriptors use it unchanged. Under `InPlace` a lookup would
only ever find or make placed ones. The 29 lookup call sites outside
`shadow.rs` therefore stay as they are; what changes behind them is the
`place` decision inside `make_buffer` / `make_window`.

## Methods and their call sites

### 1. Ownership: is this range in place, which backend owns it

| Method | `Copies` calls | `InPlace` would |
|---|---|---|
| `any_in_place()` | `inplace::any()` | `true` |
| `is_in_place(shadow)` | `Shadow::in_place()` | `true` (every shadow is placed) |
| `in_place_at(at, len)` | `host::diet::in_place_at` | the same lookup, without the copy fallback being possible |
| `card_range(at, len)` | `inplace::reach::card_range` | the same |

Call sites:

- `inplace::any()`: `host/lead.rs:120`, `:129`, `:247`;
  `host/lead/ring.rs:269`; `texture/untile.rs:562`.
- `diet::in_place_at`: `list.rs:1323` (read-back on the card);
  `host/diet.rs:355` (EOP writes), `:841` (texback on the card).
  (`diet.rs:193` is inside `in_place_at` itself.)
- `reach::card_range`: `texture/untile.rs:565`.
- `Shadow::in_place()` as a decision outside the flight machinery:
  `draw.rs:3959`; `host/place.rs:192`, `:205`; `host/diet.rs:536`, `:537`.
  Inside the flight machinery (`host.rs:2983`, `:2986`, `:3033`, `:3310`,
  `:3425`, `:3821`, `:4258`, `:4290`, `:5249`, `:7973`, `:8790`, `:8897`;
  `host/card_steps.rs:410`) it stays a `Shadow` query: that code is all
  behind `Copies`.

### 2. Placing a buffer or window

| Method | `Copies` calls | `InPlace` would |
|---|---|---|
| `place(start, len, window, own)` | `port::place_for`, then (if `own`) `inplace::place_for` | the same, and a miss is an error (counted), never a copy |

Call sites: `shadow.rs:5827`, `:5830` (`make_buffer`: `own` is
`!big`, the card-memory copies `cards` keeps for big buffers), `shadow.rs:6339`
(`make_window`, `own` always).

Behind `Copies` only: everything after a `None` in `make_buffer` and
`make_window` (shared buffers, card copies `card_for` / `card_room_for`,
window rooms `window_card_for` / `window_mapped_for` / `window_room_for`,
`Shadow::new` with its `copied` page table and watch state), the
on-demand making paths (`make_buffer_unlocked`, `loose`'s window making), and
`memory.rs`'s card arenas for raw-address memory.

### 3. Refreshing before a submission

| Method | `Copies` calls | `InPlace` would |
|---|---|---|
| `refresh(shadow, list, address, len)` | `Shadow::refresh` (defers `Step::Refresh`) | nothing (keep the list holding the buffer) |

Call sites:

- `draw.rs:850`, `:1491`, `:1509`, `:1897`, `:2123`, `:2190`, `:4386`,
  `:4441`, `:4443`, `:4725`;
- `memory.rs:740`, `:752`, `:755`;
- `host/place.rs:219`, `:225`, `:274`;
- not routed by rule: `host/card_steps.rs:812`, `:1270`; `host/upcheck.rs`
  (start-up checks of the copy stack itself, all behind `Copies`).
- texture refreshes (`Staging::refresh`): `host.rs:8858`, `:8966`, `:8974`,
  `texture/ahead.rs:267`: under texture uploads (6).

Behind `Copies` only: `HostList::defer_refresh` (`host.rs:7421-7443`), the
`Step::Refresh` handling at submission (`host.rs:3309`, `:3347`, `:5996`,
`:6784`, `:7937`, `:8367`, `:8781`, `:8892`), `Shadow::update` /
`nothing_new` / the `copied` page table, write watch askings and guards
(`watch.rs`, `titlewrite.rs`, `faultbook.rs`, most of `safecopy.rs`), wide
refresh workers (`shadow::wide_*`), `host/send.rs` and `host/upcheck.rs`,
`descriptor.rs` `sync_heaps` buffer refreshes and `descriptor/host.rs`
buffer-refresh paths.

### 4. Declaring GPU writes

| Method | `Copies` calls | `InPlace` would |
|---|---|---|
| `gpu_writes(shadow, list, address, len)` | `Shadow::gpu_writes` | the texture event note, and with `host::late()` the flight declaration (what `gpu_writes` already does for a placed shadow) |

Call sites: `draw.rs:1901`, `:4732`; `memory.rs:741`; `host/place.rs:250`;
not routed by rule: `host/card_steps.rs:817`, `:1271`; `host/upcheck.rs`.

Behind `Copies` only: `HostList::defer_gpu_write` for copies, the
`Step::GpuWrite` snapshot (`Shadow::writing`), picked writes (`picked.rs`),
stale-under-flights (`Shadow::stale_under_writes`, `merge_under_writes`),
the flight-wait plans (`waits_in_place`, `host.rs:3015`, and the read checks around `host.rs:3231-3320`). What stays for
both: `take_in_place` (`host.rs:2981`, `:6142`), the declaration of in-place
writes to the flights.

### 5. Copy-back and landing (planned: `copy_back`)

`InPlace`: nothing; the card wrote title memory.

Call sites (all in the landing/relay threads, so they are reached only
through flights carrying copy plans): `host.rs:3875` (`land_back`),
`:3885` (`relay_merge`), `:4278`, `:4284`, `:4292`, `:4311`, `:4316`
(`copy_back_with` / `copy_back` / `copy_back_done`), `:5194`
(`card_merge_relay`), `:5272`, `:5476`, `:5493` (`card_merge`), `:11598`;
`shadow.rs:5328`.

Behind `Copies` only: `land.rs` (with `land/tests.rs`), the relay
(`shadow::relay`, `preparing`, `relay_fetched`, `host::relay`,
`host.rs:2584`, `host/signals.rs:212`, `:220`), the card compare plans,
`host/torn.rs`, the late-wait merge (`Host::settle`), the copy-back
half of `shadow.rs` (`copy_back*`, `relay_*`, `card_merge*`), `put_changed`,
`land_as_before`.

The boundary here is coarser than a method per site: under `InPlace`, a
flight carries no copy plan, so the landing thread is never started and
none of these sites run. The method to add is the decision
`flight_needs_landing(back, placed) -> bool` taken where the flight is
built (`host.rs:6142` onwards); the sites above stay inside `Copies`.

### 6. Texture uploads (planned: `texture_upload`)

`InPlace`: GPU untile only (`texture/untile.rs`), no staging.

Call sites: `crate::texture::upload` from `list.rs:966`, `:1129`, `:1165`,
`:1266`; `texture::upload_from` from `draw.rs:4760`; the `Step::Texture`
step (`host.rs:7828` pushed; `:3269`, `:7991`, `:8375`, `:8792` handled);
staging refreshes `host.rs:8858`, `:8966`, `:8974`, `texture/ahead.rs:267`;
the untile prelude `host.rs:7221` (`record_pending`).

Behind `Copies` only: `texture.rs` staging, CPU detile and hashing, the
staging half of `pool.rs`, texture guards past learning
(`texture/events.rs` CPU-written list).

Not routed now: `texture.rs` refresh is being changed elsewhere, and the
choice between staging and untile is made inside `texture.rs`
(`:807`, `:904`, `:1016`), per texture.

### 7. Readbacks (planned: `read_back`, `texture_back`)

`InPlace`: always on the card (`VICTORY_GPU_READBACK`, `VICTORY_GPU_TEXBACK`
behaviour without the switch).

Call sites: `list.rs:1274`, `:1275` (switch and `read_back_on_card`),
`list.rs:1323` (its in-place lookup, routed under (1));
texback: `host.rs:7079`, `:7084`, `:7097` (`texback_on_card`), `:7100`
(`texback::record`), `:4216` (`texback::land`), `host/diet.rs:812-841`.

Behind `Copies` only: `texback.rs` read-back buffers and CPU tiling after
the landing, read-backs landed by `land.rs`.

### 8. Fence values and end-of-pipe writes (planned: `eop_writes`)

`InPlace`: the card writes every bottom-of-pipe value
(`VICTORY_GPU_EOP_WRITES` behaviour), signals set at the host fence
(`VICTORY_SIGNAL_EARLY_INPLACE` behaviour), nothing waits on a landing.

Call sites: `host.rs:6151` (`diet::sending`), `host.rs:5324`, `:5816`
(`diet::landed`), `host/signals.rs:277`, `:294`, `:410`
(`early_in_place`, `may_tell`), `fence.rs:153` (`signals::early`),
`queue.rs:836`, `:846` and `host.rs:3530` (`Written::Carded`).

Behind `Copies` only: the landing's value stores, the heavy/landed marks
of `diet.rs` (`HEAVY`, `LANDED`), card steps and the fill-title wait
(`host/card_steps.rs`).

## Machinery behind `Copies`, by file

| File | What | Reached through |
|---|---|---|
| `shadow.rs` | host copies, `copied` tables, refresh, snapshots, copy-back, relay, card copies, windows' rooms | `place` (miss), `refresh`, `gpu_writes`, copy plans |
| `watch.rs`, `titlewrite.rs`, `decode.rs`, `faultbook.rs`, `safecopy.rs` | write watch, guards | `refresh` (copies), textures with CPU writers |
| `land.rs` | landing threads | flights with copy plans |
| `host.rs` relay, card plans, merges; `host/torn.rs` | relay, card compare | flights with copy plans |
| `host/card_steps.rs` | CPU steps on flight-written memory | `Step::Copy` / `Fill` behind flights |
| `host/send.rs`, `host/upcheck.rs` | card-side sends, start-up checks | `refresh` |
| `host/place.rs` | copies-in-place bookkeeping | `Step::Placed` |
| `picked.rs`, `port_journal.rs` | picked writes, port 7 journal | `gpu_writes`, waits |
| `memory.rs` arenas | raw-address memory copies | `refresh`, `gpu_writes` |
| `texture.rs` staging, `pool.rs` staging half | CPU detile, staging | `texture_upload` |
| `texback.rs` CPU half | read-back + CPU tile | `texture_back` |

## Order of work

1. This doc.
2. The trait with `Copies`, routing the ownership questions (1).
3. Mechanical routing: `place` (2), `refresh` (3), `gpu_writes` (4) outside
   the files being changed elsewhere.
4. Needs a build between each: `flight_needs_landing` (5), `read_back` and
   `texture_back` (7), `eop_writes` (8), `texture_upload` (6). These move
   decisions, not just calls, and touch `host.rs` submission code.
5. `InPlace` as a second `impl`, chosen at start-up only when
   `VICTORY_INPLACE_ALL=1` and the gauge says nothing is copied, with a
   counted fallback to `Copies`.

## Status

Steps 1-3 done (code not yet built; the trait is `title_memory.rs`).
Line numbers in this section are those after step 3.

**Routed through `backend()`** (each a one-line call into what answered
before; no change in behaviour):

| Method | Sites |
|---|---|
| `any_in_place` | `host/lead.rs:120`, `:129`, `:247`; `host/lead/ring.rs:269`; `texture/untile.rs:562` |
| `is_in_place` | `draw.rs:3959`; `host/place.rs:192`, `:205`; `host/diet.rs:536`, `:537` |
| `in_place_at` | `list.rs:1323`; `host/diet.rs:355`, `:841` |
| `card_range` | `texture/untile.rs:565` |
| `place` | `shadow.rs:5829` (`make_buffer`), `:6338` (`make_window`) |
| `refresh` | `draw.rs:850`, `:1491`, `:1509`, `:1897`, `:2123`, `:2190`, `:4386`, `:4442`, `:4444`, `:4726`; `memory.rs:740`, `:752`, `:755`; `host/place.rs:219`, `:225`, `:274` |
| `gpu_writes` | `draw.rs:1901`, `:4733`; `memory.rs:741`; `host/place.rs:250` |

After this, `inplace::any()` and `reach::card_range` have no caller but the
backend.

**Left, and why:**

- *Avoided (being changed elsewhere):* `host/card_steps.rs:410` (`in_place`),
  `:812`/`:1270` (`refresh`), `:817`/`:1271` (`gpu_writes`);
  `descriptor.rs` `sync_heaps` buffer refreshes; `texture.rs` refresh and
  the staging/untile choice (`texture.rs:807`, `:904`, `:1016`);
  `list/thin.rs`; `framegen/`; the `lookup` / `loose` bodies in
  `shadow.rs`.
- *Behind `Copies` by design, not routed:* `host/upcheck.rs` (start-up
  checks of the copy stack: `refresh`/`gpu_writes` at `:769`-`:1274`), and
  the `Shadow::in_place()` tests inside the flight machinery
  (`host.rs:2983`, `:2986`, `:3033`, `:3310`, `:3425`, `:3821`, `:4258`,
  `:4290`, `:5249`, `:7973`, `:8790`, `:8897`), and `host/diet.rs:193`
  (inside `in_place_at` itself).
- *Needs a build between steps (decisions move, not just calls):*
  - (5) `flight_needs_landing`: where a flight is built (`host.rs:6142`,
    `take_in_place`, then the copy plans) so that under `InPlace` no
    landing or relay work exists. Sites it then makes unreachable:
    `host.rs:3875`, `:3885`, `:4278`-`:4316`, `:5194`, `:5272`, `:5476`,
    `:5493`, `:11598`; `shadow.rs:5328`.
  - (6) `texture_upload`: `list.rs:966`, `:1129`, `:1165`, `:1266`;
    `draw.rs:4760`; `Step::Texture` (`host.rs:7828`, `:3269`, `:7991`,
    `:8375`, `:8792`); staging refreshes `host.rs:8858`, `:8966`, `:8974`,
    `texture/ahead.rs:267`; `host.rs:7221`. Waits for the `texture.rs`
    refresh work to land.
  - (7) `read_back` / `texture_back`: `list.rs:1274`-`:1275`;
    `host.rs:7079`-`:7100`, `:4216`.
  - (8) `eop_writes`: `host.rs:6151` (`diet::sending`), `:5324`, `:5816`
    (`diet::landed`); `host/signals.rs:277`, `:294`, `:410`;
    `fence.rs:153`; `Written::Carded` at `queue.rs:836`, `:846`,
    `host.rs:3530`.
- *Not started:* the `InPlace` impl and its choice at start-up.

**Risks of what was done:**

- Dynamic dispatch on every refresh / declaration call (one indirect call;
  `backend()` returns a `&'static`). Expected noise-level; check in the next
  A/B if a draw-heavy scene moves.
- `make_buffer` now computes `big` before asking port 1, as before, but
  passes it into the backend: the order port 1 first, then the rest only
  when `!big`, is kept by `Copies::place`.
- Not compiled: types were checked by hand (`&Arc<Shadow>` at every site,
  no needless borrows where the binding is already a reference;
  `untile.rs` drops the now unused `reach` module import).
