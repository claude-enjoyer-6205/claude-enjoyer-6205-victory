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
# VICTORY_RADV_ICD, VICTORY_GPU_KIND (amd-integrated, amd-discrete, other),
# VICTORY_CONSOLE, VICTORY_MEM_CAP_GB, PROTONPATH (a Proton folder of your
# own; the newest GE-Proton otherwise).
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
# A preset (docs/settings.md) covers upscale_mode: a file with a preset and
# no upscale_mode line of its own (written by hand: the menu and the runtime
# write every covered line) means the preset's. Only original_x is the
# Series X path.
upscale_mode() {
    local own; own="$(setting upscale_mode)"
    if [[ -n "$own" ]]; then echo "$own"; return; fi
    case "$(setting preset)" in original_x) echo quality ;; esac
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

# The card the game runs on: amd-integrated (an APU's graphics, which shares
# the processor's memory), amd-discrete or other. The launcher passes what it
# detected (VICTORY_GPU_KIND); without it, from the kernel: an AMD card whose
# id is not one of the APUs' is a discrete one, and the game goes to it.
APU_IDS=" 163f 1435 1586 150e 15bf 15c8 1900 1901 1114 1681 164e 13c0 1506 1636 1638 164c 15e7 15d8 15dd "
gpu_kind() {
    local kind=other dev id
    for dev in /sys/class/drm/card[0-9]*/device; do
        [[ -r "$dev/vendor" && -r "$dev/device" ]] || continue
        [[ "$(<"$dev/vendor")" == 0x1002 ]] || continue
        id="$(<"$dev/device")"; id="${id#0x}"
        if [[ "$APU_IDS" == *" $id "* ]]; then
            [[ "$kind" == other ]] && kind=amd-integrated
        else
            kind=amd-discrete
        fi
    done
    echo "$kind"
}
GPU_KIND="${VICTORY_GPU_KIND:-$(gpu_kind)}"

# Unified memory: for AMD APUs only, and only where what it needs is built.
# Everywhere else (a discrete card, another vendor's, an APU on the stock
# driver) title memory is copied to the card, which works on every driver.
# The settings file's `unified_memory` (docs/unified-memory.md):
#   auto (the default)  the driver-mapped way if the patched RADV is built
#   on                  that, else the shim's way if the shim is built
#   off                 copies
# A discrete card never takes either way, whatever the file or a variable
# says (VICTORY_UNIFIED_FORCE=1 is for experiments).
case "$(setting unified_memory)" in
    on|1|2|true|yes) UM_SET=on ;;
    off|0|false|no) UM_SET=off ;;
    *) UM_SET=auto ;;
esac
#
# 1. Driver-mapped (docs/unified-memory.md): title memory lives in the card
#    driver's own pages. Needs the patched RADV that
#    tools/linux/build-radv-unified.sh builds; used by itself when that build
#    is where the script puts it. 39.5/39.0 against 44.3/43.1 ms a frame for
#    the shim path at the test scene (-4.5 ms). VICTORY_XMEM=0 keeps it off;
#    VICTORY_RADV_ICD names a build somewhere else. The runtime checks the
#    driver when it starts and copies as before if it does not pass.
# 2. The page pool read in place through the shim of tools/uma-shim, built as
#    libvictory_uma_shim.so into $SHARE (docs/linux-proton.md).
XMEM_ICD="${VICTORY_RADV_ICD:-$SHARE/radv-unified/share/vulkan/icd.d/radeon_icd.x86_64.json}"
UMA_SHIM="$SHARE/libvictory_uma_shim.so"
UM_WAY=copies
if [[ "$GPU_KIND" != amd-integrated && "${VICTORY_UNIFIED_FORCE:-0}" != 1 ]]; then
    # (what the card is goes first: there no setting could turn it on)
    if [[ "$GPU_KIND" == amd-discrete ]]; then
        UM_WHY="a discrete card has memory of its own; unified memory is for APUs"
    else
        UM_WHY="not an AMD APU"
    fi
