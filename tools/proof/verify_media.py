#!/usr/bin/env python3
"""Verify milestone-5 raw capture integrity, source identities and reference links."""
import hashlib,json,pathlib,sys
ROOT=pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0,str(ROOT/'tools/icecast-reference'))
from verify import verify as verify_reference

def verify():
    out=ROOT/'evidence/milestone-5/media-delivery-final'
    manifest=json.loads((out/'manifest.json').read_text())
    assert set(manifest)=={p.name for p in out.iterdir() if p.is_file()}-{'manifest.json'}
    for name,digest in manifest.items():assert hashlib.sha256((out/name).read_bytes()).hexdigest()==digest,name
    report=json.loads((out/'report.json').read_text())
    assert report['result']=='passed' and report['server_exit_code']==0
    for name,digest in report['sources'].items():assert hashlib.sha256((ROOT/name).read_bytes()).hexdigest()==digest,name
    assert hashlib.sha256((ROOT/'target/debug/quikcast').read_bytes()).hexdigest()==report['binary_sha256']
    assert len(report['cases'])==6
    for name,case in report['cases'].items():
        assert case['external_decode_exit_code']==0 and case['byte_preservation'] and case['late_join'],name
        assert hashlib.sha256((ROOT/case['source_asset']).read_bytes()).hexdigest()==case['source_sha256']
        raw=(out/(name+'.listener.response.bin')).read_bytes();audio=(out/(name+'.audio')).read_bytes()
        assert raw.partition(b'\r\n\r\n')[2]==audio and len(audio)==case['delivered_bytes']
    for release in ['2.4.4','2.5.0']:verify_reference(ROOT/'fixtures/icecast'/(release+'-media-complete'))
    matrix=json.loads((ROOT/'docs/internal/milestone-5-compatibility.json').read_text())
    for row in matrix['rows']:
        assert row['classification'] in ['observed-supported','observed-rejected','version-dependent','unresolved']
        for evidence in row['evidence']:
            item=json.loads((ROOT/evidence['summary']).read_text())[evidence['case']]
            assert item['status']==evidence['status'] and (ROOT/evidence['response']).is_file() and (ROOT/evidence['events']).is_file()
    print('Verified final source/binary identity, six raw late-listener decoder captures, two reference suites and matrix links.')

if __name__=='__main__':verify()
