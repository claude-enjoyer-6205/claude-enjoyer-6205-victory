# Victory Launcher by Claude Enjoyer

`apps/launcher`, binary `victory-launcher`: one program for Windows and Linux
(SteamOS too) that

1. detects the machine (processor, memory, graphics card and its
   generation, the Vulkan driver and its version, system, screen, Proton,
   the patched RADV, AMD's FidelityFX libraries), says whether it is
   supported, and which way title memory will go (unified memory or
   copies);
2. recommends settings: a preset and a few overrides, each with one line on
   why; everything can be changed before launching;
3. writes them into `settings.cfg` with the runtime's own settings code
   (`crates/victory-settings`), so every setting and preset the runtime knows
   shows up by itself, new ones included;
4. remembers where the dump, `victory.exe` and the source tree are
   (`launcher.toml`, beside `settings.cfg`);
5. builds `victory.exe` from source on request, and translates its shaders
   ahead ("Warm shaders");
6. starts the runtime (natively on Windows, through Proton with
   `tools/linux/play.sh` on Linux), shows its log and exit status, and starts
   it again when it asks to (auto restart);
7. has diagnostics runs and a "Copy for sharing" report with personal paths
   taken out;
8. updates itself from the public GitHub releases (see [Updates](#updates)).

Its window has a sidebar (Play, Settings, System, Build, Logs, About) and a
Steam Deck mode: larger and driven by a controller.

## Building it

```sh
cargo build --release -p launcher                                        # Linux
cargo xwin build --release -p launcher --target x86_64-pc-windows-msvc   # Windows, from Linux
cargo build --release -p launcher                                        # Windows, on Windows
```

It needs Rust 1.95 or newer (the tree pins 1.98.1). On Linux the window uses
X11 or Wayland and OpenGL, loaded at run time; controllers need libudev
(present on every desktop system). Dependencies: eframe/egui (the window,
MIT/Apache-2.0), gilrs (controllers, MIT/Apache-2.0), the updater's ureq
with rustls (HTTPS without OpenSSL), serde_json, sha2, semver, flate2, tar and
zip (listed with their licences in CREDITS.md), plus the tree's own clap,
serde, toml and anyhow.

## Using it

Put `victory-launcher` (or `victory-launcher.exe`) next to `victory.exe`, or
run it from the source tree; it looks for `victory.exe`, the dump (a folder
holding `game_scarlett_master.exe`, beside it or one level down) and the
source tree there first. What it cannot find, the System page asks for once
and `launcher.toml` remembers.

| Where | Windows | Linux / SteamOS |
|---|---|---|
| `settings.cfg`, `launcher.toml` | `%LOCALAPPDATA%\victory\data` (the runtime's default) | `$XDG_DATA_HOME/victory/data` (play.sh's) |
| Logs | `%LOCALAPPDATA%\victory\logs` | `$XDG_DATA_HOME/victory/logs` |

### Without a window

```sh
victory-launcher --auto --dry-run     # print what was detected, chosen and would run; change nothing
victory-launcher --auto               # write the settings, start the game, restart it when asked
victory-launcher --auto --force       # start even on a machine it calls not supported
victory-launcher --auto --no-launch   # only write the settings
victory-launcher --auto --keep-settings          # only launch
victory-launcher --auto --warm                   # translate the shaders ahead
victory-launcher --auto --diag crash|profile|pacing|verbose
victory-launcher --game <dump folder> --exe <victory.exe>   # remembered in launcher.toml
victory-launcher --report             # the Copy for sharing report of the last run, to stdout
victory-launcher --toolchain          # the build toolchain, and what Install toolchain would do
victory-launcher --install-toolchain  # install what is missing, without a window
victory-launcher --check-update       # is there a newer launcher? (--beta: prereleases too)
victory-launcher --update             # download, verify and install it in place (no restart)
victory-launcher --rollback-update    # put the launcher from before the last update back
victory-launcher --auto --safe-mode   # after a crash: lighter settings (see Low-spec safety)
victory-launcher --auto --force       # start even below the minimum or with a failed dump check
victory-launcher --check-dump         # the dump's entry files; after a first good run, every file against what was noted then
victory-launcher --check-dump --full  # ... and every byte read, SHA-256 kept
victory-launcher --safety-rules       # the safety rules and the minimum, as Markdown
```

Window options: `--deck` / `--no-deck`, `--fullscreen`, `--page settings`
(or play, system, build, logs, about), `--data-dir <dir>`.
`--sample deck|strix-halo|x3d-9070|r9700|rx580|rx6600-16gb|rx6500-12gb|laptop` (hidden) pretends to be one of the
test machines, to see the rules' choices.

## What is supported

The rules live in `apps/launcher/src/support.rs`. The Detected list (the
System page, `--auto`, and the Copy for sharing report) has a `Support`
line, and a `Note` line for each thing worth knowing:

| Machine | Says | Does |
|---|---|---|
| AMD RDNA 2 or newer (RX 6000, 7000, 9000, Steam Deck, Ryzen 6000+ graphics) | `supported` | starts |
| AMD before RDNA 2 (RX 5000, RX 500/400, Vega, Ryzen 2000 to 5000 graphics) | `NOT SUPPORTED: ... older than RDNA ...: the game's geometry needs mesh shaders` | the window shows it in red on the Play page (Play still starts it); `--auto` does not start without `--force` |
| Linux: the Vulkan driver lists no `VK_EXT_mesh_shader`, or (where it cannot be asked) Mesa is older than the first with mesh shaders for the card: 23.0 on RDNA 2, 23.1 on RDNA 3, 25.0 on RDNA 4 | `NOT SUPPORTED: ... update Mesa` | the same |
| An AMD card it does not know; NVIDIA; Intel | `untested: ...` | starts |

The generation comes from the card's PCI id, else from its name (RADV's
chip name, `NAVI48`, `GFX1201`, or the sold name). On Linux the driver's
own word goes first: `vulkaninfo --summary` for the driver and its
version, `vulkaninfo` for mesh shaders. Without `vulkaninfo` (the
`vulkan-tools` package) the table alone decides.

Notes (they never stop a run): Mesa older than 26.1 (vkd3d-proton's
recommendation; 26.2 and 26.3 are what was tested), a Vulkan driver that is not RADV, less than 16 GB of
memory (less than 24 GB on an APU), a discrete card with less than 6 GB,
umu-run or the FidelityFX libraries missing.

`Unified memory` says which way title memory goes for the setting as it
is, with the reason: `driver-mapped (patched RADV)`, `page pool in place
(uma shim)` or `off (title memory is copied)`. Only an AMD APU on Linux
ever gets one of the first two ([linux-proton.md](linux-proton.md)). With
an APU's graphics beside a discrete Radeon, the game is sent to the
discrete card (`MESA_VK_DEVICE_SELECT`), unless you set that or
`DRI_PRIME` yourself.

## The recommendation

The rules live in `apps/launcher/src/recommend.rs`. They come from what was
measured on the runtime:

- Frames are CPU-bound by translation: more and faster cores help most. The
  tier comes from a speed index, `sqrt(cores, at most 16) x boost GHz`
  (on Linux the lower of the hardware's top clock and the system's current
  limit, so a power cap or a Deck-like setup counts as what it is; only the
  cores that are online count), x1.5
  for an X3D-sized L3 (64 MB or more). Strix Halo (16 cores at 5.1 GHz) is
  20.4 and renders the test scene in ~44 ms (39.5 ms with the patched RADV);
  other machines are scaled from that.
- `level_of_detail` 0.3 saves ~4 ms a frame, 0.5 ~2 ms.
- Unified memory helps a lot on AMD APUs, but only under Linux with the
  patched RADV. Everywhere else title memory is copied.
- On a discrete card those copies cross the bus. On the one measured
  (Radeon AI PRO R9700 with a Ryzen 7 9800X3D, stock Mesa 26.2) a frame
  took ~50 ms, about 22 of them reading back what shaders wrote and 9 on
  the card: the card is not the limit, and a faster one would not help.
- Frame generation doubles the frames shown and adds latency: it is worth it
  from ~25 rendered frames a second.

| Rule | When | Sets |
|---|---|---|
| Steam Deck | detected Deck | the **Steam Deck profile** (below), whole; the rules after this line do not apply |
| Tier: weak | 4 cores or fewer, or speed index under 9 | `preset = ultra_perf` (else `performance` where that preset does not exist yet), `level_of_detail = 0.30` |
| Tier: mid | speed index 9 to 17 | `preset = performance` |
| Tier: strong | speed index 17 or more | `preset = balanced` |
| Render size | screen 800 lines or fewer (the Deck's 1280x800) | `render_resolution = 1280x720`, upscaled to the panel |
| | weak tier | `render_resolution = 1280x720` |
| | otherwise | `render_resolution = 1920x1080` (the tested size; nothing above it is recommended, since copies and not the card are a discrete card's limit) |
| Upscaler | always | `upscale_mode = performance` (the Series S path, the tested one) |
| | RDNA 4, RDNA 3.5 | `upscaler = fsr4` |
| | RDNA 2, RDNA 3, other vendors | `upscaler = fsr3.1` (FSR 4 is made for RDNA 4; AMD's library falls back to 3.1 by itself where it does not offer FSR 4) |
| Unified memory | AMD APU on Linux | `unified_memory = auto`: driver-mapped when the patched RADV is built, copies otherwise; the why line says which |
| | otherwise (discrete card, other vendors, Windows) | `unified_memory = off` |
| Frame generation | expected rendered rate 25 fps or more, below the screen's refresh rate, FidelityFX libraries present | `frame_generation = 2x` |
| | otherwise | `frame_generation = none` |
| | frame generation on and a screen of 900 lines or fewer | `frame_gen_resolution = 720p` / `900p` |

The expected frame time is the reference scaled by the speed index, times a
preset factor (balanced 1.0, performance 0.95, ultra_perf 0.9), less the level
of detail's saving, less 4.5 ms for driver-mapped unified memory, times 1.25
on a discrete card (the one measured: ~50 ms where the processor alone
would give 40). `3x` and `4x` frame generation are never recommended by
the rules: they are new, and `2x` is what the rule's 25 frames a second
were found with. It is a rough guide, not a measurement: the launcher says so,
and the Settings page lets you change anything.

A preset is applied first and the overrides after it, as the in-game menu
would: an override that differs from the preset's value makes the preset
`custom`, and the file then lists every value, so nothing changes silently.

## Low-spec safety

So the game does not crash on a weaker or unusual machine: what the machine
has is detected, the rules below change the recommendation where it would
run out of memory or into a path known to fail, the game is not started
below a hard minimum without asking, a crash is recognised and Safe mode
offered at the next start, and the dump is checked before playing.
`apps/launcher/src/safety.rs`, `recovery.rs`, `dumpcheck.rs`.

### What is detected

On Linux and Windows: memory installed and free, swap (Linux; zram counts)
or the page file beyond memory (Windows); the card's name, generation, its
own memory, the budget the game may use of it (Windows: DXGI's budget;
Linux: its memory less what is in use), system memory it can map (GTT /
shared), Resizable BAR (Linux: all of the card's memory CPU-visible), the
Vulkan version and driver (Linux, `vulkaninfo`: Mesa version, mesh
shaders); CPU model, cores and threads; free room where the dump, the shader
cache and the data folder are; the Proton builds (newest GE-Proton named)
and umu-run; the screens. All on the System page and in `--auto`'s output.

### The rules

Applied on top of the recommendation, in this order. Each change shows in
the recommendation with its reason ("safety (rule): ..."), and the Play
page lists the rules that apply with a tick box each: unticked, a rule does
nothing (launcher.toml `safety_off = ["rule", ...]`). Anything can still be
changed on the Settings page. Switches (`VICTORY_*=` at launch) go into the
game's environment at each start unless the environment has them already.
The Steam Deck profile is kept as measured: rules that change settings pass
over it. Memory sizes are the installed ones (the system reports ~1 GB
less; an APU's carve-out for its graphics counts as memory).

| Rule | When | Does | Why |
|---|---|---|---|
| `never-max-quality` | always (a guard) | `preset max_quality -> balanced` | max_quality left the menu (the title stopped at its start in 2 of 5 tries): never picked by the launcher; choose it yourself on Settings |
| `never-series-x-fg4x` | always (a guard) | `with upscale_mode = quality: frame_generation 3x/4x -> 2x` | the Series X path with 3x/4x frame generation is suspected of taking a machine down: never picked by the launcher |
| `fsr4-where-offered` | card without FSR 4 (not RDNA 4 / 3.5) | `upscaler fsr4 -> fsr3.1` | FSR 4 is made for RDNA 4 (and ran on RDNA 3.5); elsewhere AMD's library has FSR 3.1 |
| `discrete-no-unified-memory` | discrete card | `unified_memory = off` | a discrete card has memory of its own: unified memory is for APUs (forced on, an R9700 took 460 ms a frame) |
| `small-vram-no-bar-windows` | discrete card with <= 8 GB | `VICTORY_WINDOWS_BAR_MB=0 at launch` | <= 8 GB of card memory: no windows in card memory the CPU maps (with them an 8 GB card ran out of card memory, KLBF #277) |
| `small-vram-textures` | discrete card with <= 8 GB | `game_texture_quality = low`, `game_texture_streaming_quality = medium`, `texture_stage_mb = 128` | <= 8 GB of card memory: lower textures, less eager streaming and half the texture bytes a frame keep card memory from running out |
| `apu-small-shared-bar` | APU with < 32 GB of memory | `VICTORY_WINDOWS_BAR_MB=0 at launch` | APU with < 32 GB shared between CPU and graphics: 6 GB of windows mapped for the card would leave the title too little |
| `low-memory` | < 24 GB of memory (< 32 GB on an APU) | `preset max_perf or lighter`, and a warning | < 24 GB of memory (< 32 GB on an APU, whose graphics share it): the lightest graphics keep the title's memory down |
| `very-low-memory` | < 20 GB of memory (< 24 GB on an APU) | `preset max_fps or lighter`, `frame_generation = none` | 16 GB-class memory: max_fps, and no frame generation (its frames and AMD's context take memory too) |
| `little-swap` | < 8 GB swap with < 32 GB memory | `warning only` | < 8 GB of swap with < 32 GB of memory: add swap or zram (8 GB or more) so a peak does not end the game |
| `little-free-memory` | < 10 GB of memory free now | `warning only` | < 10 GB of memory free right now: close what you can (browsers, other games) before playing |
| `few-threads` | <= 8 CPU threads | `runtime_nice = 19` | <= 8 CPU threads: our threads yield to the game's so its sound keeps up (what runtime_nice auto does; written so it shows) |
| `low-disk-cache` | < 5 GB free for the shader cache | `warning only` | < 5 GB free where the shader cache is: translated shaders may not be kept and the drive may fill |

| Minimum | Needs |
|---|---|
| `memory` | 16 GB of memory |
| `card-memory` | 6 GB of card memory (discrete cards) |
| `card` | an AMD card of RDNA 2 or newer with mesh shaders |
| `vulkan` | Vulkan 1.3 (Linux) |

The launcher never picks `max_quality` or the Series X path with 3x/4x frame
generation by itself; when the settings file has them, the Play page says
what is known about them (as for FSR 4 on a card it is not made for).

### The hard minimum

Below any line of the second table the Play page shows **Below the minimum
for this game** with the reasons; Play then asks **Start anyway?** first
(`--auto` exits with code 2 unless `--force`).

### After a crash: Safe mode

When a run ends, its log is judged: **crashed** (an unhandled exception, a
lost device, a panic, or the title's own crash reporter, Breakpad; the
wrapper's exit code may be 0), **did not reach the world** (no frame with
more than 3000 draws, and an error code or an end within 45 s), **stopped**
(the Stop button) or fine. launcher.toml keeps it (`[last_run]`).

After a crash or a run that never reached the world, the Play page shows
what happened and the log's key line: the runtime's **game files damaged
or incomplete** line first (the title crashes a moment after it, so its
notice on the screen is never seen), else the crash line, else the last
error. It offers **Play in Safe mode**: every setting at its default, then
preset `max_perf`, no frame generation, no unified memory, FSR 3.1, and
`VICTORY_WINDOWS_BAR_MB=0`. The settings file is kept first as
`settings.cfg.before-safe-mode`. **Play as set** and **Dismiss** put the
offer away. `--auto` prints the same and takes `--safe-mode`.

### The dump check

Nothing about the game's files comes with the launcher: no list of their
names, sizes or checksums. What it goes by is made on your computer, from
your own dump:

- Before the game has run well here once, only the two files the runtime
  is started with by name are looked at (`game_scarlett_master.exe` and
  `shaders.rpf`): there, and not empty.
- The first run that reaches the world and ends without a crash **notes
  the names and sizes of your dump's files** in your data folder
  (`dump-manifest.local.txt`; it stays there). From then on, before every
  start (a moment's work): every noted file there, at its size, and on
  Linux not sparse (a file with holes reads zeros where its data should
  be: an unfinished copy or download, which the runtime's damaged-files
  message does not catch).
- After a crash the Play page shows the runtime's **game files damaged or
  incomplete** line, which names the file and the place (above).

A missing, empty, cut-short or sparse file shows **Game files damaged or
incomplete** and Play asks first (`--auto` exits with code 3 unless
`--force`). A file that grew is reported as "another game version?", not
as damage; delete `dump-manifest.local.txt` after updating your dump and
the next good run notes it afresh. A dump in another folder is not judged
by this one's note.

The System page's **Game files** card (or `--check-dump --full`) also reads
every byte with a progress bar: a disk error shows, and a SHA-256 of each
file is kept in the data folder (`dump-sha256.txt`); a later full check
names files whose bytes changed since. Before anything was noted it reads
the dump as it is. (Only your own earlier check is compared; no sums of
the game's files exist anywhere but in your data folder.)

## Profiles

A profile is a whole set of settings measured on a machine, applied as it is:
the preset goes to `custom`, every listed setting gets its value and every
other setting its default, all through `victory_settings` (a value this build
does not take is reported, never written). Defined in
`apps/launcher/src/profiles.rs`; applied from the Settings page (**Apply ...
profile**) or with `--auto --profile <id>`.

| Profile | Id | Used | Measured |
|---|---|---|---|
| Steam Deck | `steam-deck` | automatically on a detected Deck | in a Steam Deck simulation (4 cores / 8 threads at 3.0 GHz, GPU at 1.6 GHz, a 12 GB memory cap, 1280x720): ~13.9 fps standing (an earlier version of the profile: 77 ms median), ~7-9 fps driving, peak memory 8.9 of 12 GB, no swap; more shown with frame generation |

The Steam Deck profile: render and display mode 1280x720, render scale 0.75,
FSR 3.1 (sharpness 0.25; about 1 ms cheaper than FSR 4), `level_of_detail = 0.15`,
frame generation `2x`, **ray tracing off** (13.9 fps against
11-13 with it; **the night sky is black with ray tracing off**), ray tracing
quality low, the small performance overlay (`perf_graph = on`),
`unified_memory = auto` (on a Deck it engages only with the patched RADV),
and the title's own graphics lowered: texture LOD 0.25, mip bias 3.0, no
motion blur, screen or particle shadows, tree tessellation or sharpening; VRS
on; sun, local and grass shadows, volumetric light and its march, and trees
low.

## Steam Deck mode

On automatically on a Deck (DMI product `Jupiter` or `Galileo`, or SteamOS on
a 1280x800 Van Gogh), or with `--deck`, or the System page's switch. The
window is 1280x800 (fullscreen on a Deck), with larger text, and the
controller drives it:

| Control | Does |
|---|---|
| D-pad, left stick | move the focus (shown by a violet ring) |
| A | press |
| B | back to Play |
| LB / RB | previous / next page |
| Start | play |

### Adding it to Steam (Linux and SteamOS)

1. Put the launcher somewhere it stays, for example `~/Applications/victory/`,
   next to `victory.exe`.
2. Run it once and press **System > Install desktop entry**. It writes
   `~/.local/share/applications/victory-launcher.desktop` (from
   `apps/launcher/dist/victory-launcher.desktop`) pointing at this launcher.
3. In Steam (desktop mode on the Deck): **Games > Add a Non-Steam Game to My
   Library**, tick **Victory Launcher**, **Add Selected Programs**.
4. Optional: in the shortcut's properties add launch options `--deck` (or
   `--auto` to skip the window).
5. Do **not** set a compatibility tool on the launcher's shortcut: it is a
   Linux program and starts Proton itself.

On Windows add `victory-launcher.exe` the same way.

## Launching

- **Windows**: `victory.exe run <dump>\game_scarlett_master.exe --execute
  --console series-s|series-x [-- -skipToIIS]`, with `Play-VIctory.cmd`'s
  defaults (each only if not set already, and named in
  `VICTORY_SETTINGS_DEFAULTED` so `settings.cfg` still decides),
  `VICTORY_GAME_DIR`, `VICTORY_DATA_DIR`, `VICTORY_LOG=info`, the console from
  `upscale_mode`, the intro skip from `skip_intro`. Output goes to
  `logs\victory.log`.
- **Linux / SteamOS**: `tools/linux/play.sh <dump>` with `VICTORY_EXE` set
  (so play.sh never rebuilds), `VICTORY_GPU_KIND` (what the card is) and,
  where found, `VICTORY_RADV_ICD`. play.sh
  reads `unified_memory`, `skip_intro` and `upscale_mode` itself. The
  launcher uses the source tree's play.sh, or one beside it, else writes its
  built-in copy to `$XDG_DATA_HOME/victory/launcher/play.sh`. umu-run must be
  installed.
- **Warm shaders**: `victory.exe shaders <dump>/shaders.rpf` (`play.sh
  --warm` on Linux), into `logs/warm.log`. The Play page recommends it when
  the source tree's `TRANSLATOR_VERSION` differs from the one last warmed
  for, or, without a source tree, when `victory.exe` changed.
- **Auto restart**: when the runtime ends itself to apply restart settings
  (`auto_restart`), it leaves `restart.request` in the data folder (or exits
  with code 75 on Windows); the launcher deletes the marker and starts it
  again, at most 5 times in 2 minutes. On Linux `tools/linux/play.sh` does
  the same by itself, so the game comes back within the same Play.

### Your own launch command

For a setup with a launcher script of its own, `launcher.toml` (or the
Settings page's **Launch override**) takes:

```toml
launch_command = "my-launcher-script"      # run through sh -c (cmd /C on Windows)
settings_file = "/path/to/its/data/settings.cfg"   # where the chosen settings are written
launch_log = "/path/to/its/log"            # shown on the Logs page
```

Play then writes the settings into `settings_file` and runs the command
instead of play.sh / victory.exe; Warm runs it with ` --warm` appended; a
diagnostics run passes its switches in the environment. Auto restart watches
for `restart.request` beside `settings_file`. Without `launch_log` the
command's output is kept in `logs/command.log`.

## Diagnostics runs

The Play page's **Run** choice (or `--auto --diag <mode>`):

| Mode | Switches | Build |
|---|---|---|
| Crash report | `VICTORY_D3D12_DRED=light`, `VICTORY_LOG=info` | diagnostics |
| Performance profile | `VICTORY_PROFILE=150,20` (20 s from 150 s in), `VICTORY_LOG=info` | diagnostics |
| Frame pacing log | `VICTORY_PACING_LOG=1`, `VICTORY_LOG=info` | any |
| Verbose log | `VICTORY_LOG=debug` | any |

The diagnostics build is `--profile diag --features diagnostics` (the Build
page's **Build diagnostics**); DRED and the profiler exist only there.

## Build page

Finds the source tree (the launcher's own, or one set on the System page) and
checks the toolchain: on Windows cargo and the MSVC build tools (through
vswhere), on Linux cargo-xwin on the system or inside a distrobox/toolbox
(`victory-build` first if there is one). Whatever is missing is listed with
the one line that fixes it, and a Copy button. **Build release**, **Build
diagnostics** and **Build release-lto** run cargo with its output streamed into
the page, a progress bar (crate n of m, from cargo's own progress) and errors
in red. Nothing is built unless a button is pressed.

**Install toolchain** appears when something is missing. It lists its steps
first and runs them only when **Download and install** is pressed, streaming
their output into the same pane, then checks again:

- Linux with a distrobox/toolbox: inside it, clang/lld/llvm through its
  package manager (`sudo -n`: never a password prompt), rustup, the tree's
  pinned toolchain (`rust-toolchain.toml`), the `x86_64-pc-windows-msvc`
  target and cargo-xwin, each only if missing.
- Linux with distrobox but no container (Bazzite, SteamOS, Silverblue): it
  first makes `victory-build` from `registry.fedoraproject.org/fedora-toolbox:43`.
- Linux without either: rustup and cargo-xwin in your home folder; clang and
  lld only if `sudo -n` works, else the package line to run.
- Windows: Rustup and the Visual Studio 2022 Build Tools (C++ workload)
  through winget (Windows asks for administrator rights), then the pinned
  toolchain.

cargo-xwin downloads Microsoft's CRT and SDK files on the first build; the
checkbox under the toolchain accepts their licence for you
(`XWIN_ACCEPT_LICENSE=1`). It is off until you tick it. After a build the new
`victory.exe` is the one used, and Warm shaders is offered when the
translator changed.

## Logs page

The last run's `victory.log`, `warm.log` (and `proton.log` on Linux), with
filters: everything, errors and warnings, or the crash section (from a few
lines before the first removed device, DRED block, panic or exception to the
end).

**Copy for sharing** puts a compact report on the clipboard: the launcher's
version, the machine, the system, the settings changed from the defaults, the
build, the crash section, every warning and error (first 300) and the last
200 lines. Before copying, home folders become `~` (also as Wine writes them,
`Z:\home\...`), the user name `<user>` and the machine's name `<host>`.
**Save report to file** writes the same into the logs folder; **Open log
folder** opens it.

## Updates

The launcher updates itself from the public releases of
[claude-enjoyer-6205/claude-enjoyer-6205-victory](https://github.com/claude-enjoyer-6205/claude-enjoyer-6205-victory/releases).

**Checking.** At start-up, at most once a day, a background thread asks
`https://api.github.com/repos/claude-enjoyer-6205/claude-enjoyer-6205-victory/releases/latest`
(on the beta channel: the recent releases, prereleases included; drafts
never). The window opens at once whatever happens: offline, a timeout (20 s),
or GitHub's limit for unauthenticated requests (60 an hour per network) only
leave a line on the About page. The time of the last check that reached GitHub
is kept in `launcher.toml` (`update_last_check`). The request carries nothing
about the machine or the user: a `User-Agent: VIctory-Launcher/<version>`
header, no cookies, no token.

The tag is compared with the launcher's own version as semver: `v3.1` is
3.1.0, `v4.0-beta.1` is 4.0.0-beta.1 (older than 4.0.0). If it is newer, a
banner on every page says **VIctory vX.Y is available**, with the release
notes as text and **Update now**, **Later** (hidden until the next check) and **Skip
this version** (remembered as `update_skip`; the About page can stop
skipping it).

The **About** page has **Check for updates** (which also shows a skipped
version), **Check for updates automatically** (`update_check = false` turns
the start-up check off) and **Beta channel** (`update_channel = "beta"`).

**Updating.** **Update now** downloads the release's archive for this system
and its `SHA256SUMS` over HTTPS, and refuses the archive unless its SHA-256 is
the one listed (an archive missing from `SHA256SUMS`, or a release without
it, is refused too). It is unpacked into a staging folder next to the
launcher (`.victory-update-<pid>`; only regular files, nothing outside it),
and the new launcher takes the old one's place:

- Linux: the running binary is kept as `victory-launcher.old` (a hard link,
  or a rename where links fail) and the new one is renamed over it, one atomic
  step on the same file system; the launcher then restarts itself (exec, same
  arguments). `.old` stays for rollback until the next update
  (`--rollback-update` swaps it back).
- Windows: a running exe cannot be overwritten but can be renamed: it becomes
  `victory-launcher.exe.old`, the new one takes its name, and the new
  launcher is started and the old one exits. The next start deletes `.old`.

A failure at any step leaves the old launcher in place. Nothing in the data
folder (`settings.cfg`, `launcher.toml`, saves, logs) is touched: it lives
elsewhere (see the table under [Using it](#using-it)).

**Not updated in place** (the banner shows **Download**, opening the release
page, and says why): a launcher in a system folder (`/usr`, `/nix/store`, ...)
or a folder you cannot write (e.g. Program Files), one inside a Flatpak, Snap
or AppImage, and a build in a source tree (cargo's `target` folder under a
`Cargo.toml`): update the tree instead.

**The game runtime.** The releases contain only the launcher; `victory.exe`
is built from source. After an update the launcher offers:

- **Pull and rebuild**, only when its source tree is a clean checkout of the
  public repository: on `main`, no other local branch, one remote (the public
  repository), no local changes. It runs `git pull --ff-only` there, then the
  Build page's release build.
- Otherwise (a development tree with other branches or remotes, local
  changes, or no git): it leaves the tree alone and says to update and
  rebuild it, with a link to the Build page.

**What a release must contain** for the updater: a tag `vMAJOR.MINOR` (or
`vMAJOR.MINOR.PATCH`; `-beta.N` for prereleases, marked as prerelease on
GitHub) matching the launcher's `version` in `apps/launcher/Cargo.toml`
(3.1.0 for v3.1); the assets
`victory-launcher-<tag>-linux-x86_64.tar.gz` (a folder holding
`victory-launcher`) and `victory-launcher-<tag>-windows-x86_64.zip` (a folder
holding `victory-launcher.exe`); and `SHA256SUMS` in `sha256sum`'s format
listing both. The release body is shown as the release notes.

## Files

| File | What |
|---|---|
| `apps/launcher/src/main.rs` | command line, `--auto` |
| `detect.rs` | the machine |
| `support.rs` | the card's generation, what is supported, which way title memory goes |
| `recommend.rs` | the rules, and the test machines |
| `safety.rs` | low-spec safety rules, the hard minimum |
| `recovery.rs` | judging a run, the key log line, Safe mode |
| `dumpcheck.rs` | the dump check: entry files, then the dump as noted locally at a good run |
| `settings_io.rs` | settings.cfg through `victory_settings` |
| `config.rs` | launcher.toml, paths |
| `launch.rs` | what runs, diagnostics modes, auto restart |
| `build.rs` | toolchain check, cargo with progress |
| `logs.rs` | filters, redaction, the report |
| `update.rs` | checking the releases, download and SHA-256, replacing itself |
| `gui.rs`, `theme.rs`, `gamepad.rs` | the window, its look, controllers |
| `dist/victory-launcher.desktop` | the desktop entry |
