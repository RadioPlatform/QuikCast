#!/usr/bin/env python3
"""Real daemon ingest/serve/FFmpeg decoding evidence for all typed HLS audio modes."""
import argparse,base64,hashlib,http.client,json,os,pathlib,re,secrets,signal,socket,subprocess,tempfile,threading,time
ROOT=pathlib.Path(__file__).resolve().parents[2]
def main():
    args=argparse.ArgumentParser();args.add_argument('--http-semantics', action='store_true');args.add_argument('--output',type=pathlib.Path,default=ROOT/'evidence/generalized-hls-audio');options=args.parse_args();out=options.output;out.mkdir(parents=True,exist_ok=True)
    with socket.socket() as a,socket.socket() as b:
        a.bind(('127.0.0.1',0));b.bind(('127.0.0.1',0));public=a.getsockname()[1];admin=b.getsockname()[1]
    secret=secrets.token_hex(24);token=secrets.token_hex(24);auth=base64.b64encode(f'hls:{secret}'.encode()).decode();binary=ROOT/'target/debug/quikcast'
    modes=[('ts','mpeg-ts','mp4a.40.2','video/mp2t','ts',None,ROOT/'fixtures/hls/reference.m3u8'),('packed-aac','packed-aac','mp4a.40.2','audio/aac','aac',None,None),('packed-mp3','packed-mp3','mp4a.40.34','audio/mpeg','mp3',None,None),('fmp4-aac','fmp4','mp4a.40.2','audio/mp4','m4s','aac-init.mp4',ROOT/'fixtures/hls-audio/aac.m3u8'),('fmp4-flac','fmp4','fLaC','audio/mp4','m4s','flac-init.mp4',ROOT/'fixtures/hls-audio/flac.m3u8')]
    report={'binary_sha256':hashlib.sha256(binary.read_bytes()).hexdigest(),'ffmpeg':subprocess.check_output(['ffmpeg','-version'],text=True).splitlines()[0],'modes':[],'range_semantics':'single GET byte ranges; HEAD ignores Range; conditional checks first','clients':'FFmpeg decode tested; VLC and native/browser playback not tested'}
    with tempfile.TemporaryDirectory(prefix='quikcast-hls-audio-smoke-') as folder:
        temp=pathlib.Path(folder);(temp/'hls').write_text(secret);(temp/'token').write_text(token)
        (temp/'quikcast.toml').write_text(f"listen='127.0.0.1:{public}'\nadmin_listen='127.0.0.1:{admin}'\n[management]\ntoken_file='token'\n[hls]\nsecret_file='hls'\ncors_origin='https://player.example'\nmax_segment_bytes=65536\nmax_segments=64\nrendition_budget=8388608\nallocation_budget=67108864\n[limits]\nmax_connections=64\nmax_handshakes=16\nmax_listeners=32\nlisteners_per_mount=32\nshutdown_timeout_ms=1000\n")
        log=open(out/'daemon.log','wb');proc=subprocess.Popen([str(binary),'--config',str(temp/'quikcast.toml')],stdout=subprocess.PIPE,stderr=subprocess.STDOUT,env={k:v for k,v in os.environ.items() if k!='QUIKCAST_LOG'})
        def collect():
            while chunk:=proc.stdout.read(8192):log.write(chunk);log.flush()
        collector=threading.Thread(target=collect,daemon=True);collector.start()
        def request(port,method,path,body=b'',headers=None):
            connection=http.client.HTTPConnection('127.0.0.1',port,timeout=5);connection.request(method,path,body,headers or {});response=connection.getresponse();data=response.read();result=(response.status,dict(response.getheaders()),data);connection.close();return result
        def produce(method,path,g=None,r=None,mime='application/json',body=b'',extra=None):
            headers={'Authorization':'Basic '+auth,'Content-Type':mime};
            if g is not None:headers['X-Hls-Generation']=str(g)
            if r is not None:headers['X-Hls-Rendition-Generation']=str(r)
            headers.update(extra or {});status,_,data=request(admin,method,path,body,headers);assert status in (200,201),(path,status,data.decode(errors='replace'));return json.loads(data) if data else None
        try:
            deadline=time.monotonic()+5
            while True:
                if proc.poll() is not None:raise RuntimeError('daemon exited during startup')
                try:
                    if request(admin,'GET','/health/ready')[0]==200:break
                except OSError:pass
                if time.monotonic()>deadline:raise RuntimeError('startup timeout')
                time.sleep(.01)
            for name,format,codec,mime,extension,init,playlist in modes:
                path=f'/internal/v1/hls/streams/{name}';g=produce('PUT',path)['generation'];rendition=path+'/renditions/audio';r=produce('PUT',rendition,g,body=json.dumps({'format':format,'target_duration':3,'window_segments':8,'bandwidth':128000,'codecs':codec}).encode())['generation'];objects=[];references=[]
                if init:
                    data=(ROOT/'fixtures/hls-audio'/init).read_bytes();produce('PUT',rendition+'/initializations/1',g,r,mime,data);objects.append((f'{r}-init-1.mp4',data,mime))
                if playlist:
                    pairs=re.findall(r'#EXTINF:([0-9.]+),\s*\n([^#\n]+)',playlist.read_text());files=[(playlist.parent/file,round(float(duration)*1000)) for duration,file in pairs]
                else:
                    files=[]
                    for file in sorted((ROOT/'fixtures/hls-audio').glob(name+'-*.'+extension)):
                        details=json.loads(subprocess.check_output(['ffprobe','-v','error','-show_packets','-select_streams','a','-of','json',str(file)]));durations=[float(p.get('duration_time',(1024 if extension=='aac' else 1152)/48000)) for p in details['packets']];files.append((file,max(1,round(sum(durations)*1000))))
                for sequence,(file,duration) in enumerate(files):
                    data=file.read_bytes();extra={'X-Hls-Duration-Ms':str(duration)}
                    if init:extra['X-Hls-Initialization']='1'
                    produce('PUT',rendition+f'/segments/{sequence}',g,r,mime,data,extra);objects.append((f'{r}-{sequence}.{extension}',data,mime));references.append({'sequence':sequence,'duration_ms':duration})
                description={'expected_revision':0,'segments':references,'end':True}
                if init:description['initialization']=1
                produce('PUT',rendition+'/publication',g,r,body=json.dumps(description).encode())
                produce('PUT',path+'/master',g,body=json.dumps({'expected_revision':0,'renditions':['audio']}).encode())
                preserved=[]
                for file,data,ctype in objects:
                    object_path=f'/hls/{name}/audio/{file}';status,headers,body=request(public,'GET',object_path);assert status==200 and body==data;assert headers['content-type']==ctype;assert headers['access-control-allow-origin']=='https://player.example';head,head_headers,body=request(public,'HEAD',object_path);assert head==200 and not body and int(head_headers['content-length'])==len(data)
                    if options.http_semantics:
                        checks = [('head', ['-I'], 200, b''), ('closed', ['-H', 'Range: bytes=0-99'], 206, data[:100]), ('suffix', ['-H', 'Range: bytes=-100'], 206, data[-100:]), ('not-modified', ['-H', 'If-None-Match: '+headers['etag']], 304, b''), ('unsatisfiable', ['-H', 'Range: bytes=999999-'], 416, b'')]
                        for label, extra, expected_status, expected_body in checks:
                            stem = out/(name+'-'+file+'-'+label)
                            command = ['curl', '--silent', '--show-error', '--max-time', '5', '--dump-header', str(stem)+'.headers', '--output', str(stem)+'.body', '--write-out', '%{http_code}', *extra, f'http://127.0.0.1:{public}'+object_path]
                            result = subprocess.run(command, capture_output=True, text=True, timeout=7)
                            assert result.returncode == 0 and int(result.stdout) == expected_status, (command, result.stdout, result.stderr)
                            body_file = pathlib.Path(str(stem)+'.body');captured = body_file.read_bytes() if body_file.exists() else b''
                            if label != 'head': assert captured == expected_body
                            else: pathlib.Path(str(stem)+'.body').unlink()
                            capture_headers = pathlib.Path(str(stem)+'.headers').read_text().lower()
                            assert 'etag: '+headers['etag'] in capture_headers and 'cache-control: public, max-age=31536000, immutable' in capture_headers
                            assert 'access-control-allow-origin: https://player.example' in capture_headers
                            if expected_status == 206: assert 'content-range: bytes ' in capture_headers and 'content-length: 100' in capture_headers
                            if expected_status == 304: assert 'content-length:' not in capture_headers
                            if expected_status == 416: assert f'content-range: bytes */{len(data)}' in capture_headers
                    preserved.append({'object':file,'bytes':len(data),'sha256':hashlib.sha256(data).hexdigest(),'exact_byte_get':True,'head':True,'curl_http_semantics':options.http_semantics})
                url=f'http://127.0.0.1:{public}/hls/{name}/master.m3u8';command=['ffmpeg','-hide_banner','-loglevel','error',*([] if options.http_semantics else ['-seekable','0','-http_seekable','0']),'-http_persistent','0','-i',url,'-progress','pipe:1','-nostats','-f','null','-'];decoded=subprocess.run(command,capture_output=True,text=True,timeout=20)
                compatibility=None
                if decoded.returncode and ('extension' in decoded.stderr.lower() or 'allowed_extensions' in decoded.stderr):
                    compatibility='requires FFmpeg allowed_extensions=ALL';command[command.index('-i'):command.index('-i')]=['-allowed_extensions','ALL'];decoded=subprocess.run(command,capture_output=True,text=True,timeout=20)
                (out/(name+'-decode.log')).write_text(decoded.stderr+decoded.stdout);assert decoded.returncode==0,(name,decoded.stderr)
                clocks=[int(v) for v in re.findall(r'^out_time_us=(\d+)$',decoded.stdout,re.M)];assert clocks and max(clocks)>5_000_000,(name,clocks)
                status,_,data=request(admin,'GET',f'/api/hls/{name}/renditions/audio',headers={'Authorization':'Bearer '+token});assert status==200;inspection=json.loads(data)
                status,_,playlist_bytes=request(public,'GET',f'/hls/{name}/audio/index.m3u8');assert status==200;(out/(name+'.m3u8')).write_bytes(playlist_bytes)
                report['modes'].append({'mode':name,'format':format,'codec':codec,'objects':preserved,'management':inspection,'decoder':{'command':command,'exit_code':decoded.returncode,'decoded_audio_microseconds':max(clocks),'compatibility':compatibility}})
            proc.send_signal(signal.SIGTERM);report['shutdown_exit']=proc.wait(timeout=3);assert report['shutdown_exit']==0;collector.join(3);log.close()
            logs=(out/'daemon.log').read_text();assert secret not in logs and token not in logs and auth not in logs
            report['result']='passed';(out/'report.json').write_text(json.dumps(report,indent=2)+'\n');print(json.dumps({'result':'passed','modes':len(report['modes']),'objects':sum(len(m['objects']) for m in report['modes']),'evidence':str(out/'report.json')}))
        finally:
            if proc.poll() is None:proc.terminate();proc.wait(timeout=3)
            collector.join(3)
            if not log.closed:log.close()
if __name__=='__main__':main()
