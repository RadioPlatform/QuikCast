#!/usr/bin/env python3
"""External functional-test publisher for FFmpeg AAC/MPEG-TS HLS output."""
import argparse
import base64
from decimal import Decimal, ROUND_HALF_UP
import getpass
import json
from pathlib import Path
import re
import secrets
import time
import urllib.error
import urllib.request
from urllib.parse import urlsplit


def playlist(directory):
    path = directory / "index.m3u8"
    if path.stat().st_size > 65536:
        raise ValueError("Playlist exceeds the test adapter's bound")
    lines = path.read_text().splitlines()
    sequence = target = None
    duration = None
    items = []
    for line in lines:
        if line.startswith("#EXT-X-MEDIA-SEQUENCE:"):
            sequence = int(line.split(":", 1)[1])
        elif line.startswith("#EXT-X-TARGETDURATION:"):
            target = int(line.split(":", 1)[1])
        elif line.startswith("#EXTINF:"):
            duration = int((Decimal(line.split(":", 1)[1].split(",", 1)[0]) * 1000)
                           .to_integral_value(rounding=ROUND_HALF_UP))
        elif line and not line.startswith("#"):
            if sequence is None or duration is None or not re.fullmatch(r"segment_[0-9]+\.ts", line):
                raise ValueError("Unexpected FFmpeg playlist entry")
            path = directory / line
            if path.is_symlink() or path.stat().st_size > 2097152:
                raise ValueError("Segment exceeds bounds or is a symbolic link")
            data = path.read_bytes()
            if not data or len(data) > 2097152 or duration <= 0:
                raise ValueError("Invalid segment size/duration")
            if len(data) * 8000 > 256000 * duration:
                raise ValueError("Segment exceeds this AAC test's declared 256 kbps ceiling")
            items.append((sequence, duration, data))
            sequence += 1
            duration = None
    if target is None or not 1 <= target <= 60 or len(items) > 6:
        raise ValueError("Expected a maximum six-segment FFmpeg playlist")
    return target, items, "#EXT-X-ENDLIST" in lines


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--admin", default="http://127.0.0.1:9090")
    parser.add_argument("--public", default="http://127.0.0.1:8000")
    parser.add_argument("--username", default="hls")
    parser.add_argument("--secret-file", type=Path)
    parser.add_argument("--seconds", type=int, default=0, help="Optional bounded test duration")
    args = parser.parse_args()
    # This test adapter sends producer credentials only to loopback HTTP endpoints.
    for address in (args.admin, args.public):
        parts = urlsplit(address)
        if (parts.scheme != "http" or parts.hostname not in ("127.0.0.1", "localhost", "::1")
                or parts.username or parts.password or parts.path not in ("", "/")
                or parts.query or parts.fragment):
            parser.error("Use a loopback HTTP base URL")
    password = (args.secret_file.read_bytes().removesuffix(b"\n").removesuffix(b"\r")
                if args.secret_file else getpass.getpass("Quikcast HLS producer password: ").encode())
    auth = "Basic " + base64.b64encode(args.username.encode() + b":" + password).decode()
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    name = "spirit-test-" + secrets.token_hex(4)
    stream = "/internal/v1/hls/streams/" + name
    rendition = stream + "/renditions/aac"
    generation = rendition_generation = None
    revision = 0
    last = []
    registered = False
    rendition_ended = False

    def request(path, data=b"", fields=None, method="PUT"):
        headers = {"Authorization": auth}
        if generation is not None:
            headers["X-HLS-Generation"] = generation
        if rendition_generation is not None:
            headers["X-HLS-Rendition-Generation"] = rendition_generation
        if isinstance(data, dict):
            data = json.dumps(data).encode()
            headers["Content-Type"] = "application/json"
        headers.update(fields or {})
        req = urllib.request.Request(args.admin.rstrip("/") + path, data=data,
                                     headers=headers, method=method)
        try:
            with opener.open(req, timeout=5) as response:
                raw = response.read(16385)
                if len(raw) > 16384:
                    raise RuntimeError("Unexpected oversized API response")
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as error:
            if error.code == 401:
                raise RuntimeError("HLS credentials rejected; use the HLS producer credential, not a source or management password") from None
            raise RuntimeError(f"HLS API returned HTTP {error.code} for {path}") from None

    try:
        target, _, _ = playlist(args.directory)
        generation = request(stream)["generation"]
        registered = True
        rendition_generation = request(rendition, {"target_duration": target,
                                                   "window_segments": 6,
                                                   "bandwidth": 256000,
                                                   "codecs": "mp4a.40.2"})["generation"]
        uploaded = {}
        published = ()
        master = False
        started = time.monotonic()
        print("Publisher started; waiting for completed segments.", flush=True)
        while not args.seconds or time.monotonic() - started < args.seconds:
            try:
                current_target, items, ended = playlist(args.directory)
            except FileNotFoundError:
                # FFmpeg can remove an old segment after a playlist snapshot was read.
                time.sleep(0.25)
                continue
            if current_target != target:
                raise ValueError("Target duration changed; start a fresh publisher")
            refs = [{"sequence": seq, "duration_ms": duration} for seq, duration, _ in items]
            identity = tuple((r["sequence"], r["duration_ms"]) for r in refs)
            if items and identity != published:
                if last and items[0][0] > last[-1]["sequence"] + 1:
                    raise RuntimeError("Producer window skipped; restart this test publisher")
                for seq, duration, data in items:
                    if seq not in uploaded:
                        request(rendition + "/segments/" + str(seq), data,
                                {"Content-Type": "video/mp2t", "X-HLS-Duration-Ms": str(duration)})
                        uploaded[seq] = duration
                    elif uploaded[seq] != duration:
                        raise ValueError("Segment duration changed")
                result = request(rendition + "/publication",
                                 {"expected_revision": revision, "segments": refs, "end": ended})
                revision = result["revision"]
                last, published = refs, identity
                rendition_ended = ended
                # Keep only the current bounded set of producer-side identities.
                uploaded = {seq: ms for seq, ms in uploaded.items() if seq >= items[0][0]}
                if not master:
                    request(stream + "/master", {"expected_revision": 0, "renditions": ["aac"]})
                    master = True
                    print("Playback URL: " + args.public.rstrip("/") + "/hls/" + name + "/master.m3u8", flush=True)
                print(f"Published revision {revision}: segments {items[0][0]}–{items[-1][0]}", flush=True)
                if ended:
                    break
            time.sleep(0.5)
    except KeyboardInterrupt:
        print("Stopping publisher.", flush=True)
    finally:
        if registered:
            if last:
                if not rendition_ended:
                    request(rendition + "/end", {"expected_revision": revision}, method="POST")
                request(stream + "/end", method="POST")
                print("Test playlist ended; its final window remains available.", flush=True)
            else:
                request(stream, method="DELETE")


if __name__ == "__main__":
    main()
