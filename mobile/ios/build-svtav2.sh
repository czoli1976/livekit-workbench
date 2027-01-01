#!/bin/sh
# Builds SVT-AV2 for arm64 iOS via the shared scripts/build-svtav2.sh.
#   mobile/ios/build-svtav2.sh [--src DIR]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ $# -ge 1 ] && [ -d "$1" ]; then
  src="$1"
  shift
  exec "$here/../../scripts/build-svtav2.sh" ios --src "$src" --out "$here/target/av2" "$@"
fi
exec "$here/../../scripts/build-svtav2.sh" ios --out "$here/target/av2" "$@"
