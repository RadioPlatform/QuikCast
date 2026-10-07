#!/usr/bin/env python3
"""Real raw/curl/FFmpeg/Liquidsoap captures against an owned loopback-only server."""
import argparse
import hashlib
import importlib.util
import json
import pathlib
import select
import subprocess
import time

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
spec = importlib.util.spec_from_file_location("reference", ROOT / "tools/icecast-reference/capture.py")
reference = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reference)
spec = importlib.util.spec_from_file_location("proof_run", HERE / "run.py")
proof = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proof)
command = proof.command


def body(request):
    header, data = request.split(b"\r\n\r\n", 1)
    if b"transfer-encoding: chunked" not in header.lower():
        return data
    result = bytearray()
    while data:
        size, _, remaining = data.partition(b"\r\n")
        length = int(size.split(b";", 1)[0], 16)
        if length == 0:
            break
        if len(remaining) < length + 2:
            break
        result.extend(remaining[:length])
        data = remaining[length + 2:]
    return bytes(result)


def run(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    config = out / "quikcast.toml"
    config.write_text('listen="0.0.0.0:8000"\nadmin_listen="127.0.0.1:9090"\nlog_filter="quikcast=debug"\n' +
        '\n'.join(f'[[mounts]]\npath="/{mount}.mp3"\nsecret="reference-source-only"\n' for mount in ["station", "curl", "ffmpeg", "liquidsoap"]))
    tone = (ROOT / "fixtures/icecast/2.5.0/tone.mp3").read_bytes()
    (out / "tone.mp3").write_bytes(tone)
    server = client = proxy = None
    provenance = {"image": json.loads(command(["docker", "image", "inspect", args.image]))[0], "commands": []}
    harness = None
    try:
        argv = ["docker", "run", "--detach", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
                "--memory=256m", "--pids-limit=64", "--tmpfs", "/tmp:rw,noexec,nosuid,size=16m",
                "--publish", "127.0.0.1::8000", "--publish", "127.0.0.1::8080",
                "--mount", f"type=bind,src={config},dst=/quikcast.toml,readonly",
                "--mount", f"type=bind,src={HERE},dst=/proof,readonly", args.image, "--config", "/quikcast.toml"]
        provenance["commands"].append(argv)
        server = command(argv).strip()
        port = int(command(["docker", "port", server, "8000/tcp"]).strip().rsplit(":", 1)[1])
        proxy_port = int(command(["docker", "port", server, "8080/tcp"]).strip().rsplit(":", 1)[1])
        provenance["built_source_manifest"] = command(["docker", "exec", server, "cat", "/source-manifest.txt"])
        for path in [HERE / "compat.py", HERE / "proxy.py", ROOT / "tools/icecast-reference/capture.py"]:
            (out / ("harness-" + path.name)).write_bytes(path.read_bytes())
        reference.RUN_START = time.monotonic()
        harness = reference.Harness(port, out, tone)
        time.sleep(0.3)
        for name, auth in [("auth-failure", reference.OTHER_AUTH), ("auth-missing", "")]:
            wire = harness.wire(name)
            wire.send(reference.header_bytes("PUT", "/station.mp3", auth, extra={"Expect": "100-continue"}))
            harness.record(name, wire.read(0.5))
            wire.close()
        for name, method, version, extra in [
            ("put-eof", "PUT", "HTTP/1.1", None),
            ("put-expect", "PUT", "HTTP/1.1", {"Expect": "100-continue"}),
            ("source-ice", "SOURCE", "ICE/1.0", None),
            ("source-http", "SOURCE", "HTTP/1.0", None),
        ]:
            harness.source_case(name, method, version, extra)
        player_source = reference.Source(harness, "curl-player-source")
        try:
            for enabled in [False, True]:
                name = "curl-player-icy-request" if enabled else "curl-player-plain"
                argv = ["curl", "--silent", "--show-error", "--max-time", "1",
                        "--trace", str(out / f"{name}.trace"), "--dump-header", str(out / f"{name}.headers"),
                        "--output", str(out / f"{name}.mp3")]
                if enabled:
                    argv += ["--header", "Icy-MetaData: 1"]
                argv += [f"http://127.0.0.1:{port}/station.mp3"]
                provenance["commands"].append(argv)
                player = subprocess.run(argv, capture_output=True, timeout=3)
                raw_audio = (out / f"{name}.mp3").read_bytes()
                audio = raw_audio
                if enabled:
                    decoded = bytearray()
                    position = 0
                    while position < len(raw_audio):
                        end = min(position + 16000, len(raw_audio))
                        decoded.extend(raw_audio[position:end])
                        position = end
                        if position < len(raw_audio):
                            position += 1 + raw_audio[position] * 16
                    audio = bytes(decoded)
                    (out / f"{name}-decoded.mp3").write_bytes(audio)
                expected = tone * (len(audio) // len(tone) + 3)
                position = (tone * 2).find(audio[:256])
                exact = len(audio) > 4096 and position >= 0 and expected[position:position + len(audio)] == audio
                harness.results[name] = {"exit_code": player.returncode, "byte_exact": exact, "bytes": len(audio),
                                         "icy_metadata_advertised": b"icy-metaint:" in (out / f"{name}.headers").read_bytes().lower()}
                if player.returncode != 28 or not exact or harness.results[name]["icy_metadata_advertised"] != enabled:
                    raise RuntimeError("curl player compatibility failed")
        finally:
            player_source.close()
        metadata_source = reference.Source(harness, "metadata-source")
        try:
            for name, query in [("metadata-set", "song=Artist+-+Title"), ("metadata-clear", "song=")]:
                harness.get(name, "/admin/metadata?mount=%2Fstation.mp3&mode=updinfo&" + query,
                            reference.AUTH, seconds=0.5)
                harness.get(name + "-icy", "/station.mp3", icy=True, seconds=2, target=80000)
                expected_title = "StreamTitle='Artist - Title';" if name == "metadata-set" else "StreamTitle='';"
                if "200" not in harness.results[name]["status"] or not any(block["text"] == expected_title for block in harness.results[name + "-icy"]["icy_blocks"]):
                    raise RuntimeError("metadata delivery compatibility failed")
        finally:
            metadata_source.close()
        # Decoder runs only in a disposable external client, never in Quikcast.
        for name in ["curl", "ffmpeg", "liquidsoap"]:
            proxy_argv = ["docker", "exec", server, "python3", "/proof/proxy.py", "--prefix", f"/tmp/{name}", "--seconds", "30"]
            provenance["commands"].append(proxy_argv)
            proxy = subprocess.Popen(proxy_argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            if not select.select([proxy.stdout], [], [], 5)[0]:
                raise RuntimeError("wire proxy readiness deadline exceeded")
            if proxy.stdout.readline(256).strip() != b"proxy ready":
                raise RuntimeError("wire proxy failed to start")
            if name == "curl":
                argv = ["curl", "--silent", "--show-error", "--max-time", "10", "--limit-rate", "8k",
                        "--trace", str(out / "curl.trace"), "--user", "source:reference-source-only",
                        "--header", "Content-Type: audio/mpeg", "--header", "Expect: 100-continue",
                        "--upload-file", str(out / "tone.mp3"), f"http://127.0.0.1:{proxy_port}/curl.mp3"]
                client = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                provenance["curl_version"] = command(["curl", "--version"])
            elif name == "ffmpeg":
                argv = ["ffmpeg", "-hide_banner", "-loglevel", "debug", "-stream_loop", "-1", "-re", "-i", str(out / "tone.mp3"),
                        "-t", "8", "-c:a", "copy", "-content_type", "audio/mpeg", "-f", "mp3",
                        f"icecast://source:reference-source-only@127.0.0.1:{proxy_port}/ffmpeg.mp3"]
                client = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                provenance["ffmpeg_version"] = command(["ffmpeg", "-version"])
            else:
                script = ('set("log.file", false)\nset("log.stdout", true)\n'
                          'output.icecast(%mp3(bitrate=128), host="127.0.0.1", port=8080, password="reference-source-only", '
                          'mount="/liquidsoap.mp3", name="Liquidsoap proof", mksafe(single("/tone.mp3")))\n')
                (out / "liquidsoap.liq").write_text(script)
                argv = ["docker", "run", "--detach", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
                        "--memory=512m", "--pids-limit=64", "--tmpfs", "/tmp:rw,noexec,nosuid,size=16m",
                        "--network", "container:" + server, "--mount", f"type=bind,src={out / 'tone.mp3'},dst=/tone.mp3,readonly",
                        "quikcast-reference-client:liquidsoap", script]
                client = command(argv).strip()
                provenance["liquidsoap_image"] = json.loads(command(["docker", "image", "inspect", "quikcast-reference-client:liquidsoap"]))[0]
                provenance["liquidsoap_version"] = command(["docker", "exec", client, "liquidsoap", "--version"])
            provenance["commands"].append(argv)
            # HEAD readiness does not allocate a player or consume any retained audio.
            ready = False
            readiness_deadline = time.monotonic() + 20
            for _ in range(200):
                if time.monotonic() >= readiness_deadline:
                    break
                probe = harness.wire(f"{name}-ready-{_}")
                probe.send(f"HEAD /{name}.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n".encode())
                response = probe.read(0.15)
                probe.close()
                if b" 200 " in response.split(b"\r\n", 1)[0]:
                    ready = True
                    break
                time.sleep(0.1)
            if not ready:
                raise RuntimeError(f"{name} failed source admission")
            harness.get(name + "-listener", f"/{name}.mp3", target=32768, seconds=4)
            if isinstance(client, str):
                command(["docker", "stop", "--time", "3", client])
                (out / (name + ".log")).write_text(command(["docker", "logs", client]))
                command(["docker", "rm", client])
                client = None
            else:
                stdout, stderr = client.communicate(timeout=12)
                provenance[name + "_exit_code"] = client.returncode
                (out / (name + ".stdout.bin")).write_bytes(stdout)
                (out / (name + ".stderr.txt")).write_bytes(stderr)
                if client.returncode != 0:
                    raise RuntimeError(f"{name} exited with {client.returncode}")
                client = None
            proxy.communicate(timeout=35)
            if proxy.returncode != 0:
                raise RuntimeError("capture proxy failed")
            proxy = None
            for suffix in ["request.bin", "response.bin", "events.json"]:
                wire_bytes = subprocess.check_output(["docker", "exec", server, "cat", f"/tmp/{name}.{suffix}"], timeout=5)
                if len(wire_bytes) > 2 * 1024 * 1024:
                    raise RuntimeError("wire artifact ceiling exceeded")
                (out / f"{name}-source.{suffix}").write_bytes(wire_bytes)
            source_data = body((out / f"{name}-source.request.bin").read_bytes())
            listener_data = (out / f"{name}-listener.response.bin").read_bytes().split(b"\r\n\r\n", 1)[1]
            position = source_data.find(listener_data[:256])
            exact = len(listener_data) >= 4096 and position >= 0 and source_data[position:position + len(listener_data)] == listener_data
            harness.results[name + "-listener"]["matches_captured_producer_bytes"] = exact
            if not exact:
                raise RuntimeError(f"{name} source/listener bytes differ")
            (out / f"{name}-audio.mp3").write_bytes(listener_data)
            decode = subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "mp3", "-i", str(out / f"{name}-audio.mp3"), "-f", "null", "-"], capture_output=True, timeout=5)
            (out / f"{name}-decode.txt").write_bytes(decode.stderr)
            harness.results[name + "-listener"]["external_decode_exit_code"] = decode.returncode
            if decode.returncode != 0:
                raise RuntimeError(f"{name} listener audio failed external decode")
            time.sleep(0.2)
        for name in ["auth-failure", "auth-missing"]:
            assert "401" in harness.results[name]["status"] and "100 Continue" not in " ".join(harness.results[name]["statuses"])
        for name in ["put-eof", "put-expect", "source-ice", "source-http"]:
            assert harness.results[name + "-listener"]["audio_matches_fixture"] is True
        provenance["result"] = "passed"
    except Exception as error:
        provenance["result"] = "failed"
        provenance["failure"] = str(error)
        raise
    finally:
        if isinstance(client, str):
            (out / "client-failure.log").write_bytes(subprocess.check_output(["docker", "logs", client], timeout=5))
            command(["docker", "stop", "--time", "3", client])
            command(["docker", "rm", client])
        elif client and client.poll() is None:
            client.kill()
            client.communicate(timeout=3)
        if harness:
            for wire in harness.wires:
                wire.close()
            (out / "summary.json").write_text(json.dumps(harness.results, indent=2) + "\n")
            (out / "timeline.json").write_text(json.dumps(harness.timeline, indent=2) + "\n")
        if server:
            names = command(["docker", "exec", server, "find", "/tmp", "-maxdepth", "1", "-type", "f", "-name", "*-extra-*"]).splitlines()
            for path in names[:96]:
                data = subprocess.check_output(["docker", "exec", server, "cat", path], timeout=5)
                if len(data) <= 2 * 1024 * 1024:
                    (out / pathlib.Path(path).name).write_bytes(data)
            (out / "server.log").write_text(command(["docker", "logs", server]))
            command(["docker", "stop", "--time", "3", server])
            command(["docker", "rm", server])
        if proxy and proxy.poll() is None:
            proxy.kill()
            proxy.communicate(timeout=3)
        (out / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n")
        (out / "manifest.json").write_text(json.dumps({path.name: hashlib.sha256(path.read_bytes()).hexdigest()
            for path in out.iterdir() if path.is_file() and path.name != "manifest.json"}, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", default="quikcast-proof:milestone-4")
    parser.add_argument("--output", type=pathlib.Path, required=True)
    run(parser.parse_args())
