#!/usr/bin/env python3
"""Owned loopback typed-HLS/HTTP playback and mixed-delivery proof. No server encoder."""
import argparse,base64,decimal,hashlib,json,pathlib,signal,socket,subprocess,threading,time
from media_compat import port,head
ROOT=pathlib.Path(__file__).resolve().parents[2]
SECRET='disposable-hls-proof-secret-0123456789'
SOURCE_SECRET='disposable-source-proof-secret-0123456789'

def request(port_number,method,path,data=b'',headers=None):
    fields={'Host':'localhost','Connection':'close','Content-Length':str(len(data)),**(headers or {})}
    raw=(method+' '+path+' HTTP/1.1\r\n'+''.join(k+': '+v+'\r\n' for k,v in fields.items())+'\r\n').encode()+data
    with socket.create_connection(('127.0.0.1',port_number),3) as sock:
        sock.sendall(raw);response=head(sock);status=int(response.split(b' ',2)[1]);length=0
        for line in response.decode().splitlines():
            if line.lower().startswith('content-length:'):length=int(line.split(':',1)[1])
        if length>4*1024*1024:raise RuntimeError('response ceiling')
        body=bytearray()
        if method!='HEAD' and status not in [204,304]:
            while len(body)<length:
                block=sock.recv(min(16384,length-len(body)))
                if not block:raise RuntimeError('truncated response')
                body.extend(block)
        return status,response+body,bytes(body),raw

def fixtures():
    root=ROOT/'fixtures/hls';lines=(root/'reference.m3u8').read_text().splitlines();segments=[]
    for index,line in enumerate(lines):
        if line.startswith('#EXTINF:'):
            duration=int(decimal.Decimal(line.split(':',1)[1].rstrip(','))*1000)
            segments.append((duration,(root/lines[index+1]).read_bytes()))
    if not 1<=len(segments)<=16 or any(len(data)>2*1024*1024 for _,data in segments):raise RuntimeError('fixture ceilings')
    return segments

def source_hashes():
    return {str(p.relative_to(ROOT)):hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted((ROOT/"src").rglob("*.rs"))+[ROOT/"Cargo.toml",ROOT/"Cargo.lock"]}

