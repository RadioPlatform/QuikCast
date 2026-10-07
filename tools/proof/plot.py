#!/usr/bin/env python3
"""Render retained Linux memory samples; matplotlib is an external report tool."""
import argparse
import json
import pathlib
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot as plt

parser = argparse.ArgumentParser()
parser.add_argument('--evidence', type=pathlib.Path, default=pathlib.Path('evidence/milestone-3'))
args = parser.parse_args()
names = ['steady-1000-default', 'quiet-default-1000', 'thp-off-default-1000', 'stalled-1000', 'churn-1000', 'mounts-8']
fig, axes = plt.subplots(2, 3, figsize=(14, 7.2), constrained_layout=True)
for ax, name in zip(axes.flat, names):
    path = args.evidence / name
    rows = [json.loads(line) for line in (path / 'samples.jsonl').read_text().splitlines()]
    load = json.loads((path / 'load.json').read_text())
    rows = [r for r in rows if 'metrics' in r and load['start_monotonic_seconds'] <= r['monotonic_seconds'] <= load['start_monotonic_seconds'] + load['arguments']['seconds']]
    seconds = [r['monotonic_seconds'] - load['start_monotonic_seconds'] for r in rows]
    ax.plot(seconds, [r['rss_bytes']/1048576 for r in rows], label='Process RSS', color='#195ca8', linewidth=1.6)
    ax.plot(seconds, [r['metrics']['retained_audio_allocation_bytes']/1048576 for r in rows], label='Owned payload backing', color='#237b46', linewidth=1.5)
    ax.plot(seconds, [r['cgroup_memory_bytes']/1048576 for r in rows], label='Container + kernel charges', color='#777777', linewidth=1, alpha=.75)
    if all('anonymous_hugepage_bytes' in r for r in rows):
        ax.plot(seconds, [r['anonymous_hugepage_bytes']/1048576 for r in rows], label='THP-backed (part of RSS)', color='#bc6d13', linestyle='--', linewidth=1.2)
    ax.set(title=name.replace('-', ' '), xlabel='Seconds of streaming', ylabel='MiB')
    ax.grid(alpha=.2)
    ax.set_ylim(bottom=0)
    ax.legend(fontsize=8)
fig.suptitle('Measured memory — isolated Docker Desktop lab, 1,000 healthy listeners', fontsize=13)
fig.savefig(args.evidence / 'memory.png', dpi=160)
fig.savefig(args.evidence / 'memory.svg')
(args.evidence / 'plot-toolchain.json').write_text(json.dumps({'matplotlib':matplotlib.__version__}, indent=2)+'\n')
