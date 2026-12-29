#!/bin/sh
# Builds latest dav2d for arm64 iOS via the shared scripts/build-dav2d.sh.
#   mobile/ios/build-dav2d.sh [--offline] [--src DIR]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
exec "$here/../../scripts/build-dav2d.sh" ios --out "$here/target/av2" "$@"