elif [[ "$UM_SET" == off ]]; then
    UM_WHY="unified_memory = off"
elif [[ "${VICTORY_XMEM:-1}" != 0 && -f "$XMEM_ICD" && -z "${VK_DRIVER_FILES:-}" ]] &&
     [[ "${VICTORY_UMA:-}" =~ ^[1-9] || "${VICTORY_PORT_CONSTANTS:-0}" == 1 ]]; then
    # Not with VICTORY_UMA at 1 or more, nor with VICTORY_PORT_CONSTANTS=1:
    # under the patched driver those views of title memory are read-only
    # mirrors, and a shader's write there loses the device.
    UM_WHY="the patched RADV is built, but VICTORY_UMA=${VICTORY_UMA:-} / VICTORY_PORT_CONSTANTS=${VICTORY_PORT_CONSTANTS:-} would make its views read-only"
    [[ "$UM_SET" == on && -f "$UMA_SHIM" ]] && UM_WAY=shim
elif [[ "${VICTORY_XMEM:-1}" != 0 && -f "$XMEM_ICD" && -z "${VK_DRIVER_FILES:-}" ]]; then
    UM_WAY=driver-mapped
    UM_WHY="AMD APU and the patched RADV is built"
elif [[ "$UM_SET" == on && -f "$UMA_SHIM" ]]; then
    UM_WAY=shim
    UM_WHY="AMD APU, unified_memory = on and the uma shim is built"
elif [[ "$UM_SET" == on ]]; then
    UM_WHY="unified_memory = on, but neither the patched RADV nor the uma shim is built (docs/unified-memory.md)"
else
    UM_WHY="AMD APU on the stock Mesa driver (optional and faster: the patched RADV, docs/unified-memory.md)"
fi
case "$UM_WAY" in
    driver-mapped)
        # Exported outright, not as defaults: a defaulted VICTORY_UMA is decided
        # again by the runtime from the settings file (unified_memory = on means
        # the shim path), which without the shim loaded leaves every page copied.
        export VK_DRIVER_FILES="$XMEM_ICD"
        export VICTORY_UNIFIED=1
        export VICTORY_UMA=0
        # Windows outside buffers in the card's own memory pool (on an APU the same RAM,
        # but that budget is mostly empty while the shared one fills up).
        default VICTORY_WINDOWS_BAR_MB 6144
        ;;
    shim)
        default VICTORY_UMA 2
        if [[ "$VICTORY_UMA" != 0 ]]; then
            default VICTORY_LATE_WAIT 3
            default VICTORY_CARD_BUFFERS 1
            default VICTORY_WINDOWS_BAR_MB 6144
            export LD_PRELOAD="${LD_PRELOAD:+$LD_PRELOAD:}$UMA_SHIM"
        fi
        ;;
    *)
        # Copies. Both unified-memory switches are held off outright where the
        # file's line or a variable could still turn one on without what it
        # needs (the runtime would then skip card copies it has to make): on
        # anything but an APU, and for `on` with nothing built. With `auto`
        # on an APU the runtime's own check gives off.
        if [[ "$GPU_KIND" != amd-integrated && "${VICTORY_UNIFIED_FORCE:-0}" != 1 ]] ||
           [[ "$UM_SET" != auto ]]; then
            if [[ "${VICTORY_UMA:-0}" =~ ^[1-9] || "${VICTORY_UNIFIED:-0}" == 1 ]]; then
                echo "!! VICTORY_UMA / VICTORY_UNIFIED ignored: $UM_WHY" >&2
            fi
            export VICTORY_UMA=0
            export VICTORY_UNIFIED=0
        else
            default VICTORY_UMA 0
        fi
        ;;
