#!/bin/sh
# Builds latest dav2d for arm64-v8a Android via the shared scripts/build-dav2d.sh.
#   mobile/android/build-dav2d.sh [--offline] [--src DIR]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ $# -ge 1 ] && [ -d "$1" ]; then
  src="$1"
  shift
  exec "$here/../../scripts/build-dav2d.sh" android --src "$src" --out "$here/target/av2" "$@"
fi
exec "$here/../../scripts/build-dav2d.sh" android --out "$here/target/av2" "$@"
