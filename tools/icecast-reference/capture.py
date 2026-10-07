#!/usr/bin/env python3
"""Bounded, disposable reference capture. This is test tooling, not server code."""
import argparse
import base64
import contextlib
import hashlib
import json
import os
from pathlib import Path
import platform
import socket
import subprocess
import threading
import time
from urllib.parse import urlencode

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
MAX_WIRE = 4 * 1024 * 1024
AUTH = base64.b64encode(b"source:reference-source-only").decode()
OTHER_AUTH = base64.b64encode(b"source:reference-other-only").decode()


def command(argv, timeout=60):
    return subprocess.check_output(argv, stderr=subprocess.STDOUT, timeout=timeout).decode()


class Wire:
    def __init__(self, directory, name, port, timeline):
        self.name = name
        self.directory = directory
        self.timeline = timeline
        self.start = time.monotonic()
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=2)
        self.sock.settimeout(0.15)
        self.sent = bytearray()
        self.received = bytearray()
        self.events = []
        self.event_lock = threading.Lock()
        self.closed = False

    def event(self, kind, **fields):
        with self.event_lock:
            event = {"at_seconds": round(time.monotonic() - self.start, 6),
                     "event": kind, **fields}
            self.events.append(event)
            self.timeline.append({"connection": self.name, **event,
                                  "global_seconds": round(time.monotonic() - RUN_START, 6)})

    def send(self, data):
        if len(self.sent) + len(data) > MAX_WIRE:
            raise RuntimeError("capture request ceiling exceeded")
        self.sock.sendall(data)
        self.sent.extend(data)
        self.event("send", bytes=len(data), request_offset=len(self.sent) - len(data))

    def read(self, seconds=0.35, target=None):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline and len(self.received) < MAX_WIRE:
            try:
                data = self.sock.recv(min(16384, MAX_WIRE - len(self.received)))
            except socket.timeout:
                continue
            except (ConnectionResetError, OSError) as exc:
                self.event("read_error", error=type(exc).__name__)
                break
            if not data:
                self.event("eof")
                break
            offset = len(self.received)
            self.received.extend(data)
            self.event("receive", bytes=len(data), response_offset=offset)
            if target is not None and len(self.received) >= target:
                break
        return bytes(self.received)

    def save(self):
        self.directory.mkdir(parents=True, exist_ok=True)
        (self.directory / (self.name + ".request.bin")).write_bytes(self.sent)
        (self.directory / (self.name + ".response.bin")).write_bytes(self.received)
        (self.directory / (self.name + ".events.json")).write_text(
            json.dumps(self.events, indent=2) + "\n")

    def close(self):
        if not self.closed:
            self.closed = True
            self.sock.close()
            self.event("client_close")
            self.save()


def header_bytes(method, path, auth=AUTH, version="HTTP/1.1", extra=None):
    fields = {"Host": "localhost", "Authorization": "Basic " + auth,
              "Content-Type": "audio/mpeg", "Ice-Name": "Quikcast reference",
              "Ice-Genre": "Test", "Ice-Description": "Disposable protocol capture",
              "Ice-URL": "https://example.invalid/", "Ice-Public": "0",
              "Ice-Audio-Info": "bitrate=128;samplerate=44100;channels=2"}
    fields.update(extra or {})
    return (f"{method} {path} {version}\r\n" + "".join(
        f"{key}: {value}\r\n" for key, value in fields.items()) + "\r\n").encode()


def parsed_response(raw):
    statuses = []
    while True:
        head, separator, remaining = raw.partition(b"\r\n\r\n")
        status = head.split(b"\r\n", 1)[0].decode("latin1")
        statuses.append(status)
        if separator and status.startswith("HTTP/") and len(status.split()) > 1 and status.split()[1].startswith("1"):
            if not remaining:
                break
            raw = remaining
            continue
        break
    head, separator, body = raw.partition(b"\r\n\r\n")
    lines = head.decode("latin1").split("\r\n")
    headers = {}
    for line in lines[1:]:
        if ":" in line:
            key, value = line.split(":", 1)
            headers[key.lower()] = value.strip()
    return {"status": lines[0], "statuses": statuses, "headers": headers,
            "body_bytes": len(body) if separator else 0}


def icy_blocks(raw):
    parsed = parsed_response(raw)
    interval = int(parsed["headers"].get("icy-metaint", "0"))
    if not interval:
        return []
    body = raw.partition(b"\r\n\r\n")[2]
    offset = 0
    blocks = []
    while offset + interval < len(body):
        offset += interval
        units = body[offset]
        offset += 1
        if offset + units * 16 > len(body):
            break
        block = body[offset:offset + units * 16]
        blocks.append({"length_units": units, "payload_hex": block.hex(),
                       "text": block.rstrip(b"\0").decode("utf-8", errors="replace")})
        offset += units * 16
    return blocks


