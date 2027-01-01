#!/bin/sh
# Builds the Android AV2 Call APK (arm64-v8a).
# Automatically fetches and builds the latest upstream dav2d before compiling.
#
#   mobile/android/build.sh [--offline]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"

DAV2D_ARGS=""
for arg in "$@"; do
  case "$arg" in
    --offline) DAV2D_ARGS="--offline" ;;
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done

sdk=${ANDROID_HOME:-$HOME/Library/Android/sdk}
export ANDROID_HOME="$sdk"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$(ls -d "$sdk"/ndk/* | sort -V | tail -1)}"
export LK_AV2_DIR="$PWD/target/av2"

# Always ensure the latest upstream dav2d is built for arm64-v8a Android.
"$here/build-dav2d.sh" $DAV2D_ARGS

# Build SVT-AV2 automatically on first run if not staged yet and source is available.
if [ ! -f "$LK_AV2_DIR/lib/libsvtav2.so" ]; then
  "$here/build-svtav2.sh" || echo "warning: SVT-AV2 not built; continuing with dav2d decode only" >&2
fi

default_webrtc="$PWD/../../../livekit-workbench-av2/android/rust/target/release/build/scratch-f65a228a168d270c/out/livekit_webrtc/livekit/android-arm64-release-webrtc-a6e4448/android-arm64-release"
WEBRTC_ROOT="$here/target/webrtc-android-arm64-release"
WEBRTC_DIR="$WEBRTC_ROOT/android-arm64-release"
if [ -z "${LK_CUSTOM_WEBRTC:-}" ]; then
  if [ -f "$WEBRTC_DIR/lib/libwebrtc.a" ]; then
    export LK_CUSTOM_WEBRTC="$WEBRTC_DIR"
  elif [ -d "$default_webrtc" ]; then
    export LK_CUSTOM_WEBRTC="$default_webrtc"
  else
    echo "Downloading prebuilt Android libwebrtc..."
    mkdir -p "$WEBRTC_ROOT"
    curl -fL --proto '=https' --proto-redir '=https' --retry 3 -o "$WEBRTC_ROOT/webrtc.zip" \
      "https://github.com/livekit/rust-sdks/releases/download/webrtc-a6e4448/webrtc-android-arm64-release.zip"
    unzip -qo "$WEBRTC_ROOT/webrtc.zip" -d "$WEBRTC_ROOT"
    rm -f "$WEBRTC_ROOT/webrtc.zip"
    export LK_CUSTOM_WEBRTC="$WEBRTC_DIR"
  fi
fi

(cd rust && cargo ndk -t arm64-v8a -P 26 -o ../app/src/main/jniLibs build --release)

# Bundle shared SVT-AV2 encoder when present.
if [ -f "$LK_AV2_DIR/lib/libsvtav2.so" ]; then
  cp "$LK_AV2_DIR/lib/libsvtav2.so" app/src/main/jniLibs/arm64-v8a/
fi

# The Java half of the WebRTC that the SDK's build uses
mkdir -p app/libs
if [ -n "${LK_CUSTOM_WEBRTC:-}" ] && [ -f "$LK_CUSTOM_WEBRTC/libwebrtc.jar" ]; then
  cp "$LK_CUSTOM_WEBRTC/libwebrtc.jar" app/libs/
else
  cp "$(find rust/target -name libwebrtc.jar | head -1)" app/libs/
fi

rm -rf app/build/outputs/apk
./gradlew --quiet assembleDebug
ls -l app/build/outputs/apk/debug/app-debug.apk
