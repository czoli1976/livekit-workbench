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
import ipaddress
import json
import re
import socket
import subprocess
import time
import urllib.parse


# Local SFU from run-local-sfu-lan.sh listens without TLS. Plaintext is only
# accepted for loopback and LAN hosts; any other host must use TLS.
_SAFE_DEVICE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9 ._:@+-]{0,127}$")
_SAFE_HOST = re.compile(r"^[A-Za-z0-9][A-Za-z0-9.-]{0,253}$")
_SAFE_PAYLOAD = re.compile(r"^av2call://join\?[A-Za-z0-9._~:/?&=%-]+$")
_PAYLOAD_CHARS = frozenset(
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~:/?&=%"
)


def b64(value: bytes) -> bytes:
    return base64.urlsafe_b64encode(value).rstrip(b"=")


def detect_lan_ip() -> str:
    for iface in ("en0", "en1"):
        try:
            out = subprocess.check_output(
                ["ipconfig", "getifaddr", iface], text=True
            ).strip()
            if out:
                return out
        except Exception:
            pass
    try:
        hostname = socket.gethostname()
        ip = socket.gethostbyname(hostname)
        if ip and not ip.startswith("127."):
            return ip
    except Exception:
        pass
    return "127.0.0.1"


def is_local_host(host: str) -> bool:
    name = host.strip().rstrip(".").lower()
    if name in {"localhost", "localhost.localdomain"} or name.endswith(".local"):
        return True
    try:
        addr = ipaddress.ip_address(name)
    except ValueError:
        return False
    return bool(addr.is_loopback or addr.is_private or addr.is_link_local)


def safe_host(value: str) -> str:
    host = value.strip()
    if not host or host.startswith("-") or not (
        _SAFE_HOST.fullmatch(host) or _is_ip(host)
    ):
        raise SystemExit(f"invalid --host: {value!r}")
    return str(host)


def _is_ip(value: str) -> bool:
    try:
        ipaddress.ip_address(value)
        return True
    except ValueError:
        return False


def safe_device(value: str) -> str:
    device = value.strip()
    if not device or device.startswith("-") or not _SAFE_DEVICE.fullmatch(device):
        raise SystemExit(f"invalid --device: {value!r}")
    return str(device)


def server_url(host: str, port: int, tls: bool, override: str | None) -> str:
    if override:
        parsed = urllib.parse.urlparse(override)
        if parsed.scheme not in {"ws", "wss"} or not parsed.hostname:
            raise SystemExit("--url must use the ws or wss scheme")
        if parsed.scheme == "ws" and not is_local_host(parsed.hostname):
            raise SystemExit("plaintext WebSocket URLs are only allowed for local or LAN hosts")
        return str(override)
    if port < 1 or port > 65535:
        raise SystemExit(f"invalid --port: {port}")
    if not tls and not is_local_host(host):
        raise SystemExit(
            "plaintext local SFU URLs are only allowed for local or LAN hosts; pass --tls for wss"
        )
    scheme = "wss" if tls else "ws"
    return f"{scheme}://{host}:{port}"


def safe_payload_url(uri: str) -> str:
    if _SAFE_PAYLOAD.fullmatch(uri) is None:
        raise SystemExit("refusing to launch a non-invite payload URL")
    # Rebuild from an allowlist so CLI-derived query values cannot become flags.
    rebuilt = []
    for char in uri:
        if char not in _PAYLOAD_CHARS:
            raise SystemExit("refusing to launch a non-invite payload URL")
        rebuilt.append(char)
    return "".join(rebuilt)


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
    parser.add_argument("--url", default=None, help="Full LiveKit URL; overrides --host/--port")
    parser.add_argument("--tls", action="store_true", help="Use TLS instead of the local SFU plaintext URL")
    parser.add_argument("--device", default=None, help="Optional iPhone UDID/name for devicectl launch")
    parser.add_argument("--console", action="store_true", help="Stream app stdout/stderr to terminal")
    args = parser.parse_args()

    host = safe_host(args.host or detect_lan_ip())
    url = server_url(host, args.port, args.tls, args.url)
    token = make_token(args.room, args.identity, args.name, not args.recv_only)
    params = {
        "url": url,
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

    uri = safe_payload_url(
        "av2call://join?" + urllib.parse.urlencode(params, quote_via=urllib.parse.quote)
    )
    mode = "receive-only" if args.recv_only else "two-way"
    print(f"Prepared AV2 Call iOS link ({mode}, {args.path}, {url}, room='{args.room}')")

    if args.device:
        device = safe_device(args.device)
        cmd = [
            "xcrun",
            "devicectl",
            "device",
            "process",
            "launch",
            "--device",
            device,
            "--terminate-existing",
            "--payload-url",
            uri,
            "io.github.czoli1976.av2call",
        ]
        if args.console:
            cmd = [
                "xcrun",
                "devicectl",
                "device",
                "process",
                "launch",
                "--device",
                device,
                "--terminate-existing",
                "--payload-url",
                uri,
                "--console",
                "io.github.czoli1976.av2call",
            ]
            return subprocess.call(cmd)
        res = subprocess.run(cmd, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        print(res.stdout.strip())
        return res.returncode

    print(uri)
    print("Pass --device <UDID> to launch directly on a connected iPhone via devicectl.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
