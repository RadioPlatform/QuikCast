#!/usr/bin/env python3
"""Deliberately stop draining CLI stdout; churn players and test healthy progress."""
import argparse
import base64
import json
import pathlib
import re
import select
import signal
import socket
import subprocess
import tempfile
import time

parser = argparse.ArgumentParser()
parser.add_argument("--binary", type=pathlib.Path, default=pathlib.Path("target/debug/quikcast"))
parser.add_argument("--output", type=pathlib.Path, required=True)
args = parser.parse_args()
result = {"binary": str(args.binary), "churn_completed": 0}
secret = "disposable-proof-machine-credential"

def connect(port, request):
    connection = socket.create_connection(("127.0.0.1", port), timeout=0.5)
    connection.settimeout(0.5)
    connection.sendall(request)
    response = bytearray()
    while not response.endswith(b"\r\n\r\n"):
        byte = connection.recv(1)
        if not byte:
            connection.close()
            raise RuntimeError("EOF before admission head")
        response.extend(byte)
        if len(response) > 16384:
            raise RuntimeError("head ceiling exceeded")
    if b" 200 " not in response.split(b"\r\n", 1)[0]:
        raise RuntimeError("unexpected admission")
    return connection

with tempfile.TemporaryDirectory(prefix="quikcast-log-proof-") as directory:
    path = pathlib.Path(directory) / "quikcast.toml"
    path.write_text(f'listen="127.0.0.1:0"\nadmin_listen="127.0.0.1:0"\nlog_filter="quikcast=debug"\n[[mounts]]\npath="/m0.mp3"\nsecret="{secret}"\n')
    process = subprocess.Popen([str(args.binary.resolve()), "--config", str(path)], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    connections = []
    try:
        if not select.select([process.stdout], [], [], 3)[0]:
            raise RuntimeError("CLI did not announce readiness")
        line = process.stdout.readline(4096).decode()
        ports = [int(port) for port in re.findall(r"127\.0\.0\.1:(\d+)", line)]
        auth = base64.b64encode(f"source:{secret}".encode()).decode()
        source = connect(ports[0], f"PUT /m0.mp3 HTTP/1.0\r\nAuthorization: Basic {auth}\r\nContent-Type: audio/mpeg\r\n\r\n".encode())
        connections.append(source)
        healthy = connect(ports[0], b"GET /m0.mp3 HTTP/1.0\r\n\r\n")
        connections.append(healthy)
        for _ in range(1000):
            try:
                churn = connect(ports[0], b"GET /m0.mp3 HTTP/1.0\r\n\r\n")
                churn.close()
                result["churn_completed"] += 1
            except (OSError, RuntimeError) as error:
                result["churn_failure"] = type(error).__name__
                break
        source.sendall(b"healthy-payload")
        received = bytearray()
        try:
            while len(received) < len(b"healthy-payload"):
                chunk = healthy.recv(len(b"healthy-payload") - len(received))
                if not chunk:
                    break
                received.extend(chunk)
        except OSError:
            pass
        result["healthy_audio_progress"] = bytes(received) == b"healthy-payload"
        result["server_alive"] = process.poll() is None
        process.send_signal(signal.SIGTERM)
        try:
            result["graceful_shutdown"] = process.wait(timeout=2) == 0
        except subprocess.TimeoutExpired:
            result["graceful_shutdown"] = False
        result["passed"] = result["healthy_audio_progress"] and result["graceful_shutdown"] and result["churn_completed"] == 1000
    finally:
        for connection in connections:
            connection.close()
        if process.poll() is None:
            process.kill()
        process.communicate(timeout=3)
args.output.write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps(result), flush=True)
