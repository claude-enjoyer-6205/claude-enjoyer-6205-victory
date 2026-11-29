# Credits

This fork is a tree of other people's work with more on top. Almost all of
the runtime is upstream VIctory's and the base forks'. Where a change was
taken from another fork, the comment at the code names the fork and, where
known, the commit or pull request. This file collects those names.

If your work is here and not named, or named wrongly, please open an issue.

## Upstream

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its
  contributors: the loader, the runtime services, the Direct3D 12 back end
  and the shader recompiler. GPL-3.0-or-later, as is this fork. Many fixes
  here arrived as upstream pull requests by their authors, among them
  tedin7, Maraco91, TG0000, Dufftwt, marquezinii, FIocker, AndyLatimer,
  Quat3rnion, raffclar, r4tedx, ifBars, LouisRiverstone, Yaekai and lordon1a.

## The forks this tree is built on

- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**: the
  world rendering work most later forks start from, and the pull requests it
  carries (among them Flyander's mirrored descriptor records and AscilCH's).
- **[avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX)**:
  list calls recorded and translated by threads of the runtime, joined
  submissions, the relay and landing threads, card-side steps, frame record
  and replay, and the notes in [docs/findings.md](docs/findings.md).
- **[codec-d/cool_fox](https://github.com/codec-d/cool_fox)**: the base this
  release was developed on, with its residency work and Windows launcher.
- **[readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound)**:
  soft views, write-combined memory left on the card, the title's frame-rate
  patch, queue marks and batches, the Series X upscaler path, and many
  smaller ports.
- **[zocram4cc/victory-linux-perf](https://github.com/zocram4cc/victory-linux-perf)**:
  the Linux fork whose rounds of ports and fixes were merged here (pipeline
  library under vkd3d-proton, Wine's reservations, raw typed loads, large
  worker stacks, and the correctness batches it gathered from others).

## Ported work, by author

- **Belobug / beloooo** ([VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)),
  with romainhedouin: the ambient light idea, where it is applied and the
  crease shade; pipeline workers; the title frame-rate patch; pooled
  textures; lock changes on the table of views.
- **[DexNom/VIctory](https://github.com/DexNom/VIctory)**: ray-tracing and
  structure-builder fixes (thread dimensions, empty children, missing
  pages), cube gradients, sparse textures, joined memory ranges, the Series
  X FidelityFX path.
- **[edsuuu/VI-BR-PORT](https://github.com/edsuuu/VI-BR-PORT)**: the
  ray-tracing node test that always misses (`VICTORY_RT_MISS`).
- **[maren-halv/VIctory-DXR](https://github.com/maren-halv/VIctory-DXR)** and
  **kroeeee**: refreshes left to the submission, write-watched graphics
  blocks.
- **[Viva-La-Vice/VIctory-Sh1t-GPU-NVIDIA](https://github.com/Viva-La-Vice/VIctory-Sh1t-GPU-NVIDIA)**:
  the staged-texture shortcut of the texture pass, host-written textures
  out of the queue.
- **Project Neptune VI** ([zm0kiemedia/Neptune_VI](https://github.com/zm0kiemedia/Neptune_VI)),
  v1.0.2: wide sends, short safe copies, kept buffer views, merge-once,
  wide help, the bounded wait for dynamic descriptor slots.
- **[myokex/victory-amd](https://github.com/myokex/victory-amd)**: the guard
  over every view of a page (adapting work by Spexivus, joroyt and
  tightfall), first-mip handling of placed textures, and Joshua Odom's reads
  into title memory.
- **Scarlett / Scarlight** ([pablogonz12/Scarlight](https://github.com/pablogonz12/Scarlight)),
  by way of [YukiRyuu/RYUKI-7900XT](https://github.com/YukiRyuu/RYUKI-7900XT):
  picture fixes in the shader translator (early depth, 16-bit depth bits,
  the NaN guard, strict spills, the legacy multiply's denormals).
- **[rorodev6/victory-amd-megafork](https://github.com/rorodev6/victory-amd-megafork)**:
  pipeline jobs that complete when a worker fails, and other gathered fixes.
- **[gleaf-6](https://github.com/gleaf-6/VIctory-7900XTX-)**: runs of
  contiguous pages mapped with one view.
- **[FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY)**:
  changes carried by the base forks.
- **Geckomacabre** and **cxy0072019-sketch**: shader-written textures read
  back into title memory (boats float).
- **Trexies** (the Whiplash fork) and **bonaza** (the breakwater fork): the
  floor-reflection patch and the reflection holds built after it.
- **Ahyildiz**: the magenta filter of the ambient stand-in.
- **trustno1**: raw views kept inside their buffers; the texture a placed
  view is read from held while it is copied.
- **Legendary**: views placed over textures the host copied into.
- **Vice-Tay**: a host-written texture's view copied after an upload in the
  same list.
- **DoubleGhosty**: typed unordered views only in formats the host can store
  to; textures read as zeros looked at again sooner.
- **Beqren**, **Kayotic1337**, **Oğuz Akın**, **ryuki**, **Yoshi-233**,
  **TinkerBell-90**, **Giovanni**:
  fixes carried in by the merged rounds.

## Ported for v2.0

- **[lobomfz/VIctory-xmem](https://github.com/lobomfz/VIctory-xmem)**:
  driver-mapped unified memory, which is the largest gain of v2.0: the
  module `um.rs` and its hooks, and the RADV patch in
  `tools/linux/patches/mesa-unified.patch` (its origin and licence are in
  the note at its top). Also the host's allocation info kept per texture
  description, and the texture pool switches that stay off.
- **dfmbrollins** (a Linux fork): the SSE2 `memcmp` used under Wine (there
  after DoubleGhosty), and the fat-LTO build profile.
- **LibsMQG** (the libsmqg-hle fork): threads sorted by last-level cache
  (`VICTORY_CCD`), itself from a patch motioncsgo posted to
  avatarmanz/VIctory-7900XTX.
- **[nyoothing/VIctory](https://github.com/nyoothing/VIctory)**: legacy
  multiplies written plain (`VICTORY_LEGACY_MUL_PLAIN`).
- **[Op-lite/victory-scarlett](https://github.com/Op-lite/victory-scarlett)**:
  the picture fixes of v2.0 (the depth plane's pass before the next draw,
  aliased-texture views checked again, slots made due again, small packed
  textures, the 64 KiB layouts, static-sampler pipelines kept out of the
  library).
- **[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)**,
  by way of Op-lite and ryuki: the placed-view shapes leak fix.
- **kroeeee**: DirectStorage's decoded results kept, the address hasher
  on more hashed sets, and placed textures found by hash (off).
- **vibr** (the fork mirrored under that name): XMem physical page numbers
  kept within the title's 21 bits, the larger unspill table (there from
  Vice-Tay), the XAsync cancel lifetime fixes, and early depth by name
  (`VICTORY_EARLY_DEPTH=named|rule`).
- **[zocram4cc/victory-linux-perf](https://github.com/zocram4cc/victory-linux-perf)**:
  `VICTORY_LATE_WAIT=default` as the default, and the measurement stores
  beside guards were turned on after.
- **[crossducking/RAZDA4A-XEN](https://github.com/crossducking/RAZDA4A-XEN)**:
  the texture stand-in's alpha (foliage), the lock-free landing index, the
  AVX2 merge, and the ports of upstream issues #2234 and #2844; its speed
  switches were measured as nothing here and stay off.

## Read and compared against

No code of these is in this release, or none that could be traced to them;
they were read to learn how the same title behaves elsewhere.

- **[XCL](https://github.com/ivall/xcl)** by ivall and contributors
  (GPL-2.0-only): another layer for the same title. Its notes settled the
  meaning of `Wait32BitValueX`'s mask, written anew here.
- **[ToLIManl/VIctory-Hydra](https://github.com/ToLIManl/VIctory-Hydra)**.
- The public victory-proton launcher (LGPL): the wineserver patch described
  in [docs/linux-proton.md](docs/linux-proton.md). It is not included.

## Libraries and formats

- AMD FidelityFX SDK (FSR upscaling and frame generation). The DLLs are not
  included; you supply them.
- XMA2 decoding tables converted from FFmpeg's `libavcodec`
  (LGPL-2.1-or-later), as named in the source file.
- The one binary file in the repository and its licence are described in
  [docs/asset-policy.md](docs/asset-policy.md).

## Tools

This fork's changes were written with [Claude Code](https://claude.com/claude-code).
