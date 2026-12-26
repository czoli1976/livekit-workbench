#!/bin/sh
# Builds the Android receiver. Run build-dav2d.sh once before it.
#   android/build.sh            makes app/build/outputs/apk/debug/app-debug.apk
set -eu
cd "$(dirname "$0")"
sdk=${ANDROID_HOME:-$HOME/Library/Android/sdk}
export ANDROID_HOME="$sdk"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$(ls -d "$sdk"/ndk/* | sort -V | tail -1)}"
export LK_AV2_DIR="$PWD/target/av2"
[ -f "$LK_AV2_DIR/lib/libdav2d.a" ] || { echo "Run build-dav2d.sh first." >&2; exit 1; }
(cd rust && cargo ndk -t arm64-v8a -P 26 -o ../app/src/main/jniLibs build --release)
# The Java half of the WebRTC that the SDK's build downloaded
mkdir -p app/libs
cp "$(find rust/target -name libwebrtc.jar | head -1)" app/libs/
# An updated package keeps the space of the old one
rm -rf app/build/outputs/apk
./gradlew --quiet assembleDebug
ls -l app/build/outputs/apk/debug/app-debug.apk
