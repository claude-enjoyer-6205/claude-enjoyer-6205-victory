# Victory Launcher by Claude Enjoyer

`apps/launcher`, binary `victory-launcher`: one program for Windows and Linux
(SteamOS too) that

1. detects the machine (processor, memory, graphics card, system, screen,
   Proton, the patched RADV, AMD's FidelityFX libraries);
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
   taken out.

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
MIT/Apache-2.0), gilrs (controllers, MIT/Apache-2.0), plus the tree's own
clap, serde, toml and anyhow.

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
victory-launcher --auto --no-launch   # only write the settings
victory-launcher --auto --keep-settings          # only launch
victory-launcher --auto --warm                   # translate the shaders ahead
victory-launcher --auto --diag crash|profile|pacing|verbose
victory-launcher --game <dump folder> --exe <victory.exe>   # remembered in launcher.toml
victory-launcher --report             # the Copy for sharing report of the last run, to stdout
victory-launcher --toolchain          # the build toolchain, and what Install toolchain would do
victory-launcher --install-toolchain  # install what is missing, without a window
```

Window options: `--deck` / `--no-deck`, `--fullscreen`, `--page settings`
(or play, system, build, logs, about), `--data-dir <dir>`.
`--sample deck|strix-halo|x3d-9070|laptop` (hidden) pretends to be one of the
test machines, to see the rules' choices.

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
  patched RADV.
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
| | 1440p+ screen, strong tier, discrete card with 12 GB+ | `render_resolution = 2560x1440` |
| | otherwise | `render_resolution = 1920x1080` |
| Upscaler | always | `upscale_mode = performance` (the Series S path, the tested one) |
| Unified memory | AMD APU, Linux, patched RADV found | `unified_memory = on` |
| | otherwise (discrete card, Windows, no patched RADV) | `unified_memory = off` |
| Frame generation | expected rendered rate 25 fps or more, below the screen's refresh rate, FidelityFX libraries present | `frame_generation = 2x` |
| | otherwise | `frame_generation = none` |
| | frame generation on and a screen of 900 lines or fewer | `frame_gen_resolution = 720p` / `900p` |

The expected frame time is the reference scaled by the speed index, times a
preset factor (balanced 1.0, performance 0.95, ultra_perf 0.9), less the level
of detail's saving, less 4.5 ms for unified memory, times 0.85 for a big
discrete card. It is a rough guide, not a measurement: the launcher says so,
and the Settings page lets you change anything.

A preset is applied first and the overrides after it, as the in-game menu
would: an override that differs from the preset's value makes the preset
`custom`, and the file then lists every value, so nothing changes silently.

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
  (so play.sh never rebuilds) and, where found, `VICTORY_RADV_ICD`. play.sh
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

## Files

| File | What |
|---|---|
| `apps/launcher/src/main.rs` | command line, `--auto` |
| `detect.rs` | the machine |
| `recommend.rs` | the rules, and the test machines |
| `settings_io.rs` | settings.cfg through `victory_settings` |
| `config.rs` | launcher.toml, paths |
| `launch.rs` | what runs, diagnostics modes, auto restart |
| `build.rs` | toolchain check, cargo with progress |
| `logs.rs` | filters, redaction, the report |
| `gui.rs`, `theme.rs`, `gamepad.rs` | the window, its look, controllers |
| `dist/victory-launcher.desktop` | the desktop entry |
