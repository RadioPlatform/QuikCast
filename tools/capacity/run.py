#!/usr/bin/env python3
"""Own a fresh Compose lab and retain immutable inputs, inventory and raw evidence."""
import argparse, base64, hashlib, hmac, json, os, pathlib, platform, shutil, signal, subprocess, threading, time, urllib.request
from analyze import rss_envelope, rings_warm_tail
ROOT=pathlib.Path(__file__).resolve().parents[2]
HERE=pathlib.Path(__file__).resolve().parent

def command(argv, timeout=30, check=True, env=None):
    p=subprocess.run(argv,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True,timeout=timeout,env=env)
    if check and p.returncode: raise RuntimeError(f'{argv}: {p.stdout[-3000:]}')
    return p.stdout

def save(path,value):
    tmp=path.with_suffix(path.suffix+'.tmp');tmp.write_text(json.dumps(value,indent=2)+'\n');tmp.replace(path)

def live_rows(path):
    # Writers may be midway through the final JSONL record on shared storage.
    # Every completed line must parse; never discard corruption inside the log.
    return [json.loads(line) for line in path.read_text().split('\n')[:-1] if line]

def latest_record(path):
    values=live_rows(path)
    if not values:raise RuntimeError('no complete live metrics record: '+str(path))
    row=values[-1]
    if time.time()-row['unix_seconds']>5:raise RuntimeError('stale live metrics: '+str(path))
    return row

def configuration(args):
    text='''listen='127.0.0.1:8000'
admin_listen='127.0.0.1:9090'
log_filter='quikcast=info'
[management]
token='disposable-capacity-management-credential'
[limits]
ring_bytes=4194304
ring_entries=4096
join_bytes=65536
max_connections=12000
max_handshakes=128
max_listeners=10000
listeners_per_mount=10000
retained_audio_budget=2147483648
relay_allocation_budget=33554432
header_timeout_ms=5000
source_timeout_ms=10000
write_timeout_ms=10000
shutdown_timeout_ms=10000
'''
    if args.hls:
        text+='''[adaptive]
secret='disposable-capacity-hls-credential'
max_streams=16
renditions_per_stream=8
max_renditions=64
max_segments=1024
max_uploads=4
max_segment_bytes=2097152
rendition_budget=134217728
allocation_budget=536870912
'''
        if args.signed:
            text+='[adaptive.listener_auth."/hls/live0"]\ntype="signed_url"\nsecret_file="key"\nmax_ttl_seconds=3600\n'
    if args.ui: text+='[ui]\nenabled=true\nmode="public"\npublic_mounts=["/m0"]\n'
    for i in range(args.mounts):
        text+=f'[[mounts]]\npath="/m{i}"\nsecret="disposable-capacity-source-credential"\n'
        if args.signed: text+='[mounts.listener_auth]\ntype="signed_url"\nsecret_file="key"\nmax_ttl_seconds=3600\n'
        if args.acl: text+='[mounts.access]\nip_allow=["127.0.0.1"]\nuser_agent_allow=["prefix:quikcast-capacity"]\n'
    for i in range(args.relays):
        text+=f'[[relays]]\nmount="/m{args.mounts-args.relays+i}"\nurls=["http://127.0.0.1:8100/live", "http://127.0.0.1:8101/live"]\n'
    return text

