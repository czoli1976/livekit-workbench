# AV2 receiver for Android

A small app that receives the AV2 video of a Workbench call. It uses the LiveKit
Rust SDK (our fork, with dav2d) for everything but the screen:

- `rust/` joins the room, answers the Workbench's peer-to-peer call through the
  shared `relay/` library, draws the pictures and sends statistics back
- `app/` is the screen, in Kotlin

The app receives video over either path. Relay (the default) is peer to peer.
Routed uses our experimental AV2X-enabled LiveKit SFU and its standard room
subscription. Both endpoints need our AV2 SDK; stock servers do not enable it.
Choose "Routed through SFU" in the Android form, or open a Workbench invitation
with `path=routed`. Both modes send receiver statistics back to Workbench.
The app does not publish camera video.

To build it: `build-dav2d.sh DAV2D_SOURCE` once, then `build.sh`. They need the
Android SDK and NDK, Rust's `aarch64-linux-android` target, `cargo-ndk`, Meson
and Ninja.

To join: in the Workbench, open "Let an Android phone join", show the code, scan
it with the phone and tap "Open in the AV2 app".

The Mac's firewall must let the phone in. If it blocks incoming connections for
the Workbench or for `livekit-server`, the phone cannot open the page or join.

## In the emulator

The emulator reaches the computer's 127.0.0.1 at 10.0.2.2, which no firewall
blocks. Give the Workbench 10.0.2.2 as its address, or without a window:

    livekit-workbench --headless --codec av2 --size 640x360 --mbps 0.8 \
        --seconds 60 --no-own-video \
        --phone 10.0.2.2 --phone-url ws://10.0.2.2:7880

The LiveKit server must offer both addresses, in the `rtc` part of its
configuration: `node_ip: 10.0.2.2`, `advertise_internal_ip: true` and
`enable_loopback_candidate: true`. The app sees 10.0.2.2 in the server's address
and then also uses it for the video.
