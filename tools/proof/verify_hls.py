#!/usr/bin/env python3
"""Verify final-source HLS evidence; preserve failed/superseded captures as history."""
import argparse
import hashlib
import json
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parents[2]
EVIDENCE = ROOT / 'evidence/milestone-6'


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify():
    capture = EVIDENCE / 'http-playback-final-source'
    manifest = json.loads((capture / 'manifest.json').read_text())
    actual = {p.name for p in capture.iterdir() if p.is_file()} - {'manifest.json'}
    if actual != set(manifest):
        raise ValueError('capture file set mismatch')
    for name, expected in manifest.items():
        if digest(capture / name) != expected:
            raise ValueError('capture hash mismatch: ' + name)
    report = json.loads((capture / 'report.json').read_text())
    if report['result'] != 'passed' or report['server_exit_code'] != 0 or not report['sources_unchanged_during_capture']:
        raise ValueError('capture ownership/source verification failed')
    for name, expected in report['sources'].items():
        if digest(ROOT / name) != expected:
            raise ValueError('production source differs from capture: ' + name)
    for name, expected in report['fixtures'].items():
        if digest(ROOT / 'fixtures/hls' / name) != expected:
            raise ValueError('fixture changed: ' + name)
    review = json.loads((EVIDENCE / 'review-source-manifest.json').read_text())
    for name, expected in review.items():
        if digest(ROOT / name) != expected:
            raise ValueError('review source changed: ' + name)
    matrix = json.loads((ROOT / 'docs/internal/milestone-6-compatibility.json').read_text())
    operations = {item['case']: item for item in report['operations']}
    for row in matrix['rows']:
        raw = (ROOT / 'docs' / row['response']).read_bytes()
        if int(raw.split(b' ', 2)[1]) != row['status'] or operations[row['case']]['status'] != row['status']:
            raise ValueError('matrix status mismatch: ' + row['case'])
        if not (ROOT / 'docs' / row['request']).is_file():
            raise ValueError('missing request capture')
    for name in ['auth-missing', 'declared-oversize']:
        if b'100 Continue' in (capture / (name + '.response.bin')).read_bytes():
            raise ValueError('rejected request received interim admission')
    segment = (capture / 'segment-get.response.bin').read_bytes().partition(b'\r\n\r\n')[2]
    if segment != (ROOT / 'fixtures/hls/tone-0.ts').read_bytes():
        raise ValueError('immutable served segment differs')
    if report['decoder']['exit_code'] != 0 or report['decoded_audio_microseconds'] < 13_000_000 or report['continuous_bytes_verified'] == 0:
        raise ValueError('mixed playback failed')
    if report['playlist_workload']['requests'] != 500:
        raise ValueError('playlist workload incomplete')
    for line in (EVIDENCE / 'validation/fuzz-source-manifest.txt').read_text().splitlines():
        expected, name = line.split(maxsplit=1)
        if digest(ROOT / name.strip().removeprefix('/work/')) != expected:
            raise ValueError('compiled sanitizer module differs: ' + name)
    fuzz = (EVIDENCE / 'validation/fuzz.log').read_text()
    completed = re.search(r'Done (\d+) runs in (\d+) second', fuzz)
    if not completed or re.search(r'ERROR: AddressSanitizer|runtime error:', fuzz):
        raise ValueError('sanitizer failure or incomplete campaign')
    summary = json.loads((EVIDENCE / 'validation/summary.json').read_text())
    if int(completed[1]) != summary['sanitizer']['inputs'] or int(completed[2]) != summary['sanitizer']['seconds']:
        raise ValueError('sanitizer summary mismatch')
    native = (EVIDENCE / 'validation/native-tests.log').read_text()
    linux = (EVIDENCE / 'validation/linux-build.log').read_text()
    for log in [native, linux]:
        for count in [34, 15]:
            if f'test result: ok. {count} passed; 0 failed' not in log:
                raise ValueError('test suite incomplete')
    result = {'result': 'passed', 'hls_capture_files_verified': len(manifest),
              'raw_hls_matrix_cases': len(matrix['rows']), 'production_matches_http_capture': True,
              'compiled_fuzz_modules_match_current_sources': True, 'sanitizer_inputs': int(completed[1]),
              'native_tests': 49, 'linux_tests': 49, 'decoded_audio_microseconds': report['decoded_audio_microseconds'],
              'continuous_bytes_verified': report['continuous_bytes_verified'],
              'limitation': 'Local evidence does not qualify dedicated-host capacity or untested HLS player defaults.'}
    (EVIDENCE / 'validation/hls-verification.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def package_files():
    paths = [p for p in EVIDENCE.rglob('*') if p.is_file() and p != EVIDENCE / 'SHA256.json']
    paths += list((ROOT / 'fixtures/hls').glob('*'))
    paths += [ROOT / name for name in ['docs/internal/milestone-6.md', 'docs/internal/milestone-6-compatibility.json',
                                      'tools/proof/hls_compat.py', 'tools/proof/verify_hls.py']]
    return {str(p.relative_to(ROOT)): digest(p) for p in sorted(paths) if p.is_file()}


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--seal', action='store_true', help='Write a checksum inventory after verification.')
    args = parser.parse_args()
    result = verify()
    inventory = EVIDENCE / 'SHA256.json'
    if args.seal:
        inventory.write_text(json.dumps(package_files(), indent=2) + '\n')
    elif inventory.exists() and json.loads(inventory.read_text()) != package_files():
        raise ValueError('package checksum inventory changed')
    print(json.dumps(result))
