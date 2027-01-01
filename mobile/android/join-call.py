#!/usr/bin/env python3
"""Launch AV2 Call on the connected Android phone against the local test SFU.

Generates a local development token (never bundled in the APK). By default the
token grants both publish and subscribe so two-way video/audio can be tested.

Usage:
  python3 join-call.py [room] [--recv-only] [--path routed|relay] [--identity ID]
"""
import argparse
import base64
import hashlib
import hmac
import json
import os
import shlex
import shutil
import subprocess
import time
import urllib.parse
from pathlib import Path


def b64(value: bytes) -> bytes:
    return base64.urlsafe_b64encode(value).rstrip(b"=")


def make_token(room: str, identity: str, name: str, can_publish: bool) -> str:
    now = int(time.time())
    claims = {
        "iss": "devkey",
        "sub": identity,
        "name": name,
        "nbf": now - 5,
        "exp": now + 3600,
        "video": {
            "roomJoin": True,
            "room": room,
            "canPublish": can_publish,
            "canSubscribe": True,
            "canPublishData": True,
        },
    }
    parts = b".".join(
        b64(json.dumps(x, separators=(",", ":")).encode())
        for x in [{"alg": "HS256", "typ": "JWT"}, claims]
    )
    return (parts + b"." + b64(hmac.new(b"secret", parts, hashlib.sha256).digest())).decode()


def resolve_adb() -> str:
    exe = "adb.exe" if os.name == "nt" else "adb"
    for key in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        sdk = os.environ.get(key)
        if not sdk:
            continue
        candidate = Path(sdk) / "platform-tools" / exe
        if candidate.is_file():
            return str(candidate)
    found = shutil.which("adb")
    if found:
        return found
    raise SystemExit(
        "adb not found. Set ANDROID_HOME or ANDROID_SDK_ROOT, or put adb on PATH."
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("room", nargs="?", default="workbench")
    parser.add_argument("--recv-only", action="store_true")
    parser.add_argument("--path", choices=["routed", "relay"], default="routed")
    parser.add_argument("--codec", default="")
    parser.add_argument("--preset", type=int, default=None)
    parser.add_argument("--threads", type=int, default=None)
    parser.add_argument("--degradation", default="")
    parser.add_argument("--tile-cols", type=int, default=None)
    parser.add_argument("--tile-rows", type=int, default=None)
    parser.add_argument("--identity", default="android-call-phone")
    parser.add_argument("--name", default="Xiaomi M2011K2G")
    parser.add_argument("--serial", default=None)
    parser.add_argument("--port", type=int, default=17980)
    args = parser.parse_args()

    token = make_token(args.room, args.identity, args.name, not args.recv_only)
    params = {
        "url": f"ws://127.0.0.1:{args.port}",
        "token": token,
        "room": args.room,
        "path": args.path,
    }
    if args.codec:
        params["codec"] = args.codec
    if args.preset is not None:
        params["preset"] = str(args.preset)
    if args.threads is not None:
        params["threads"] = str(args.threads)
    if args.degradation:
        params["degradation"] = args.degradation
    if args.tile_cols is not None:
        params["tileCols"] = str(args.tile_cols)
    if args.tile_rows is not None:
        params["tileRows"] = str(args.tile_rows)
    uri = "av2call://join?" + urllib.parse.urlencode(params)

    adb_base = [resolve_adb()]
    if args.serial:
        adb_base += ["-s", args.serial]

    subprocess.run(
        adb_base + ["reverse", f"tcp:{args.port}", f"tcp:{args.port}"],
        check=True,
        stdout=subprocess.DEVNULL,
    )
    cmd = (
        "am start -W -a android.intent.action.VIEW -d "
        + shlex.quote(uri)
        + " -n io.github.czoli1976.av2call/.MainActivity"
    )
    result = subprocess.run(adb_base + ["shell", cmd], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    mode = "receive-only" if args.recv_only else "two-way"
    print(f"Launched AV2 Call ({mode}, {args.path}) in room '{args.room}' (exit {result.returncode})")
    if result.returncode != 0:
        print(result.stdout)
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
