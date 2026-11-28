# Checking FSR without the title

`victory.exe upscaler-check` tries AMD's FidelityFX libraries on this PC
without starting the title: whether they are there and load, whether the
FSR upscaler runs on the card, and whether frame generation makes and
presents frames. Code: `crates/victory-gpu/src/fsrcheck.rs`, on the same
loader (`ffx.rs`), presenter (`host.rs`) and frame generation
(`framegen.rs`, `framegen/direct.rs`) a game run uses.

## What it does

| command | what is checked |
|---|---|
| `upscaler-check` | the folder (`VICTORY_FSR_DIR`, else `fsr` next to `victory.exe`), which of `amd_fidelityfx_loader_dx12.dll`, `amd_fidelityfx_upscaler_dx12.dll` and `amd_fidelityfx_framegeneration_dx12.dll` are in it, whether the loader loads; under Wine, `FSR4_UPGRADE` |
| `--device` | also: the host D3D12 device made (adapter named), the upscaler versions the library offers on it, the library's first choice made and run three times on stand-in textures (grey colour, flat depth, no motion) with the card's time and the time until done for each run, the output's middle read back (still grey?), and a frame-generation context made and let go |
| `--present` | also (implies `--device`): a window of the output's size and three seconds of stand-in frames at 30 a second (a white bar moving over grey), each upscaled and then presented through the runtime's presenter with our direct frame generation (`frame_gen_mode` `direct`); it says how many of the title's frames and made frames were presented, how many made frames were dropped, and the card's milliseconds per made frame and per upscaling |
| `--fg-swapchain` | as `--present` (implied), with AMD's frame-generation swap chain presenting instead (`frame_gen_mode` `swapchain`); it says how many frames the swap chain had made |
| `--output <w>x<h>` | the upscaled size and the window's (1920x1080 by default); frames are rendered at two thirds of it |

The first run builds the upscaler's pipelines and is slow; the second and
third are the cost per frame. The process exits with an error when
something asked for did not work. The log (stderr) has the library's own
messages and, with `--present`, the presenter's and frame generation's
lines.

With `--present` the check sets `VICTORY_UPSCALER=fsr4`,
`VICTORY_FRAME_GENERATION=2x` and `VICTORY_FRAME_GEN_MODE` for itself; the
settings file is not read, and the other frame-generation switches
(`VICTORY_FRAME_GEN_ASYNC`, `VICTORY_FRAME_GEN_PACING`, `VICTORY_VSYNC`,
...) are taken from the environment, so they can be tried here too.

## Under Wine or Proton

`victory.exe` is a Windows program: run it with the environment of a game
run, through the same Proton and prefix:

- `VICTORY_FSR_DIR` as a Windows path (`Z:\...\fsr`), or the libraries in
  `fsr` next to `victory.exe`;
- `FSR4_UPGRADE=1` for FSR 4 on an integrated Radeon (GE-Proton 11);
  without it the library offers FSR 3.1 there, which the check says;
- the program's output goes to the console it was started from; with a
  launcher that does not pass it on, start it through `cmd.exe /c` and
  redirect it to a file (as a launcher does for a game run).

A launcher that can run other `victory.exe` commands in the game's
environment (as it does for translating shaders ahead) can run this one the
same way, for example `upscaler-check --present` in place of `shaders`.

Under Proton AMD's frame-generation swap chain has shown a black window in
the game (`framegen.rs`); `--fg-swapchain` tells whether it presents at
all, away from the title.
