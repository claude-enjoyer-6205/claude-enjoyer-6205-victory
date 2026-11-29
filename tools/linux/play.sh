#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Runs VIctory under Proton on Linux. See docs/linux-proton.md.
#
#   tools/linux/play.sh [--rebuild] [--warm] [<folder of your dump>]
#
# --warm     translate the shaders ahead of time and exit (do this once per build)
# --rebuild  build victory.exe first. It is also rebuilt when the tree's last
#            commit is newer than the program (VICTORY_NO_REBUILD=1: never).
#            The build runs `cargo xwin` here if it is installed, else inside
#            the distrobox named by VICTORY_BUILD_BOX (default victory-build);
#            VICTORY_BUILD_CMD is a command of your own instead.
#
# The dump folder is taken from the argument, else VICTORY_GAME, else the
# line `game = <folder>` in $XDG_CONFIG_HOME/victory/play.conf.
# Everything this script writes goes under $XDG_DATA_HOME/victory.
# Any VICTORY_* variable you export yourself wins over the defaults below.
#
# Launcher-only variables: VICTORY_GAME, VICTORY_EXE, VICTORY_BUILD_PROFILE
# (release, release-lto or diag), VICTORY_XMEM=0 (no patched driver),
# VICTORY_RADV_ICD, VICTORY_CONSOLE, VICTORY_MEM_CAP_GB.
#
# Written from the steps a working setup uses; the script itself has had
# little testing. Read it before you run it.
set -euo pipefail

REPO="$(cd "$(dirname "$(readlink -f "$0")")/../.." && pwd)"
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}/victory"
CONF="${XDG_CONFIG_HOME:-$HOME/.config}/victory/play.conf"
TARGET=x86_64-pc-windows-msvc
# The build: release (what the measurements were made with), release-lto (fat
# LTO, an opt-in) or diag (the diagnostics build, docs/building.md).
PROFILE="${VICTORY_BUILD_PROFILE:-release}"
case "$PROFILE" in
    release) BUILD_FLAGS="--release" ;;
    diag) BUILD_FLAGS="--profile diag --features diagnostics" ;;
    *) BUILD_FLAGS="--profile $PROFILE" ;;
esac
EXE="${VICTORY_EXE:-$REPO/target/$TARGET/$PROFILE/victory.exe}"

WARM=0; REBUILD=0
while [[ "${1:-}" == --* ]]; do
    case "$1" in
        --warm) WARM=1 ;;
        --rebuild) REBUILD=1 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
    shift
done
GAME="${1:-${VICTORY_GAME:-}}"
if [[ -z "$GAME" && -f "$CONF" ]]; then
    GAME="$(sed -n 's/^[[:space:]]*game[[:space:]]*=[[:space:]]*//p' "$CONF" | tail -n 1)"
fi
if [[ -z "$GAME" || ! -f "$GAME/game_scarlett_master.exe" ]]; then
    echo "Give the folder of your own dump (the one holding game_scarlett_master.exe):" >&2
    echo "  $0 <folder>     or     echo 'game = <folder>' > $CONF" >&2
    exit 2
fi

# The program is rebuilt when asked, when it is missing, and when the tree's
# last commit is newer than it (a pull or a merge since the last build would
# otherwise run the old program). A tree that is not a git checkout, a
# VICTORY_EXE of your own and VICTORY_NO_REBUILD=1 skip the last check.
STALE=0
if [[ -f "$EXE" && -z "${VICTORY_EXE:-}" && "${VICTORY_NO_REBUILD:-0}" == 0 ]]; then
    HEAD_T="$(git -C "$REPO" log -1 --format=%ct 2>/dev/null || echo 0)"
    [[ "${HEAD_T:-0}" -gt "$(stat -c %Y "$EXE")" ]] && STALE=1
