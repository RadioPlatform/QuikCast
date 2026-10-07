#!/usr/bin/env python3
"""Fixed-rate bounded Linux process/cgroup/HTTP sampler, external to Quikcast."""
import argparse
import json
import os
import pathlib
import re
import time
import urllib.request


def metrics(port):
    with urllib.request.urlopen(f"http://127.0.0.1:{port}/metrics", timeout=2) as response:
        text = response.read(16385).decode()
    if len(text) > 16384:
        raise RuntimeError("metrics response exceeded its bound")
    return {line.split()[0]: float(line.split()[1]) for line in text.splitlines()
            if line and not line.startswith("#")}



def memory_maps(pid):
    """Bounded external mapping residency snapshot; no process injection."""
    with pathlib.Path(f"/proc/{pid}/smaps").open("rb") as file:
        raw = file.read(2 * 1024 * 1024 + 1)
    if len(raw) > 2 * 1024 * 1024:
        raise RuntimeError("smaps capture ceiling exceeded")
    regions = []
    for line in raw.decode().splitlines():
        if re.match(r"^[0-9a-f]+-[0-9a-f]+ ", line):
            if len(regions) >= 4096:
                raise RuntimeError("mapping count ceiling exceeded")
            columns = line.split(maxsplit=5)
            regions.append({"range": columns[0], "permissions": columns[1],
                            "name": columns[5] if len(columns) > 5 else "anonymous"})
        elif regions and ":" in line:
            name, value = line.split(":", 1)
            if name in ["Size", "Rss", "Private_Dirty", "Anonymous", "AnonHugePages"]:
                regions[-1][name + "_bytes"] = int(value.split()[0]) * 1024
    return regions

def sample(pid, port):
    proc = pathlib.Path(f"/proc/{pid}")
    stat = (proc / "stat").read_text().split(")", 1)[1].split()
    status = (proc / "status").read_text().splitlines()
    fields = dict(line.split(":", 1) for line in status if ":" in line)
    rollup = dict(line.split(":",1) for line in (proc / "smaps_rollup").read_text().splitlines() if ":" in line)
    start = time.monotonic()
    counts = metrics(port)
    cgroup = pathlib.Path("/sys/fs/cgroup")
    return {
        "monotonic_seconds": time.monotonic(),
        "rss_bytes": int(fields["VmRSS"].split()[0]) * 1024,
        "rss_smaps_bytes": int(rollup["Rss"].split()[0]) * 1024,
        "thp_enabled": int(fields.get("THP_enabled", "-1").strip()),
        "rss_anon_bytes": int(fields["RssAnon"].split()[0]) * 1024,
        "rss_file_bytes": int(fields["RssFile"].split()[0]) * 1024,
        "swap_bytes": int(fields["VmSwap"].split()[0]) * 1024,
        "anonymous_hugepage_bytes": int(rollup.get("AnonHugePages","0 kB").split()[0]) * 1024,
        "minor_faults": int(stat[7]), "major_faults": int(stat[9]),
        "user_cpu_seconds": int(stat[11]) / os.sysconf("SC_CLK_TCK"),
        "system_cpu_seconds": int(stat[12]) / os.sysconf("SC_CLK_TCK"),
        "threads": int(fields["Threads"]), "file_descriptors": len(list((proc / "fd").iterdir())),
        "metrics_latency_ms": (time.monotonic() - start) * 1000,
        "metrics": counts,
        "cgroup_memory_bytes": int((cgroup / "memory.current").read_text()),
        "cgroup_cpu_stat": (cgroup / "cpu.stat").read_text(),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--seconds", type=int, required=True)
    parser.add_argument("--pid", type=int, default=1)
    parser.add_argument("--port", type=int, default=9090)
    parser.add_argument("--memory-maps", action="store_true")
    parser.add_argument("--output", type=pathlib.Path, required=True)
    args = parser.parse_args()
    if not 1 <= args.seconds <= 3600:
        parser.error("duration must be bounded by one hour")
    begin = time.monotonic()
    with args.output.open("x") as out:
        for index in range(args.seconds):
            try:
                row = sample(args.pid, args.port)
                if args.memory_maps and index % 30 == 0:
                    row["memory_maps"] = memory_maps(args.pid)
            except Exception as error:
                row = {"sample_error": type(error).__name__, "message": str(error)[:256]}
            row["seconds"] = time.monotonic() - begin
            out.write(json.dumps(row) + "\n")
            out.flush()
            time.sleep(max(0, begin + index + 1 - time.monotonic()))
