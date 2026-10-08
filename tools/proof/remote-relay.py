#!/usr/bin/env python3
"""Bounded functional check of a user-selected remote relay; no profiling."""
import argparse
import hashlib
import json
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import threading
import time
from collections import deque
from datetime import datetime, timezone
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("url")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    binary = ROOT / "target/debug/quikcast"
    report = {"time_utc": datetime.now(timezone.utc).isoformat(),
              "upstream": args.url, "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "performance_measurement": False, "passed": False}
    logs = deque(maxlen=64)
    process = None
    held = []
    try:
        for _ in range(2):
            sock = socket.socket()
            sock.bind(("127.0.0.1", 0))
            held.append(sock)
        public, admin = [s.getsockname()[1] for s in held]
        token = secrets.token_hex(24)

        def request(path, method="GET"):
            req = urllib.request.Request(f"http://127.0.0.1:{admin}{path}", method=method,
                                         headers={"Authorization": f"Bearer {token}"})
            with urllib.request.urlopen(req, timeout=2) as response:
                raw = response.read()
                return json.loads(raw) if path.startswith("/api/") else raw

        def wait(check, seconds=25):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                try:
                    result = check()
                    if result:
                        return result
                except (OSError, ValueError):
                    pass
                if process.poll() is not None:
                    raise RuntimeError("Quikcast exited before the check completed")
                time.sleep(0.1)
            raise RuntimeError("Functional condition timed out")

        def connected():
            info = request("/api/relays/lofi")
            return info if info["state"] == "connected" else None

        with tempfile.TemporaryDirectory(prefix="quikcast-remote-relay-") as temporary:
            directory = Path(temporary)
            (directory / "source.secret").write_text(secrets.token_hex(24))
            (directory / "admin.token").write_text(token)
            configuration = f'''listen = "127.0.0.1:{public}"
admin_listen = "127.0.0.1:{admin}"
[management]
token_file = "admin.token"
[limits]
max_connections = 16
max_handshakes = 4
max_listeners = 4
listeners_per_mount = 4
[[mounts]]
path = "/lofi"
secret_file = "source.secret"
[[relays]]
mount = "/lofi"
url = {json.dumps(args.url)}
initial_backoff_ms = 1000
max_backoff_ms = 5000
'''
            (directory / "test.toml").write_text(configuration)
            report["sanitized_configuration"] = configuration
            for sock in held:
                sock.close()
            process = subprocess.Popen([str(binary), "--config", str(directory / "test.toml")],
                                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            def drain():
                for line in process.stdout:
                    logs.append(line.decode(errors="replace").rstrip())
            thread = threading.Thread(target=drain, daemon=True)
            thread.start()
            wait(lambda: request("/health/ready"), 5)
            try:
                report["initial_relay"] = wait(connected)
            except RuntimeError:
                report["failed_relay"] = request("/api/relays/lofi")
                raise
            report["source_before"] = wait(lambda: request("/api/sources/lofi"))
            payload = args.output / "received-audio.bin"
            headers = args.output / "listener-headers.txt"
            capture = subprocess.run(["curl", "--silent", "--show-error", "--noproxy", "*",
                                      "--max-time", "12", "--max-filesize", "2097152",
                                      "-D", str(headers), "-o", str(payload),
                                      f"http://127.0.0.1:{public}/lofi"],
                                     capture_output=True, text=True, timeout=16)
            report["curl_exit"] = capture.returncode
            report["received_bytes"] = payload.stat().st_size if payload.exists() else 0
            if capture.returncode not in (0, 28) or report["received_bytes"] < 4096:
                raise RuntimeError("Local relay listener did not receive the bounded audio sample")
            if not headers.read_text().startswith("HTTP/1.0 200") and not headers.read_text().startswith("HTTP/1.1 200"):
                raise RuntimeError("Local listener response was not successful")
            decode = subprocess.run(["ffmpeg", "-hide_banner", "-v", "error", "-i", str(payload),
                                     "-t", "5", "-f", "null", "-"],
                                    capture_output=True, text=True, timeout=15)
            report["decoder_exit"] = decode.returncode
            report["decoder_messages"] = decode.stderr[-4096:]
            if decode.returncode:
                raise RuntimeError("External FFmpeg decoding failed")
            source = request("/api/sources/lofi")
            report["source_after"] = source
            control = request("/api/relays/lofi")
            request(f'/api/relays/lofi?revision={control["revision"]}', "POST")
            report["reconnected_relay"] = wait(lambda: connected() if request("/api/relays/lofi")["generation"] != source["generation"] else None)
            try:
                request(f'/api/relays/lofi?revision={control["revision"]}', "DELETE")
                raise RuntimeError("Stale control revision unexpectedly succeeded")
            except urllib.error.HTTPError as error:
                if error.code != 409:
                    raise
                report["stale_revision_rejected"] = True
            request("/api/relays/lofi", "DELETE")
            report["stopped_relay"] = wait(lambda: (info if info["state"] == "stopped" else None)
                                          if (info := request("/api/relays/lofi")) else None)
            time.sleep(6)
            final = request("/api/relays/lofi")
            if final["state"] != "stopped" or final["attempt"] != report["stopped_relay"]["attempt"]:
                raise RuntimeError("Administrative stop did not suppress reconnect")
            report["stop_suppressed_retry"] = True
            report["passed"] = True
    except Exception as error:
        report["error"] = str(error)
    finally:
        for sock in held:
            sock.close()
        if process is not None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=2)
            thread.join(timeout=2)
            report["server_exit"] = process.returncode
        report["bounded_server_logs"] = list(logs)
        report["curl_version"] = subprocess.run(["curl", "--version"], capture_output=True, text=True).stdout.splitlines()[0]
        report["ffmpeg_version"] = subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout.splitlines()[0]
        (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps(report, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