def run(out, functional_only=False):
    out.mkdir(parents=True,exist_ok=False);initial_sources=source_hashes();public,admin=port(),port()
    config=out/'quikcast.toml';config.write_text(f'listen="127.0.0.1:{public}"\nadmin_listen="127.0.0.1:{admin}"\nlog_filter="error"\n[limits]\nmax_connections=128\nmax_handshakes=16\nmax_listeners=32\nlisteners_per_mount=32\n[[mounts]]\npath="/radio.mp3"\nusername="source"\nsecret="{SOURCE_SECRET}"\n[hls]\nsecret="{SECRET}"\ncors_origin="http://player.example"\n')
    binary=ROOT/'target/debug/quikcast';argv=[str(binary),'--config',str(config.resolve())]
    proc=subprocess.Popen(argv,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
    report={'command':argv,'binary_sha256':hashlib.sha256(binary.read_bytes()).hexdigest(),'ffmpeg':subprocess.check_output(['ffmpeg','-version']).decode(),'curl':subprocess.check_output(['curl','--version']).decode(),'operations':[],'started_utc':time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime())}
    stop=threading.Event();worker=None;source=None;sink=None;errors=[];delivered=[0]
    def capture(name,result,expected):
        status,response,body,raw=result
        (out/(name+'.request.bin')).write_bytes(raw);(out/(name+'.response.bin')).write_bytes(response)
        report['operations'].append({'case':name,'status':status,'body_bytes':len(body)})
        if status!=expected:raise RuntimeError(name+': '+str(status)+' '+repr(body[:128]))
        return body
    try:
        for _ in range(100):
            if proc.poll() is not None:raise RuntimeError('server exited before readiness')
            try:
                with socket.create_connection(('127.0.0.1',admin),.2):break
            except OSError:time.sleep(.05)
        else:raise RuntimeError('readiness timeout')
        auth='Basic '+base64.b64encode(('hls:'+SECRET).encode()).decode();headers={'Authorization':auth}
        path='/internal/v1/hls/streams/proof'
        capture('auth-missing',request(admin,'PUT',path),401)
        capture('private-path-on-public',request(public,'PUT',path),404)
        registered=json.loads(capture('stream-register',request(admin,'PUT',path,headers=headers),201));generation=registered['generation'];headers['X-HLS-Generation']=generation
        segments=fixtures();peak=0
        for start in range(len(segments)):
            duration=total=0
            for ms,data in segments[start:]:
                duration+=ms;total+=len(data)
                if 1000<=duration<=3000:peak=max(peak,(total*8000+duration-1)//duration)
        rendpath=path+'/renditions/aac';definition=json.dumps({'target_duration':2,'window_segments':8,'bandwidth':peak,'codecs':'mp4a.40.2'}).encode();report['declared_bandwidth']=peak
        rendition=json.loads(capture('rendition-register',request(admin,'PUT',rendpath,definition,{**headers,'Content-Type':'application/json'}),201))['generation'];headers['X-HLS-Rendition-Generation']=rendition
        capture('stale-generation',request(admin,'PUT',path+'/renditions/stale',definition,{**headers,'X-HLS-Generation':str(int(generation)+1),'Content-Type':'application/json'}),409)
        references=[]
        for sequence,(duration,data) in enumerate(segments):
            capture('segment-'+str(sequence),request(admin,'PUT',rendpath+'/segments/'+str(sequence),data,{**headers,'Content-Type':'video/mp2t','X-HLS-Duration-Ms':str(duration)}),201)
            references.append({'sequence':sequence,'duration_ms':duration})
        upload_headers={**headers,'Content-Type':'video/mp2t','X-HLS-Duration-Ms':'2000'}
        bad=bytearray(segments[0][1]);bad[0]=0
        capture('malformed-ts',request(admin,'PUT',rendpath+'/segments/8',bytes(bad),upload_headers),400)
        capture('declared-oversize',request(admin,'PUT',rendpath+'/segments/8',headers={**upload_headers,'Content-Length':'2097153','Expect':'100-continue'}),413)
        capture('generic-file-rejected',request(admin,'PUT',rendpath+'/arbitrary.m3u8',headers=headers),404)
        capture('missing-segment-publication',request(admin,'PUT',rendpath+'/publication',json.dumps({'expected_revision':0,'segments':[{'sequence':99,'duration_ms':2000}]}).encode(),{**headers,'Content-Type':'application/json'}),409)
        capture('unknown-json-field',request(admin,'PUT',rendpath+'/publication',b'{"expected_revision":0,"segments":[],"m3u8":"arbitrary"}',{**headers,'Content-Type':'application/json'}),400)
        capture('status-recovery',request(admin,'GET',rendpath,headers={'Authorization':auth}),200)
        payload=json.dumps({'expected_revision':0,'segments':references,'end':True}).encode();publication=rendpath+'/publication'
        capture('publication',request(admin,'PUT',publication,payload,{**headers,'Content-Type':'application/json'}),200)
        capture('stale-publication',request(admin,'PUT',publication,payload,{**headers,'Content-Type':'application/json'}),409)
        capture('master-publication',request(admin,'PUT',path+'/master',b'{"expected_revision":0,"renditions":["aac"]}',{**headers,'Content-Type':'application/json'}),200)
        index='/hls/proof/aac/index.m3u8';master='/hls/proof/master.m3u8';segment_path=f'/hls/proof/aac/{rendition}-0.ts'
        capture('master',request(public,'GET',master),200);capture('public-query',request(public,'GET',master+'?client=proof'),200);playlist=capture('playlist',request(public,'GET',index),200);assert b'#EXT-X-ENDLIST' in playlist
        data=capture('segment-get',request(public,'GET',segment_path),200);assert data==segments[0][1]
        capture('segment-head',request(public,'HEAD',segment_path),200)
        capture('segment-range',request(public,'GET',segment_path,headers={'Range':'bytes=0-1'}),416)
        capture('playlist-etag',request(public,'GET',index,headers={'If-None-Match':f'"{rendition}-1"'}),304)
        capture('cors',request(public,'OPTIONS',index,headers={'Origin':'http://player.example'}),204)
        source=socket.create_connection(('127.0.0.1',public),3);source_auth=base64.b64encode(('source:'+SOURCE_SECRET).encode()).decode()
        source.sendall(f'PUT /radio.mp3 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {source_auth}\r\nContent-Type: audio/mpeg\r\n\r\n'.encode());assert b' 200 ' in head(source)
        sink=socket.create_connection(('127.0.0.1',public),3);sink.sendall(b'GET /radio.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n');assert b' 200 ' in head(sink)
        tone=(ROOT/'fixtures/icecast/2.5.0/tone.mp3').read_bytes()
        def continuous():
            offset=0
            try:
                while not stop.is_set():
                    part=tone[offset:offset+1024];offset=(offset+len(part))%len(tone);source.sendall(part);received=bytearray()
                    while len(received)<len(part):
                        block=sink.recv(len(part)-len(received))
                        if not block:raise RuntimeError('continuous EOF')
                        received.extend(block)
                    if received!=part:raise RuntimeError('continuous byte mismatch')
                    delivered[0]+=len(part);stop.wait(.064)
            except Exception as error:errors.append(str(error))
        worker=threading.Thread(target=continuous,name='owned-continuous-proof');worker.start()
        url=f'http://127.0.0.1:{public}{master}'
        curl=['curl','--max-time','5','--silent','--show-error','--include','--head',url]
        observed=subprocess.run(curl,capture_output=True,timeout=6)
        if observed.returncode or len(observed.stdout)>16384 or b' 200 ' not in observed.stdout:raise RuntimeError('curl HEAD failed')
        (out/'curl-head.response.bin').write_bytes(observed.stdout);report['curl_head_command']=curl
        # Partial HTTP requests are intentionally unsupported in this milestone.
        decode=['ffmpeg','-hide_banner','-loglevel','error','-seekable','0','-http_seekable','0','-http_persistent','0','-re','-i',url,'-progress','pipe:1','-nostats','-f','null','-']
        result=subprocess.run(decode,capture_output=True,timeout=20)
        (out/'decode.stderr').write_bytes(result.stderr);(out/'decode.progress').write_bytes(result.stdout)
        report['decoder']={'command':decode,'exit_code':result.returncode}
        if result.returncode or b'progress=end' not in result.stdout:raise RuntimeError('external HTTP HLS decode failed')
        decoded_times=[int(line.split(b'=',1)[1]) for line in result.stdout.splitlines() if line.startswith(b'out_time_us=')]
        if not decoded_times or max(decoded_times)<13_000_000:raise RuntimeError('decoded audio extent too short')
        report['decoded_audio_microseconds']=max(decoded_times)
        if functional_only:
            report['playlist_workload']={'skipped':True,'reason':'Functional validation only; optimization remains blocked.'}
        else:
            times=[];start=time.monotonic()
            for _ in range(500):
                then=time.monotonic();status,_,body,_=request(public,'GET',index)
                if status!=200 or body!=playlist:raise RuntimeError('playlist regression')
                times.append((time.monotonic()-then)*1000)
            elapsed=time.monotonic()-start;times.sort();report['playlist_workload']={'requests':500,'seconds':elapsed,'requests_per_second':500/elapsed,'latency_ms':{'p50':times[249],'p95':times[474],'p99':times[494]},'limitation':'Local sequential new-TCP-client observation, not a capacity rating.'}
        metrics=capture('metrics',request(admin,'GET','/metrics'),200);(out/'metrics.txt').write_bytes(metrics)
        stop.set();worker.join(5)
        if worker.is_alive() or errors or not delivered[0]:raise RuntimeError('owned continuous proof failed')
        report['continuous_bytes_verified']=delivered[0];report['result']='passed'
    except Exception as error:
        report['result']='failed';report['failure']=str(error);raise
    finally:
        stop.set()
        if worker:
            worker.join(5)
            if worker.is_alive():report['worker_join']='failed'
        if source:source.close()
        if sink:sink.close()
        proc.send_signal(signal.SIGTERM)
        try:stdout,stderr=proc.communicate(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();stdout,stderr=proc.communicate();report['server_join']='killed'
        (out/'server.stdout').write_bytes(stdout);(out/'server.stderr').write_bytes(stderr);report['server_exit_code']=proc.returncode
        report['sources']=initial_sources;report['sources_unchanged_during_capture']=initial_sources==source_hashes()
        report['fixtures']={p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in (ROOT/'fixtures/hls').iterdir() if p.is_file()}
        (out/'harness.py').write_bytes(pathlib.Path(__file__).read_bytes());(out/'report.json').write_text(json.dumps(report,indent=2)+'\n');(out/'manifest.json').write_text(json.dumps({p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in out.iterdir() if p.is_file() and p.name!='manifest.json'},indent=2)+'\n')

if __name__=='__main__':
    parser=argparse.ArgumentParser();parser.add_argument('--output',type=pathlib.Path,required=True);parser.add_argument('--functional-only',action='store_true',help='Skip the historical playlist performance workload');args=parser.parse_args();run(args.output,functional_only=args.functional_only)