def inventory():
    cmds=[['uname','-a'],['rustc','--version'],['git','rev-parse','HEAD'],['git','status','--short'],
          ['docker','version'],['docker','info','--format','{{json .}}'],['docker','ps','--no-trunc']]
    if platform.system()=='Darwin':
        cmds += [['sw_vers'],['sysctl','machdep.cpu.brand_string','hw.physicalcpu','hw.logicalcpu','hw.memsize','vm.swapusage'],['networksetup','-listallhardwareports'],['ifconfig']]
    else:
        cmds += [['lscpu'],['free','-b'],['ip','link']]
    return {'label':'Docker-host capacity validation','date_utc':time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime()),
            'commands':[{'argv':a,'output':command(a,check=False)} for a in cmds],
            'build_command':'docker build -f tools/capacity/Dockerfile -t quikcast-capacity:current .',
            'profile':'cargo build --release --locked; normal default production release profile',
            'network':'Separate containers share the isolated Quikcast network namespace: Linux VM loopback media without proxy/NAT; only the generator control endpoint has a random localhost published port. Traffic does not establish physical NIC capacity.',
            'docker_vm_allocation':{k:json.loads(command(['docker','info','--format','{{json .}}'])).get(k) for k in ('NCPU','MemTotal','OperatingSystem','KernelVersion','DefaultRuntime')},
            'host_interference':'Other running containers recorded; interactive development host activity cannot be excluded. No builds run concurrently with measurement.',
            'thresholds':{'cpu_fraction':.85,'fd_fraction':.85,'operator_latency_ms':500,'sampling_gap_seconds':5,'generator_lag_seconds':1,'rss_envelope_growth_bytes':1048576,'rss_envelope_seconds':120,'ring_warm_tail_seconds':60,'max_adaptive_steady_seconds':600}}