esac
echo "==> card: $GPU_KIND; unified memory: $UM_WAY ($UM_WHY)"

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
case "${VICTORY_CONSOLE:-}:${VICTORY_UPSCALE_MODE:-$(upscale_mode)}" in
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
CMD="$(find "$WINEPREFIX/" -path '*system32/cmd.exe' 2>/dev/null | head -n 1 || true)"
if [[ -z "$CMD" ]]; then
    echo "==> making the Wine prefix (first run)"
    umu-run wineboot -u > "$SHARE/logs/proton.log" 2>&1 || true
    CMD="$(find "$WINEPREFIX/" -path '*system32/cmd.exe' 2>/dev/null | head -n 1 || true)"
    [[ -n "$CMD" ]] || { echo "No cmd.exe in the prefix; see $SHARE/logs/proton.log" >&2; exit 1; }
fi

# The runtime compiles its own helper shaders with d3dcompiler_47. Wine's
# built-in one cannot; the Windows 10 one can. Put your copies in
# $SHARE/redist (d3dcompiler_47.x64.dll, and .x86.dll if you have it).
# Copied whenever the prefix's file is not the same (not "when ours is
# newer": in a new prefix Wine's own file is the newer one, and with the
# override below the runtime then loads nothing and ends at once).
SYS="$WINEPREFIX/pfx/drive_c/windows"
[[ -d "$SYS/system32" ]] || SYS="$WINEPREFIX/drive_c/windows"
put_dll() {  # put_dll <ours> <the prefix's>
    cmp -s "$1" "$2" || cp -f "$1" "$2"
}
if [[ -d "$SYS/system32" && -f "$SHARE/redist/d3dcompiler_47.x64.dll" ]]; then
    put_dll "$SHARE/redist/d3dcompiler_47.x64.dll" "$SYS/system32/d3dcompiler_47.dll"
    if [[ -f "$SHARE/redist/d3dcompiler_47.x86.dll" && -d "$SYS/syswow64" ]]; then
        put_dll "$SHARE/redist/d3dcompiler_47.x86.dll" "$SYS/syswow64/d3dcompiler_47.dll"
    fi
    export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:+$WINEDLLOVERRIDES;}d3dcompiler_47=n"
else
    # Without it Wine's own is used: the game starts, but the helper shaders
    # do not compile and indirect draws are dropped (much of the world missing).
    echo "!! no $SHARE/redist/d3dcompiler_47.x64.dll (from Windows 10 or 11, System32): helper shaders will not compile and much of the world will be missing (docs/linux-proton.md)" >&2
fi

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
# (6 GB left to the desktop on a big machine, 3 on a 16 GB one, where the
# game needs most of what there is.)
CAP_GB="${VICTORY_MEM_CAP_GB:-$((TOTAL_GB > 24 ? TOTAL_GB - 6 : (TOTAL_GB > 12 ? TOTAL_GB - 3 : 0)))}"
# The runtime's log goes to a file through cmd.exe's redirection: Proton's
# own output would bury it otherwise. No path here may hold a space.
RUN=(umu-run "$CMD" /c "$(to_win "$EXE") $ARGS > $(to_win "$OUT") 2>&1")
# auto_restart (settings.cfg): the runtime ends itself to apply restart
# settings and leaves restart.request in its data folder; it is then started
# again with the same environment, at most 5 times in 2 minutes.
RESTART_MARK="$SHARE/data/restart.request"
rm -f "$RESTART_MARK"
RESTARTS=(); RUN_NO=0
# (The memory cap only where a user scope can be made at all: not every
# system runs a systemd user session.)
SCOPED=0
if [[ "$CAP_GB" != 0 ]] && command -v systemd-run >/dev/null &&
   systemd-run --user --scope --quiet true 2>/dev/null; then
    SCOPED=1
fi
while :; do
    RUN_NO=$((RUN_NO + 1))
    echo "==> running (log: $OUT)"
    if [[ "$SCOPED" == 1 ]]; then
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
