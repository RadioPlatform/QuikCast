#!/usr/bin/env python3
"""Fixed two-second process/cgroup/VM/operational sampler outside server runtime."""
import json, os, pathlib, signal, sys, time, urllib.request
P=pathlib.Path('/proc'); C=pathlib.Path('/sys/fs/cgroup')
stop=False

def text(path):
    try: return pathlib.Path(path).read_text()
    except OSError as e: return {'unavailable':str(e)}

def process(pid):
    p=P/str(pid); stat=(p/'stat').read_text().rsplit(')',1)[1].split()
    status=dict(line.split(':',1) for line in (p/'status').read_text().splitlines() if ':' in line)
    fds=list((p/'fd').iterdir());sockets=0
    for f in fds:
        try:sockets+=os.readlink(f).startswith('socket:')
        except OSError:pass # A descriptor can close between enumeration and readlink.
    return {'pid':pid,'comm':text(p/'comm').strip(),'cpu_seconds':(int(stat[11])+int(stat[12]))/os.sysconf('SC_CLK_TCK'),
            'rss_bytes':int(status.get('VmRSS','0').split()[0])*1024,'swap_bytes':int(status.get('VmSwap','0').split()[0])*1024,
            'threads':int(status['Threads']),'fds':len(fds),'sockets':sockets,
            'context_switches':{k:status[k].strip() for k in ('voluntary_ctxt_switches','nonvoluntary_ctxt_switches')},'limits':text(p/'limits')}

def sample(role):
    rows=[]
    for p in P.iterdir():
        if p.name.isdigit() and int(p.name)!=os.getpid():
            try: rows.append(process(int(p.name)))
            except (OSError,KeyError,ValueError): pass
    result={'unix_seconds':time.time(),'role':role,'processes':rows,
            'cgroup':{name:text(C/name) for name in ('cpu.max','cpu.stat','memory.max','memory.current','memory.swap.max','memory.swap.current','memory.events','io.stat','pids.current','pids.max')},
            'network':text(P/'net/dev'),'tcp':text(P/'net/sockstat'),
            'vm':{name:text(P/name) for name in ('stat','meminfo','loadavg','vmstat','sys/fs/file-nr')}}
    if role=='quikcast':
        result['operations']={}
        endpoints=['/metrics','/health/live','/health/ready','/api/stats','/api/mounts','/api/sources/m0','/api/listeners?mount=%2Fm0&limit=10','/api/relays','/api/hls']
        scenario=json.loads(pathlib.Path('/results/scenario.json').read_text())
        if scenario.get('ui'): endpoints.append('/console/status')
        for endpoint in endpoints:
            start=time.monotonic()
            req=urllib.request.Request('http://127.0.0.1:9090'+endpoint,headers={'Authorization':'Bearer disposable-capacity-management-credential'})
            try:
                with urllib.request.urlopen(req,timeout=2) as r:
                    raw=r.read(2*1024*1024+1)
                    if len(raw)>2*1024*1024: raise RuntimeError('response bound exceeded')
                    value=json.loads(raw) if endpoint.startswith('/api/') or endpoint=='/console/status' else raw.decode()
                    result['operations'][endpoint]={'status':r.status,'latency_ms':(time.monotonic()-start)*1000,'body':value}
            except Exception as e:
                result['operations'][endpoint]={'error':str(e),'latency_ms':(time.monotonic()-start)*1000}
    return result

def main():
    def end(*_):
        global stop
        stop=True
    signal.signal(signal.SIGTERM,end); signal.signal(signal.SIGINT,end)
    role,out=sys.argv[1:3]; start=time.monotonic(); index=0
    with open(out,'x') as f:
        while not stop:
            try: row=sample(role)
            except Exception as e: row={'unix_seconds':time.time(),'role':role,'sample_error':str(e)}
            f.write(json.dumps(row)+'\n'); f.flush(); index+=1
            time.sleep(max(0,start+index*2-time.monotonic()))
if __name__=='__main__': main()
