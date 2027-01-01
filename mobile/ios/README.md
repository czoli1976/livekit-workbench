# AV2 Call for iOS (real arm64 iPhone)

Two-way LiveKit video calling app for iOS with experimental AV2X (SVT-AV2 encode + dav2d decode), VP8, VP9, AV1, H.264, and H.265, matching the Android `AV2 Call` app and laid out to live alongside `android/` under the `livekit-workbench` repo.

## Layout

- `rust/` — Rust static library (`libav2call.a`, `aarch64-apple-ios`) sharing `call.rs` with Android behind a thin C-FFI bridge (`ios.rs` / `include/av2call.h`).
- `Av2Call/` — SwiftUI app (`HomeView`, `PreviewView`, `CallView`, `SettingsSheetView`, `CodecBadgeView` with unmodified AOMedia AV2 and VideoLAN dav1d SVGs in `Assets.xcassets`, `CameraManager` NV12 capture, `RemoteVideoView` via `AVSampleBufferDisplayLayer`, `AudioSessionManager`, `SystemMetricsMonitor`).
- `Av2Call.xcodeproj` — Xcode project targeting real arm64 iPhones (`iphoneos`, iOS 16.0+, `io.github.czoli1976.av2call`).
- `build-dav2d.sh`, `build-svtav2.sh`, `build.sh` — cross-compile codecs, Rust engine, and signed `.app`.
- `join-call.py` — local dev token & `av2call://join?...` launcher via `xcrun devicectl`.

## Build (when the Mac is free from benchmarks)

1. Cross-compile `dav2d` (static `libdav2d.a`) and `SVT-AV2` (dynamic `libsvtav2.dylib`, embedded & signed into `Av2Call.app/Frameworks/` to avoid `libaom` symbol clashes). `build-svtav2.sh` does not download SVT-AV2 source, so point it at your checkout via `--src` or `SVT_AV2_SRC`:
   ```sh
   ./build-dav2d.sh
   ./build-svtav2.sh --src /path/to/SVT-AV2
   # or: SVT_AV2_SRC=/path/to/SVT-AV2 ./build-svtav2.sh
   ```
2. Build the Rust static library and signed iOS app. Contributors should pass their own Apple signing team ID via `DEVELOPMENT_TEAM` (or use `--no-sign` for an unsigned build):
   ```sh
   DEVELOPMENT_TEAM=YOURTEAMID ./build.sh
   ```
3. Install on a connected iPhone and launch:
   ```sh
   xcrun devicectl device install app --device <UDID> target/DerivedData/Build/Products/Release-iphoneos/Av2Call.app
   python3 join-call.py --device <UDID> --codec av2 --preset 13 --threads 4
   ```

## Performance functions

Call Settings has a collapsed section, "Advanced: performance". Everything in it is off by default, changes count from the next call, and the state is logged when a call starts.

- **Urgent codec threads:** the worker threads of dav2d and SVT-AV2 give themselves the user-initiated class, the encoder just below the decoder. `scripts/ios-codec-threads.h` does this, so both codecs must be built with the scripts here.
- **Heat reading, Camera pressure reading, Low Power Mode reading:** only written to the log.
- **Send half the frames when hot:** lowers the frame rate while iOS reports serious heat or camera pressure. "All functions" does not turn it on.
