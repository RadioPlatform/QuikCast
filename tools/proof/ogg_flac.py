#!/usr/bin/env python3
"""Ogg FLAC functional evidence: real encoding/decode, source chains, stalled listener.
Only localhost sockets and disposable test credentials; no runtime FFmpeg dependency.
"""
import argparse
import base64
import hashlib
import http.client
import json
from pathlib import Path
import signal
import socket
import subprocess
import threading
import time

ROOT = Path(__file__).resolve().parents[2]
SOURCE_SECRET = "ogg-flac-local-source-test-0123456789"
ADMIN_SECRET = "ogg-flac-local-admin-test-0123456789"


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0)); return s.getsockname()[1]


def pages(data):
    result, offset = [], 0
    while offset < len(data):
        assert data[offset:offset+4] == b"OggS"
        header = 27 + data[offset+26]
        size = header + sum(data[offset+27:offset+header])
        result.append(data[offset:offset+size]); offset += size
    assert offset == len(data)
    return result


def head(s):
    data = bytearray()
    while not data.endswith(b"\r\n\r\n"):
        b = s.recv(1)
        if not b: raise RuntimeError("EOF before response")
        data.extend(b)
        assert len(data) <= 16384
    return data.decode()


def api(p, path):
    c = http.client.HTTPConnection("127.0.0.1", p, timeout=5)
    c.request("GET", path, headers={"Authorization": f"Bearer {ADMIN_SECRET}"})
    r = c.getresponse(); data = json.loads(r.read()); assert r.status == 200; c.close(); return data


def until(check, seconds=15):
    end = time.monotonic() + seconds
    while not check():
        if time.monotonic() >= end: raise RuntimeError("functional check deadline")
        time.sleep(.01)


class Capture:
    def __init__(self, p, initialization):
        self.socket = socket.create_connection(("127.0.0.1", p), timeout=10)
        self.socket.sendall(b"GET /ogg.flac HTTP/1.1\r\nHost: localhost\r\nIcy-MetaData: 1\r\n\r\n")
        self.headers = head(self.socket)
        assert "200 OK" in self.headers and "content-type: audio/ogg" in self.headers.lower()
        assert "icy-metaint" not in self.headers.lower()
        self.socket.settimeout(.2)
        self.data = bytearray(); self.error = None; self.stopping = False
        self.thread = threading.Thread(target=self.read); self.thread.start()
        until(lambda: len(self.data) >= len(initialization))
        assert self.data[:len(initialization)] == initialization

    def read(self):
        try:
            while not self.stopping:
                try:
                    b = self.socket.recv(16384)
                except socket.timeout:
                    continue
                if not b: break
                self.data.extend(b)
        except Exception as error:
            self.error = repr(error)

    def finish(self, expected, path):
        until(lambda: len(self.data) >= len(expected), 30)
        assert bytes(self.data) == expected, f"page preservation failed for {path.name}"
        self.stopping = True
        self.thread.join(timeout=2)
        assert not self.thread.is_alive(), "capture thread did not stop"
        self.socket.close()
        path.write_bytes(expected)
        decode = subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-xerror", "-i", str(path), "-f", "s16le", "pipe:1"], capture_output=True)
        assert decode.returncode == 0 and decode.stdout, decode.stderr.decode()
        return {"bytes": len(expected), "pages": len(pages(expected)), "sha256": hashlib.sha256(expected).hexdigest(), "response_headers": self.headers, "decode_exit": 0, "decoded_pcm_bytes": len(decode.stdout), "decoder_diagnostics": decode.stderr.decode()}


