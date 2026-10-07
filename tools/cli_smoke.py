#!/usr/bin/env python3
"""Bounded loopback smoke test of the built CLI, curl routes, and SIGTERM."""
import pathlib
import re
import secrets
import select
import signal
import subprocess
import tempfile

root = pathlib.Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory(prefix="quikcast-smoke-") as directory:
    directory = pathlib.Path(directory)
    (directory / "source-secret").write_text(secrets.token_hex(32) + "\n")
    (directory / "quikcast.toml").write_text('''listen = "127.0.0.1:0"
admin_listen = "127.0.0.1:0"
[[mounts]]
path = "/radio.mp3"
secret_file = "source-secret"
''')
    process = subprocess.Popen(
        [str(root / "target/debug/quikcast"), "--config", str(directory / "quikcast.toml")],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    try:
        if not select.select([process.stdout], [], [], 3)[0]:
            raise RuntimeError("server did not announce bindings")
        announcement = process.stdout.readline(4096).decode()
        ports = re.findall(r"127\.0\.0\.1:(\d+)", announcement)
        if len(ports) != 2:
            raise RuntimeError("expected two loopback bindings")
        for port, path, expected in [
            (ports[0], "/health/live", "404"),
            (ports[1], "/health/live", "200"),
            (ports[1], "/health/ready", "200"),
            (ports[1], "/metrics", "200"),
        ]:
            status = subprocess.check_output([
                "curl", "--silent", "--show-error", "--max-time", "2",
                "--output", "/dev/null", "--write-out", "%{http_code}",
                f"http://127.0.0.1:{port}{path}",
            ], timeout=3).decode()
            if status != expected:
                raise RuntimeError(f"{path}: expected {expected}, received {status}")
        process.send_signal(signal.SIGTERM)
        if process.wait(timeout=3) != 0:
            raise RuntimeError("SIGTERM shutdown was unsuccessful")
        print("CLI smoke passed: private curl routes and joined SIGTERM shutdown")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=3)
        process.stdout.close()
        process.stderr.close()
