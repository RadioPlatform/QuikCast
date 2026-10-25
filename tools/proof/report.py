#!/usr/bin/env python3
"""Produce a compact results index from retained raw proof datasets."""
import json
import shutil
from writerside_resources import evidence_link
import pathlib

ROOT = pathlib.Path(__file__).resolve().parents[2]
EVIDENCE = ROOT / 'evidence/milestone-3'
NAMES = ['steady-1000-default','rotations-1000','stalled-1000','churn-1000','capacity-10000','capacity-10000-corrected','mounts-8','repeat-1000-1','repeat-1000-2','repeat-1000-3','repeat-1000-recovered-1','repeat-1000-recovered-2','repeat-1000-recovered-3','quiet-default-1000','thp-off-default-1000']
lines = ['# Measured milestone 3 results', '', 'Docker Desktop lab results, not dedicated-host production sizing. See [the interpretation and review gate](milestone-3.md). Raw samples and exact source/image/harness identity are retained for each scenario. All rates below use the selected post-warmup interval.', '']
for name in NAMES:
    path = EVIDENCE / name
    if not (path / 'provenance.json').exists():
        reason = 'Original series interrupted before completion; the recovered repetitions below provide replacement evidence.' if name in ['repeat-1000-2', 'repeat-1000-3'] else 'No completed capture at this path; unresolved and not counted as evidence.'
        lines += [f'## {name}', '', reason, '']
        continue
    provenance = json.loads((path / 'provenance.json').read_text())
    lines += [f'## {name}', '', evidence_link(name, 'provenance.json', 'Provenance') + ' · ' + evidence_link(name, 'samples.jsonl', 'Raw samples'), '']
    if provenance['result'] != 'passed':
        lines += [f"Retained failure: {provenance.get('failure', 'unknown')}. This case is not counted as proven capacity.", '']
        continue
    summary = json.loads((path / 'summary.json').read_text())
    load = json.loads((path / 'load.json').read_text())
    a = load['arguments']
    rows = [json.loads(line) for line in (path / 'samples.jsonl').read_text().splitlines()]
    rows = [r for r in rows if 'metrics' in r and load['start_monotonic_seconds'] <= r['monotonic_seconds'] <= load['start_monotonic_seconds'] + a['seconds']]
    lines += [f"{a['listeners']:,} healthy listeners across {a['mounts']} mount(s), {a['kbps']} kbit/s per source, {a['seconds']} seconds requested / {load['duration_seconds']:.1f} seconds through final drain / {summary['warmup_seconds']} seconds warmup. Ring cap {provenance['arguments']['ring_bytes']:,} bytes and {provenance['arguments']['ring_entries']:,} entries per source. Only the 1,024 kbit/s cases use accelerated transport pressure with the 128 kbit/s MP3 fixture.", '',
              f"Byte-exact delivery passed for every healthy reader. CPU: **{summary['server_mean_cpu_cores']:.3f} cores**. Egress: **{summary['egress_bytes_per_second'] * 8 / 1e6:.1f} Mbit/s**. RSS: **{summary['server_rss_min_bytes']/1048576:.2f}–{summary['server_rss_max_bytes']/1048576:.2f} MiB**; last-third versus first-third median change **{summary['server_rss_median_growth_bytes']/1048576:+.2f} MiB**. Payload backing peak **{summary['application_payload_max_bytes']/1048576:.2f} MiB**.", '',
              f"Sampled metrics latency p50/p95/p99: {summary['metrics_latency_ms']['0.5']:.2f}/{summary['metrics_latency_ms']['0.95']:.2f}/{summary['metrics_latency_ms']['0.99']:.2f} ms. Admission p50/p95/p99: {summary['admission_latency_ms_first_100000']['0.5']:.2f}/{summary['admission_latency_ms_first_100000']['0.95']:.2f}/{summary['admission_latency_ms_first_100000']['0.99']:.2f} ms. Generator scheduling lag p99/max: {load['source_schedule_lag_ms']['p99']:.2f}/{load['source_schedule_lag_ms']['max']:.2f} ms.", '',
              f"Peak sampled container memory (including sampler/kernel charges): {max(r['cgroup_memory_bytes'] for r in rows)/1048576:.2f} MiB; process descriptors: {max(r['file_descriptors'] for r in rows):,}; threads: {max(r['threads'] for r in rows)}. Generator maximum RSS: {load['client_max_rss_kib']/1024:.2f} MiB. There are {summary['post_warmup_samples']} post-warmup samples covering {summary['steady_seconds']:.1f} seconds. After disconnect, source/listener/backing gauges were zero; server exit was zero, without OOM.", '']
    if a['stopped']:
        final = json.loads((path / 'after_disconnect.json').read_text())['metrics']
        evicted = final['listeners_disconnected_total{reason="slow_consumer"}'] + final['listeners_disconnected_total{reason="write_stall"}']
        lines += [f"{a['stopped']} readers stopped; {int(evicted)} slow-consumer/write-stall evictions recorded. Healthy readers retained complete delivery.", '']
    if a['churn'] or a['reconnect']:
        lines += [f"Completed {load['churn_connections']:,} FIN/reset listener connections and {load['source_reconnects']:,} source reconnects, with the separate healthy generation intact.", '']
    if name.startswith('capacity-10000'):
        lines += ['The single Python event loop is generator-limited at this scale. Exact byte completion, if passed, does not establish the requested sustained source rate or deployment capacity. Inspect scheduling lag and measured rate above.', '']
    lines += [evidence_link(name, 'summary.json', 'Summary') + ' · ' + evidence_link(name, 'load.json', 'Exact byte totals') + ' · ' + evidence_link(name, 'after_disconnect.json', 'Owner release'), '']
lines += ['## Memory series', '', '![Raw RSS, payload backing and container charges](milestone-3-memory.png)', '', 'The initial RSS steps remain visible. A later quiet reproduction records per-mapping RSS and huge-page promotion; see the memory finding in the review notes. No smoothing or subtraction hides allocator/kernel overhead. Other workloads have different rates/rings/generator revisions; compare them as separate scenarios.', '']
(ROOT / 'docs/internal/images').mkdir(parents=True, exist_ok=True)
shutil.copy2(EVIDENCE / 'memory.png', ROOT / 'docs/internal/images/milestone-3-memory.png')
(ROOT / 'docs/internal/milestone-3-results.md').write_text('\n'.join(lines) + '\n')
