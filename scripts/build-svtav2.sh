#!/usr/bin/env bash
# Shared SVT-AV2 builder for Desktop (macos/linux), iOS (arm64), and Android (arm64-v8a).
#
# Usage:
#   scripts/build-svtav2.sh <macos|linux|ios|android> [--src DIR] [--out DIR]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:?Usage: scripts/build-svtav2.sh <macos|linux|ios|android> [--src DIR] [--out DIR]}"
shift

SRC="${SVT_AV2_SRC:-}"
OUT=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --src) SRC="${2:?--src needs a directory}"; shift 2 ;;
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

if [[ -z "$SRC" ]]; then
  for cand in \
    "$ROOT/../SVT-AV2-nv12" \
    "$ROOT/../av2-call-apps/third_party/SVT-AV2-merged" \
    "$ROOT/../android-av2-call/third_party/SVT-AV2-merged"; do
    if [[ -f "$cand/Source/API/svt_av2_enc.h" ]]; then
      SRC="$cand"
      break
    fi
  done
fi
[[ -n "$SRC" && -f "$SRC/Source/API/svt_av2_enc.h" ]] || {
  echo "error: SVT-AV2 source not found; pass --src DIR or set SVT_AV2_SRC" >&2
  exit 1
}
SRC="$(cd "$SRC" && pwd)"

case "$TARGET" in
  macos|linux)
    OUT="${OUT:-$ROOT/target/av2}"
    BUILD="$ROOT/target/svtav2-$TARGET/$(basename "$SRC")"
    ;;
  ios)
    OUT="${OUT:-$ROOT/mobile/ios/target/av2}"
    BUILD="$ROOT/mobile/ios/target/svtav2/$(basename "$SRC")"
    ;;
  android)
    OUT="${OUT:-$ROOT/mobile/android/target/av2}"
    BUILD="$ROOT/mobile/android/target/svtav2/$(basename "$SRC")"
    ;;
  *)
    echo "Unsupported SVT-AV2 target: $TARGET" >&2
    exit 2
    ;;
esac

mkdir -p "$OUT/lib" "$OUT/include" "$BUILD/out"

COMMON_FLAGS=(
  -G Ninja
  -DCMAKE_BUILD_TYPE=Release
  -DBUILD_SHARED_LIBS=ON
  -DBUILD_APPS=OFF
  -DBUILD_TESTING=OFF
  -DENABLE_SVE=OFF
  -DENABLE_SVE2=OFF
  -DCMAKE_LIBRARY_OUTPUT_DIRECTORY="$BUILD/out"
)

case "$TARGET" in
  macos)
    cmake -S "$SRC" -B "$BUILD" "${COMMON_FLAGS[@]}"
    cmake --build "$BUILD" --target svtav2 -j8
    dylib="$(find "$BUILD/out" "$BUILD" "$SRC/Bin" -name "libsvtav2*.dylib" -type f 2>/dev/null | head -1 || true)"
    [[ -n "$dylib" ]] || { echo "libsvtav2.dylib not found" >&2; exit 1; }
    cp "$dylib" "$OUT/lib/libsvtav2.dylib"
    chmod 755 "$OUT/lib/libsvtav2.dylib"
    install_name_tool -id "$OUT/lib/libsvtav2.dylib" "$OUT/lib/libsvtav2.dylib"
    ;;
  linux)
    cmake -S "$SRC" -B "$BUILD" "${COMMON_FLAGS[@]}" \
      -DCMAKE_SHARED_LINKER_FLAGS="-Wl,-soname,libsvtav2.so"
    cmake --build "$BUILD" --target svtav2 -j8
    so="$(find "$BUILD/out" "$BUILD" "$SRC/Bin" -name "libsvtav2.so*" -type f 2>/dev/null | head -1 || true)"
    [[ -n "$so" ]] || { echo "libsvtav2.so not found" >&2; exit 1; }
    cp "$so" "$OUT/lib/libsvtav2.so"
    ;;
  ios)
    sdk="$(xcrun --sdk iphoneos --show-sdk-path)"
    min_ios="${IPHONEOS_DEPLOYMENT_TARGET:-16.0}"
    # Just below the decoder, so that received video goes first
    thread_flags="-include '$ROOT/scripts/ios-codec-threads.h' -DCODEC_THREADS_ENV='\"AV2CALL_URGENT_THREADS\"'"
    thread_flags+=" -DCODEC_THREADS_NAME='\"Encoder\"' -DCODEC_THREADS_CLASS=QOS_CLASS_USER_INITIATED -DCODEC_THREADS_RELATIVE=-3"
    cmake -S "$SRC" -B "$BUILD" "${COMMON_FLAGS[@]}" \
      -DCMAKE_SYSTEM_NAME=iOS \
      -DCMAKE_C_FLAGS="$thread_flags" \
      -DCMAKE_OSX_SYSROOT="$sdk" \
      -DCMAKE_OSX_ARCHITECTURES=arm64 \
      -DCMAKE_OSX_DEPLOYMENT_TARGET="$min_ios" \
      -DCMAKE_INSTALL_NAME_DIR="@rpath" \
      -DCMAKE_BUILD_WITH_INSTALL_RPATH=ON \
      -DCMAKE_OUTPUT_DIRECTORY="$BUILD/out"
    cmake --build "$BUILD" --target svtav2 -j4
    dylib="$(find "$BUILD/out" "$BUILD" "$SRC/Bin" -name "libsvtav2*.dylib" -type f 2>/dev/null | head -1 || true)"
    [[ -n "$dylib" ]] || { echo "libsvtav2.dylib not found" >&2; exit 1; }
    cp "$dylib" "$OUT/lib/libsvtav2.dylib"
    chmod 755 "$OUT/lib/libsvtav2.dylib"
    install_name_tool -id "@rpath/libsvtav2.dylib" "$OUT/lib/libsvtav2.dylib"
    ;;
  android)
    sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    ndk="${ANDROID_NDK_HOME:-$(ls -d "$sdk"/ndk/* 2>/dev/null | sort -V | tail -1)}"
    [[ -n "$ndk" && -d "$ndk" ]] || { echo "ANDROID_NDK_HOME not found" >&2; exit 1; }
    cmake -S "$SRC" -B "$BUILD" "${COMMON_FLAGS[@]}" \
      -DCMAKE_TOOLCHAIN_FILE="$ndk/build/cmake/android.toolchain.cmake" \
      -DANDROID_ABI=arm64-v8a \
      -DANDROID_PLATFORM=android-26 \
      -DANDROID_STL=c++_static \
      -DCMAKE_SHARED_LINKER_FLAGS="-Wl,-z,max-page-size=16384 -Wl,-soname,libsvtav2.so"
    cmake --build "$BUILD" --target svtav2 -j4
    so="$(find "$BUILD/out" "$BUILD" "$SRC/Bin" -name "libsvtav2.so" -type f 2>/dev/null | head -1 || true)"
    [[ -n "$so" ]] || { echo "libsvtav2.so not found" >&2; exit 1; }
    cp "$so" "$OUT/lib/libsvtav2.so"
    ;;
esac

cp "$SRC"/Source/API/*.h "$OUT/include/"
echo "==> Installed SVT-AV2 ($TARGET) -> $OUT"