fi
if [[ ! -f "$EXE" || "$STALE" == 1 || "$REBUILD" == 1 ]]; then
    # (XWIN_ACCEPT_LICENSE=1 in your environment accepts Microsoft's licence for
    # the SDK files cargo-xwin downloads: docs/building.md.)
    BUILD="${XWIN_ACCEPT_LICENSE:+XWIN_ACCEPT_LICENSE=$XWIN_ACCEPT_LICENSE }cargo xwin build $BUILD_FLAGS -p victory --target $TARGET"
    BOX="${VICTORY_BUILD_BOX:-victory-build}"
    if [[ -n "${VICTORY_EXE:-}" ]]; then
        echo "No $EXE (VICTORY_EXE)." >&2; exit 2
    elif [[ -n "${VICTORY_BUILD_CMD:-}" ]]; then
        echo "==> building ($VICTORY_BUILD_CMD)"
        (cd "$REPO" && bash -c "$VICTORY_BUILD_CMD")
    elif cargo xwin --version >/dev/null 2>&1; then
        echo "==> building victory.exe ($PROFILE)"
        (cd "$REPO" && bash -c "$BUILD")
    elif command -v distrobox >/dev/null && distrobox list 2>/dev/null | grep -qw -- "$BOX"; then
        echo "==> building victory.exe ($PROFILE) in the distrobox $BOX"
        distrobox enter "$BOX" -- bash -lc "source ~/.cargo/env 2>/dev/null; cd '$REPO' && $BUILD"
    else
        if [[ -f "$EXE" ]]; then echo "$EXE is older than the tree's last commit and there is nothing here to build it with." >&2
        else echo "No $EXE." >&2; fi
        echo "Build it (docs/building.md), or set VICTORY_BUILD_CMD, VICTORY_EXE or VICTORY_NO_REBUILD=1." >&2
        exit 2
    fi
    [[ -f "$EXE" ]] || { echo "The build left no $EXE." >&2; exit 1; }
    [[ "$WARM" == 1 ]] || echo "==> a new build: translate its shaders once with --warm (docs/building.md)"
fi
command -v umu-run >/dev/null || { echo "umu-run is not installed (docs/linux-proton.md)." >&2; exit 2; }

mkdir -p "$SHARE/cache" "$SHARE/data" "$SHARE/prefix" "$SHARE/logs"

# A Linux path as Wine sees it: drive Z: is the root of the file system.
# (On systems where /home is a link, the real path is the safe one.)
to_win() { echo "Z:$(readlink -f "$1" | sed 's|/|\\|g')"; }

# The settings file, which the runtime reads too and its in-game menu writes
# (docs/settings.md). The launcher reads the lines it must decide before the
# runtime starts: unified_memory, skip_intro, upscale_mode.
SETTINGS="$SHARE/data/settings.cfg"
setting() {  # setting <key>: the file's value in lower case; nothing if it has no line
    [[ -f "$SETTINGS" ]] || return 0
    sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\([^#]*\).*/\1/Ip" "$SETTINGS" | tail -n 1 |
        tr -d '"\r' | sed 's/[[:space:]]*$//' | tr '[:upper:]' '[:lower:]'
}
setting_on() {  # setting_on <key> <default>: 1 or 0
    case "$(setting "$1")" in on|1|true|yes) echo 1 ;; off|0|false|no) echo 0 ;; *) echo "$2" ;; esac
}

# default <variable> <value>: exported unless you set the variable yourself.
# The names are passed on so the settings file may still decide (docs/settings.md).
DEFAULTED="${VICTORY_SETTINGS_DEFAULTED:-}"
default() {
    if [[ -z "${!1:-}" ]]; then
        export "$1=$2"
        DEFAULTED+="${DEFAULTED:+,}$1"
    fi
}

# Proton.
export GAMEID=umu-default
export PROTONPATH="${PROTONPATH:-GE-Proton}"      # the newest GE-Proton; or a folder of your own
export WINEPREFIX="$SHARE/prefix"
export WINEDEBUG="${WINEDEBUG:--all}"

# Where the runtime finds and keeps things.
export VICTORY_GAME_DIR="$(to_win "$GAME")"
export VICTORY_CACHE_DIR="$(to_win "$SHARE/cache")"
export VICTORY_DATA_DIR="$(to_win "$SHARE/data")"
export VICTORY_LOG="${VICTORY_LOG:-info}"

# The set this fork is measured with (docs/performance.md).
default VICTORY_PIPELINE_WAIT_MS 2000
default VICTORY_TEXTURE_NO_WAIT 1
default VICTORY_THIN 1
default VICTORY_JOIN_PARTS 8
default VICTORY_CARD_STEPS 2
default VICTORY_WIDE_REFRESH 1
default VICTORY_WIDE_BACK 1
# A small fill of memory the title just wrote goes ahead without waiting for the card,
# and steps the card can do are done on the card (docs/performance.md).
default VICTORY_FILL_TITLE 1
# The renderer ports: the guards' lock shared, the heaps' records asked at submit,
# the descriptor stores patched (62.8 against 68.3 ms a frame at the test scene).
# Ports 1 and 5 (PORT_CONSTANTS, PORT_CBV) stay off: they stretched meshes.
default VICTORY_PORT_GUARD 1
default VICTORY_PORT_JOURNAL 1
default VICTORY_PORT_DESCRIPTORS 1
# Heap records read and compared in place with AVX2.
default VICTORY_SYNC_IN_PLACE 1
# The present lead is only needed with ports 1 or 5.
default VICTORY_INPLACE_LEAD off
# The night sky: the console's structure builder runs, every ray misses (docs/ray-tracing.md).
default VICTORY_BVH_BUILDER 1
default VICTORY_RT_MISS 1

