#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Runs VIctory under Proton on Linux. See docs/linux-proton.md.
#
#   tools/linux/play.sh [--warm] [<folder of your dump>]
#
# --warm   translate the shaders ahead of time and exit (do this once per build)
#
# The dump folder is taken from the argument, else VICTORY_GAME, else the
# line `game = <folder>` in $XDG_CONFIG_HOME/victory/play.conf.
# Everything this script writes goes under $XDG_DATA_HOME/victory.
# Any VICTORY_* variable you export yourself wins over the defaults below.
#
# Written fresh for this release from the steps a working setup uses; the
# script itself has had little testing. Read it before you run it.
set -euo pipefail

REPO="$(cd "$(dirname "$(readlink -f "$0")")/../.." && pwd)"
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}/victory"
CONF="${XDG_CONFIG_HOME:-$HOME/.config}/victory/play.conf"
EXE="${VICTORY_EXE:-$REPO/target/x86_64-pc-windows-msvc/release/victory.exe}"

WARM=0
if [[ "${1:-}" == "--warm" ]]; then WARM=1; shift; fi
GAME="${1:-${VICTORY_GAME:-}}"
if [[ -z "$GAME" && -f "$CONF" ]]; then
    GAME="$(sed -n 's/^[[:space:]]*game[[:space:]]*=[[:space:]]*//p' "$CONF" | tail -n 1)"
fi
if [[ -z "$GAME" || ! -f "$GAME/game_scarlett_master.exe" ]]; then
    echo "Give the folder of your own dump (the one holding game_scarlett_master.exe):" >&2
    echo "  $0 <folder>     or     echo 'game = <folder>' > $CONF" >&2
    exit 2
fi
if [[ ! -f "$EXE" ]]; then
    echo "No $EXE. Build it first (docs/building.md), or set VICTORY_EXE." >&2
    exit 2
fi
command -v umu-run >/dev/null || { echo "umu-run is not installed (docs/linux-proton.md)." >&2; exit 2; }

mkdir -p "$SHARE/cache" "$SHARE/data" "$SHARE/prefix" "$SHARE/logs"

# A Linux path as Wine sees it: drive Z: is the root of the file system.
# (On systems where /home is a link, the real path is the safe one.)
to_win() { echo "Z:$(readlink -f "$1" | sed 's|/|\\|g')"; }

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
# The night sky: the console's structure builder runs, every ray misses (docs/ray-tracing.md).
default VICTORY_BVH_BUILDER 1
default VICTORY_RT_MISS 1

# Unified memory (AMD APUs): the card reads the title's page pool in place.
# Needs the shim of tools/uma-shim, built as libvictory_uma_shim.so into $SHARE.
# Without it (or on a discrete card) the pages are copied, which works everywhere.
UMA_SHIM="$SHARE/libvictory_uma_shim.so"
if [[ -f "$UMA_SHIM" ]]; then
    default VICTORY_UMA 2
    if [[ "$VICTORY_UMA" != 0 ]]; then
        default VICTORY_LATE_WAIT 3
        export LD_PRELOAD="${LD_PRELOAD:+$LD_PRELOAD:}$UMA_SHIM"
    fi
else
    default VICTORY_UMA 0
fi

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
    ARGS="run $(to_win "$GAME/game_scarlett_master.exe") --execute --console ${VICTORY_CONSOLE:-series-s}"
    OUT="$SHARE/logs/victory.log"
fi

# A memory cap, so that a runaway run is ended instead of freezing the desktop.
# On unified memory the card's memory counts too. VICTORY_MEM_CAP_GB=0: no cap.
TOTAL_GB="$(awk '/MemTotal/ {print int($2/1048576)}' /proc/meminfo)"
CAP_GB="${VICTORY_MEM_CAP_GB:-$((TOTAL_GB > 12 ? TOTAL_GB - 6 : TOTAL_GB))}"
# The runtime's log goes to a file through cmd.exe's redirection: Proton's
# own output would bury it otherwise. No path here may hold a space.
RUN=(umu-run "$CMD" /c "$(to_win "$EXE") $ARGS > $(to_win "$OUT") 2>&1")
echo "==> running (log: $OUT)"
if [[ "$CAP_GB" != 0 ]] && command -v systemd-run >/dev/null; then
    SCOPE="victory-$$"
    trap 'systemctl --user stop "$SCOPE.scope" 2>/dev/null || true' EXIT INT TERM HUP
    systemd-run --user --scope --unit="$SCOPE" --quiet -p MemoryMax="${CAP_GB}G" -- \
        "${RUN[@]}" > "$SHARE/logs/proton.log" 2>&1 || true
else
    "${RUN[@]}" > "$SHARE/logs/proton.log" 2>&1 || true
fi
echo "==> exited (log: $OUT)"
