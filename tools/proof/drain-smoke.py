#!/usr/bin/env python3
"""Owned-process functional drain/signal/restart rehearsal; no load testing."""
import argparse
import base64
from collections import deque
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import secrets
import signal
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from hls_compat import fixtures
from media_compat import head, port

ROOT = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    binary = ROOT / "target/debug/quikcast"
    report = {"time_utc": datetime.now(timezone.utc).isoformat(),
              "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "performance_measurement": False, "existing_sessions_modified": False,
              "checks": [], "passed": False}
    processes, threads, sockets, producers = [], [], [], []
    logs = deque(maxlen=64)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    token, source_secret, hls_secret = (secrets.token_hex(24) for _ in range(3))
    source_auth = "Basic " + base64.b64encode(("source:" + source_secret).encode()).decode()
    hls_auth = "Basic " + base64.b64encode(("hls:" + hls_secret).encode()).decode()
    public, admin, origin_public, origin_admin = (port() for _ in range(4))
    audio = (ROOT / "fixtures/icecast/2.5.0/tone.mp3").read_bytes()

    def http(address, path, method="GET", data=None, headers=None):
        req = urllib.request.Request(f"http://127.0.0.1:{address}{path}", method=method,
                                     data=data, headers=headers or {})
        try:
            with opener.open(req, timeout=3) as response:
                return response.status, response.read(4 * 1024 * 1024)
        except urllib.error.HTTPError as error:
            return error.code, error.read(16384)

    def verify(name, actual, expected):
        report["checks"].append({"name": name, "actual": actual, "expected": expected,
                                 "passed": actual == expected})
        if actual != expected:
            raise RuntimeError(f"{name}: expected {expected!r}, got {actual!r}")

    def api(path, method="GET"):
        status, body = http(admin, path, method, headers={"Authorization": "Bearer " + token})
        return status, json.loads(body)

    def wait(check):
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            try:
                value = check()
                if value:
                    return value
            except (OSError, ValueError):
                pass
            time.sleep(0.05)
        raise RuntimeError("Functional condition timed out")

    def start(config, address):
        process = subprocess.Popen([str(binary), "--config", str(config)],
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        processes.append(process)
        def drain():
            for line in process.stdout:
                logs.append(line.decode(errors="replace").rstrip())
        thread = threading.Thread(target=drain, daemon=True)
        thread.start()
        threads.append(thread)
        wait(lambda: http(address, "/health/ready")[0] == 200)
        return process

    def source(address, mount):
        connection = socket.create_connection(("127.0.0.1", address), timeout=3)
        sockets.append(connection)
        connection.sendall(f"PUT {mount} HTTP/1.1\r\nHost: localhost\r\nAuthorization: {source_auth}\r\nContent-Type: audio/mpeg\r\n\r\n".encode())
        verify("source admitted " + mount, int(head(connection).split()[1]), 200)
        stopped = threading.Event()
        def produce():
            try:
                while not stopped.is_set():
                    for offset in range(0, len(audio), 4096):
                        if stopped.is_set():
                            return
                        connection.sendall(audio[offset:offset + 4096])
                        stopped.wait(0.02)
            except OSError:
                pass  # Owned sources are expected to close during signal shutdown.
        thread = threading.Thread(target=produce, daemon=True)
        thread.start()
        threads.append(thread)
        producers.append((stopped, connection, thread))
        return stopped, connection, thread

    def listener(mount):
        connection = socket.create_connection(("127.0.0.1", public), timeout=3)
        sockets.append(connection)
        connection.sendall(f"GET {mount} HTTP/1.1\r\nHost: localhost\r\n\r\n".encode())
        verify("listener admitted " + mount, int(head(connection).split()[1]), 200)
        return connection

    def close_source(producer):
        stopped, connection, thread = producer
        stopped.set()
        thread.join(timeout=3)
        connection.close()

    def eof(connection):
        deadline = time.monotonic() + 4
        remaining = 2 * 1024 * 1024
        connection.settimeout(0.5)
        while time.monotonic() < deadline and remaining > 0:
            try:
                block = connection.recv(min(16384, remaining))
                if not block:
                    return True
                remaining -= len(block)
            except ConnectionResetError:
                return True
            except socket.timeout:
                pass
        return False

    with tempfile.TemporaryDirectory(prefix="quikcast-drain-smoke-") as temporary:
        directory = Path(temporary)
        for name, secret in (("source", source_secret), ("hls", hls_secret), ("management", token)):
            (directory / (name + ".secret")).write_text(secret)
        origin_config = directory / "origin.toml"
        origin_config.write_text(f'''listen="127.0.0.1:{origin_public}"
admin_listen="127.0.0.1:{origin_admin}"
log_filter="error"
[[mounts]]
path="/origin"
secret_file="source.secret"
''')
        edge_config = directory / "edge.toml"
        edge_config.write_text(f'''listen="127.0.0.1:{public}"
admin_listen="127.0.0.1:{admin}"
log_filter="error"
[management]
token_file="management.secret"
[limits]
max_connections=32
max_handshakes=8
max_listeners=8
listeners_per_mount=4
shutdown_timeout_ms=2000
[[mounts]]
path="/encoder"
secret_file="source.secret"
[[mounts]]
path="/other"
secret_file="source.secret"
[[mounts]]
path="/relay"
secret_file="source.secret"
[[relays]]
mount="/relay"
url="http://127.0.0.1:{origin_public}/origin"
initial_backoff_ms=100
max_backoff_ms=500
[hls]
secret_file="hls.secret"
''')
        try:
            start(origin_config, origin_admin)
            upstream = source(origin_public, "/origin")
            edge = start(edge_config, admin)
            encoder = source(public, "/encoder")
            relay = wait(lambda: (info if info["state"] == "connected" else None)
                         if (info := api("/api/relays/relay")[1]) else None)
            direct_listener, relay_listener = listener("/encoder"), listener("/relay")
            for connection in (direct_listener, relay_listener):
                verify("audio before drain", bool(connection.recv(4096)), True)

            hls_headers = {"Authorization": hls_auth}
            stream = "/internal/v1/hls/streams/drain-test"
            status, body = http(admin, stream, "PUT", b"", hls_headers)
            verify("HLS stream registration", status, 201)
            hls_headers["X-HLS-Generation"] = json.loads(body)["generation"]
            rendition = stream + "/renditions/aac"
            definition = {"target_duration": 2, "window_segments": 8,
                          "bandwidth": 256000, "codecs": "mp4a.40.2"}
            json_headers = {**hls_headers, "Content-Type": "application/json"}
            status, body = http(admin, rendition, "PUT", json.dumps(definition).encode(), json_headers)
            verify("HLS rendition registration", status, 201)
            rendition_generation = json.loads(body)["generation"]
            hls_headers["X-HLS-Rendition-Generation"] = rendition_generation
            json_headers = {**hls_headers, "Content-Type": "application/json"}
            segments = fixtures()[:4]
            references = []
            for sequence, (duration, data) in enumerate(segments):
                verify("HLS segment upload", http(admin, rendition + "/segments/" + str(sequence),
                       "PUT", data, {**hls_headers, "Content-Type": "video/mp2t",
                                     "X-HLS-Duration-Ms": str(duration)})[0], 201)
                references.append({"sequence": sequence, "duration_ms": duration})
            publication = json.dumps({"expected_revision": 0, "segments": references}).encode()
            verify("HLS live publication", http(admin, rendition + "/publication", "PUT", publication, json_headers)[0], 200)
            verify("HLS master publication", http(admin, stream + "/master", "PUT",
                   b'{"expected_revision":0,"renditions":["aac"]}', json_headers)[0], 200)
            media = "/hls/drain-test/aac/index.m3u8"
            before = http(public, media)[1]
            verify("HLS window initially live", b"#EXT-X-ENDLIST" not in before, True)
            drained = api("/api/server/drain", "POST")
            verify("drain accepted", drained[0], 200)
            verify("server draining", drained[1]["state"], "draining")
            verify("repeat drain stable", api("/api/server/drain", "POST")[1]["drain_started_at"], drained[1]["drain_started_at"])
            verify("readiness unavailable", http(admin, "/health/ready")[0], 503)
            verify("liveness available", http(admin, "/health/live")[0], 200)
            verify("inspection available", api("/api/stats")[0], 200)
            # Consume more than all audio received by either generation before drain.
            # This establishes continued delivery of newly produced post-drain bytes.
            for mount, connection in (("encoder", direct_listener), ("relay", relay_listener)):
                before_bytes = api("/api/sources/" + mount)[1]["bytes_received"]
                amount = 0
                while amount <= before_bytes + 8192:
                    block = connection.recv(16384)
                    if not block:
                        raise RuntimeError("Existing listener ended during drain")
                    amount += len(block)
                verify("new audio continues during drain " + mount, amount > before_bytes, True)
            verify("new listener rejected", http(public, "/encoder")[0], 503)
            rejected = socket.create_connection(("127.0.0.1", public), timeout=3)
            sockets.append(rejected)
            rejected.sendall(f"PUT /other HTTP/1.1\r\nHost: localhost\r\nAuthorization: {source_auth}\r\nContent-Type: audio/mpeg\r\n\r\n".encode())
            verify("new encoder rejected", int(head(rejected).split()[1]), 503)
            verify("relay reconnect rejected", api("/api/relays/relay", "POST")[0], 503)
            verify("HLS upload rejected", http(admin, rendition + "/segments/4", "PUT", segments[0][1],
                   {**hls_headers, "Content-Type": "video/mp2t", "X-HLS-Duration-Ms": "2000"})[0], 503)
            verify("HLS publication rejected", http(admin, rendition + "/publication", "PUT", publication, json_headers)[0], 503)
            verify("existing playlist readable", http(public, media), (200, before))
            object_path = f"/hls/drain-test/aac/{rendition_generation}-0.ts"
            verify("retained HLS bytes readable", http(public, object_path)[1] == segments[0][1], True)
            close_source(upstream)
            stopped = wait(lambda: (info if info["state"] == "stopped" else None)
                           if (info := api("/api/relays/relay")[1]) else None)
            verify("drained relay stops at upstream EOF", stopped["stopped_reason"], "server_draining")
            time.sleep(0.7)
            verify("drained relay does not retry", api("/api/relays/relay")[1]["attempt"], relay["attempt"])
            verify("old relay listener ends", eof(relay_listener), True)
            edge.send_signal(signal.SIGTERM)
            edge.wait(timeout=5)
            verify("SIGTERM clean exit", edge.returncode, 0)
            verify("encoder listener ends on shutdown", eof(direct_listener), True)
            close_source(encoder)
            # Start again on the same ports/configuration; volatile HLS must be republished.
            upstream = source(origin_public, "/origin")
            edge = start(edge_config, admin)
            verify("restart accepting", api("/api/server")[1]["state"], "accepting")
            wait(lambda: api("/api/relays/relay")[1]["state"] == "connected")
            verify("configured relay reconnects after restart", api("/api/relays/relay")[1]["state"], "connected")
            verify("HLS requires repopulation after restart", http(public, media)[0], 404)
            encoder = source(public, "/encoder")
            restarted_listener = listener("/encoder")
            verify("encoder audio resumes after restart", bool(restarted_listener.recv(4096)), True)
            fresh_headers = {"Authorization": hls_auth}
            status, body = http(admin, stream, "PUT", b"", fresh_headers)
            verify("HLS producer can register after restart", status, 201)
            fresh_headers["X-HLS-Generation"] = json.loads(body)["generation"]
            status, body = http(admin, rendition, "PUT", json.dumps(definition).encode(),
                                {**fresh_headers, "Content-Type": "application/json"})
            verify("HLS rendition recreated after restart", status, 201)
            fresh_rendition = json.loads(body)["generation"]
            fresh_headers["X-HLS-Rendition-Generation"] = fresh_rendition
            for sequence, (duration, data) in enumerate(segments):
                verify("HLS segment repopulated after restart", http(admin, rendition + "/segments/" + str(sequence),
                       "PUT", data, {**fresh_headers, "Content-Type": "video/mp2t",
                                     "X-HLS-Duration-Ms": str(duration)})[0], 201)
            fresh_json = {**fresh_headers, "Content-Type": "application/json"}
            verify("HLS publication restored after restart", http(admin, rendition + "/publication", "PUT", publication, fresh_json)[0], 200)
            verify("HLS master restored after restart", http(admin, stream + "/master", "PUT",
                   b'{"expected_revision":0,"renditions":["aac"]}', fresh_json)[0], 200)
            verify("HLS playlist readable after repopulation", http(public, media)[0], 200)
            verify("HLS segment bytes restored", http(public, f"/hls/drain-test/aac/{fresh_rendition}-0.ts")[1] == segments[0][1], True)
            edge.send_signal(signal.SIGINT)
            edge.wait(timeout=5)
            verify("SIGINT clean exit", edge.returncode, 0)
            verify("restart listener ends on SIGINT", eof(restarted_listener), True)
            close_source(encoder)
            close_source(upstream)
            report["passed"] = True
        except Exception as error:
            report["error"] = str(error)
        finally:
            for producer in producers:
                close_source(producer)
            for connection in sockets:
                connection.close()
            for process in reversed(processes):
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait(timeout=2)
            for thread in threads:
                thread.join(timeout=2)
            report["all_owned_processes_exited"] = all(p.poll() is not None for p in processes)
            report["all_owned_threads_joined"] = all(not t.is_alive() for t in threads)
            report["passed"] = report["passed"] and report["all_owned_processes_exited"] and report["all_owned_threads_joined"]
            report["bounded_logs"] = list(logs)
            # Hex secret files/configuration existed only inside the removed temporary directory.
    (args.output / "report.json").write_text(json.dumps(report, indent=2, default=str) + "\n")
    print(json.dumps({"passed": report["passed"], "checks": len(report["checks"]),
                      "error": report.get("error"), "report": str(args.output / "report.json"),
                      "all_owned_processes_exited": report["all_owned_processes_exited"],
                      "all_owned_threads_joined": report["all_owned_threads_joined"]}, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