# Unified memory (AMD APUs), two ways, OFF unless `unified_memory = on` in
# the settings file (it has run on one machine only; docs/unified-memory.md).
UNIFIED="$(setting_on unified_memory 0)"
#
# 1. Driver-mapped (docs/unified-memory.md): title memory lives in the card
#    driver's own pages. Needs the patched RADV that
#    tools/linux/build-radv-unified.sh builds; used by itself when that build
#    is where the script puts it. 39.5/39.0 against 44.3/43.1 ms a frame for
#    the shim path at the test scene (-4.5 ms). VICTORY_XMEM=0 keeps it off;
#    VICTORY_RADV_ICD names a build somewhere else.
XMEM_ICD="${VICTORY_RADV_ICD:-$SHARE/radv-unified/share/vulkan/icd.d/radeon_icd.x86_64.json}"
XMEM="${VICTORY_XMEM:-1}"
# Not with VICTORY_UMA at 1 or more, nor with VICTORY_PORT_CONSTANTS=1: under
# the patched driver those views of title memory are read-only mirrors, and
# a shader's write there loses the device.
if [[ "$XMEM" != 0 && -f "$XMEM_ICD" ]] &&
   [[ "${VICTORY_UMA:-}" =~ ^[1-9] || "${VICTORY_PORT_CONSTANTS:-0}" == 1 ]]; then
    echo "!! driver-mapped unified memory left off: VICTORY_UMA=${VICTORY_UMA:-} / VICTORY_PORT_CONSTANTS=${VICTORY_PORT_CONSTANTS:-} would make its views read-only" >&2
    XMEM=0
fi
if [[ "$XMEM" != 0 && "$UNIFIED" == 1 && -f "$XMEM_ICD" && -z "${VK_DRIVER_FILES:-}" ]]; then
    XMEM=1
    # Exported outright, not as defaults: a defaulted VICTORY_UMA is decided
    # again by the runtime from the settings file (unified_memory = on means
    # the shim path), which without the shim loaded leaves every page copied.
    export VK_DRIVER_FILES="$XMEM_ICD"
    export VICTORY_UNIFIED=1
    export VICTORY_UMA=0
    # Windows outside buffers in the card's own memory pool (on an APU the same RAM,
    # but that budget is mostly empty while the shared one fills up).
    default VICTORY_WINDOWS_BAR_MB 6144
else
    XMEM=0
fi
# 2. The page pool read in place through the shim of tools/uma-shim, built as
#    libvictory_uma_shim.so into $SHARE (docs/linux-proton.md). Used when the
#    patched driver is not.
# Without either (or on a discrete card) the pages are copied, which works everywhere.
UMA_SHIM="$SHARE/libvictory_uma_shim.so"
if [[ "$XMEM" == 1 ]]; then
    :
elif [[ "$UNIFIED" == 1 && -f "$UMA_SHIM" ]]; then
    default VICTORY_UMA 2
    if [[ "$VICTORY_UMA" != 0 ]]; then
        default VICTORY_LATE_WAIT 3
        default VICTORY_CARD_BUFFERS 1
        default VICTORY_WINDOWS_BAR_MB 6144
        export LD_PRELOAD="${LD_PRELOAD:+$LD_PRELOAD:}$UMA_SHIM"
    fi
else
    default VICTORY_UMA 0
fi

# Intros skipped (-skipToIIS) and the first screen's A pressed by the runtime,
# unless VICTORY_SKIP_INTRO=0 or the file says skip_intro = off.
TITLE_ARGS=""
if [[ "${VICTORY_SKIP_INTRO:-$(setting_on skip_intro 1)}" != 0 ]]; then
    TITLE_ARGS=" -- -skipToIIS"
    ENGAGE=1
else
    ENGAGE=0
fi
if [[ -n "${VICTORY_SKIP_INTRO:-}" ]]; then export VICTORY_AUTO_ENGAGE="${VICTORY_AUTO_ENGAGE:-$ENGAGE}"
else default VICTORY_AUTO_ENGAGE "$ENGAGE"; fi

# The console the title is told it runs on (docs/settings.md, upscale_mode):
# performance is a Series S (tested), quality a Series X. VICTORY_CONSOLE picks one outright.
case "${VICTORY_CONSOLE:-}:${VICTORY_UPSCALE_MODE:-$(setting upscale_mode)}" in
    series-x:*|:quality) CONSOLE=series-x; default VICTORY_UPSCALE_MODE quality ;;
    *) CONSOLE=series-s; default VICTORY_UPSCALE_MODE performance ;;
esac

# AMD's FidelityFX libraries, if you put them in $SHARE/fsr (upscaler and frame generation).
if [[ -f "$SHARE/fsr/amd_fidelityfx_loader_dx12.dll" ]]; then
    export VICTORY_FSR_DIR="$(to_win "$SHARE/fsr")"
    export FSR4_UPGRADE="${FSR4_UPGRADE:-1}"
