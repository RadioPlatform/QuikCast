#!/usr/bin/env python3
"""Conservative offline phase summaries; raw files remain primary evidence."""
import argparse, hashlib, json, pathlib, statistics, re

def rows(p):return [json.loads(x) for x in p.read_text().splitlines()] if p.exists() else []
def quantile(values,q):return sorted(values)[int((len(values)-1)*q)] if values else None
def metric(row,name):
    raw=row.get('operations',{}).get('/metrics',{}).get('body','')
    return next((float(x.split()[1]) for x in raw.splitlines() if x.startswith(name+' ')),None)
def process(row):return next((p for p in row.get('processes',[]) if p['pid']==1),{})
def rss_tail_range(samples):
    tail=[process(r)['rss_bytes'] for r in samples if r['unix_seconds']>=samples[-1]['unix_seconds']-60]
    return max(tail)-min(tail)

def rss_envelope(samples):
    tail=[r for r in samples if r['unix_seconds']>=samples[-1]['unix_seconds']-120]
    midpoint=(tail[0]['unix_seconds']+tail[-1]['unix_seconds'])/2
    first=[process(r)['rss_bytes'] for r in tail if r['unix_seconds']<=midpoint]
    last=[process(r)['rss_bytes'] for r in tail if r['unix_seconds']>midpoint]
    if not first or not last:return {'stable':False}
    peak=max(last)-max(first);floor=min(last)-min(first)
    return {'stable':peak<=1048576 and floor<=1048576,'peak_growth_bytes':peak,'floor_growth_bytes':floor,'window_seconds':tail[-1]['unix_seconds']-tail[0]['unix_seconds']}

def rings_saturated(row):
    view=row.get('operations',{}).get('/api/mounts',{}).get('body')
    if not isinstance(view,list):return False
    # Dedicated lab config: unchanged 4 MiB / 4096-entry rings. Allow one
    # maximum ordinary source chunk of headroom for variable media boundaries.
    return all(m.get('source') and (m['source']['ring']['retained_bytes']>=4194304-65536 or m['source']['ring']['chunks']>=4095) for m in view)

def rings_warm_tail(samples):
    return all(rings_saturated(r) for r in samples if r['unix_seconds']>=samples[-1]['unix_seconds']-60)

def cpu_fraction(a,b):
    def cpu(row):
        raw=row['vm']['stat'].splitlines()[0].split()[1:];v=list(map(int,raw[:8]));return sum(v),v[3]+v[4]
    x,y=cpu(a),cpu(b);total=y[0]-x[0]
    return 1-(y[1]-x[1])/total if total else 0

