#!/usr/bin/env python3
"""Serial matrix: never overlap generators, builds, or capacity cases."""
import argparse,json,pathlib,subprocess,sys,time
HERE=pathlib.Path(__file__).resolve().parent
p=argparse.ArgumentParser();p.add_argument('--output',type=pathlib.Path,required=True);p.add_argument('--only',help='Comma-separated case names');a=p.parse_args()
cases=[
 ('baseline-stable-01',['--steps','4000','--steady','180','--warmup','270']),
 ('baseline-stable-02',['--steps','4000','--steady','180','--warmup','270']),
 ('baseline-upper',['--steps','4000,6000,8000,10000','--steady','90']),
 ('baseline-repeat-02',['--steps','4000','--steady','180','--warmup','60']),
 ('baseline-repeat-03',['--steps','4000','--steady','180','--warmup','60']),
 ('baseline-fixed-1000',['--steps','1000','--steady','180','--warmup','60']),
 ('baseline-codec-250',['--steps','250','--steady','180','--warmup','60','--churn']),
 ('hls-smoke',['--mounts','0','--steps','0','--hls','fmp4-aac','--hls-clients','5','--warmup','3','--steady','10','--recovery','3']),
]
cases += [(f'multi-{n}',['--mounts',str(n),'--steps','1000','--warmup','270','--steady','90']) for n in (5,10,25)]
cases += [(f'sources-{n}',['--mounts',str(n),'--steps','0','--warmup','270','--steady','90']) for n in (1,5,10,25,50)]
cases += [(f'codec-{c}',['--codec',c,'--steps','250','--warmup','60','--steady','180','--churn']) for c in ('aac','vorbis','opus','flac','ogg-flac')]
cases += [(f'hls-{c}',['--mounts','0','--steps','0','--hls',c,'--hls-clients','100','--steady','180']) for c in ('ts-aac','packed-aac','packed-mp3','fmp4-aac','fmp4-flac')]
cases += [
 ('hls-ramp-250',['--mounts','0','--steps','0','--hls','fmp4-aac','--hls-clients','250','--steady','180']),
 ('hls-ramp-250-phased',['--mounts','0','--steps','0','--hls','fmp4-aac','--hls-clients','250','--hls-phased','--steady','180']),
 ('signed-continuous',['--steps','1000','--signed','--steady','180','--warmup','60']),
 ('unsigned-hls-50',['--mounts','0','--steps','0','--hls','fmp4-aac','--hls-clients','50','--steady','180']),
 ('signed-hls',['--mounts','0','--steps','0','--hls','fmp4-aac','--hls-clients','50','--signed','--steady','180']),
 ('listener-acl',['--steps','1000','--acl','--steady','180','--warmup','60']),
 ('churn-storm',['--steps','1000','--churn','--storm','--steady','180','--warmup','60']),
 ('churn-paced',['--steps','1000','--churn','--churn-paced','--steady','180','--warmup','270']),
 ('slow-consumers',['--steps','1000','--slow','8','--slow-seconds','480','--steady','60']),
 ('relays-16',['--mounts','16','--relays','16','--steps','500','--failover','--warmup','270','--steady','90']),
 ('relays-16-paced',['--mounts','16','--relays','16','--steps','500','--failover','--relay-readmission-paced','--warmup','270','--steady','90']),
 ('mixed',['--mounts','10','--relays','2','--steps','1000','--hls','fmp4-aac','--hls-streams','4','--hls-clients','100','--signed','--ui','--warmup','270','--steady','180']),
]
if a.only:
    only=a.only.split(',');unknown=set(only)-{n for n,_ in cases}
    if unknown:p.error('unknown cases: '+str(unknown))
    cases=[x for x in cases if x[0] in only]
a.output.mkdir(parents=True,exist_ok=True);index=json.loads((a.output/'suite-index.json').read_text()) if (a.output/'suite-index.json').exists() else []
for name,options in cases:
    out=a.output/name
    if out.exists():raise RuntimeError('Refusing to replace retained evidence: '+str(out))
    cmd=[sys.executable,'-B',str(HERE/'run.py'),'--output',str(out)]+options
    print(json.dumps({'case':name,'command':cmd,'started_unix':time.time()}),flush=True)
    with (a.output/(name+'-runner.log')).open('x') as log:proc=subprocess.run(cmd,stdout=log,stderr=subprocess.STDOUT)
    row={'case':name,'exit_code':proc.returncode,'output':str(out)}
    if (out/'manifest.json').exists():
        analyzed=subprocess.run([sys.executable,'-B',str(HERE/'analyze.py'),str(out)],capture_output=True,text=True)
        row['analysis_exit_code']=analyzed.returncode
        if analyzed.returncode:row['analysis_error']=analyzed.stderr
        else:row['summary']=json.loads(analyzed.stdout)
    index.append(row);(a.output/'suite-index.json').write_text(json.dumps(index,indent=2)+'\n');print(json.dumps({'case':name,'exit_code':proc.returncode,'ended_unix':time.time()}),flush=True)
    # Fail closed so a broken generator is repaired before more measurements.
    if proc.returncode or row.get('analysis_exit_code'):sys.exit(1)
