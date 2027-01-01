#!/usr/bin/env bash
# Shared auto-updating dav2d builder for Desktop (macos/linux), iOS (arm64), and Android (arm64-v8a).
#
# Automatically fetches the latest upstream dav2d `main` commit from
# https://code.videolan.org/videolan/dav2d.git (unless --offline or DAV2D_SRC is set),
# compares it against the last built commit in `<out>/.dav2d-rev`, and rebuilds
# libdav2d.a + headers whenever a newer version is available.
#
# Usage:
#   scripts/build-dav2d.sh <macos|linux|ios|android> [--out DIR] [--src DIR] [--offline] [--yes]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:?Usage: scripts/build-dav2d.sh <macos|linux|ios|android> [--out DIR] [--src DIR] [--offline] [--yes]}"
shift

DAV2D_REPO="${DAV2D_REPO:-https://code.videolan.org/videolan/dav2d.git}"
DAV2D_BRANCH="${DAV2D_BRANCH:-main}"
SRC="${DAV2D_SRC:-}"
OUT=""
OFFLINE="${DAV2D_OFFLINE:-0}"
YES="${DAV2D_YES:-0}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --src) SRC="${2:?--src needs a directory}"; shift 2 ;;
    --offline) OFFLINE=1; shift ;;
    --yes|-y) YES=1; shift ;;
    -h|--help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

confirm() {
  [[ "$YES" == "1" ]] && return 0
  if [[ ! -t 0 ]]; then
    echo "error: confirmation required ($1); pass --yes or set DAV2D_YES=1" >&2
    exit 1
  fi
  read -r -p "$1 [y/N] " reply
  [[ "$reply" =~ ^[Yy] ]]
}

case "$TARGET" in
  macos|linux)
    OUT="${OUT:-$ROOT/target/av2}"
    WORK="$ROOT/target/dav2d-$TARGET"
    ;;
  ios)
    OUT="${OUT:-$ROOT/mobile/ios/target/av2}"
    WORK="$ROOT/mobile/ios/target/dav2d"
    ;;
  android)
    OUT="${OUT:-$ROOT/mobile/android/target/av2}"
    WORK="$ROOT/mobile/android/target/dav2d"
    ;;
  *)
    echo "Unsupported dav2d target: $TARGET (expected macos, linux, ios, or android)" >&2
    exit 2
    ;;
esac

# Manage shared upstream dav2d clone unless caller pinned --src / DAV2D_SRC.
if [[ -z "$SRC" ]]; then
  SRC="$ROOT/target/dav2d-src"
  if [[ ! -d "$SRC/.git" ]]; then
    if [[ "$OFFLINE" == "1" ]]; then
      echo "error: dav2d source not cached at $SRC and --offline was set" >&2
      exit 1
    fi
    confirm "Clone dav2d source from $DAV2D_REPO ($DAV2D_BRANCH) into $SRC?" || {
      echo "error: dav2d download declined" >&2
      exit 1
    }
    echo "==> Cloning latest dav2d ($DAV2D_REPO @ $DAV2D_BRANCH)..."
    mkdir -p "$(dirname "$SRC")"
    git clone --depth 1 --branch "$DAV2D_BRANCH" "$DAV2D_REPO" "$SRC"
  elif [[ "$OFFLINE" != "1" ]]; then
    echo "==> Checking for latest dav2d updates ($DAV2D_REPO @ $DAV2D_BRANCH)..."
    if git -C "$SRC" fetch --depth 1 origin "$DAV2D_BRANCH" 2>/dev/null; then
      git -C "$SRC" reset --hard --quiet FETCH_HEAD
    else
      echo "warning: could not reach $DAV2D_REPO; using cached dav2d checkout" >&2
    fi
  fi
fi

SRC="$(cd "$SRC" && pwd)"
CLEAN_GIT=0
if git -C "$SRC" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  REV="$(git -C "$SRC" rev-parse HEAD)"
  SHORT_REV="$(git -C "$SRC" rev-parse --short HEAD)"
  if [[ -z "$(git -C "$SRC" status --porcelain 2>/dev/null)" ]]; then
    CLEAN_GIT=1
  else
    SHORT_REV="${SHORT_REV}-dirty"
  fi
else
  REV="local"
  SHORT_REV="local"