def main(args):
    if args.relays>args.mounts or args.relays>16: raise ValueError('respect existing 16-relay architecture')
    out=args.output.resolve();out.mkdir(parents=True,exist_ok=False)
    for p in HERE.glob('*.py'): shutil.copy(p,out/p.name)
    shutil.copy(HERE/'compose.yaml',out/'compose.yaml');shutil.copytree(HERE/'listener',out/'listener-harness',ignore=shutil.ignore_patterns('target'))
    (out/'quikcast.toml').write_text(configuration(args));(out/'key').write_text('disposable-capacity-signing-key-0123456789')
    mounts=[f'/m{i}' for i in range(args.mounts)]
    save(out/'scenario.json',{'codec':args.codec,'direct_mounts':mounts[:args.mounts-args.relays],'hls':args.hls,'signed':args.signed,'hls_streams':args.hls_streams,'hls_phased':args.hls_phased,'ui':args.ui})
    save(out/'origin-control.json',{'primary':True,'backup':True})
    paths=mounts
    if args.signed:
        expiry=int(time.time())+3500
        key=(out/'key').read_bytes()
        paths=[m+'?expires='+str(expiry)+'&sig='+base64.urlsafe_b64encode(hmac.new(key,f'{m}\n{expiry}'.encode(),hashlib.sha256).digest()).decode().rstrip('=') for m in mounts]
    control_url=None;origin={'primary':True,'backup':True};hls_stop=False
    def target(n,phase):
        value={'target':n,'paths':paths,'phase':phase,'hls_target':(min(10,args.hls_clients) if phase=='warmup' else args.hls_clients) if phase not in ('startup','ramp-down','recovery','failed-recovery','hls-producer-cleanup') else 0,'primary':origin['primary'],'backup':origin['backup'],'hls_stop':hls_stop}
        if control_url:
            req=urllib.request.Request(control_url,data=json.dumps(value).encode(),headers={'X-Capacity-Control':'disposable-capacity-control'},method='POST')
            with urllib.request.urlopen(req,timeout=3) as response:response.read()
        else:save(out/'control.json',value)
        with (out/'control-events.jsonl').open('a') as log:log.write(json.dumps(dict(value,unix_seconds=time.time()))+'\n')
        save(out/'hls-control.json',{'target':(min(10,args.hls_clients) if phase=='warmup' else args.hls_clients) if phase not in ('startup','ramp-down','recovery','failed-recovery','hls-producer-cleanup') else 0,'phase':phase})
    target(0,'startup')
    def check_load(n):
        last=latest_record(out/'listeners.jsonl')
        source=latest_record(out/'source.jsonl')
        if args.hls:
            h=latest_record(out/'hls-clients.jsonl')
            pub=latest_record(out/'hls-publisher.jsonl')
            if time.time()-h['unix_seconds']>5:raise RuntimeError('HLS generator sampling stalled')
            if h['active']!=args.hls_clients or h['errors'] or pub['errors']:raise RuntimeError('HLS generator/publication correctness failed')
        if last['connected']!=n or last['failures'] or last['unexpected_disconnects'] or last['invalid_audio'] or source['errors']:
            raise RuntimeError('load correctness failed; inspect raw generator evidence')
        return last
    project='qcapacity'+str(os.getpid())
    env=dict(os.environ,CAPACITY_OUTPUT=str(out))
    compose=['docker','compose','--project-name',project,'-f',str(HERE/'compose.yaml')]
    if args.relays: compose+=['--profile','relay']
    def dc(*a,**kw): return command(compose+list(a),env=env,**kw)
    for _ in range(90):
        existing=command(['docker','ps','--filter','label=com.docker.compose.project','--format','{{.Label "com.docker.compose.project"}}'])
        if not any(x.startswith('qcapacity') for x in existing.splitlines()):break
        time.sleep(1)
    else:raise RuntimeError('another capacity project is still running; do not overlap benchmark cases')
    meta=inventory();meta['arguments']=dict(vars(args),output=str(out));meta['process_lifetime']='one fresh server per run; every ramp/steady/churn/recovery phase shares that process'
    files=[ROOT/'Cargo.toml',ROOT/'Cargo.lock']+list((ROOT/'src').rglob('*.rs'))+list((ROOT/'ui').glob('*.html'))+list((ROOT/'ui').glob('*.js'))+list((ROOT/'ui').glob('*.css'))+list((ROOT/'assets').rglob('*'))+list(HERE.rglob('*'))+list((ROOT/'fixtures').rglob('*'))
    meta['input_sha256']={str(p.relative_to(ROOT)):hashlib.sha256(p.read_bytes()).hexdigest() for p in files if p.is_file() and 'target' not in p.parts and '__pycache__' not in p.parts}
    save(out/'inventory.json',meta);events=[];stop=threading.Event();ids={};failure=None
    def event(phase,n):
        row={'unix_seconds':time.time(),'phase':phase,'target':n};events.append(row);save(out/'phases.json',events);print(json.dumps(row),flush=True)
    def hold(seconds):
        started=time.time()
        if stop.wait(seconds): raise InterruptedError('run interrupted')
        if time.time()-started>seconds+5:raise RuntimeError('host scheduling / sleep interruption; invalid measurement')
    def interrupted(*_): stop.set()
    for sig in (signal.SIGTERM,signal.SIGINT): signal.signal(sig,interrupted)
    monitors=[];power_guard=None
    if platform.system()=='Darwin':
        power_guard=subprocess.Popen(['caffeinate','-i','-w',str(os.getpid())])
        meta['idle_sleep_assertion']='Temporary caffeinate -i -w runner PID; released after cleanup; no system preference change'
    try:
        dc('up','-d','quikcast',timeout=60)
        server=dc('ps','-q','quikcast').strip();ids['quikcast']=server;save(out/'ownership.json',ids)
        for _ in range(30):
            try:
                command(['docker','exec',server,'curl','-fsS','--max-time','2','http://127.0.0.1:9090/health/ready']);break
            except RuntimeError: hold(.5)
        else: raise RuntimeError('readiness failed')
        save(out/'baseline-operations.json',json.loads(command(['docker','exec',server,'python3','-c',"import sys,json;sys.path.insert(0,'/capacity');import sample;print(json.dumps(sample.sample('quikcast')))"])))
        for f in ('toolchain.txt','binary.sha256','packages.txt'):
            (out/f).write_text(command(['docker','exec',server,'cat','/'+f]))
        from source import CODECS
        media=CODECS[args.codec][0]
        meta['fixture_probe']=json.loads(command(['docker','exec',server,'ffprobe','-v','error','-show_format','-show_streams','-of','json',media]))
        scenario=json.loads((out/'scenario.json').read_text());scenario['source_kbps']=128 if args.codec=='mp3' else float(meta['fixture_probe']['format'].get('bit_rate',96000))/1000
        save(out/'scenario.json',scenario)
        (out/'vm-inventory.txt').write_text(command(['docker','exec',server,'sh','-c','uname -a; cat /proc/cpuinfo /proc/meminfo /proc/1/limits /sys/fs/cgroup/cpu.max /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory.swap.max /sys/fs/cgroup/memory.events /proc/sys/net/ipv4/ip_local_port_range /proc/sys/net/core/somaxconn /proc/sys/net/ipv4/tcp_max_syn_backlog /proc/sys/net/ipv4/tcp_rmem /proc/sys/net/ipv4/tcp_wmem /proc/sys/fs/file-max']))
        roles=['source-generator','listener-generator']+(['relay-origin'] if args.relays else [])
        if args.codec=='mp3':
            override=out/'verify-compose.yaml'
            override.write_text('services:\n  listener-generator:\n    command: ["127.0.0.1:8000", "/results/control.json", "/results/listeners.jsonl", "/fixtures/audio/tone.mp3"]\n')
            compose+=['-f',str(override)]
        dc('up','-d',*roles,timeout=60)
        for role in roles: ids[role]=dc('ps','-q',role).strip();save(out/'ownership.json',ids)
        control_url='http://'+dc('port','quikcast','9010').strip()+'/'
        for _ in range(30):
            try:target(0,'startup');break
            except OSError:hold(.1)
        else:raise RuntimeError('listener control readiness failed')
        # HLS publisher/client processes are external to Quikcast, housed with
        # generators and included in aggregate generator cgroup measurements.
        if args.hls:
            command(['docker','exec','-d',ids['source-generator'],'python3','/capacity/hls.py','publish','/results'])
            command(['docker','exec','-d',ids['listener-generator'],'python3','/capacity/hls.py','clients','/results'])
        meta['image']=json.loads(command(['docker','image','inspect','quikcast-capacity:current']))
        meta['binary_hashes']=command(['docker','exec',server,'sha256sum','/usr/local/bin/quikcast','/usr/local/bin/capacity-listener'])
        save(out/'inventory.json',meta)
        save(out/'container-inspect.json',json.loads(command(['docker','inspect',*ids.values()])))
        for role,cid in ids.items():
            command(['docker','exec','-d',cid,'python3','/capacity/sample.py',role,'/results/'+role+'-samples.jsonl'])
        def monitor():
            with (out/'docker-stats.jsonl').open('x') as f, (out/'host-samples.jsonl').open('x') as h:
                while not stop.is_set():
                    t=time.monotonic()
                    try:
                        raw=command(['docker','stats','--no-stream','--format','{{json .}}',*ids.values()],timeout=10)
                        f.write(json.dumps({'unix_seconds':time.time(),'rows':[json.loads(x) for x in raw.splitlines()]})+'\n');f.flush()
                        cmds=[['sysctl','vm.swapusage'],['vm_stat'],['top','-l','1','-n','0'],['netstat','-ibn']] if platform.system()=='Darwin' else [['cat','/proc/stat','/proc/meminfo','/proc/loadavg','/proc/net/dev','/proc/net/sockstat']]
                        h.write(json.dumps({'unix_seconds':time.time(),'commands':[{'argv':c,'output':command(c,check=False,timeout=5)} for c in cmds]})+'\n');h.flush()
                    except Exception as e: f.write(json.dumps({'unix_seconds':time.time(),'error':str(e)})+'\n');f.flush()
                    stop.wait(max(0,2-(time.monotonic()-t)))
        thread=threading.Thread(target=monitor);thread.start();monitors.append(thread)
        hold(3)
        target(min(10,args.steps[0]),'warmup');event('warmup',min(10,args.steps[0]));hold(args.warmup)
        current=min(10,args.steps[0])
        for n in args.steps:
            event('ramp',n)
            while current<n:
                current=min(n,current+args.rate);target(current,'ramp');hold(1)
            target(n,'settling');event('settling',n);hold(max(5,(args.hls_clients+24)//25+1) if args.hls else 5)
            phase=f'steady-{n}';target(n,phase);event(phase,n);hold(args.steady)
            # Extend moving-memory holds, without changing any server setting.
            measured=args.steady
            last=check_load(n)
            while args.steady>=60 and measured<max(args.steady,600):
                last=check_load(n)
                recent=live_rows(out/'quikcast-samples.jsonl')
                selected=[r for r in recent if events[-1]['unix_seconds']+2<=r['unix_seconds']<=time.time()-2]
                if len(selected)>=20 and all(any(p['pid']==1 for p in r.get('processes',[])) for r in selected) and rss_envelope(selected)["stable"] and rings_warm_tail(selected):break
                extra=min(60,max(args.steady,600)-measured)
                meta.setdefault('hold_extensions',[]).append({'listeners':n,'unix_seconds':time.time(),'extra_seconds':extra,'reason':'RSS tail or ring warmup not yet stable / insufficient samples'})
                save(out/'inventory.json',meta);hold(extra);measured+=extra
            # Stop at first incorrect step. Never reinterpret incomplete/failing
            # captures as sustained load. Resource warning interpretation is offline.
            last=check_load(n)
            samples=live_rows(out/'quikcast-samples.jsonl')
            recent=[r for r in samples if r['unix_seconds']>=events[-1]['unix_seconds']+2 and 'vm' in r]
            if len(recent)>2:
                def cpu(r):
                    v=list(map(int,r['vm']['stat'].splitlines()[0].split()[1:9]));return sum(v),v[3]+v[4]
                a,b=cpu(recent[0]),cpu(recent[-1]);busy=1-(b[1]-a[1])/(b[0]-a[0])
                if busy>.85 or last['scheduler_lag_max_seconds']>1:
                    meta['ramp_stopped_at_warning']={'listeners':n,'vm_cpu_busy_fraction':busy,'generator_lag_seconds':last['scheduler_lag_max_seconds']}
                    event('threshold-stop',n);break

        if args.slow:
            event('slow-consumers',current)
            command(['docker','exec','-d',ids['listener-generator'],'python3','/capacity/slow.py','/results','--count',str(args.slow),'--seconds',str(args.slow_seconds)])
            hold(args.slow_seconds+30)
        if args.churn:
            for cycle in range(3):
                event('churn-down',current//2);target(current//2,'churn-down');hold(10)
                event('churn-up',current)
                if args.churn_paced:
                    refill=current//2
                    while refill<current:
                        refill=min(current,refill+args.rate);target(refill,'churn-up');hold(1)
                else:target(current,'churn-up')
                hold(10)
                if args.codec in ('vorbis','opus','flac','ogg-flac'):
                    event('late-join-decode',current)
                    cmd=['docker','exec',ids['listener-generator'],'ffmpeg','-nostdin','-hide_banner','-loglevel','error','-xerror','-user_agent','quikcast-capacity','-i','http://127.0.0.1:8000'+paths[0],'-t','5','-f','null','-']
                    (out/f'late-join-decode-{cycle}.log').write_text(command(cmd,timeout=20))
        if args.storm:
            target(current//2,'storm-down');event('storm-down',current//2);hold(5)
            target(current,'storm');event('storm',current);hold(30)
        if args.failover and args.relays:
            origin={'primary':False,'backup':True};target(current,'primary-failure');event('primary-failure',current);hold(30)
            origin={'primary':True,'backup':False};target(current,'backup-failure');event('backup-failure',current);hold(30)
            origin={'primary':True,'backup':True};target(current,'relay-recovery');event('relay-recovery',current);hold(30)
            target(0,'relay-listener-reset');hold(3);event('relay-readmission',current)
            if args.relay_readmission_paced:
                refill=0
                while refill<current:
                    refill=min(current,refill+args.rate);target(refill,'relay-readmission');hold(1)
            else:target(current,'relay-readmission')
            hold(30)
            latest=latest_record(out/'listeners.jsonl')
            if latest['connected']!=current:raise RuntimeError('listeners did not readmit after relay failover')
            rs=latest_record(out/'quikcast-samples.jsonl')['operations']['/api/stats']['body']['relays']
            if rs['connected']!=args.relays or rs['connecting'] or rs['backoff']:raise RuntimeError('relays did not recover')
        event('ramp-down',0)
        while current>0:
            current=max(0,current-args.rate);target(current,'ramp-down');hold(1)
        target(0,'recovery');event('recovery',0);hold(args.recovery)
        # Check source-held baseline first, then complete source/HLS cleanup.
        if args.hls:
            hls_stop=True;target(0,'hls-producer-cleanup');hold(3)
        command(['docker','stop','--time','10',ids['source-generator']])
        if args.relays: command(['docker','stop','--time','10',ids['relay-origin']])
        event('all-sources-stopped',0);hold(args.recovery)
        last=latest_record(out/'quikcast-samples.jsonl');stats=last['operations']['/api/stats']['body']
        if stats['active_listeners'] or stats['active_sources']:raise RuntimeError('continuous lifecycle counters did not recover')
        if args.hls and args.recovery>=30 and (stats['hls']['stream_count'] or stats['hls']['retained_bytes'] or stats['hls']['object_count']):raise RuntimeError('HLS retention gauges did not recover after grace period')
        meta['result']='completed'
    except Exception as e:
        failure=e;meta['result']='failed';meta['failure']=str(e);meta['failed_unix_seconds']=time.time();event('failed-recovery',0);print(str(e),flush=True)
        try:target(0,'failed-recovery')
        except Exception as recovery_error:meta['control_recovery_error']=str(recovery_error)
        # Even invalid measurements retain a bounded recovery capture.
        if not stop.is_set(): time.sleep(min(args.recovery,15))
    finally:
        stop.set()
        for t in monitors: t.join(timeout=20)
        for role,cid in ids.items():
            try:
                (out/(role+'.log')).write_text(command(['docker','logs',cid],timeout=15))
            except Exception as e: meta.setdefault('cleanup_errors',[]).append(str(e))
        try:
            dc('stop','--timeout','12',timeout=60)
            save(out/'container-final.json',json.loads(command(['docker','inspect',*ids.values()])))
            dc('down',timeout=60)
        except Exception as e: meta.setdefault('cleanup_errors',[]).append(str(e))
        if power_guard:
            power_guard.terminate();power_guard.wait(timeout=5)
        meta['ended_utc']=time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime());save(out/'inventory.json',meta)
        save(out/'manifest.json',{str(p.relative_to(out)):hashlib.sha256(p.read_bytes()).hexdigest() for p in out.rglob('*') if p.is_file() and p.name!='manifest.json'})
    if failure: raise failure
    if meta.get('cleanup_errors'): raise RuntimeError('cleanup failed; see inventory')

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--output',type=pathlib.Path,required=True)
    p.add_argument('--steps',type=lambda s:[int(x) for x in s.split(',')],default=[100,250,500,1000,2000,3000,4000])
    p.add_argument('--mounts',type=int,default=1);p.add_argument('--codec',choices=['mp3','aac','vorbis','opus','flac','ogg-flac'],default='mp3')
    p.add_argument('--rate',type=int,default=50);p.add_argument('--warmup',type=int,default=30);p.add_argument('--steady',type=int,default=60);p.add_argument('--recovery',type=int,default=30)
    p.add_argument('--slow',type=int,default=0);p.add_argument('--slow-seconds',type=int,default=480)
    p.add_argument('--relays',type=int,default=0);p.add_argument('--failover',action='store_true');p.add_argument('--churn',action='store_true');p.add_argument('--storm',action='store_true');p.add_argument('--signed',action='store_true');p.add_argument('--acl',action='store_true');p.add_argument('--ui',action='store_true')
    p.add_argument('--relay-readmission-paced',action='store_true');p.add_argument('--churn-paced',action='store_true');p.add_argument('--hls-phased',action='store_true');p.add_argument('--hls',choices=['ts-aac','packed-aac','packed-mp3','fmp4-aac','fmp4-flac']);p.add_argument('--hls-clients',type=int,default=100);p.add_argument('--hls-streams',type=int,default=1)
    a=p.parse_args()
    if not (0<=a.mounts<=50 and 1<=a.rate<=1000 and all(0<=n<=10000 for n in a.steps) and a.steps==sorted(set(a.steps)) and 1<=a.hls_streams<=16 and 0<=a.hls_clients<=1000 and min(a.warmup,a.steady,a.recovery)>=1 and (a.mounts or a.steps==[0]) and 0<=a.slow<=16 and 1<=a.slow_seconds<=900 and not (a.slow and (a.signed or not a.mounts)) and not (a.hls_phased and not a.hls) and not (a.churn_paced and not a.churn) and not (a.relay_readmission_paced and not (a.relays and a.failover))): p.error('invalid bounded scenario')
    main(a)
