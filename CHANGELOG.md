# Changelog

## 3.0.0

Workbench 3.0 adds a call whose video does not go through the LiveKit server, experimental AV2, an info window, a way for a phone to join, and a camera preview drawn by macOS. Tested on macOS with this app's fork of the LiveKit Rust SDK, 0.15.0. The SDK commit is the `rev` in `Cargo.toml`.

### New

- **A call that stays on this computer.** With AV2, the video goes from the publisher to the subscriber over a relay on this computer. The LiveKit server carries the offer, the answer and the candidates. The media is UDP.
- **Experimental AV2.** SVT-AV2 encodes and dav2d decodes. The window offers a thread count, a preset, tiles and a flat or grouped profile. The codec is in the build only when `LK_AV2_DIR` is set. The name in the call is `AV2X`.
- **Info window.** It shows the preset, the threads and the tiles the encoder is using, and the CPU of the AV2 encoder and the AV2 decoder.
- **A phone can join.** The app serves a page and a code. The Android receiver in `android/` only receives, over the relay.
- **The idle camera on macOS** is drawn by the system in the window. Its formats are listed without opening the camera.

### Fixed

- **Slanted camera pictures** at widths that are not a multiple of 32. The YUYV conversion takes the row stride from the length of the buffer.
- **Camera sizes** that were missing from the list, or hidden because the list was too short. An empty format list is not kept.
- **High CPU before publishing.** The preview keeps one shared picture, scales at one quarter, one half or three quarters, and redraws once per frame. Idle CPU with the camera on was measured on an earlier version of this work: 33% of a core before, then 24% and 28%.

### Changed

- The app builds against a fork of the LiveKit Rust SDK, 0.15.0. The commit is fixed in `Cargo.toml`. The build scripts leave that commit as it is and do not take an SDK version. `--version` and About read the WebRTC milestone and tag from that commit.

### Known issues

- A connection through the impairment relay can fail on the first try. The app gives up after 5 seconds and tries once more with a new relay. The check of 60 runs was for 2.0 and was not repeated for this release.
- AV2 is offered only over the relay. The routed path is disabled, because LiveKit servers do not accept AV2. `AV2X` is not a registered SDP name.
- 1080p with AV2 is at the limit of an M1 Pro. A 90 second call with test pictures at 5 Mbps ran at 28 to 29 fps for 20 seconds, then WebRTC went down to 720p. The camera was not measured in such a call.
- Relay calls use UDP only.
- On a headless AV2 run, WebRTC logged that the software backend was unavailable for AV2X and that it was falling back. The encoder that ran was SVT-AV2.
- The Android debug APK was built (25 MB). `android/build-dav2d.sh` was not run for that build; it used a dav2d library already on disk. Nothing was installed on a phone.
- The camera drawn by macOS has not been seen with the camera on.
- Tested on macOS (Apple silicon). Linux and Windows were not run for this release.
- There is no prebuilt app.

## 2.0.0

Workbench 2.0 adds audio, network impairment, end-to-end encryption and a
reworked settings panel. Tested with the LiveKit Rust SDK 0.11.0 and
livekit-server 1.13.11.

### New

- **Audio.** Publish a synthetic tone or a microphone next to the video.
  - Opus bitrate from 6 to 510 kbps, DTX and RED.
  - WebRTC's echo cancellation, noise suppression and gain control, on by default.
  - Bitrate, loss, jitter, jitter buffer and concealment for both directions, under the pipeline and in Stats.
- **Network impairment without admin rights.** An in-app TURN relay carries
  both of the app's connections. It adds loss, delay, jitter and a rate cap,
  separately for the publisher's uplink and the subscriber's downlink.
  - Settings change live while connected.
  - Works on macOS, Linux and Windows, with any server.
- **End-to-end encryption** with a shared passphrase, including in the browser
  viewers the app opens.
- **Sources panel.** Camera and microphone sit together at the top of the
  settings, each with its own options that fold out.
- **What the SFU measures.** The Server tab shows the local server's own loss,
  jitter, RTT and reordering in each direction, and its connection quality
  score.
- **Settings are remembered** between launches.
- **Preview before connecting.** The chosen input shows in the local tile
  straight away, and the app starts on the system camera.
- **End-to-end test suite.** `scripts/e2e.sh` runs 16 headless round trips
  through a running server. It covers codecs and layers, the publish
  lifecycle, layer requests, audio, E2EE, impairment, the relay retry and
  live input switching.

### Fixed

- The app could hang when the camera was not allowed or did not respond.
- A failed input ended the whole publish, and later input changes did
  nothing. The track now stays published: pick another input.
- Undocked previews were blurry. Previews now follow the size they are
  drawn at.
- The server's traffic and packet rates read 0 most of the time.
- The Linux build failed to link.

### Changed

- Screen sharing is hidden from the input list for now. The engine still
  supports it, and headless runs can test it with `--source screen`.

### Known issues

- Now and then a connection through the impairment relay does not connect
  on the first try. Before the retry it was about one in twenty. No packet
  passes the relay for that connection; the cause lies between WebRTC's TURN
  client and the relay and is not yet found. The app now gives up on the
  first try after 5 s and tries once more with a new relay. In 60 runs after
  the change the first try never failed; the retry itself is tested by
  forcing the first try to time out.
- Tested on macOS (Apple silicon). Linux and Windows are built and
  unit-tested in CI but not run by hand.
- This release is the source tag; build with `scripts/build.sh` or
  `scripts/build.ps1`. There is no prebuilt app.