fi

mkdir -p "$OUT/lib" "$OUT/include" "$WORK"

STAMP="$OUT/.dav2d-rev"
THREADS_HEADER="$ROOT/scripts/ios-codec-threads.h"
if [[ "$TARGET" == "ios" && "$THREADS_HEADER" -nt "$STAMP" ]]; then
  rm -f "$STAMP" # Built without the header, or with an older one
fi
if [ $CLEAN_GIT -eq 1 && -f "$OUT/lib/libdav2d.a" && -f "$OUT/include/dav2d/dav2d.h" && -f "$STAMP" ]] && [[ "$(cat "$STAMP")" == "$REV" ]]; then
  echo "==> dav2d ($TARGET) already up-to-date at $SHORT_REV ($OUT)"
  exit 0
fi

echo "==> Building dav2d ($TARGET) @ $SHORT_REV -> $OUT"

MESON_ARGS=(
  --buildtype release
  --default-library static
  -Denable_tools=false
  -Denable_tests=false
  -Denable_examples=false
)

case "$TARGET" in
  macos|linux)
    ;;
  ios)
    sdk="$(xcrun --sdk iphoneos --show-sdk-path)"
    cc="$(xcrun --sdk iphoneos --find clang)"
    ar="$(xcrun --sdk iphoneos --find ar)"
    strip_bin="$(xcrun --sdk iphoneos --find strip)"
    min_ios="${IPHONEOS_DEPLOYMENT_TARGET:-16.0}"
    cat > "$WORK/ios-arm64.ini" <<END
[binaries]
c = '$cc'
ar = '$ar'
strip = '$strip_bin'

[built-in options]
c_args = ['-arch', 'arm64', '-isysroot', '$sdk', '-miphoneos-version-min=$min_ios', '-include', '$THREADS_HEADER', '-DCODEC_THREADS_ENV="SVT_AV2_URGENT_THREADS"', '-DCODEC_THREADS_NAME="Decoder"', '-DCODEC_THREADS_CLASS=QOS_CLASS_USER_INITIATED', '-DCODEC_THREADS_RELATIVE=0']
c_link_args = ['-arch', 'arm64', '-isysroot', '$sdk', '-miphoneos-version-min=$min_ios']

[host_machine]
system = 'darwin'
subsystem = 'ios'
cpu_family = 'aarch64'
cpu = 'arm64'
endian = 'little'
END
    MESON_ARGS+=(--cross-file "$WORK/ios-arm64.ini")
    ;;
  android)
    sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    ndk="${ANDROID_NDK_HOME:-$(ls -d "$sdk"/ndk/* 2>/dev/null | sort -V | tail -1)}"
    [[ -n "$ndk" && -d "$ndk" ]] || { echo "error: ANDROID_NDK_HOME not found" >&2; exit 1; }
    bin="$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)"
    cat > "$WORK/android-arm64.ini" <<END
[binaries]
c = '$bin/aarch64-linux-android26-clang'
ar = '$bin/llvm-ar'
strip = '$bin/llvm-strip'

[host_machine]
system = 'android'
cpu_family = 'aarch64'
cpu = 'aarch64'
endian = 'little'
END
    MESON_ARGS+=(--cross-file "$WORK/android-arm64.ini")
    ;;
esac

rm -rf "$WORK/build"
meson setup "$WORK/build" "$SRC" "${MESON_ARGS[@]}"
ninja -C "$WORK/build"

lib="$(find "$WORK/build/src" -name libdav2d.a | head -1)"
[[ -n "$lib" ]] || { echo "error: libdav2d.a not found in $WORK/build/src" >&2; exit 1; }
cp "$lib" "$OUT/lib/libdav2d.a"

rm -rf "$OUT/include/dav2d"
cp -R "$SRC/include/dav2d" "$OUT/include/"
find "$WORK/build/include" -name '*.h' -path '*dav2d*' -exec cp {} "$OUT/include/dav2d/" \;

if [[ $CLEAN_GIT -eq 1 ]]; then
  printf '%s\n' "$REV" > "$STAMP"
else
  rm -f "$STAMP"
fi
echo "==> Installed dav2d ($TARGET) @ $SHORT_REV -> $OUT/lib/libdav2d.a"
