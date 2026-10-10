#!/usr/bin/env python3
"""Isolated Nginx TLS functional rehearsal; never changes Herd or system trust."""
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
import ssl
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
    parser.add_argument("--nginx", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--relay-url", help="Optional explicitly selected continuous upstream")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    binary = ROOT / "target/debug/quikcast"
    report = {"time_utc": datetime.now(timezone.utc).isoformat(), "passed": False,
              "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "nginx_version": subprocess.run([str(args.nginx), "-v"], capture_output=True, text=True).stderr.strip(),
              "performance_measurement": False, "existing_sessions_modified": False,
              "deployment_target_confirmed": False, "checks": []}
    processes, threads, connections = [], [], []
    logs = deque(maxlen=64)
    public, admin, tls_port = (port() for _ in range(3))
    token, source_secret, hls_secret = (secrets.token_hex(24) for _ in range(3))
    auth = "Basic " + base64.b64encode(("source:" + source_secret).encode()).decode()
    audio = (ROOT / "fixtures/icecast/2.5.0/tone.mp3").read_bytes()
    producer_stop = threading.Event()

    def verify(name, actual, expected):
        report["checks"].append({"name": name, "actual": actual, "expected": expected,
                                 "passed": actual == expected})
        if actual != expected:
            raise RuntimeError(f"{name}: expected {expected!r}, got {actual!r}")

    def start(command):
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        processes.append(process)
        def drain():
            for line in process.stdout:
                logs.append(line.decode(errors="replace").rstrip())
        thread = threading.Thread(target=drain, daemon=True)
        thread.start()
        threads.append(thread)
        return process

    def wait(check):
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            try:
                result = check()
                if result:
                    return result
            except (OSError, ValueError):
                pass
            time.sleep(0.05)
        raise RuntimeError("Functional condition timed out")

    with tempfile.TemporaryDirectory(prefix="quikcast-nginx-tls-") as temporary:
        directory = Path(temporary)
        for name, value in (("source", source_secret), ("hls", hls_secret), ("management", token)):
            (directory / (name + ".secret")).write_text(value)
        server_config = f'''listen="127.0.0.1:{public}"
admin_listen="127.0.0.1:{admin}"
log_filter="error"
[trusted_proxies]
ips=["127.0.0.1"]
providers=[]
[management]
token_file="management.secret"
[limits]
max_connections=32
max_handshakes=8
max_listeners=8
listeners_per_mount=8
[[mounts]]
path="/encoder"
secret_file="source.secret"
[hls]
secret_file="hls.secret"
'''
        (directory / "quikcast.toml").write_text(server_config)
        if args.relay_url:
            server_config += f'''[[mounts]]
path="/relay"
secret_file="source.secret"
[[relays]]
mount="/relay"
url={json.dumps(args.relay_url)}
'''
            (directory / "quikcast.toml").write_text(server_config)
            report["selected_relay_upstream"] = args.relay_url
        proxy_config = f'''pid {directory}/nginx.pid;
error_log stderr warn;
events {{ worker_connections 64; }}
http {{
    access_log off;
    client_body_temp_path {directory}/body;
    proxy_temp_path {directory}/proxy;
    server {{
        listen 127.0.0.1:{tls_port} ssl;
        server_name localhost;
        ssl_certificate {directory}/cert.pem;
        ssl_certificate_key {directory}/key.pem;
        ssl_protocols TLSv1.2 TLSv1.3;
        client_max_body_size 0;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header Connection "";
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_request_buffering off;
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 1h;
        proxy_send_timeout 1h;
        location = /encoder {{ proxy_pass http://127.0.0.1:{public}; }}
        location = /relay {{ proxy_pass http://127.0.0.1:{public}; }}
        location /hls/ {{ proxy_pass http://127.0.0.1:{public}; }}
        location / {{ return 404; }}
    }}
}}
'''
        (directory / "nginx.conf").write_text(proxy_config)
        report["sanitized_nginx_configuration"] = proxy_config
        context = None

        def http(address, path, method="GET", data=None, headers=None, secure=False):
            scheme = "https" if secure else "http"
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                       urllib.request.HTTPSHandler(context=context))
            req = urllib.request.Request(f"{scheme}://127.0.0.1:{address}{path}",
                                         method=method, data=data, headers=headers or {})
            try:
                with opener.open(req, timeout=4) as response:
                    return response.status, response.read(4 * 1024 * 1024), dict(response.headers)
            except urllib.error.HTTPError as error:
                return error.code, error.read(16384), dict(error.headers)

        def api(path, method="GET"):
            status, body, _ = http(admin, path, method, headers={"Authorization": "Bearer " + token})
            if status not in (200, 202):
                raise RuntimeError("Native inspection failed")
            return json.loads(body)

        def connect_tls():
            plain = socket.create_connection(("127.0.0.1", tls_port), timeout=4)
            connection = context.wrap_socket(plain, server_hostname="localhost")
            connections.append(connection)
            return connection

        try:
            subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                            "-keyout", str(directory / "key.pem"), "-out", str(directory / "cert.pem"),
                            "-days", "1", "-subj", "/CN=localhost",
                            "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1"],
                           capture_output=True, check=True, timeout=10)
            (directory / "key.pem").chmod(0o600)
            context = ssl.create_default_context(cafile=str(directory / "cert.pem"))
            checked = subprocess.run([str(args.nginx), "-p", str(directory) + "/",
                                      "-c", str(directory / "nginx.conf"), "-t"],
                                     capture_output=True, text=True, timeout=5)
            verify("isolated Nginx configuration valid", checked.returncode, 0)
            server = start([str(binary), "--config", str(directory / "quikcast.toml")])
            wait(lambda: http(admin, "/health/ready")[0] == 200)
            proxy = start([str(args.nginx), "-p", str(directory) + "/", "-c", str(directory / "nginx.conf"),
                           "-g", "daemon off; master_process off;"])
            wait(lambda: http(tls_port, "/", secure=True)[0] == 404)
            untrusted = ssl.create_default_context()
            rejected = False
            with socket.create_connection(("127.0.0.1", tls_port), timeout=3) as plain:
                try:
                    untrusted.wrap_socket(plain, server_hostname="localhost").close()
                except ssl.SSLCertVerificationError:
                    rejected = True
            verify("untrusted test certificate rejected", rejected, True)
            for path in ("/api/server", "/api/server/drain", "/internal/v1/hls/streams/test",
                         "/health/ready", "/metrics"):
                verify("private route blocked over TLS " + path,
                       http(tls_port, path, secure=True)[0], 404)

            # An explicitly framed, ongoing PUT; media must reach listeners before EOF.
            source = connect_tls()
            source.sendall(f"PUT /encoder HTTP/1.1\r\nHost: localhost\r\nAuthorization: {auth}\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\nIce-Name: TLS fixture\r\nX-Forwarded-For: 203.0.113.99\r\n\r\n".encode())
            producer_errors = []
            def produce():
                try:
                    while not producer_stop.is_set():
                        for offset in range(0, len(audio), 4096):
                            if producer_stop.is_set():
                                return
                            part = audio[offset:offset + 4096]
                            source.sendall(f"{len(part):x}\r\n".encode() + part + b"\r\n")
                            producer_stop.wait(0.04)
                except OSError as error:
                    producer_errors.append(type(error).__name__)
            producer = threading.Thread(target=produce, daemon=True)
            producer.start()
            threads.append(producer)
            wait(lambda: api("/api/sources/encoder"))
            info = api("/api/sources/encoder")
            verify("proxied source client IP cannot be spoofed", info["connection"]["client_ip"], "127.0.0.1")
            verify("station metadata preserved over TLS", info["source_metadata"]["name"], "TLS fixture")
            sink = connect_tls()
            sink.sendall(b"GET /encoder HTTP/1.0\r\nHost: localhost\r\nX-Forwarded-For: 203.0.113.99\r\n\r\n")
            verify("HTTPS listener admitted", int(head(sink).split()[1]), 200)
            body = bytearray()
            while len(body) < 32768:
                part = sink.recv(min(16384, 32768 - len(body)))
                if not part:
                    raise RuntimeError("Proxied stream ended before upload completed")
                body.extend(part)
            verify("PUT forwards audio before upload EOF", bool(body) and not producer_stop.is_set(), True)
            verify("encoded MP3 bytes preserved through proxy", bytes(body) in audio * (len(body) // len(audio) + 3), True)
            listeners = api("/api/listeners?mount=%2Fencoder")
            verify("proxied listener identity cannot be spoofed", listeners["items"][0]["connection"]["client_ip"], "127.0.0.1")
            metadata = "/api/metadata?mode=updinfo&mount=%2Fencoder&song=TLS+fixture+track"
            verify("source metadata update", http(public, metadata, headers={"Authorization": auth})[0], 200)
            icy = connect_tls()
            icy.sendall(b"GET /encoder HTTP/1.0\r\nHost: localhost\r\nIcy-Metadata: 1\r\n\r\n")
            headers = head(icy).lower()
            verify("ICY negotiation preserved over TLS", b"icy-metaint: 16000" in headers, True)
            def exact(length):
                data = bytearray()
                while len(data) < length:
                    block = icy.recv(length - len(data))
                    if not block:
                        raise RuntimeError("Truncated ICY response")
                    data.extend(block)
                return bytes(data)
            exact(16000)
            title = exact(exact(1)[0] * 16)
            verify("track metadata preserved over TLS", b"TLS fixture track" in title, True)

            hls_headers = {"Authorization": "Basic " + base64.b64encode(("hls:" + hls_secret).encode()).decode()}
            stream = "/internal/v1/hls/streams/tls-test"
            status, raw, _ = http(admin, stream, "PUT", b"", hls_headers)
            verify("private HLS registration", status, 201)
            hls_headers["X-HLS-Generation"] = json.loads(raw)["generation"]
            rendition = stream + "/renditions/aac"
            definition = {"target_duration": 2, "window_segments": 8, "bandwidth": 256000, "codecs": "mp4a.40.2"}
            status, raw, _ = http(admin, rendition, "PUT", json.dumps(definition).encode(), {**hls_headers, "Content-Type": "application/json"})
            verify("private HLS rendition registration", status, 201)
            hls_headers["X-HLS-Rendition-Generation"] = json.loads(raw)["generation"]
            references = []
            for sequence, (duration, data) in enumerate(fixtures()[:4]):
                verify("private HLS segment upload", http(admin, rendition + "/segments/" + str(sequence), "PUT", data,
                       {**hls_headers, "Content-Type": "video/mp2t", "X-HLS-Duration-Ms": str(duration)})[0], 201)
                references.append({"sequence": sequence, "duration_ms": duration})
            fields = {**hls_headers, "Content-Type": "application/json"}
            verify("HLS publication", http(admin, rendition + "/publication", "PUT",
                   json.dumps({"expected_revision": 0, "segments": references, "end": True}).encode(), fields)[0], 200)
            verify("HLS master publication", http(admin, stream + "/master", "PUT", b'{"expected_revision":0,"renditions":["aac"]}', fields)[0], 200)
            master = "/hls/tls-test/master.m3u8"
            verify("HLS master through verified TLS", http(tls_port, master, secure=True)[0], 200)
            media = "/hls/tls-test/aac/index.m3u8"
            status, _, headers = http(tls_port, media, secure=True)
            etag = next(value for key, value in headers.items() if key.lower() == "etag")
            verify("HLS conditional GET through TLS", http(tls_port, media, headers={"If-None-Match": etag}, secure=True)[0], 304)
            cert = directory / "cert.pem"
            decode = subprocess.run(["ffmpeg", "-hide_banner", "-v", "error", "-tls_verify", "1", "-ca_file", str(cert),
                                     "-seekable", "0", "-http_seekable", "0", "-http_persistent", "0",
                                     "-i", f"https://localhost:{tls_port}{master}", "-progress", "pipe:1", "-f", "null", "-"],
                                    capture_output=True, text=True, timeout=15)
            report["decoder_messages"] = decode.stderr[-2000:]
            verify("HLS FFmpeg playback through verified TLS", decode.returncode, 0)
            verify("HLS decoder completed", "progress=end" in decode.stdout, True)
            if args.relay_url:
                def relay_ready():
                    info = api("/api/relays/relay")
                    return info if info["state"] == "connected" else None
                relay = wait(relay_ready)
                remote_sink = connect_tls()
                remote_sink.sendall(b"GET /relay HTTP/1.0\r\nHost: localhost\r\n\r\n")
                verify("remote relay listener over TLS", int(head(remote_sink).split()[1]), 200)
                sample = bytearray()
                while len(sample) < 32768:
                    block = remote_sink.recv(min(16384, 32768 - len(sample)))
                    if not block:
                        raise RuntimeError("Relay TLS listener ended prematurely")
                    sample.extend(block)
                (directory / "relay.bin").write_bytes(sample)
                decode_relay = subprocess.run(["ffmpeg", "-hide_banner", "-v", "error", "-i", str(directory / "relay.bin"),
                                               "-t", "1", "-f", "null", "-"], capture_output=True, text=True, timeout=10)
                verify("remote relay audio decodes after TLS proxy", decode_relay.returncode, 0)
                api("/api/relays/relay", "POST")
                wait(lambda: (ready if ready["generation"] != relay["generation"] else None)
                     if (ready := relay_ready()) else None)
                replacement = connect_tls()
                replacement.sendall(b"GET /relay HTTP/1.0\r\nHost: localhost\r\n\r\n")
                verify("relay readmitted through TLS after reconnect", int(head(replacement).split()[1]), 200)
                verify("relay delivers through TLS after reconnect", bool(replacement.recv(4096)), True)
            producer_stop.set()
            producer.join(3)
            verify("source producer transport healthy", producer_errors, [])
            source.sendall(b"0\r\n\r\n")
            verify("finite completion of streamed PUT", int(head(source).split()[1]), 200)
            proxy.send_signal(signal.SIGTERM)
            proxy.wait(timeout=5)
            verify("isolated Nginx clean exit", proxy.returncode, 0)
            server.send_signal(signal.SIGTERM)
            server.wait(timeout=5)
            verify("isolated Quikcast clean exit", server.returncode, 0)
            report["passed"] = True
        except Exception as error:
            report["error"] = str(error)
        finally:
            producer_stop.set()
            for connection in connections:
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
                thread.join(3)
            report["all_owned_processes_exited"] = all(p.poll() is not None for p in processes)
            report["all_owned_threads_joined"] = all(not t.is_alive() for t in threads)
            report["passed"] = report["passed"] and report["all_owned_processes_exited"] and report["all_owned_threads_joined"]
            report["bounded_logs"] = list(logs)
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"passed": report["passed"], "checks": len(report["checks"]),
                      "error": report.get("error"), "report": str(args.output / "report.json")}, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