def main():
    parser = argparse.ArgumentParser(); parser.add_argument("--output", type=Path, default=ROOT / "evidence/ogg-flac")
    output = parser.parse_args().output.resolve(); output.mkdir(parents=True, exist_ok=True)
    public, admin = port(), port()
    conf = output / "quikcast.toml"
    conf.write_text(f'''listen = "127.0.0.1:{public}"
admin_listen = "127.0.0.1:{admin}"
log_filter = "quikcast=debug"
[management]
token = "{ADMIN_SECRET}"
[limits]
max_connections = 64
max_handshakes = 16
max_listeners = 32
listeners_per_mount = 32
ring_bytes = 524288
ring_entries = 256
join_bytes = 0
[[mounts]]
path = "/ogg.flac"
secret = "{SOURCE_SECRET}"
''')
    server = subprocess.Popen([str(ROOT / "target/debug/quikcast"), "--config", str(conf)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    log = (output / "server.log").open("wb")
    def collect():
        for line in server.stdout: log.write(line); log.flush()
    collector = threading.Thread(target=collect); collector.start()
    report = {"ffmpeg_version": subprocess.check_output(["ffmpeg", "-version"], text=True).splitlines()[0], "producer_commands": [], "generations": []}
    try:
        until(lambda: server.poll() is not None or b"accepting connections" in (output / "server.log").read_bytes())
        assert server.poll() is None
        source_streams = []
        for name, expression, channels, depth in [
            ("stereo", "sine=frequency=997:sample_rate=48000:duration=8", 2, "s16"),
            ("mono", "sine=frequency=503:sample_rate=44100:duration=4", 1, "s16"),
            ("noise", "anoisesrc=sample_rate=48000:duration=120:seed=42", 2, "s16"),
        ]:
            command = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", expression, "-ac", str(channels), "-sample_fmt", depth, "-c:a", "flac", "-f", "ogg", "pipe:1"]
            data = subprocess.check_output(command); (output / f"source-{name}.ogg").write_bytes(data)
            report["producer_commands"].append(command); source_streams.append(data)
        count = 0
        for generation, streams in [(1, source_streams[:2]), (2, [source_streams[2]])]:
            encoder = socket.create_connection(("127.0.0.1", public), timeout=20)
            request = f"PUT /ogg.flac HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {base64.b64encode(f'source:{SOURCE_SECRET}'.encode()).decode()}\r\nContent-Type: audio/ogg\r\n\r\n"
            encoder.sendall(request.encode()); assert "200 OK" in head(encoder)
            report["source_request_headers"] = request.replace(base64.b64encode(f"source:{SOURCE_SECRET}".encode()).decode(), "<local test credential>")
            initial = b"".join(pages(streams[0])[:2]); encoder.sendall(initial); count += len(initial)
            until(lambda: api(admin, "/api/mounts/ogg.flac")["bytes_ingested"] == count)
            captures = {"early": Capture(public, initial), "concurrent": Capture(public, initial)}
            stopped = None
            if generation == 2:
                stopped = socket.socket(); stopped.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024)
                stopped.settimeout(5); stopped.connect(("127.0.0.1", public))
                stopped.sendall(b"GET /ogg.flac HTTP/1.1\r\nHost: localhost\r\nIcy-MetaData: 1\r\n\r\n")
                assert "200 OK" in head(stopped)  # Deliberately stop reading the body.
            stream_pages = pages(streams[0]); cut = 4
            for p in stream_pages[2:cut]: encoder.sendall(p); count += len(p); time.sleep(.03)
            until(lambda: api(admin, "/api/mounts/ogg.flac")["bytes_ingested"] == count)
            # Source read accounting can lead publication slightly; wait for early
            # delivery before joining the next, not-yet-published audio page.
            until(lambda: len(captures["early"].data) == len(b"".join(stream_pages[:cut])))
            captures["late"] = Capture(public, initial)
            expected = {"early": b"".join(streams), "concurrent": b"".join(streams), "late": initial + b"".join(stream_pages[cut:]) + b"".join(streams[1:])}
            for p in stream_pages[cut:]: encoder.sendall(p); count += len(p); time.sleep(.01)
            for stream in streams[1:]:
                next_pages = pages(stream); init = b"".join(next_pages[:2]); encoder.sendall(init); count += len(init)
                until(lambda: api(admin, "/api/mounts/ogg.flac")["bytes_ingested"] == count)
                until(lambda: api(admin, "/api/sources/ogg.flac").get("sample_rate_hz") == 44100)
                captures["next_chain"] = Capture(public, init); expected["next_chain"] = stream
                for p in next_pages[2:]: encoder.sendall(p); count += len(p); time.sleep(.03)
            properties = api(admin, "/api/sources/ogg.flac")
            assert properties["format"] == "ogg-audio" and properties["codec"] == "flac"
            if generation == 1:
                assert (properties["sample_rate_hz"], properties["channels"], properties["bits_per_sample"]) == (44100, 1, 16)
            result = {name: capture.finish(expected[name], output / f"{generation}-{name}.ogg") for name, capture in captures.items()}
            if stopped:
                until(lambda: api(admin, "/api/stats")["slow_consumer_disconnects"] >= 1)
                stopped.close()
                report["slow_consumer_evicted"] = True
            report["generations"].append({"properties": properties, "captures": result})
            encoder.shutdown(socket.SHUT_WR); encoder.close()
            until(lambda: api(admin, "/api/stats")["active_sources"] == 0)
        report["accepted_bytes_total"] = api(admin, "/api/mounts/ogg.flac")["bytes_ingested"]
        assert report["accepted_bytes_total"] == count
        report["status"] = "passed"
        (output / "report.json").write_text(json.dumps(report, indent=2)+"\n")
        print(json.dumps({"status": "passed", "captures": sum(len(g["captures"]) for g in report["generations"]), "slow_consumer_evicted": report["slow_consumer_evicted"]}))
    finally:
        server.send_signal(signal.SIGTERM); server.wait(timeout=5); collector.join(timeout=5); log.close()


if __name__ == "__main__": main()
