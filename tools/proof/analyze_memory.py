#!/usr/bin/env python3
"""Analyze bounded retained samples; separate observed counters from attribution."""
import json
import pathlib

ROOT = pathlib.Path(__file__).resolve().parents[2]
EVIDENCE = ROOT / "evidence/milestone-3"

def series(name):
    path = EVIDENCE / name
    if json.loads((path / "provenance.json").read_text())["result"] != "passed":
        raise RuntimeError("memory scenario did not pass")
    load = json.loads((path / "load.json").read_text())
    begin = load["start_monotonic_seconds"]
    return [dict(row, streaming_seconds=row["monotonic_seconds"] - begin)
            for row in (json.loads(line) for line in (path / "samples.jsonl").read_text().splitlines())
            if "metrics" in row and begin <= row["monotonic_seconds"] <= begin + load["arguments"]["seconds"]]

quiet = series("quiet-default-1000")
control = series("thp-off-default-1000")
events = []
for before, after in zip(quiet, quiet[1:]):
    delta_huge = after["anonymous_hugepage_bytes"] - before["anonymous_hugepage_bytes"]
    delta_rss = after["rss_bytes"] - before["rss_bytes"]
    if after["streaming_seconds"] > 2 and (delta_huge > 0 or delta_rss > 1048576):
        events.append({"streaming_seconds": after["streaming_seconds"],
                       "rss_delta_bytes": delta_rss, "hugepage_delta_bytes": delta_huge,
                       "minor_fault_delta": after["minor_faults"] - before["minor_faults"],
                       "ingest_delta_bytes": after["metrics"]["bytes_ingested_total"] - before["metrics"]["bytes_ingested_total"]})

def prefix(rows):
    rows = [row for row in rows if 2 <= row["streaming_seconds"] <= 300]
    return {"rss_min_bytes": min(r["rss_bytes"] for r in rows),
            "rss_max_bytes": max(r["rss_bytes"] for r in rows),
            "rss_end_bytes": rows[-1]["rss_bytes"],
            "hugepage_max_bytes": max(r["anonymous_hugepage_bytes"] for r in rows),
            "payload_max_bytes": max(r["metrics"]["retained_audio_allocation_bytes"] for r in rows)}

if any(r["thp_enabled"] != 0 or r["anonymous_hugepage_bytes"] != 0 for r in control):
    raise RuntimeError("control did not keep per-process THP disabled")
result = {"quiet_promotion_events": events,
          "quiet_first_300_seconds": prefix(quiet), "control_first_300_seconds": prefix(control),
          "quiet_last_600_seconds": json.loads((EVIDENCE / "quiet-default-1000/summary.json").read_text()),
          "control_process_thp_disabled": True,
          "interpretation": "Quiet-run RSS steps coincide with huge-page promotions in existing mappings; the process-only control tests this attribution without changing global settings. Original pre-mapping datasets remain a retrospective inference, not direct huge-page observations.",
          "kernel_docs": "https://docs.kernel.org/admin-guide/mm/transhuge.html",
          "prctl_uapi": "https://raw.githubusercontent.com/torvalds/linux/v6.12/include/uapi/linux/prctl.h"}
(EVIDENCE / "memory-finding.json").write_text(json.dumps(result, indent=2) + "\n")
