#!/usr/bin/env python3
"""Guard against promoting bad generators/counters or incomplete evidence to capacity."""
import hashlib,json,pathlib,tempfile,unittest
from analyze import summarize
from run import live_rows, latest_record
import time
class Interpretation(unittest.TestCase):
    def capture(self,folder,lag=0,connected=100,sample_error=False):
        inv={'result':'completed','arguments':{'codec':'mp3','mounts':1,'hls':None,'hls_clients':0}}
        files={'inventory.json':inv,'phases.json':[{'phase':'steady-100','target':100,'unix_seconds':0},{'phase':'recovery','target':0,'unix_seconds':20}]}
        for name,value in files.items():(folder/name).write_text(json.dumps(value))
        server=[];listeners=[]
        for t in range(2,19,2):
            row={'unix_seconds':t,'processes':[{'pid':1,'cpu_seconds':t*.1,'rss_bytes':1000000,'swap_bytes':0,'fds':113,'threads':5,'limits':'Max open files 1048576 1048576 files'}],
                 'vm':{'stat':f'cpu {t*10} 0 0 {t*90} 0 0 0 0'},
                 'operations':{'/metrics':{'latency_ms':1,'body':f'active_listeners {connected}\nactive_sources 1\nbytes_ingested_total {t*16000}\nbytes_served_total {t*1600000}\n'},'/api/stats':{'latency_ms':1,'body':{}}}}
            if sample_error:row={'unix_seconds':t,'sample_error':'intentional'}
            server.append(row);listeners.append({'unix_seconds':t,'connected':connected,'bytes':t*1600000,'admission_ms_p95':1,'scheduler_lag_max_seconds':lag,'failures':0,'unexpected_disconnects':0,'invalid_audio':0})
        for name,rs in [('quikcast-samples.jsonl',server),('listeners.jsonl',listeners)]:
            (folder/name).write_text(''.join(json.dumps(r)+'\n' for r in rs))
        (folder/'manifest.json').write_text(json.dumps({p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in folder.iterdir()}))
    def test_live_metrics_ignore_only_incomplete_tail(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d)/'live.jsonl';record={'unix_seconds':time.time(),'connected':100}
            p.write_text(json.dumps(record)+'\n'+ '{"connected":')
            self.assertEqual(latest_record(p),record)
            p.write_text('{invalid}\n'+json.dumps(record)+'\n')
            with self.assertRaises(json.JSONDecodeError):live_rows(p)
    def test_generator_limited_is_not_safe_capacity(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p,lag=2);r=summarize(p)
            self.assertFalse(r['steps'][0]['healthy_observed']);self.assertIn('generator limited',r['first_limiting_factor']);self.assertIsNone(r['recommended_safe_operating_load'])
    def test_counters_must_match_requested(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p,connected=99);r=summarize(p)
            self.assertFalse(r['steps'][0]['healthy_observed']);self.assertIn('listener counters/target mismatch',r['steps'][0]['warnings'])
    def test_sampler_failure_does_not_crash_or_pass(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p,sample_error=True);r=summarize(p)
            self.assertFalse(r['steps'][0]['healthy_observed'])
    def test_bounded_rss_oscillation_is_not_monotonic_growth(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            raw=p/'quikcast-samples.jsonl';rs=[json.loads(x) for x in raw.read_text().splitlines()]
            for r in rs:r['processes'][0]['rss_bytes']+=int(r['unix_seconds']/2)%2*20*1024*1024
            raw.write_text(''.join(json.dumps(r)+'\n' for r in rs))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertTrue(r['steps'][0]['rss_plateau'])
            self.assertEqual(r['steps'][0]['rss_envelope']['peak_growth_bytes'],0)
    def test_flat_rss_does_not_establish_unwarmed_ring_plateau(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            raw=p/'quikcast-samples.jsonl';rs=[json.loads(x) for x in raw.read_text().splitlines()]
            for r in rs:r['operations']['/api/mounts']={'latency_ms':1,'body':[{'path':'/m0','active_listeners':100,'source':{'ring':{'retained_bytes':r['unix_seconds']*1000,'chunks':int(r['unix_seconds'])}}}]}
            raw.write_text(''.join(json.dumps(r)+'\n' for r in rs))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertFalse(r['steps'][0]['healthy_observed'])
            self.assertFalse(r['steps'][0]['source_rings_warmed'])
    def test_long_sample_gap_invalidates_capacity(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            raw=p/'quikcast-samples.jsonl';rs=[json.loads(x) for x in raw.read_text().splitlines()]
            extra=dict(rs[-1],unix_seconds=1000);rs.append(extra)
            raw.write_text(''.join(json.dumps(r)+'\n' for r in rs))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertIsNone(r['highest_healthy_observed_sustained_listeners'])
            self.assertIn('host/sample scheduling interruption',r['first_limiting_factor'])
    def test_global_gauge_does_not_mask_wrong_mount_counter(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            raw=p/'quikcast-samples.jsonl';rs=[json.loads(x) for x in raw.read_text().splitlines()]
            for r in rs:r['operations']['/api/mounts']={'latency_ms':1,'body':[{'path':'/m0','active_listeners':99,'source':{'ring':{'retained_bytes':4194304}}}]}
            raw.write_text(''.join(json.dumps(r)+'\n' for r in rs))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertFalse(r['steps'][0]['healthy_observed'])
            self.assertIn('per-mount listener/source mismatch',r['steps'][0]['warnings'])
    def test_late_rss_jump_is_not_hidden_by_medians(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            raw=p/'quikcast-samples.jsonl';rs=[json.loads(x) for x in raw.read_text().splitlines()]
            rs[-1]['processes'][0]['rss_bytes']+=20*1024*1024
            raw.write_text(''.join(json.dumps(r)+'\n' for r in rs))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertFalse(r['steps'][0]['rss_plateau'])
            self.assertIn('RSS has not plateaued',r['steps'][0]['warnings'])
    def test_missing_server_process_invalidates_step(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            raw=p/'quikcast-samples.jsonl';rs=[json.loads(x) for x in raw.read_text().splitlines()]
            rs[2]['processes']=[];raw.write_text(''.join(json.dumps(r)+'\n' for r in rs))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertFalse(r['steps'][0]['healthy_observed'])
            self.assertIn('insufficient steady samples',r['steps'][0]['warnings'])
    def test_active_host_swap_prevents_safe_recommendation(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            rs=[{'unix_seconds':t,'commands':[{'argv':['vm_stat'],'output':f'Swapins: {t*1000}.\nSwapouts: {t*2000}.\nPageouts: {t*2}.'}]} for t in (2,18)]
            (p/'host-samples.jsonl').write_text(''.join(json.dumps(r)+'\n' for r in rs))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertTrue(r['host_swap']['Swapouts_pages_delta']>0);self.assertIsNone(r['recommended_safe_operating_load']);self.assertIn('native host active swap I/O; capacity interpretation confounded',r['warnings'])
    def test_interruption_before_steady_is_retained_without_capacity(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p)
            (p/'phases.json').write_text(json.dumps([{'phase':'warmup','target':10,'unix_seconds':0},{'phase':'failed-recovery','target':0,'unix_seconds':10}]))
            inv=json.loads((p/'inventory.json').read_text());inv['result']='failed';inv['failed_unix_seconds']=10
            (p/'inventory.json').write_text(json.dumps(inv))
            (p/'manifest.json').write_text(json.dumps({x.name:hashlib.sha256(x.read_bytes()).hexdigest() for x in p.iterdir() if x.name!='manifest.json'}))
            r=summarize(p);self.assertEqual(r['steps'],[]);self.assertIsNone(r['highest_healthy_observed_sustained_listeners']);self.assertIsNone(r['recommended_safe_operating_load'])
    def test_no_recommendation_from_one_clean_run(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d);self.capture(p);r=summarize(p)
            self.assertTrue(r['steps'][0]['healthy_observed']);self.assertEqual(r['highest_healthy_observed_sustained_listeners'],100);self.assertIsNone(r['recommended_safe_operating_load'])
if __name__=='__main__':unittest.main()