def summarize(out):
    inv=json.loads((out/'inventory.json').read_text());phase=rows(out/'phases.json') if False else json.loads((out/'phases.json').read_text())
    server=rows(out/'quikcast-samples.jsonl');gen=rows(out/'listener-generator-samples.jsonl');source=rows(out/'source-generator-samples.jsonl');listeners=rows(out/'listeners.jsonl');feeds=rows(out/'source.jsonl');hls=rows(out/'hls-clients.jsonl');publish=rows(out/'hls-publisher.jsonl')
    failure_cutoff=inv.get('failed_unix_seconds',next((e['unix_seconds'] for e in rows(out/'control-events.jsonl') if e.get('phase')=='failed-recovery'),float('inf')))
    result={'label':'Docker-host capacity validation','run':out.name,'arguments':inv['arguments'],'execution':inv['result'],'steps':[],'warnings':[],'recommended_safe_operating_load':None,'source_fixture_replay':'see frozen source.py; codec rates differ; FLAC throughput is measured, not assumed','first_limiting_factor':'not reached / unestablished'}
    manifest=json.loads((out/'manifest.json').read_text());bad=[k for k,v in manifest.items() if not (out/k).exists() or hashlib.sha256((out/k).read_bytes()).hexdigest()!=v]
    result['evidence_manifest_valid']=not bad
    if bad:result['warnings'].append('evidence hash mismatch')
    for i,event in enumerate(phase):
        if not event['phase'].startswith('steady-'):continue
        begin=event['unix_seconds'];end=phase[i+1]['unix_seconds'] if i+1<len(phase) else server[-1]['unix_seconds']
        end=min(end,failure_cutoff)
        # Ignore first/last two seconds to avoid phase-control/sampling skew.
        select=lambda values:[r for r in values if begin+2<=r['unix_seconds']<=end-2]
        s,g,f,l,src,h=map(select,(server,gen,source,listeners,feeds,hls));warnings=[]
        step={'listeners':event['target'],'expected_audio_mbps':event['target']*128/1000 if inv['arguments']['codec']=='mp3' else None,'samples':len(s),'measured_seconds':end-begin}
        if len(s)<3 or not l or any(r.get('sample_error') or not process(r) for r in s):warnings.append('insufficient steady samples')
        else:
            span=s[-1]['unix_seconds']-s[0]['unix_seconds'];p0,p1=process(s[0]),process(s[-1]);rss=[process(r).get('rss_bytes',0) for r in s];third=max(1,len(rss)//3);growth=statistics.median(rss[-third:])-statistics.median(rss[:third]);tail_range=rss_tail_range(s);gap=max(b['unix_seconds']-a['unix_seconds'] for a,b in zip(s,s[1:]));cpu=(p1['cpu_seconds']-p0['cpu_seconds'])/span
            ops={endpoint:{'latency_ms_p95':quantile([r['operations'][endpoint]['latency_ms'] for r in s if endpoint in r.get('operations',{})],.95),'errors':sum('error' in r.get('operations',{}).get(endpoint,{}) for r in s)} for endpoint in s[0].get('operations',{})}
            if inv['arguments'].get('mounts')==0:
                ops.pop('/api/sources/m0',None);ops.pop('/api/listeners?mount=%2Fm0&limit=10',None)
            if inv['arguments'].get('hls') is None:ops.pop('/api/hls',None) # documented disabled-component 404
            step.update(server_cpu_cores=cpu,vm_cpu_busy_fraction=cpu_fraction(s[0],s[-1]),rss_min_bytes=min(rss),rss_max_bytes=max(rss),rss_median_growth_bytes=growth,rss_plateau=rss_envelope(s)['stable'],rss_envelope=rss_envelope(s),rss_tail_range_bytes=tail_range,rss_tail_seconds=min(span,60),fd_min=min(process(r).get('fds',0) for r in s),fd_max=max(process(r).get('fds',0) for r in s),thread_max=max(process(r).get('threads',0) for r in s),operator=ops,max_sampling_gap_seconds=gap,
                        connected_min=min(r['connected'] for r in l),connected_max=max(r['connected'] for r in l),admission_ms_p95=l[-1]['admission_ms_p95'],generator_lag_seconds=max(r['scheduler_lag_max_seconds'] for r in l),failures=l[-1]['failures'],unexpected_disconnects=l[-1]['unexpected_disconnects'],invalid_audio=l[-1]['invalid_audio'],generator_received_mbps=(l[-1]['bytes']-l[0]['bytes'])*8/(l[-1]['unix_seconds']-l[0]['unix_seconds'])/1e6,
                        app_listeners_min=min(metric(r,'active_listeners') or 0 for r in s),app_listeners_max=max(metric(r,'active_listeners') or 0 for r in s),app_sources_min=min(metric(r,'active_sources') or 0 for r in s),disconnect_metrics={name:(metric(s[-1],name) or 0)-(metric(s[0],name) or 0) for name in ('slow_consumers_total','write_timeouts_total','source_timeouts_total')})
            soft=next((int(x.split()[-3]) for x in p1.get('limits','').splitlines() if x.startswith('Max open files') and x.split()[-3]!='unlimited'),None)
            step['fd_soft_limit']=soft
            if soft and step['fd_max']/soft>.85:warnings.append('FD limit warning')
            step['source_bytes_per_second']=(metric(s[-1],'bytes_ingested_total')-metric(s[0],'bytes_ingested_total'))/span
            step['server_socket_accepted_mbps']=(metric(s[-1],'bytes_served_total')-metric(s[0],'bytes_served_total'))*8/span/1e6
            step['retained_audio_allocation_max_bytes']=max(metric(r,'retained_audio_allocation_bytes') or 0 for r in s)
            for role,rs in [('listener',g),('source',f)]:
                if len(rs)>1:
                    t=rs[-1]['unix_seconds']-rs[0]['unix_seconds'];step[role+'_generator_cpu_cores']=(sum(p['cpu_seconds'] for p in rs[-1].get('processes',[]))-sum(p['cpu_seconds'] for p in rs[0].get('processes',[])))/t
                    step[role+'_generator_rss_max_bytes']=max(sum(p['rss_bytes'] for p in r.get('processes',[])) for r in rs)
            if step['connected_min']!=event['target'] or step['app_listeners_min']!=event['target'] or step['app_listeners_max']!=event['target']:warnings.append('listener counters/target mismatch')
            if step['app_sources_min']!=inv['arguments']['mounts']:warnings.append('source count mismatch')
            mount_views=[r['operations']['/api/mounts']['body'] for r in s if isinstance(r.get('operations',{}).get('/api/mounts',{}).get('body'),list)]
            if mount_views:
                expected=inv['arguments']['mounts'];floor=event['target']//expected if expected else 0;ceil=(event['target']+expected-1)//expected if expected else 0
                step['mount_listener_counts']={m['path']:m['active_listeners'] for m in mount_views[-1]}
                step['ring_retained_bytes_max']=max(sum((m.get('source') or {}).get('ring',{}).get('retained_bytes',0) for m in view) for view in mount_views)
                step['source_rings_warmed']=rings_warm_tail(s)
                if expected and not step['source_rings_warmed']:warnings.append('source rings still filling; memory plateau unestablished')
                if any(len(view)!=expected or sum(m['active_listeners'] for m in view)!=event['target'] or any(not floor<=m['active_listeners']<=ceil or m.get('source') is None for m in view) for view in mount_views):warnings.append('per-mount listener/source mismatch')
            if any(step[k] for k in ('failures','unexpected_disconnects','invalid_audio')):warnings.append('generator delivery/admission failures')
            if any(r['errors'] for r in src):warnings.append('source failure')
            if any(r.get('schedule_lag_max_seconds',0)>1 for r in src):warnings.append('source generator limited')
            if any(r.get('sample_error') for r in s):warnings.append('sampler errors')
            if gap>5:warnings.append('sampling gap')
            if step['generator_lag_seconds']>1:warnings.append('generator limited')
            if step.get('listener_generator_cpu_cores',0)>3.4:warnings.append('generator limited')
            if step['vm_cpu_busy_fraction']>.85:warnings.append('Docker VM CPU warning')
            if cpu>3.4:warnings.append('Quikcast CPU warning')
            if any(p['swap_bytes'] for r in s for p in r.get('processes',[])):warnings.append('process swapping')
            if not step['rss_plateau']:warnings.append('RSS has not plateaued')
            if any(v['errors'] or (v['latency_ms_p95'] or 0)>500 for v in ops.values()):warnings.append('operator errors/latency warning')
            if inv['arguments'].get('hls') and len(h)<3:warnings.append('insufficient HLS generator samples')
            if h:
                hgap=max((b['unix_seconds']-a['unix_seconds'] for a,b in zip(h,h[1:])),default=0)
                if hgap>5:warnings.append('HLS generator sampling stalled')
                step['hls']={'active_min':min(r['active'] for r in h),'errors':h[-1]['errors'],'requests':h[-1]['statuses'],'generator_lag_seconds':max(r['lag_max_seconds'] for r in h)}
                if min(r['active'] for r in h)!=inv['arguments']['hls_clients'] or h[-1]['errors']:warnings.append('HLS client failure')
                if max(r['lag_max_seconds'] for r in h)>1:warnings.append('HLS generator limited')
            if any(r.get('errors') for r in publish):warnings.append('HLS publisher failure')
        if s and 'operations' in s[-1]:
            stats=s[-1]['operations'].get('/api/stats',{}).get('body',{})
            step['operational_counters']={k:stats.get(k) for k in ('source_disconnects_total','listener_disconnects_total','relays','hls','hls_segments_accepted_total','hls_publications_total','hls_get_responses_total','hls_partial_responses_total','hls_not_modified_responses_total','hls_range_rejections_total','hls_body_bytes_sent_total','hls_ingest_bytes_total')}
        step['warnings']=list(dict.fromkeys(warnings));step['healthy_observed']=not warnings and len(s)>=3
        result['steps'].append(step)
    recovery=[r for r in server if phase and r['unix_seconds']>=next((e['unix_seconds'] for e in phase if e['phase']=='all-sources-stopped'),float('inf'))+2]
    if recovery:
        r=recovery[-1];result['recovery']={'active_listeners':metric(r,'active_listeners'),'active_sources':metric(r,'active_sources'),'retained_audio_allocation_bytes':metric(r,'retained_audio_allocation_bytes'),'fd':process(r).get('fds'),'rss_bytes':process(r).get('rss_bytes'),'threads':process(r).get('threads'),'hls':r.get('operations',{}).get('/api/stats',{}).get('body',{}).get('hls'), 'relays':r.get('operations',{}).get('/api/stats',{}).get('body',{}).get('relays')}
        result['recovery']['rss_range_bytes']=max(process(x).get('rss_bytes',0) for x in recovery)-min(process(x).get('rss_bytes',0) for x in recovery)
        result['recovery']['fd_range']=[min(process(x).get('fds',0) for x in recovery),max(process(x).get('fds',0) for x in recovery)]
        result['recovery']['clean_counters']=metric(r,'active_listeners')==0 and metric(r,'active_sources')==0
    result['diagnostics']=[]
    for i,e in enumerate(phase):
        if e['phase'] not in ('churn-down','churn-up','storm','slow-consumers','primary-failure','backup-failure','relay-recovery','relay-readmission'):continue
        end=phase[i+1]['unix_seconds'] if i+1<len(phase) else float('inf')
        rs=[r for r in server if e['unix_seconds']+2<=r['unix_seconds']<end-2 and 'operations' in r]
        if rs:
            client_rows=[r for r in listeners if e['unix_seconds']+2<=r['unix_seconds']<end-2]
            result['diagnostics'].append({'phase':e['phase'],'target':e['target'],'stats':rs[-1]['operations'].get('/api/stats',{}).get('body'), 'admission_rejections_total':metric(rs[-1],'admission_rejections_total'),'generator':client_rows[-1] if client_rows else None,'fds_max':max(process(r).get('fds',0) for r in rs),'rss_max_bytes':max(process(r).get('rss_bytes',0) for r in rs),'threads_max':max(process(r).get('threads',0) for r in rs)})
    if (out/'slow-clients.json').exists():result['slow_clients']=json.loads((out/'slow-clients.json').read_text())
    if 'recovery' in result and result['recovery'].get('hls',{}).get('retained_bytes',0):
        result['recovery']['hls_retention_pending']=True
        if inv['arguments'].get('recovery',30)>=30:result['warnings'].append('HLS recovery gauges remain nonzero')
    if (out/'baseline-operations.json').exists():
        baseline=json.loads((out/'baseline-operations.json').read_text());result['baseline_fd']=process(baseline).get('fds');result['baseline_rss_bytes']=process(baseline).get('rss_bytes');result['baseline_hls']=baseline.get('operations',{}).get('/api/stats',{}).get('body',{}).get('hls')
    final=json.loads((out/'container-final.json').read_text()) if (out/'container-final.json').exists() else []
    result['server_exit']=[c['State'] for c in final if c['Config']['Image']=='quikcast-capacity:current' and c['Path']=='quikcast']
    result['cleanup_errors']=inv.get('cleanup_errors',[])
    native=rows(out/'host-samples.jsonl')
    result['host_swap']={}
    for field in ('Swapins','Swapouts','Pageouts'):
        values=[]
        for row in native:
            vm=next((c['output'] for c in row.get('commands',[]) if c['argv'][0]=='vm_stat'),None)
            if vm:
                found=re.search(field+r':\s*(\d+)',vm)
                if found:values.append((row['unix_seconds'],int(found.group(1))))
        if len(values)>1:result['host_swap'][field+'_pages_delta']=values[-1][1]-values[0][1]
    result['host_swap']['steady_intervals']=[]
    for i,event in enumerate(phase):
        if not event['phase'].startswith('steady-'):continue
        end=phase[i+1]['unix_seconds'] if i+1<len(phase) else float('inf')
        end=min(end,failure_cutoff)
        values=[]
        for row in native:
            if not event['unix_seconds']+2<=row['unix_seconds']<=end-2:continue
            vm=next((c['output'] for c in row.get('commands',[]) if c['argv'][0]=='vm_stat'),None)
            found=re.search(r'Swapouts:\s*(\d+)',vm or '')
            if found:values.append((row['unix_seconds'],int(found.group(1))))
        if len(values)>1:
            seconds=values[-1][0]-values[0][0];pages=values[-1][1]-values[0][1]
            result['host_swap']['steady_intervals'].append({'phase':event['phase'],'seconds':seconds,'swapout_pages_delta':pages,'swapout_bytes_per_second':pages*4096/seconds,'page_bytes':4096})
    if result['host_swap'].get('Swapouts_pages_delta',0)>0:
        result['warnings'].append('native host active swap I/O; capacity interpretation confounded')
        result['recommended_safe_operating_load']=None
    gaps=[b['unix_seconds']-a['unix_seconds'] for a,b in zip(server,server[1:])]
    if gaps and max(gaps)>10:
        result['warnings'].append('host/sample scheduling interruption; capacity interpretation invalid')
        result['first_limiting_factor']='host/sample scheduling interruption; no Quikcast ceiling established'
    result['kind']='harness smoke' if inv['arguments'].get('steady',60)<60 else 'capacity validation'
    healthy=[s['listeners'] for s in result['steps'] if s['healthy_observed']]
    result['highest_healthy_observed_sustained_listeners']=max(healthy,default=None) if result['kind']=='capacity validation' and not bad and not (gaps and max(gaps)>10) else None
    for s in result['steps']:
        if s['warnings']:
            result['first_warning']='; '.join(s['warnings']);break
    for s in result['steps']:
        persistent=[w for w in s['warnings'] if w not in ('RSS has not plateaued','source rings still filling; memory plateau unestablished')]
        if persistent and result['first_limiting_factor']=='not reached / unestablished':result['first_limiting_factor']='; '.join(persistent);break
    if result['steps'] and any(w in result['steps'][-1]['warnings'] for w in ('RSS has not plateaued','source rings still filling; memory plateau unestablished')) and result['first_limiting_factor']=='not reached / unestablished':result['first_limiting_factor']='RSS has not plateaued; extend hold before interpretation'
    if inv['result']!='completed':result['warnings'].append('incomplete or failed run; healthy earlier steps are observations only')
    (out/'summary.json').write_text(json.dumps(result,indent=2)+'\n')
    return result
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('output',type=pathlib.Path);a=p.parse_args();print(json.dumps(summarize(a.output),indent=2))
