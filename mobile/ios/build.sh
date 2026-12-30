#!/bin/sh
# Builds the iOS AV2 Call app for real arm64 iPhones (iphoneos).
# Automatically fetches and builds the latest upstream dav2d before compiling.
#
#   mobile/ios/build.sh [--rust-only | --no-sign | --offline]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"

RUST_ONLY=0
NO_SIGN=0
DAV2D_ARGS=""
for arg in "$@"; do
  case "$arg" in
    --rust-only) RUST_ONLY=1 ;;
    --no-sign) NO_SIGN=1 ;;
    --offline) DAV2D_ARGS="--offline" ;;
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done

export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-16.0}"
export LK_AV2_DIR="$here/target/av2"

# Always ensure the latest upstream dav2d is built for arm64 iOS.
"$here/build-dav2d.sh" $DAV2D_ARGS

# Build SVT-AV2 automatically on first run if not staged yet, or if the staged one is
# older than the header that lets the app make its threads urgent.
# The Xcode project links and embeds Vendor/lib/libsvtav2.dylib, so require it
# (and never fall back to a stale copy from a previous build if missing here).
if [ ! -f "$LK_AV2_DIR/lib/libsvtav2.dylib" ] ||
  [ "$here/../../scripts/ios-codec-threads.h" -nt "$LK_AV2_DIR/lib/libsvtav2.dylib" ]; then
  "$here/build-svtav2.sh" || {
    echo "error: SVT-AV2 is required to build Av2Call. Provide source via SVT_AV2_SRC or run ./build-svtav2.sh --src <path>." >&2
    exit 1
  }
fi
if [ ! -f "$LK_AV2_DIR/lib/libsvtav2.dylib" ]; then
  echo "error: $LK_AV2_DIR/lib/libsvtav2.dylib not found after build-svtav2.sh" >&2
  exit 1
fi

# Prebuilt iOS libwebrtc (matches webrtc-sys/build WEBRTC_TAG=webrtc-a6e4448)
WEBRTC_ROOT="$here/target/webrtc-ios-device-arm64-release"
WEBRTC_DIR="$WEBRTC_ROOT/ios-device-arm64-release"
if [ -z "${LK_CUSTOM_WEBRTC:-}" ]; then
  # Reuse an existing cached iOS libwebrtc if present in sibling checkout
  sib_webrtc="$here/../../../av2-call-apps/ios/target/webrtc-ios-device-arm64-release/ios-device-arm64-release"
  if [ -f "$WEBRTC_DIR/lib/libwebrtc.a" ]; then
    export LK_CUSTOM_WEBRTC="$WEBRTC_DIR"
  elif [ -f "$sib_webrtc/lib/libwebrtc.a" ]; then
    export LK_CUSTOM_WEBRTC="$sib_webrtc"
  else
    echo "Downloading prebuilt iOS libwebrtc..."
    mkdir -p "$WEBRTC_ROOT"
    curl --proto '=https' --tlsv1.2 -fL --retry 3 -o "$WEBRTC_ROOT/webrtc.zip" \
      "https://github.com/livekit/rust-sdks/releases/download/webrtc-a6e4448/webrtc-ios-device-arm64-release.zip"
    unzip -qo "$WEBRTC_ROOT/webrtc.zip" -d "$WEBRTC_ROOT"
    rm -f "$WEBRTC_ROOT/webrtc.zip"
    export LK_CUSTOM_WEBRTC="$WEBRTC_DIR"
  fi
fi

# Cross-compile Rust staticlib for real iPhone (arm64)
SDKROOT=$(xcrun --sdk iphoneos --show-sdk-path)
export SDKROOT
export CC_aarch64_apple_ios=$(xcrun --sdk iphoneos --find clang)
export CXX_aarch64_apple_ios=$(xcrun --sdk iphoneos --find clang++)
export AR_aarch64_apple_ios=$(xcrun --sdk iphoneos --find ar)
export CFLAGS_aarch64_apple_ios="-miphoneos-version-min=$IPHONEOS_DEPLOYMENT_TARGET"
export CXXFLAGS_aarch64_apple_ios="-miphoneos-version-min=$IPHONEOS_DEPLOYMENT_TARGET"

(cd rust && cargo build --release --target aarch64-apple-ios)

# Stage Rust staticlib (bundles libwebrtc.a & libdav2d.a), dynamic SVT-AV2, and C header
mkdir -p Vendor/lib Vendor/include
cp rust/target/aarch64-apple-ios/release/libav2call.a Vendor/lib/
cp rust/include/av2call.h Vendor/include/

if [ -f "$LK_AV2_DIR/lib/libsvtav2.dylib" ]; then
  cp "$LK_AV2_DIR/lib/libsvtav2.dylib" Vendor/lib/libsvtav2.dylib
  chmod 755 Vendor/lib/libsvtav2.dylib
fi

ls -lh Vendor/lib/

if [ "$RUST_ONLY" -eq 1 ]; then
  echo "Rust + staged libs complete (--rust-only)."
  exit 0
fi

XCODE_ARGS="-project Av2Call.xcodeproj -scheme Av2Call -configuration Release -sdk iphoneos -destination generic/platform=iOS -derivedDataPath target/DerivedData"
if [ -n "${DEVELOPMENT_TEAM:-}" ]; then
  XCODE_ARGS="$XCODE_ARGS DEVELOPMENT_TEAM=$DEVELOPMENT_TEAM"
fi
if [ "$NO_SIGN" -eq 1 ]; then
  xcodebuild $XCODE_ARGS CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO build
else
  xcodebuild $XCODE_ARGS -allowProvisioningUpdates build
fi

APP="$here/target/DerivedData/Build/Products/Release-iphoneos/Av2Call.app"
echo "Built: $APP"
ls -lh "$APP/Av2Call"
if [ -f "$APP/Frameworks/libsvtav2.dylib" ]; then
  ls -lh "$APP/Frameworks/libsvtav2.dylib"
fi
