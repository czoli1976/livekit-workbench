#!/bin/sh
# Builds dav2d as a static library for 64-bit Arm Android, into android/target/av2.
#   android/build-dav2d.sh DAV2D_SOURCE
set -eu
src=$(cd "$1" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
: "${ANDROID_NDK_HOME:?set it to the NDK folder}"
bin=$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin)
out=$here/target/av2
work=$here/target/dav2d
mkdir -p "$out/lib" "$out/include" "$work"
cat > "$work/android.ini" <<END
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
rm -rf "$work/build"
meson setup "$work/build" "$src" --cross-file "$work/android.ini" \
  --buildtype release --default-library static \
  -Denable_tools=false -Denable_tests=false
ninja -C "$work/build"
cp "$(find "$work/build/src" -name libdav2d.a)" "$out/lib/"
rm -rf "$out/include/dav2d"
cp -R "$src/include/dav2d" "$out/include/"
# Made by the build
find "$work/build/include" -name '*.h' -path '*dav2d*' -exec cp {} "$out/include/dav2d/" \;
echo "$out"
