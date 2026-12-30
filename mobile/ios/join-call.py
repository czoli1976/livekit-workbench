#!/usr/bin/env python3
"""Generate a local dev invite link for AV2 Call on iPhone and optionally launch
the app via xcrun devicectl.

Never bundles server secrets in the iOS app. Uses the local SFU's dev key.

Usage:
  python3 join-call.py [room] [--host 192.168.x.x] [--codec av2] [--preset 12]
                       [--threads 4] [--degradation disabled] [--device UDID]
"""
import argparse
import base64
import hashlib
import hmac
import json
import socket
import subprocess
import time
import urllib.parse


def b64(value: bytes) -> bytes:
    return base64.urlsafe_b64encode(value).rstrip(b"=")


def detect_lan_ip() -> str:
    try:
        out = subprocess.check_output(["ipconfig", "getifaddr", "en0"], text=True).strip()
        if out:
            return out
    except Exception:
        pass
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except Exception:
        return "127.0.0.1"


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
            "canUpdateOwnMetadata": True,
        },
    }
    parts = b".".join(
        b64(json.dumps(x, separators=(",", ":")).encode())
        for x in [{"alg": "HS256", "typ": "JWT"}, claims]
    )
    return (parts + b"." + b64(hmac.new(b"secret", parts, hashlib.sha256).digest())).decode()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("room", nargs="?", default="workbench")
    parser.add_argument("--recv-only", action="store_true")
    parser.add_argument("--path", choices=["routed", "relay"], default="routed")
    parser.add_argument("--codec", default="")
    parser.add_argument("--size", default="", help="Video size WxH, e.g. 640x360 or 1280x720")
    parser.add_argument("--fps", type=int, default=None)
    parser.add_argument("--mbps", type=float, default=None)
    parser.add_argument("--preset", type=int, default=None)
    parser.add_argument("--threads", type=int, default=None)
    parser.add_argument("--degradation", default="")
    parser.add_argument("--tile-cols", type=int, default=None)
    parser.add_argument("--tile-rows", type=int, default=None)
    parser.add_argument("--identity", default="ios-call-iphone")
    parser.add_argument("--name", default="iPhone")
    parser.add_argument("--host", default=None, help="Mac LAN IP (auto-detected from en0 if omitted)")
    parser.add_argument("--port", type=int, default=17980)
    parser.add_argument("--device", default=None, help="Optional iPhone UDID/name for devicectl launch")
    parser.add_argument("--console", action="store_true", help="Stream app stdout/stderr to terminal")
    args = parser.parse_args()

    host = args.host or detect_lan_ip()
    token = make_token(args.room, args.identity, args.name, not args.recv_only)
    params = {
        "url": f"ws://{host}:{args.port}",
        "token": token,
        "room": args.room,
        "path": args.path,
    }
    if args.codec:
        params["codec"] = args.codec
    if args.size and "x" in args.size.lower():
        w_str, h_str = args.size.lower().split("x", 1)
        params["width"] = w_str.strip()
        params["height"] = h_str.strip()
    if args.fps is not None:
        params["fps"] = str(args.fps)
    if args.mbps is not None:
        params["mbps"] = str(args.mbps)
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

    uri = "av2call://join?" + urllib.parse.urlencode(params, quote_via=urllib.parse.quote)
    mode = "receive-only" if args.recv_only else "two-way"
    print(f"Prepared AV2 Call iOS link ({mode}, {args.path}, ws://{host}:{args.port}, room='{args.room}')")

    if args.device:
        cmd = [
            "xcrun", "devicectl", "device", "process", "launch",
            "--device", args.device,
            "--terminate-existing",
            "--payload-url", uri,
        ]
        if args.console:
            cmd.append("--console")
        cmd.append("io.github.czoli1976.av2call")
        if args.console:
            return subprocess.call(cmd)
        res = subprocess.run(cmd, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        print(res.stdout.strip())
        return res.returncode

    print(uri)
    print("Pass --device <UDID> to launch directly on a connected iPhone via devicectl.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
