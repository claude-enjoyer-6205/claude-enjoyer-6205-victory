#!/usr/bin/env bash
# Builds RADV (Mesa's AMD Vulkan driver) with the driver-mapped unified memory
# patch (tools/linux/patches/mesa-unified.patch, from lobomfz/VIctory-xmem) out
# of upstream Mesa 26.3.1, into a prefix: by default
# $XDG_DATA_HOME/victory/radv-unified (~/.local/share/victory/radv-unified),
# where tools/linux/play.sh looks for it and then uses it by itself. The
# system Mesa is not touched: the build is picked per run with
# VK_DRIVER_FILES, which this script prints at the end. See
# docs/unified-memory.md.
#
#   tools/linux/build-radv-unified.sh
#   tools/linux/build-radv-unified.sh --prefix ~/opt/radv-unified
#   tools/linux/build-radv-unified.sh --prefix DIR --src DIR --jobs 4
#   tools/linux/build-radv-unified.sh --prefix DIR --dry-run   # print, run nothing
#
# 64-bit only (the game is 64-bit). Needs git, meson, ninja, glslang and
# Mesa's usual build dependencies. On Fedora (inside a toolbox/distrobox is
# fine; the result links only against libraries a desktop has):
#
#   sudo dnf install meson ninja-build glslang python3-mako python3-pyyaml \
#     python3-packaging python3-ply libdrm-devel wayland-devel \
#     wayland-protocols-devel libxcb-devel libX11-devel libXrandr-devel \
#     libxshmfence-devel expat-devel zlib-devel libzstd-devel \
#     elfutils-libelf-devel libXext-devel libXxf86vm-devel libXfixes-devel \
#     libudev-devel systemd-devel spirv-tools-devel
set -euo pipefail

MESA_URL=https://gitlab.freedesktop.org/mesa/mesa.git
MESA_TAG=mesa-26.3.1
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
patch_file=$here/patches/mesa-unified.patch

default_prefix=${XDG_DATA_HOME:-$HOME/.local/share}/victory/radv-unified
prefix=
src=
jobs=$(nproc 2>/dev/null || echo 4)
dry=0

usage() {
  sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'
  echo
  echo "usage: $0 [--prefix DIR] [--src DIR] [--jobs N] [--dry-run]"
  echo "  --prefix DIR  where the driver is installed (default: $default_prefix)"
  echo "  --src DIR     Mesa checkout to use or make (default: DIR/src/mesa)"
  echo "  --jobs N      build jobs (default: $jobs)"
  echo "  --dry-run     print the steps, run nothing"
}

while (($#)); do
  case $1 in
    --prefix) prefix=${2:?--prefix needs a directory}; shift 2 ;;
    --prefix=*) prefix=${1#*=}; shift ;;
    --src) src=${2:?--src needs a directory}; shift 2 ;;
    --src=*) src=${1#*=}; shift ;;
    --jobs|-j) jobs=${2:?--jobs needs a number}; shift 2 ;;
    --jobs=*) jobs=${1#*=}; shift ;;
    --dry-run|-n) dry=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[[ -n $prefix ]] || prefix=$default_prefix
[[ $jobs =~ ^[0-9]+$ && $jobs -gt 0 ]] || { echo "error: --jobs must be a positive number" >&2; exit 2; }
[[ -f $patch_file ]] || { echo "error: patch not found: $patch_file" >&2; exit 1; }

# Absolute paths (the ICD file names the library by absolute path).
mkdir_p() { if ((dry)); then echo "+ mkdir -p $1"; else mkdir -p "$1"; fi; }
abs() { case $1 in /*) echo "$1" ;; *) echo "$PWD/$1" ;; esac; }
prefix=$(abs "$prefix")
src=$(abs "${src:-$prefix/src/mesa}")
build=$src/build-unified
icd=$prefix/share/vulkan/icd.d/radeon_icd.x86_64.json

run() {
  echo "+ $*"
  ((dry)) || "$@"
}

if ((!dry)); then
  missing=()
  for tool in git meson ninja glslangValidator python3; do
    command -v "$tool" >/dev/null || missing+=("$tool")
  done
  python3 -c 'import mako' 2>/dev/null || missing+=("python3-mako")
  if ((${#missing[@]})); then
    echo "error: missing build tools: ${missing[*]} (see the dependency list at the top of $0)" >&2
    exit 1
  fi
fi

# 1. Upstream Mesa at the tag the patch is made for.
if [[ -d $src/.git ]]; then
  echo "using the Mesa checkout in $src"
else
  mkdir_p "$(dirname "$src")"
  run git init -q "$src"
  run git -C "$src" remote add origin "$MESA_URL"
fi
if ((dry)) || ! git -C "$src" rev-parse -q --verify HEAD >/dev/null; then
  run git -C "$src" fetch -q --depth 1 origin "refs/tags/$MESA_TAG:refs/tags/$MESA_TAG"
  run git -C "$src" checkout -q --detach "$MESA_TAG"
fi
if ((!dry)); then
  version=$(cat "$src/VERSION" 2>/dev/null || echo unknown)
  [[ $version == 26.3.1* ]] || echo "warning: $src is Mesa $version, the patch is made for 26.3.1" >&2
fi

# 2. The patch (once; a checkout that already has it is left alone).
if ((dry)); then
  run git -C "$src" apply --index "$patch_file"
elif git -C "$src" apply --check -R "$patch_file" 2>/dev/null; then
  echo "the patch is already applied in $src"
else
  run git -C "$src" apply --index "$patch_file"
fi

# 3. RADV alone, release, no LLVM (the flags of VIctory-xmem's setup.sh, with
#    every other driver and API off).
if ((dry)) || [[ ! -f $build/build.ninja ]]; then
  run meson setup "$build" "$src" --prefix "$prefix" --libdir lib64 \
    --buildtype release -Db_ndebug=true \
    -Dvulkan-drivers=amd -Dgallium-drivers= -Dplatforms=x11,wayland -Dllvm=disabled \
    -Dgles1=disabled -Dgles2=disabled -Dopengl=false -Dgbm=disabled -Dglx=disabled -Degl=disabled \
    -Dvideo-codecs= -Dvulkan-layers= -Dtools=
else
  echo "reusing the build directory $build"
fi
run ninja -C "$build" -j "$jobs"
run meson install -C "$build"

if ((!dry)) && [[ ! -f $icd ]]; then
  echo "error: the build finished but $icd is missing" >&2
  exit 1
fi

cat <<EOF

Patched RADV in $prefix. tools/linux/play.sh uses it by itself when the
prefix is the default one ($default_prefix), or with
VICTORY_RADV_ICD=$icd. By hand, run the game with (added to the launcher's
own environment, passed into Proton):

  VK_DRIVER_FILES=$icd
  VICTORY_UNIFIED=1      # or auto: on only if this driver passes the probe
  VICTORY_UMA=0

Check it is the one picked: VK_DRIVER_FILES=$icd vulkaninfo --summary
(driverInfo says "Mesa 26.3.1 (git-...)"). RADV_LAZY_L2_WRITEBACK=0 turns
the patch's lazy L2 write-back off.
EOF
