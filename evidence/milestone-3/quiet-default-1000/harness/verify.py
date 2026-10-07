#!/usr/bin/env python3
"""Verify retained capture hashes and workload semantics without rerunning the lab."""
import argparse
import hashlib
import json
import pathlib

ROOT = pathlib.Path(__file__).resolve().parents[2]
EVIDENCE = ROOT / 'evidence/milestone-3'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path):
    return json.loads(path.read_text())


def workload(path):
    provenance = read(path / 'provenance.json')
    if provenance['result'] != 'passed':
        return {'case': path.name, 'result': 'retained-failure', 'reason': provenance.get('failure')}
    load = read(path / 'load.json')
    summary = read(path / 'summary.json')
    count = load['arguments']['listeners']
    require(len(load['listener_bytes']) == count, f'{path}: listener count')
    require(load['source_delivery_complete'] and not load['invalid_listeners'] and not load['unexpected_eof'], f'{path}: delivery')
    require(all(n == load['source_bytes'][index % load['arguments']['mounts']] for index, n in enumerate(load['listener_bytes'])), f'{path}: byte totals')
    require(not summary['sample_errors'], f'{path}: measurement errors')
    require(summary.get('max_sampling_gap_seconds', 0) <= 5, f'{path}: measurement gap')
    if 'cleanup' in provenance:
        require(not provenance['cleanup']['errors'], f'{path}: owned cleanup')
    require(summary['healthy_delivery_byte_exact'], f'{path}: summary delivery')
    require(summary['application_payload_max_bytes'] <= provenance['arguments']['ring_bytes'] * load['arguments']['mounts'] + 32768 * count + provenance['arguments']['ring_bytes'], f'{path}: payload reservation')
    final = read(path / 'after_disconnect.json')['metrics']
    require(all(final[name] == 0 for name in ['active_sources', 'active_listeners', 'retained_audio_allocation_bytes']), f'{path}: owner release')
    require(provenance['server_exit']['ExitCode'] == 0 and not provenance['server_exit']['OOMKilled'], f'{path}: shutdown')
    if load['arguments']['stopped']:
        reasons = final['listeners_disconnected_total{reason="slow_consumer"}'] + final['listeners_disconnected_total{reason="write_stall"}']
        require(reasons >= load['arguments']['stopped'], f'{path}: stalled eviction')
    if load['arguments']['churn']:
        require(load['churn_connections'] > 0, f'{path}: churn not exercised')
    if load['arguments']['reconnect']:
        require(load['source_reconnects'] > 0, f'{path}: reconnect not exercised')
    return {'case': path.name, 'result': 'verified', 'listeners': count}


def verify(evidence):
    manifest = read(evidence / 'SHA256.json')
    for name, digest in manifest.items():
        path = evidence / name
        require(path.resolve().is_relative_to(evidence.resolve()), 'invalid manifest path')
        require(hashlib.sha256(path.read_bytes()).hexdigest() == digest, f'hash mismatch: {name}')
    results = []
    for path in sorted(evidence.iterdir()):
        if path.is_dir() and (path / 'load.json').exists():
            results.append(workload(path))
    compat = evidence / 'compatibility-complete'
    require(read(compat / 'provenance.json')['result'] == 'passed', 'client capture failed')
    summary = read(compat / 'summary.json')
    for case in ['put-eof', 'put-expect', 'source-ice', 'source-http']:
        require(summary[case + '-listener']['audio_matches_fixture'], f'{case}: raw delivery')
    for case in ['auth-failure', 'auth-missing']:
        require(summary[case]['statuses'] == ['HTTP/1.0 401 Unauthorized'], f'{case}: auth before Continue')
    for case in ['curl', 'ffmpeg', 'liquidsoap']:
        require(summary[case + '-listener']['matches_captured_producer_bytes'] and summary[case + '-listener']['external_decode_exit_code'] == 0, f'{case}: producer/decode')
    for case in ['curl-player-plain', 'curl-player-icy-request']:
        require(summary[case]['byte_exact'] and not summary[case]['icy_metadata_advertised'], f'{case}: listener contract')
    fuzz = evidence / 'fuzz'
    require(read(fuzz / 'provenance.json')['exit_code'] == 0, 'fuzz exit')
    require('Done 1000000 runs' in (fuzz / 'fuzzer.log').read_text(), 'fuzz input count')
    require(not read(evidence / 'log-sink-baseline.json')['passed'], 'missing baseline failure')
    require(read(evidence / 'log-sink-fixed.json')['passed'], 'log sink regression')
    interruption = read(evidence / 'interruption.json')
    resolved = interruption.get('cleanup_blocker_resolved', False)
    return {'unhashed_live_outputs': [] if resolved else ['repeat-1000-2/samples.active.jsonl'], 'cleanup_blocker': None if resolved else interruption['cleanup'], 'hashed_files': len(manifest), 'workloads': results, 'clients': 'verified', 'fuzz': 'verified', 'log_sink': 'verified'}


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--evidence', type=pathlib.Path, default=EVIDENCE)
    args = parser.parse_args()
    print(json.dumps(verify(args.evidence.resolve()), indent=2))
