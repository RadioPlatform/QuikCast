#!/usr/bin/env python3
"""Own isolated server/client containers, retain raw measurements, always stop/join."""
import argparse
import hashlib
import json
import os
import pathlib
import platform
import statistics
import shutil
import signal
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SECRET = "disposable-proof-machine-credential"


def command(arguments, timeout=30):
    return subprocess.check_output(arguments, stderr=subprocess.STDOUT, timeout=timeout).decode()


def percentile(values, quantile):
    values = sorted(values)
    return values[min(len(values) - 1, int(len(values) * quantile))]


def config(ring_bytes, entries, listeners, log_filter="quikcast=warn"):
    text = f'''listen = "127.0.0.1:8000"
admin_listen = "127.0.0.1:9090"
log_filter = "{log_filter}"
[limits]
ring_bytes = {ring_bytes}
ring_entries = {entries}
join_bytes = 0
max_connections = {max(12000, listeners + 256)}
max_handshakes = 128
max_listeners = {max(10000, listeners + 64)}
listeners_per_mount = {max(10000, listeners + 64)}
source_timeout_ms = 120000
write_timeout_ms = 5000
shutdown_timeout_ms = 5000
'''
    for mount in [f"m{index}" for index in range(8)] + ["churn"]:
        text += f'\n[[mounts]]\npath = "/{mount}.mp3"\nsecret = "{SECRET}"\n'
    return text