class Source:
    def __init__(self, harness, name, method="PUT", version="HTTP/1.1",
                 extra=None, path="/station.mp3", auth=AUTH):
        self.harness = harness
        self.wire = harness.wire(name)
        self.stop = threading.Event()
        self.error = None
        self.wire.send(header_bytes(method, path, auth, version, extra))
        self.wire.read(0.35)
        self.wire.event("before_first_audio")
        self.thread = threading.Thread(target=self.feed, name=name)
        self.thread.start()
        self.wire.read(0.35)

    def feed(self):
        deadline = time.monotonic() + 60
        index = 0
        try:
            while not self.stop.is_set() and time.monotonic() < deadline:
                chunk = self.harness.audio[index:index + 4096]
                if not chunk:
                    index = 0
                    continue
                self.wire.send(chunk)
                index += len(chunk)
                self.stop.wait(0.12)
        except (OSError, RuntimeError) as exc:
            self.error = type(exc).__name__
            self.wire.event("source_send_error", error=self.error)

    def close(self):
        self.stop.set()
        self.thread.join(timeout=3)
        if self.thread.is_alive():
            self.wire.sock.close()
            self.thread.join(timeout=3)
            if self.thread.is_alive():
                raise RuntimeError("source thread failed to join")
        self.wire.read(0.15)
        self.wire.close()


