#!/usr/bin/env python3
"""Local functional FLAC proof; FFmpeg is test tooling only. No remote traffic."""
import argparse
import base64
import hashlib
import http.client
import json
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import threading
import time

ROOT = Path(__file__).resolve().parents[2]
SECRET = "native-flac-local-proof-only-0123456789"
MANAGEMENT = "native-flac-local-management-0123456789"
AUTH = base64.b64encode(f"source:{SECRET}".encode()).decode()


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def connect(p, method="GET"):
    s = socket.create_connection(("127.0.0.1", p), timeout=3)
    s.sendall(f"{method} /native.flac HTTP/1.1\r\nHost: localhost\r\nIcy-Metadata: 1\r\n\r\n".encode())
    h = bytearray()
    while not h.endswith(b"\r\n\r\n"):
        h.extend(s.recv(1))
        if len(h) > 16384:
            raise RuntimeError("response header bound")
    return s, h.decode()


def wait_ready(p, encoder):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if encoder.poll() is not None:
            raise RuntimeError("encoder stopped before source readiness")
        try:
            s, h = connect(p, "HEAD")
            s.close()
            if "200 OK" in h:
                return
        except OSError:
            pass
        time.sleep(.05)
    raise RuntimeError("FLAC initialization not ready")


def capture(p, output, results, name):
    s, h = connect(p)
    assert "200 OK" in h and "content-type: audio/flac" in h.lower(), h
    assert "icy-metaint" not in h.lower(), h
    s.settimeout(20)
    data = bytearray()
    with s:
        while True:
            chunk = s.recv(16384)
            if not chunk:
                break
            data.extend(chunk)
    output.write_bytes(data)
    results[name] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest(), "headers": h}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--output", type=Path, default=ROOT / "evidence/native-flac")
    args = ap.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    public, admin = port(), port()
    conf = out / "quikcast.toml"
    conf.write_text(f'''listen = "127.0.0.1:{public}"
admin_listen = "127.0.0.1:{admin}"
log_filter = "quikcast=debug"
[management]
token = "{MANAGEMENT}"
[limits]
max_connections = 64
max_handshakes = 16
max_listeners = 32
listeners_per_mount = 32
ring_bytes = 8192
ring_entries = 256
join_bytes = 4096
[[mounts]]
path = "/native.flac"
secret = "{SECRET}"
''')
    log = (out / "server.log").open("wb")
    server = subprocess.Popen([str(ROOT / "target/debug/quikcast"), "--config", str(conf)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    def collect_log():
        for line in server.stdout:
            log.write(line)
            log.flush()
    collector = threading.Thread(target=collect_log)
    collector.start()
    report = {"ffmpeg_version": subprocess.check_output(["ffmpeg", "-version"], text=True).splitlines()[0],
              "liquidsoap": shutil.which("liquidsoap"),
              "http_method": "PUT", "content_type": "audio/flac", "source_headers": {"Authorization": "Basic <local test credential>", "Transfer-Encoding": "chunked"}, "generations": []}
    common = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=997:sample_rate=48000:duration=8", "-ac", "2", "-c:a", "flac", "-f", "flac"]
    reference = subprocess.check_output(common + ["pipe:1"])
    (out / "source.flac").write_bytes(reference)
    packets = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-show_packets", "-show_entries", "packet=pos,size", "-of", "json", str(out / "source.flac")]))["packets"]
    positions = [int(p["pos"]) for p in packets]
    init = reference[:positions[0]]
    encoders, workers, errors = [], [], []
    try:
        deadline = time.monotonic() + 10
        while True:
            if server.poll() is not None:
                raise RuntimeError("server startup failed: " + (out / "server.log").read_text())
            try:
                with socket.create_connection(("127.0.0.1", public), timeout=.2):
                    break
            except OSError:
                if time.monotonic() > deadline:
                    raise RuntimeError("server startup deadline")
                time.sleep(.05)
        for generation in [1, 2]:
            cmd = common[:4] + ["-re"] + common[4:] + ["-flush_packets", "1", "-method", "PUT", "-content_type", "audio/flac", "-headers", f"Authorization: Basic {AUTH}\r\n", f"http://127.0.0.1:{public}/native.flac"]
            cmd[3] = "debug" # Capture the actual HTTP source header block for evidence.
            report["command"] = ["Authorization: Basic <local test credential>\r\n" if x.startswith("Authorization:") else x.replace(str(public),"<port>") for x in cmd]
            enc_log = (out / f"encoder-{generation}.log").open("wb")
            encoder = subprocess.Popen(cmd, stdout=enc_log, stderr=enc_log)
            encoders.append(encoder)
            wait_ready(public, encoder)
            captures = {}
            def worker(name):
                try:
                    capture(public, out / f"{generation}-{name}.flac", captures, name)
                except Exception as e:
                    errors.append(repr(e))
            for name in ["initial", "concurrent"]:
                t = threading.Thread(target=worker,args=(name,)); t.start(); workers.append(t)
            time.sleep(3)
            t = threading.Thread(target=worker,args=("late",)); t.start(); workers.append(t)
            assert encoder.wait(timeout=20) == 0, (out / f"encoder-{generation}.log").read_text()
            enc_log.close()
            raw_log = (out / f"encoder-{generation}.log").read_text()
            request_headers = raw_log.split("request: ", 1)[1].split("\n\n", 1)[0].splitlines()
            sanitized = ["Authorization: Basic <local test credential>" if h.lower().startswith("authorization:") else h for h in request_headers]
            assert sanitized[0].startswith("PUT /native.flac HTTP/1.1")
            assert "Content-Type: audio/flac" in sanitized
            report["source_request_headers"] = sanitized
            for t in workers: t.join(timeout=20); assert not t.is_alive()
            assert not errors, errors
            for name, data in captures.items():
                path = out / f"{generation}-{name}.flac"
                actual = path.read_bytes()
                assert actual[:len(init)] == init, "initialization changed"
                audio = actual[len(init):]
                matches = [p for p in positions if reference[p:p+len(audio)] == audio]
                assert len(audio) > 0 and matches, f"{name}: encoded audio changed"
                start = matches[0]
                assert start + len(audio) in positions or start + len(audio) == len(reference), "partial final frame"
                data["source_audio_offset"] = start
                decode = subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-xerror", "-i", str(path), "-f", "s16le", "pipe:1"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                assert decode.returncode == 0 and len(decode.stdout) > 0, decode.stderr.decode()
                data["decode_exit"] = decode.returncode
                data["decoded_pcm_bytes"] = len(decode.stdout)
            report["generations"].append(captures)
            time.sleep(.2)
        conn = http.client.HTTPConnection("127.0.0.1", admin, timeout=3)
        conn.request("GET", "/metrics")
        response = conn.getresponse()
        metrics = response.read().decode()
        assert response.status == 200
        conn.close()
        published = next(int(line.split()[1]) for line in metrics.splitlines() if line.startswith("bytes_ingested_total "))
        conn = http.client.HTTPConnection("127.0.0.1", admin, timeout=3)
        conn.request("GET", "/api/mounts/native.flac", headers={"Authorization": f"Bearer {MANAGEMENT}"})
        response = conn.getresponse()
        mount = json.loads(response.read())
        assert response.status == 200
        conn.close()
        accepted = mount["bytes_ingested"]
        assert accepted == 2 * len(reference), f"source accepted byte count changed: {accepted}"
        report["accepted_bytes_total"] = accepted
        report["published_bytes_total"] = published
        report["source_bytes"] = len(reference)
        report["source_sha256"] = hashlib.sha256(reference).hexdigest()
        report["status"] = "passed"
        (out / "report.json").write_text(json.dumps(report, indent=2)+"\n")
        print(json.dumps({"status": report["status"], "source_bytes":len(reference), "generations": len(report["generations"]), "captures": sum(len(x) for x in report["generations"])}))
    finally:
        for encoder in encoders:
            if encoder.poll() is None:
                encoder.terminate(); encoder.wait(timeout=5)
        server.send_signal(signal.SIGTERM)
        server.wait(timeout=5)
        collector.join(timeout=5)
        log.close()


if __name__ == "__main__":
    main()