fi
export VICTORY_SETTINGS_DEFAULTED="$DEFAULTED"

# cmd.exe of the prefix starts the runtime (see the end). On the first run
# the prefix does not exist yet.
CMD="$(find "$WINEPREFIX" -path '*system32/cmd.exe' 2>/dev/null | head -n 1 || true)"
if [[ -z "$CMD" ]]; then
    echo "==> making the Wine prefix (first run)"
    umu-run wineboot -u > "$SHARE/logs/proton.log" 2>&1 || true
    CMD="$(find "$WINEPREFIX" -path '*system32/cmd.exe' 2>/dev/null | head -n 1 || true)"
    [[ -n "$CMD" ]] || { echo "No cmd.exe in the prefix; see $SHARE/logs/proton.log" >&2; exit 1; }
fi

# The runtime compiles its own helper shaders with d3dcompiler_47. Wine's
# built-in one cannot; the Windows 10 one can. Put your copies in
# $SHARE/redist (d3dcompiler_47.x64.dll, and .x86.dll if you have it).
SYS="$WINEPREFIX/pfx/drive_c/windows"
if [[ -d "$SYS/system32" && -f "$SHARE/redist/d3dcompiler_47.x64.dll" ]]; then
    cp -u "$SHARE/redist/d3dcompiler_47.x64.dll" "$SYS/system32/d3dcompiler_47.dll"
    if [[ -f "$SHARE/redist/d3dcompiler_47.x86.dll" && -d "$SYS/syswow64" ]]; then
        cp -u "$SHARE/redist/d3dcompiler_47.x86.dll" "$SYS/syswow64/d3dcompiler_47.dll"
    fi
elif [[ ! -f "$SHARE/redist/d3dcompiler_47.x64.dll" ]]; then
    echo "!! no $SHARE/redist/d3dcompiler_47.x64.dll: helper shaders may fail to compile" >&2
fi
export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:+$WINEDLLOVERRIDES;}d3dcompiler_47=n"

if [[ "$WARM" == 1 ]]; then
    ARGS="shaders $(to_win "$GAME/shaders.rpf")"
    OUT="$SHARE/logs/warm.log"
else
    ARGS="run $(to_win "$GAME/game_scarlett_master.exe") --execute --console $CONSOLE$TITLE_ARGS"
    OUT="$SHARE/logs/victory.log"
fi

# A memory cap, so that a runaway run is ended instead of freezing the desktop.
# On unified memory the card's memory counts too. VICTORY_MEM_CAP_GB=0: no cap.
TOTAL_GB="$(awk '/MemTotal/ {print int($2/1048576)}' /proc/meminfo)"
CAP_GB="${VICTORY_MEM_CAP_GB:-$((TOTAL_GB > 12 ? TOTAL_GB - 6 : TOTAL_GB))}"
# The runtime's log goes to a file through cmd.exe's redirection: Proton's
# own output would bury it otherwise. No path here may hold a space.
RUN=(umu-run "$CMD" /c "$(to_win "$EXE") $ARGS > $(to_win "$OUT") 2>&1")
# auto_restart (settings.cfg): the runtime ends itself to apply restart
# settings and leaves restart.request in its data folder; it is then started
# again with the same environment, at most 5 times in 2 minutes.
RESTART_MARK="$SHARE/data/restart.request"
rm -f "$RESTART_MARK"
RESTARTS=(); RUN_NO=0
while :; do
    RUN_NO=$((RUN_NO + 1))
    echo "==> running (log: $OUT)"
    if [[ "$CAP_GB" != 0 ]] && command -v systemd-run >/dev/null; then
        SCOPE="victory-$$-$RUN_NO"
        trap 'systemctl --user stop "$SCOPE.scope" 2>/dev/null || true' EXIT INT TERM HUP
        systemd-run --user --scope --unit="$SCOPE" --quiet -p MemoryMax="${CAP_GB}G" -- \
            "${RUN[@]}" > "$SHARE/logs/proton.log" 2>&1 || true
    else
        "${RUN[@]}" > "$SHARE/logs/proton.log" 2>&1 || true
    fi
    echo "==> exited (log: $OUT)"
    [[ "$WARM" == 0 && -f "$RESTART_MARK" ]] || break
    rm -f "$RESTART_MARK"
    NOW="$(date +%s)"; RECENT=()
    for t in "${RESTARTS[@]}"; do (( NOW - t < 120 )) && RECENT+=("$t"); done
    RESTARTS=("${RECENT[@]}" "$NOW")
    if (( ${#RESTARTS[@]} > 5 )); then
        echo "!! asked to restart more than 5 times in 2 minutes; not again" >&2
        break
    fi
    echo "==> restarting to apply the changed settings (auto_restart)"
done