class Harness:
    def __init__(self, port, out, audio):
        self.port = port
        self.out = out
        self.audio = audio
        self.timeline = []
        self.results = {}
        self.wires = []

    def wire(self, name):
        wire = Wire(self.out, name, self.port, self.timeline)
        self.wires.append(wire)
        return wire

    def record(self, name, raw, **fields):
        self.results[name] = {**parsed_response(raw), **fields}

    def get(self, name, path, auth=None, icy=False, target=40000, seconds=2):
        wire = self.wire(name)
        request = f"GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n"
        if auth is not None:
            request += "Authorization: Basic " + auth + "\r\n"
        if icy:
            request += "Icy-MetaData: 1\r\n"
        wire.send((request + "\r\n").encode())
        raw = wire.read(seconds, target)
        body = raw.partition(b"\r\n\r\n")[2]
        audio_matches = None
        if not icy and parsed_response(raw)["headers"].get("content-type") == "audio/mpeg" and body:
            start = (self.audio * 2).find(body[:64])
            expected = (self.audio * (len(body) // len(self.audio) + 3))[start:start + len(body)] if start >= 0 else b""
            audio_matches = body == expected
        self.record(name, raw, icy_blocks=icy_blocks(raw) if icy else [],
                    audio_matches_fixture=audio_matches)
        wire.close()
        return raw

    def source_case(self, name, method="PUT", version="HTTP/1.1", extra=None):
        source = Source(self, name, method, version, extra)
        try:
            raw = self.get(name + "-listener", "/station.mp3")
            self.record(name, source.wire.received, source_send_error=source.error,
                        listener=parsed_response(raw))
        finally:
            source.close()
        time.sleep(0.25)

    def run(self):
        for name, auth in [("auth-failure", base64.b64encode(b"source:wrong").decode()),
                           ("auth-missing", "")]:
            wire = self.wire(name)
            wire.send(header_bytes("PUT", "/station.mp3", auth))
            raw = wire.read(1)
            self.record(name, raw)
            wire.close()

        self.source_case("put-eof")
        self.source_case("put-expect", extra={"Expect": "100-continue"})
        self.source_case("source-ice", "SOURCE", "ICE/1.0")
        self.source_case("source-http", "SOURCE", "HTTP/1.0")

        wire = self.wire("put-content-length")
        payload = self.audio * 2
        wire.send(header_bytes("PUT", "/station.mp3", extra={"Content-Length": str(len(payload))}))
        wire.read(0.3)
        wire.event("before_first_audio")
        wire.send(payload)
        self.record("put-content-length", wire.read(0.8))
        self.get("put-content-length-listener", "/station.mp3")
        wire.close()
        time.sleep(0.25)

        wire = self.wire("put-chunked")
        wire.send(header_bytes("PUT", "/station.mp3", extra={"Transfer-Encoding": "chunked",
                                                             "Expect": "100-continue"}))
        wire.read(0.35)
        wire.event("before_first_audio")
        for offset in range(0, len(self.audio), 2048):
            chunk = self.audio[offset:offset + 2048]
            wire.send(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
        wire.read(0.4)
        self.get("put-chunked-listener", "/station.mp3")
        wire.send(b"0\r\n\r\n")
        self.record("put-chunked", wire.read(0.5))
        wire.close()
        time.sleep(0.25)

        source = Source(self, "metadata-source")
        other = None
        try:
            self.get("icy-disabled", "/station.mp3")
            self.get("icy-empty", "/station.mp3", icy=True)
            updates = [("metadata-set", {"song": "Artist - Title"}),
                       ("metadata-change", {"song": "Next Artist - Next Title"}),
                       ("metadata-unicode-quote", {"song": "Beyoncé's \\ Mix"}),
                       ("metadata-clear", {"song": ""}),
                       ("metadata-fields", {"title": "Field Title", "artist": "Field Artist",
                                             "album": "Field Album", "genre": "Field Genre"})]
            for name, fields in updates:
                query = urlencode({"mount": "/station.mp3", "mode": "updinfo", **fields})
                self.get(name, "/admin/metadata?" + query, AUTH, target=100000)
                self.get(name + "-icy", "/station.mp3", icy=True, target=140000, seconds=6)
            other = Source(self, "other-source", path="/other.mp3", auth=OTHER_AUTH)
            query = urlencode({"mount": "/other.mp3", "mode": "updinfo", "song": "Cross mount"})
            self.get("metadata-cross-mount-denied", "/admin/metadata?" + query, AUTH)
            self.get("metadata-other-authorized", "/admin/metadata?" + query, OTHER_AUTH)
            query = urlencode({"mount": "/station.mp3", "mode": "updinfo", "song": "Denied"})
            self.get("metadata-no-auth", "/admin/metadata?" + query)

            listener = self.wire("source-disconnect-listener")
            listener.send(b"GET /station.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            listener.read(0.3, 1000)
            listener.event("source_close_requested")
            source.close()
            listener.read(6)
            self.record("source-disconnect-listener", listener.received,
                        observed_eof=any(event["event"] == "eof" for event in listener.events))
            listener.close()
        finally:
            source.close()

            if other is not None:
                other.close()
        time.sleep(0.25)
        self.get("inactive-after-disconnect", "/station.mp3")
        source = Source(self, "reconnected-source")
        try:
            self.get("reconnect-icy-cleared", "/station.mp3", icy=True)
        finally:
            source.close()

    def metadata_edges(self):
        source = Source(self, "edge-source")
        cases = [
            ("precedence", "song=Song&artist=Artist&title=Title"),
            ("empty-precedence", "song=&artist=Artist&title=Title"),
            ("delimiter", "song=A%27%3BStreamUrl%3D%27injected"),
            ("controls", "song=A%00B%0AC"),
            ("utf8", "song=Beyonc%C3%A9%27s+%5C+Mix&charset=UTF-8"),
            ("duplicate", "song=First&song=Second"),
            ("invalid-percent", "song=%ZZ"),
            ("invalid-utf8", "song=%FF"),
            ("large-1024", "song=" + "x" * 1024),
            ("large-4096", "song=" + "y" * 4096),
        ]
        try:
            for name, query in cases:
                self.get("edge-" + name, "/admin/metadata?mount=%2Fstation.mp3&mode=updinfo&" + query,
                         AUTH, seconds=0.4)
                self.get("edge-" + name + "-icy", "/station.mp3", icy=True,
                         target=150000, seconds=3)
        finally:
            source.close()

    def followup(self):
        # Finite body completion versus source admission is version-sensitive.
        for name, extra in [("put-eof-half-close", {}),
                            ("put-length-incremental", {"Content-Length": str(len(self.audio) * 6)})]:
            wire = self.wire(name)
            wire.send(header_bytes("PUT", "/station.mp3", extra=extra))
            wire.read(0.35)
            before_audio = parsed_response(wire.received)["statuses"]
            wire.event("before_first_audio")
            wire.send(self.audio * 2)
            wire.read(0.2)
            listener = self.get(name + "-listener-during-body", "/station.mp3", seconds=0.6)
            if extra:
                wire.send(self.audio * 4)
                wire.read(0.35)
            before_eof = parsed_response(wire.received)["statuses"]
            wire.event("client_write_half_close")
            try:
                wire.sock.shutdown(socket.SHUT_WR)
            except OSError as exc:
                wire.event("half_close_error", error=type(exc).__name__)
            wire.read(1)
            self.record(name, wire.received, before_audio_statuses=before_audio,
                        before_eof_statuses=before_eof, listener_during_body=parsed_response(listener))
            wire.close()
            time.sleep(0.25)
        wire = self.wire("expect-auth-denied")
        wire.send(header_bytes("PUT", "/station.mp3", base64.b64encode(b"source:wrong").decode(),
                               extra={"Expect": "100-continue"}))
        self.record("expect-auth-denied", wire.read(1))
        wire.close()

    def save(self):
        for wire in self.wires:
            wire.close()
        (self.out / "summary.json").write_text(json.dumps(self.results, indent=2) + "\n")
        (self.out / "timeline.json").write_text(json.dumps(self.timeline, indent=2) + "\n")


def run_sampled_client(argv, sample, timeout):
    process = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        time.sleep(0.25)
        sample()
        stdout, stderr = process.communicate(timeout=timeout)
        return process.returncode, stdout, stderr
    finally:
        if process.poll() is None:
            process.kill()
            process.communicate(timeout=3)


def external_clients(harness, audio_path):
    port, out = harness.port, harness.out
    # Explicitly external compatibility clients; never invoked by Quikcast.
    curl_args = ["curl", "--silent", "--show-error", "--max-time", "3",
                 "--trace", str(out / "curl.trace"), "--user", "source:reference-source-only",
                 "--header", "Content-Type: audio/mpeg", "--upload-file", str(audio_path),
                 f"http://127.0.0.1:{port}/curl.mp3"]
    curl_code, stdout, stderr = run_sampled_client(curl_args, lambda: harness.get(
        "curl-listener", "/curl.mp3", seconds=1), 5)
    (out / "curl.stdout.bin").write_bytes(stdout)
    (out / "curl.stderr.txt").write_bytes(stderr)
    ffmpeg_args = ["ffmpeg", "-hide_banner", "-loglevel", "debug", "-re", "-i", str(audio_path),
                   "-c:a", "copy", "-content_type", "audio/mpeg", "-f", "mp3",
                   f"icecast://source:reference-source-only@127.0.0.1:{port}/ffmpeg.mp3"]
    ffmpeg_code, stdout, stderr = run_sampled_client(ffmpeg_args, lambda: harness.get(
        "ffmpeg-listener", "/ffmpeg.mp3", seconds=1), 10)
    (out / "ffmpeg.stdout.bin").write_bytes(stdout)
    (out / "ffmpeg.stderr.txt").write_bytes(stderr)
    return {"curl": {"argv": curl_args, "exit_code": curl_code},
            "ffmpeg": {"argv": ffmpeg_args, "exit_code": ffmpeg_code}}


def liquidsoap_client(harness, reference_container, audio_path):
    image = "quikcast-reference-client:liquidsoap"
    script = ('set("log.file", false)\nset("log.stdout", true)\n'
              'output.icecast(%mp3(bitrate=128), host="127.0.0.1", port=8000, '
              'password="reference-source-only", mount="/liquidsoap.mp3", '
              'name="Liquidsoap reference", mksafe(single("/tone.mp3")))\n')
    (harness.out / "liquidsoap.liq").write_text(script)
    provenance = {"image": json.loads(command(["docker", "image", "inspect", image]))[0],
                  "script": script}
    client = command(["docker", "run", "--detach", "--read-only", "--cap-drop=ALL",
                      "--security-opt=no-new-privileges", "--memory=512m", "--pids-limit=64",
                      "--tmpfs", "/tmp:rw,noexec,nosuid,size=16m", "--network", "container:" + reference_container,
                      "--mount", "type=bind,src=" + str(audio_path) + ",dst=/tone.mp3,readonly", image, script]).strip()
    provenance["container_id"] = client
    try:
        provenance["version"] = command(["docker", "exec", client, "liquidsoap", "--version"])
        (harness.out / "liquidsoap-packages.txt").write_text(command(
            ["docker", "exec", client, "cat", "/sources/liquidsoap-packages.txt"]))
        for attempt in range(40):
            raw = harness.get(f"liquidsoap-readiness-{attempt:02d}", "/liquidsoap.mp3", target=1, seconds=0.25)
            if " 200 " in parsed_response(raw)["status"]:
                break
            time.sleep(0.15)
        else:
            raise RuntimeError("Liquidsoap did not publish its source within the bounded readiness window")
        harness.get("liquidsoap-listener", "/liquidsoap.mp3", target=60000, seconds=4)
        harness.get("liquidsoap-icy", "/liquidsoap.mp3", icy=True, target=60000, seconds=4)
    finally:
        with contextlib.suppress(subprocess.SubprocessError, OSError, UnicodeError):
            (harness.out / "liquidsoap.log").write_text(command(["docker", "logs", client]))
        with contextlib.suppress(subprocess.SubprocessError):
            command(["docker", "stop", "--time", "3", client])
        with contextlib.suppress(subprocess.SubprocessError):
            command(["docker", "rm", client])
    return provenance


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--release", choices=["2.4.4", "2.5.0"], required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--metadata-edges", action="store_true")
    parser.add_argument("--followup", action="store_true")
    parser.add_argument("--liquidsoap", action="store_true")
    args = parser.parse_args()
    if sum([args.followup, args.liquidsoap, args.metadata_edges]) > 1:
        parser.error("choose one focused suite")
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    (out / "harness.py").write_bytes(Path(__file__).read_bytes())
    (out / "icecast.xml").write_bytes((HERE / "icecast.xml").read_bytes())
    (out / "Dockerfile").write_bytes((HERE / "Dockerfile").read_bytes())
    image = "quikcast-reference:" + args.release
    container = None
    harness = None
    provenance = {"release": args.release, "started_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                  "suite": "metadata-edges" if args.metadata_edges else ("liquidsoap" if args.liquidsoap else ("followup" if args.followup else "primary")),
                  "host": platform.platform(), "python": platform.python_version(),
                  "image": json.loads(command(["docker", "image", "inspect", image]))[0],
                  "config_sha256": hashlib.sha256((HERE / "icecast.xml").read_bytes()).hexdigest(),
                  "source_hashes": (HERE / "SHA256SUMS").read_text(),
                  "curl_version": command(["curl", "--version"]),
                  "ffmpeg_version": command(["ffmpeg", "-version"]),
                  "harness_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest()}
    tone_args = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                 "sine=frequency=440:sample_rate=44100", "-t", "1", "-ac", "2", "-c:a", "libmp3lame",
                 "-b:a", "128k", "-write_xing", "0", "-id3v2_version", "0", str(out / "tone.mp3")]
    command(tone_args)
    audio = (out / "tone.mp3").read_bytes()
    provenance.update({"tone_argv": tone_args, "tone_sha256": hashlib.sha256(audio).hexdigest()})
    try:
        container = command(["docker", "run", "--detach", "--rm", "--read-only",
                             "--cap-drop=ALL", "--security-opt=no-new-privileges", "--memory=128m",
                             "--pids-limit=64", "--tmpfs", "/tmp:rw,noexec,nosuid,size=16m",
                             "--publish", "127.0.0.1::8000", image]).strip()
        provenance["container_id"] = container
        port = int(command(["docker", "port", container, "8000/tcp"]).strip().rsplit(":", 1)[1])
        provenance["host_port"] = port
        for attempt in range(30):
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                    break
            except OSError:
                time.sleep(0.1)
        else:
            raise RuntimeError("Icecast did not become reachable")
        provenance["binary_version"] = command(["docker", "exec", container, "cat", "/sources/binary-version.txt"])
        (out / "packages.txt").write_text(command(["docker", "exec", container, "cat", "/sources/packages.txt"]))
        harness = Harness(port, out, audio)
        if args.metadata_edges:
            harness.metadata_edges()
        elif args.liquidsoap:
            provenance["liquidsoap_client"] = liquidsoap_client(harness, container, out / "tone.mp3")
        elif args.followup:
            harness.followup()
        else:
            harness.run()
            provenance["external_clients"] = external_clients(harness, out / "tone.mp3")
    finally:
        try:
            if harness is not None:
                harness.save()
        finally:
            if container is not None:
                with contextlib.suppress(subprocess.SubprocessError, OSError, UnicodeError):
                    (out / "container.log").write_text(command(["docker", "logs", container]))
                    (out / "icecast-error.log").write_bytes(subprocess.check_output(["docker", "exec", container, "cat", "/tmp/error.log"], timeout=10))
                    (out / "icecast-access.log").write_bytes(subprocess.check_output(["docker", "exec", container, "cat", "/tmp/access.log"], timeout=10))
                with contextlib.suppress(subprocess.SubprocessError):
                    command(["docker", "stop", "--time", "3", container])
        provenance["finished_utc"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        (out / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n")
        manifest = {}
        for file in sorted(out.iterdir()):
            if file.is_file():
                manifest[file.name] = {"bytes": file.stat().st_size,
                                       "sha256": hashlib.sha256(file.read_bytes()).hexdigest()}
        (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


RUN_START = time.monotonic()
if __name__ == "__main__":
    main()