def summarize(out, warmup):
    rows = [json.loads(line) for line in (out / "samples.jsonl").read_text().splitlines()]
    load = json.loads((out / "load.json").read_text())
    begin = load["start_monotonic_seconds"]
    steady = [row for row in rows if "metrics" in row and begin + warmup <= row["monotonic_seconds"] <= begin + load["arguments"]["seconds"]]
    if len(steady) < 3:
        raise RuntimeError("not enough post-warmup samples")
    first, last = steady[0], steady[-1]
    span = last["monotonic_seconds"] - first["monotonic_seconds"]
    rss = [row["rss_bytes"] for row in steady]
    third = max(1, len(rss) // 3)
    growth = statistics.median(rss[-third:]) - statistics.median(rss[:third])
    count = load["arguments"]["listeners"]
    rates = [(last["metrics"][name] - first["metrics"][name]) / span for name in ["bytes_ingested_total", "bytes_served_total"]]
    cpu = (last["user_cpu_seconds"] + last["system_cpu_seconds"] - first["user_cpu_seconds"] - first["system_cpu_seconds"]) / span
    latency = load["request_latency_ms_first_100000"]
    result = {
        "max_sampling_gap_seconds": max(b["monotonic_seconds"] - a["monotonic_seconds"] for a,b in zip(steady,steady[1:])),
        "post_warmup_samples": len(steady), "sample_errors": [row for row in rows if "sample_error" in row],
        "warmup_seconds": warmup, "steady_seconds": span,
        "server_mean_cpu_cores": cpu,
        "server_rss_min_bytes": min(rss), "server_rss_max_bytes": max(rss),
        "server_rss_median_growth_bytes": growth,
        "application_payload_max_bytes": max(row["metrics"]["retained_audio_allocation_bytes"] for row in steady),
        "ingest_bytes_per_second": rates[0], "egress_bytes_per_second": rates[1],
        "active_healthy_listener_min": min(row["metrics"]["active_listeners"] for row in steady),
        "healthy_delivery_byte_exact": load["source_delivery_complete"] and not load["invalid_listeners"],
        "expected_healthy_listeners": count,
        "metrics_latency_ms": {str(q): percentile([row["metrics_latency_ms"] for row in steady], q) for q in [0.5, 0.95, 0.99]},
        "admission_latency_ms_first_100000": {str(q): percentile(latency, q) for q in [0.5, 0.95, 0.99]},
        "source_schedule_lag_ms": load["source_schedule_lag_ms"],
        "disconnect_reasons": {name: value for name, value in last["metrics"].items() if "disconnected_total" in name or "disconnects_total" in name},
    }
    (out / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def run(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    snapshot = out / "harness"
    snapshot.mkdir()
    for path in HERE.glob("*.py"):
        shutil.copyfile(path, snapshot / path.name)
    configuration = out / "quikcast.toml"
    configuration.write_text(config(args.ring_bytes, args.ring_entries, args.listeners))
    configuration.chmod(0o644)
    image = json.loads(command(["docker", "image", "inspect", args.image]))[0]
    provenance = {
        "image_id": image["Id"], "image_tags": image["RepoTags"], "arguments": {**vars(args), "output": str(out)},
        "host": platform.platform(), "docker": command(["docker", "info", "--format", "{{json .}}"]),
        "source_sha256": {str(path.relative_to(ROOT)): hashlib.sha256(path.read_bytes()).hexdigest()
                          for path in [ROOT / "Cargo.lock", ROOT / "Cargo.toml"] + sorted((ROOT / "src").glob("*.rs")) + sorted(HERE.glob("*.py"))},
        "commands": [], "started_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    server = client = sampler = None
    sampler_log = (out / "sampler-errors.txt").open("w")
    try:
        server_argv = ["docker", "run", "--detach", "--read-only", "--network=none", "--cap-drop=ALL",
                       "--security-opt=no-new-privileges", "--memory=512m", "--pids-limit=64", "--cpuset-cpus=0,1", "--cpus=2",
                       "--ulimit", "nofile=20000:20000", "--log-opt", "max-size=1m", "--log-opt", "max-file=1",
                       "--tmpfs", "/tmp:rw,noexec,nosuid,size=32m", "--mount", f"type=bind,src={configuration},dst=/quikcast.toml,readonly",
                       "--mount", f"type=bind,src={snapshot},dst=/proof,readonly", "--user", f"{os.getuid()}:{os.getgid()}", "--mount", f"type=bind,src={out},dst=/results", args.image, "--config", "/quikcast.toml"]
        if args.disable_thp:
            image_index = server_argv.index(args.image)
            server_argv[image_index:image_index] = ["--entrypoint", "python3"]
            server_argv.insert(image_index + 3, "/proof/no_thp.py")
        provenance["commands"].append(server_argv)
        server = command(server_argv).strip()
        (out / "ownership.json").write_text(json.dumps({"server": server, "client": None}) + "\n")
        for _ in range(40):
            try:
                command(["docker", "exec", server, "curl", "-fsS", "--max-time", "1", "http://127.0.0.1:9090/health/ready"])
                break
            except subprocess.CalledProcessError:
                time.sleep(0.1)
        else:
            raise RuntimeError("server readiness failed")
        provenance["built_source_manifest"] = command(["docker", "exec", server, "cat", "/source-manifest.txt"])
        provenance["linux"] = command(["docker", "exec", server, "sh", "-c", "uname -a; cat /toolchain.txt; cat /proc/cpuinfo; cat /proc/1/limits; cat /packages.txt"])
        sampler_argv = ["docker", "exec", server, "python3", "/proof/sample.py", "--seconds", str(args.seconds + 60), "--output", "/results/samples.jsonl"]
        if args.memory_maps:
            sampler_argv.append("--memory-maps")
        provenance["commands"].append(sampler_argv)
        sampler = subprocess.Popen(sampler_argv, stdout=subprocess.DEVNULL, stderr=sampler_log)
        client_argv = ["docker", "run", "--detach", "--read-only", "--network", "container:" + server,
                       "--cap-drop=ALL", "--security-opt=no-new-privileges", "--memory=1g", "--pids-limit=32",
                       "--cpuset-cpus=2,3", "--cpus=2", "--ulimit", "nofile=20000:20000",
                       "--tmpfs", "/tmp:rw,noexec,nosuid,size=16m", "--mount", f"type=bind,src={snapshot},dst=/proof,readonly", "--user", f"{os.getuid()}:{os.getgid()}", "--mount", f"type=bind,src={out},dst=/results", "--entrypoint", "python3", args.image,
                       "/proof/load.py", "--listeners", str(args.listeners), "--mounts", str(args.mounts),
                       "--seconds", str(args.seconds), "--kbps", str(args.kbps), "--stopped", str(args.stopped),
                       "--churn", str(args.churn), "--output", "/results/load.json"]
        if args.reconnect:
            client_argv.append("--reconnect")
        provenance["commands"].append(client_argv)
        client = command(client_argv).strip()
        (out / "ownership.json").write_text(json.dumps({"server": server, "client": client}) + "\n")
        code = command(["docker", "wait", client], timeout=args.seconds + 150).strip()
        (out / "client.log").write_text(command(["docker", "logs", client]))
        if code != "0":
            raise RuntimeError(f"load generator failed ({code}); see client.log")
        # The generator closed every socket; retain last-owner release evidence.
        time.sleep(1)
        final = command(["docker", "exec", server, "python3", "-c", "import sys;sys.path.insert(0,'/proof');import sample,json;print(json.dumps(sample.sample(1,9090)))"])
        (out / "after_disconnect.json").write_text(final)
        final_metrics = json.loads(final)["metrics"]
        for name in ["active_sources", "active_listeners", "retained_audio_allocation_bytes"]:
            if final_metrics[name] != 0:
                raise RuntimeError(f"leaked lifecycle resource: {name}")
        started = time.monotonic()
        command(["docker", "stop", "--time", "6", server])
        provenance["shutdown_control_plane_seconds"] = time.monotonic() - started
        state = json.loads(command(["docker", "inspect", "--format", "{{json .State}}", server]))
        provenance["server_exit"] = state
        if state["ExitCode"] != 0 or state["OOMKilled"]:
            raise RuntimeError("server exited unsuccessfully")
        sampler.wait(timeout=5)
        result = summarize(out, args.warmup)
        if result["sample_errors"] or result["max_sampling_gap_seconds"] > 5:
            raise RuntimeError("measurement interrupted or sampler failed; see raw samples")
        print(json.dumps(result, indent=2), flush=True)
        provenance["result"] = "passed"
    except Exception as error:
        provenance["result"] = "failed"
        provenance["failure"] = str(error)
        raise
    finally:
        if server:
            try:
                (out / "server.log").write_text(command(["docker", "logs", server]))
            except subprocess.SubprocessError:
                pass
        cleanup_errors = []
        removed = []
        for container in [client, server]:
            if container:
                try:
                    command(["docker", "stop", "--time", "3", container])
                except subprocess.SubprocessError as error:
                    cleanup_errors.append({"container": container, "operation": "stop", "error": str(error)[:512]})
                try:
                    command(["docker", "rm", container])
                    removed.append(container)
                except subprocess.SubprocessError as error:
                    cleanup_errors.append({"container": container, "operation": "remove", "error": str(error)[:512]})
        provenance["cleanup"] = {"removed": removed, "errors": cleanup_errors}
        if cleanup_errors:
            provenance["result"] = "failed"
            provenance.setdefault("failure", "owned container cleanup failed")
        if sampler:
            try:
                sampler.wait(timeout=5)
            except subprocess.TimeoutExpired:
                sampler.kill()
                sampler.wait(timeout=3)
        sampler_log.close()
        (out / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n")
        (out / "manifest.json").write_text(json.dumps({str(path.relative_to(out)): hashlib.sha256(path.read_bytes()).hexdigest()
              for path in sorted(out.rglob("*")) if path.is_file() and path.name != "manifest.json"}, indent=2) + "\n")
        if cleanup_errors and sys.exc_info()[0] is None:
            raise RuntimeError("owned proof cleanup failed; see provenance")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", default="quikcast-proof:baseline")
    parser.add_argument("--output", type=pathlib.Path, required=True)
    parser.add_argument("--listeners", type=int, default=1000)
    parser.add_argument("--mounts", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=180)
    parser.add_argument("--warmup", type=int, default=30)
    parser.add_argument("--ring-bytes", type=int, default=262144)
    parser.add_argument("--ring-entries", type=int, default=256)
    parser.add_argument("--kbps", type=int, default=128)
    parser.add_argument("--stopped", type=int, default=0)
    parser.add_argument("--churn", type=int, default=0)
    parser.add_argument("--reconnect", action="store_true")
    parser.add_argument("--memory-maps", action="store_true")
    parser.add_argument("--disable-thp", action="store_true")
    args = parser.parse_args()
    if not 5 <= args.seconds <= 1800 or not 0 <= args.warmup < args.seconds - 3:
        parser.error("invalid bounded duration/warmup")
    def interrupted(signum, _frame):
        raise InterruptedError(f"proof interrupted by signal {signum}")
    signal.signal(signal.SIGTERM, interrupted)
    run(args)
