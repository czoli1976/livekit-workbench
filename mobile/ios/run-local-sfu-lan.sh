#!/usr/bin/env bash
# Launches the existing modified AV2X livekit-server bound to both 127.0.0.1 and
# the Mac's LAN IP so iPhone (over Wi-Fi) and Android (over adb reverse) can
# both join the same room without modifying av2x-integration-artifacts/.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
AV2X_DIR="${AV2X_DIR:-/Users/CZoli/coding/av2x-integration-artifacts}"
AV2X_IP=${AV2X_TEST_IP:-$(ipconfig getifaddr en0)}
if [[ ! "$AV2X_IP" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo 'Set AV2X_TEST_IP to this Mac’s active IPv4 address.' >&2
  exit 2
fi
mkdir -p "$HERE/target"
CFG="$HERE/target/local-av2x-lan.yaml"
cat > "$CFG" <<YAML
port: 17980
bind_addresses: [127.0.0.1, $AV2X_IP]
rtc:
  tcp_port: 17981
  port_range_start: 51000
  port_range_end: 51999
  use_external_ip: false
  ips:
    includes: [$AV2X_IP/32]
room:
  enabled_codecs:
    - mime: audio/PCMU
    - mime: audio/PCMA
    - mime: audio/opus
    - mime: audio/red
    - mime: video/VP8
    - mime: video/H264
    - mime: video/VP9
    - mime: video/AV1
    - mime: video/H265
    - mime: video/rtx
    - mime: video/AV2X
keys:
  devkey: secret
prometheus:
  port: 18980
logging:
  level: info
YAML
if [[ ! -x "$AV2X_DIR/livekit-server" ]]; then
  echo "error: livekit-server not found or not executable at $AV2X_DIR/livekit-server (set AV2X_DIR)" >&2
  exit 1
fi
exec "$AV2X_DIR/livekit-server" --config "$CFG" --dev
