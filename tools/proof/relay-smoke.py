#!/usr/bin/env python3
"""Functional origin -> relay -> curl smoke test. No benchmarks or media processes.
Runs only explicitly launched local Quikcast instances with throwaway secrets.
"""
import argparse
import base64
from collections import deque
import hashlib
import json
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import urllib.request
from datetime import datetime, timezone

ROOT = Path(__file__).resolve().parents[2]


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def http(address, path, method="GET", token=None, basic=None):
    headers = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if basic:
        headers["Authorization"] = "Basic " + base64.b64encode(basic.encode()).decode()
    request = urllib.request.Request(f"http://127.0.0.1:{address}{path}", headers=headers, method=method)
    with urllib.request.urlopen(request, timeout=2) as response:
        return response.read()


def wait(check):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        try:
            result = check()
            if result:
                return result
        except (OSError, ValueError):
            pass
        time.sleep(0.03)
    raise RuntimeError("Functional smoke condition did not become ready")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/quikcast")
    parser.add_argument("--output", type=Path, default=ROOT / "evidence/relays/relay-smoke.json")
    args = parser.parse_args()
    binary = args.binary.resolve()
    if not binary.is_file() or not shutil.which("curl"):
        raise RuntimeError("Build Quikcast and install curl before this smoke test")
    processes, drain_threads = [], []
    encoder_thread = None
    stop = threading.Event()
    encoder = None
    logs = deque(maxlen=64)
    ports = set()
    while len(ports) < 4:
        ports.add(port())
    origin_public, origin_admin, edge_public, edge_admin = sorted(ports)
    token, source_secret, edge_secret = (secrets.token_hex(24) for _ in range(3))
    audio = (ROOT / "fixtures/icecast/2.5.0/tone.mp3").read_bytes()
    with tempfile.TemporaryDirectory(prefix="quikcast-relay-smoke-") as directory:
        directory = Path(directory)
        def start(name, public, admin, mount, password, upstream=None):
            (directory / f"{name}.secret").write_text(password)
            (directory / f"{name}.token").write_text(token)
            text = f'''listen = "127.0.0.1:{public}"
admin_listen = "127.0.0.1:{admin}"
[management]
token_file = "{name}.token"
[limits]
max_connections = 64
max_handshakes = 16
max_listeners = 32
listeners_per_mount = 32
join_bytes = 0
[[mounts]]
path = "{mount}"
secret_file = "{name}.secret"
'''
            if upstream:
                text += f'''[[relays]]
mount = "{mount}"
url = "http://127.0.0.1:{upstream}/origin.mp3"
initial_backoff_ms = 100
max_backoff_ms = 1000
'''
            configuration = directory / f"{name}.toml"
            configuration.write_text(text)
            process = subprocess.Popen([str(binary), "--config", str(configuration)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            processes.append(process)
            def drain():
                for line in process.stdout:
                    logs.append(line.decode(errors="replace").rstrip())
            thread = threading.Thread(target=drain, daemon=True)
            thread.start()
            drain_threads.append(thread)
            wait(lambda: http(admin, "/health/ready"))
        try:
            start("origin", origin_public, origin_admin, "/origin.mp3", source_secret)
            encoder = socket.create_connection(("127.0.0.1", origin_public), timeout=2)
            authorization = base64.b64encode(f"source:{source_secret}".encode()).decode()
            encoder.sendall(f"PUT /origin.mp3 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {authorization}\r\nContent-Type: audio/mpeg\r\nIce-Name: Relay smoke origin\r\n\r\n".encode())
            response = bytearray()
            while not response.endswith(b"\r\n\r\n"):
                response += encoder.recv(1)
                if len(response) > 16384:
                    raise RuntimeError("Oversized source handshake")
            if not response.startswith(b"HTTP/1.0 200"):
                raise RuntimeError("Source handshake rejected")
            http(origin_public, "/admin/metadata?mode=updinfo&mount=%2Forigin.mp3&song=Relay+smoke+track", basic=f"source:{source_secret}")
            def produce():
                try:
                    while not stop.is_set():
                        for position in range(0, len(audio), 4096):
                            if stop.is_set():
                                return
                            encoder.sendall(audio[position:position + 4096])
                            stop.wait(0.02)
                except OSError:
                    if not stop.is_set():
                        logs.append("Smoke source transport closed")
            encoder_thread = threading.Thread(target=produce, daemon=True)
            encoder_thread.start()
            start("edge", edge_public, edge_admin, "/relay.mp3", edge_secret, origin_public)
            def relay_state():
                info = json.loads(http(edge_admin, "/api/relays/relay.mp3", token=token))
                return info if info["state"] == "connected" else None
            wait(relay_state)
            def track_state():
                info = json.loads(http(edge_admin, "/api/sources/relay.mp3", token=token))
                return info if info and info["track"]["title"] == "Relay smoke track" else None
            source = wait(track_state)
            headers, payload = directory / "headers", directory / "audio"
            curl = subprocess.run(["curl", "--silent", "--max-time", "1", "-D", str(headers), "-o", str(payload), f"http://127.0.0.1:{edge_public}/relay.mp3"], capture_output=True, timeout=4)
            if curl.returncode not in (0, 28):
                raise RuntimeError(f"curl failed with code {curl.returncode}")
            received = payload.read_bytes()
            if len(received) < 4096 or received not in audio * (len(received) // len(audio) + 3):
                raise RuntimeError("Relay output differs from contiguous encoded fixture bytes")
            header_text = headers.read_text().lower()
            if "icy-name: relay smoke origin" not in header_text or "content-type: audio/mpeg" not in header_text:
                raise RuntimeError("Relayed station/content headers were not preserved")
            http(edge_admin, "/api/relays/relay.mp3", method="DELETE", token=token)
            wait(lambda: json.loads(http(edge_admin, "/api/relays/relay.mp3", token=token))["state"] == "stopped")
            report = {"passed": True, "time_utc": datetime.now(timezone.utc).isoformat(), "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "workflow": "Quikcast origin -> Quikcast continuous relay -> curl listener", "curl_version": subprocess.run(["curl", "--version"], capture_output=True, text=True, check=True).stdout.splitlines()[0], "curl_exit": curl.returncode, "curl_timeout_expected_for_continuous_stream": curl.returncode == 28, "received_bytes": len(received), "encoded_bytes_match": True, "station_metadata_preserved": True, "track_metadata_preserved": source["track"]["title"] == "Relay smoke track", "administrative_stop_verified": True, "performance_measurement": False}
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(json.dumps(report, indent=2) + "\n")
            print(json.dumps(report, indent=2))
        finally:
            stop.set()
            if encoder:
                encoder.close()
            if encoder_thread:
                encoder_thread.join(timeout=3)
            for process in reversed(processes):
                process.terminate()
                try:
                    process.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=2)
            for thread in drain_threads:
                thread.join(timeout=2)


if __name__ == "__main__":
    main()
