#!/usr/bin/env python3
"""Live bounded publication and paced playlist/segment clients (not object hammering).
Fixture media is repeated; object sequences/publication revisions advance. This
measures HTTP/HLS lifecycle concurrency, not timestamp/decode interoperability.
"""
import asyncio, base64, hashlib, hmac, http.client, json, pathlib, re, sys, time
from urllib.parse import urljoin, urlsplit
from control import current
MODE={
 'ts-aac':('mpeg-ts','mp4a.40.2','video/mp2t','ts','hls/tone-0.ts',None),
 'packed-aac':('packed-aac','mp4a.40.2','audio/aac','aac','hls-audio/packed-aac-0.aac',None),
 'packed-mp3':('packed-mp3','mp4a.40.34','audio/mpeg','mp3','hls-audio/packed-mp3-0.mp3',None),
 'fmp4-aac':('fmp4','mp4a.40.2','audio/mp4','m4s','hls-audio/aac-0.m4s','hls-audio/aac-init.mp4'),
 'fmp4-flac':('fmp4','fLaC','audio/mp4','m4s','hls-audio/flac-0.m4s','hls-audio/flac-init.mp4')}

def producer_request(path,headers,data=b'',method='PUT'):
    conn=http.client.HTTPConnection('127.0.0.1',9090,timeout=5)
    try:
        if isinstance(data,dict): data=json.dumps(data).encode();headers=dict(headers,**{'Content-Type':'application/json'})
        conn.request(method,path,data,headers);r=conn.getresponse();raw=r.read()
        if r.status not in (200,201,204):raise RuntimeError(f'HLS producer {r.status} {path}: {raw[:128]!r}')
        return json.loads(raw) if raw else None
    finally:conn.close()

def publish(out):
    scenario=json.loads((out/'scenario.json').read_text());fmt,codec,mime,ext,media,init=MODE[scenario['hls']]
    media=(pathlib.Path('/fixtures')/media).read_bytes();streams=[]
    log=(out/'hls-publisher.jsonl').open('x');started=time.monotonic();seq=0;errors=[]
    try:
        for i in range(scenario['hls_streams']):
            base=f'/internal/v1/hls/streams/live{i}';auth='Basic '+base64.b64encode(b'hls:disposable-capacity-hls-credential').decode()
            h={'Authorization':auth};g=producer_request(base,h)['generation'];h['X-Hls-Generation']=g
            rend=base+'/renditions/audio';r=producer_request(rend,h,{'format':fmt,'target_duration':3,'window_segments':6,'bandwidth':512000,'codecs':codec})['generation'];h['X-Hls-Rendition-Generation']=r
            obj=dict(h,**{'Content-Type':mime,'X-Hls-Duration-Ms':'2000'})
            if init:
                producer_request(rend+'/initializations/1',dict(h,**{'Content-Type':mime}),(pathlib.Path('/fixtures')/init).read_bytes());obj['X-Hls-Initialization']='1'
            streams.append((base,rend,h,obj,0))
        while not current()['hls_stop']:
            next_streams=[]
            for base,rend,h,obj,revision in streams:
                producer_request(rend+f'/segments/{seq}',obj,media)
                if seq<5:
                    next_streams.append((base,rend,h,obj,revision));continue
                refs=[{'sequence':s,'duration_ms':2000} for s in range(max(0,seq-5),seq+1)]
                data={'expected_revision':revision,'segments':refs,'end':False}
                if init:data['initialization']=1
                rev=producer_request(rend+'/publication',h,data)['revision']
                if seq==5:producer_request(base+'/master',h,{'expected_revision':0,'renditions':['audio']})
                next_streams.append((base,rend,h,obj,rev))
            streams=next_streams
            log.write(json.dumps({'unix_seconds':time.time(),'sequence':seq,'streams':len(streams),'bytes':len(media),'errors':errors})+'\n');log.flush();seq+=1
            time.sleep(max(0,started+max(0,seq-5)*2-time.monotonic()))
    except Exception as e:
        errors.append(str(e));raise
    finally:
        for base,_,h,_,_ in streams:
            try:producer_request(base,h,method='DELETE')
            except Exception as e:errors.append(str(e))
        log.write(json.dumps({'unix_seconds':time.time(),'final':True,'errors':errors})+'\n');log.close()

async def request(path,headers=None):
    reader,writer=await asyncio.wait_for(asyncio.open_connection('127.0.0.1',8000),5)
    try:
        raw=f'GET {path} HTTP/1.0\r\nHost: capacity\r\nUser-Agent: quikcast-capacity\r\n'+''.join(f'{k}: {v}\r\n' for k,v in (headers or {}).items())+'\r\n'
        writer.write(raw.encode());await writer.drain();head=await asyncio.wait_for(reader.readuntil(b'\r\n\r\n'),5)
        status=int(head.split()[1]);fields={}
        for line in head.decode().split('\r\n')[1:]:
            if ':' in line:k,v=line.split(':',1);fields[k.lower()]=v.strip()
        data=await asyncio.wait_for(reader.read(2097153),5)
        # HTTP/1.0 finite objects may arrive in more than one socket read.
        chunks=[data];size=len(data)
        while data:
            data=await asyncio.wait_for(reader.read(65536),5);size+=len(data)
            if size>2097152:raise RuntimeError('HLS response bound')
            chunks.append(data)
        return status,fields,b''.join(chunks)
    finally:
        writer.close()
        try:await asyncio.wait_for(writer.wait_closed(),1)
        except (OSError,asyncio.TimeoutError):pass

async def clients(out):
    scenario=json.loads((out/'scenario.json').read_text())
    _,_,_,_,media,init=MODE[scenario['hls']]
    expected_media=(pathlib.Path('/fixtures')/media).read_bytes();expected_init=(pathlib.Path('/fixtures')/init).read_bytes() if init else None
    metrics={'active':0,'errors':0,'error_details':[],'bytes':0,'playlists':0,'segments':0,'statuses':{},'lag_max_seconds':0,'poll_phasing':'deterministic stagger' if scenario.get('hls_phased') else 'ramp cohorts'};tasks=[]
    async def client(index,retired):
        metrics['active']+=1;etag=None;seen=set();objects={};counter=0
        stream=f'/hls/live{index%scenario["hls_streams"]}';path=stream+'/audio/index.m3u8'
        def signed(path):
            if not scenario['signed'] or stream!='/hls/live0':return path
            expiry=int(time.time())+60;key=(out/'key').read_bytes();sig=base64.urlsafe_b64encode(hmac.new(key,f'{stream}\n{expiry}'.encode(),hashlib.sha256).digest()).decode().rstrip('=')
            return path+f'?expires={expiry}&sig={sig}'
        try:
            # Separate ordinary phased polling from the retained synchronized
            # cohort stress case. Deterministic offset; no failed-client retries.
            if scenario.get('hls_phased'):await asyncio.sleep((index*0.6180339887498949)%1)
            while not retired.is_set():
                start=time.monotonic();metrics['playlists']+=1
                status,h,data=await request(signed(path),{'If-None-Match':etag} if etag else {})
                metrics['statuses'][str(status)]=metrics['statuses'].get(str(status),0)+1;metrics['bytes']+=len(data)
                if status==200:
                    etag=h.get('etag');body=data.decode();uris=re.findall(r'URI="([^"]+)"',body)+[line for line in body.splitlines() if line and not line.startswith('#')]
                    for uri in uris:
                        identity=uri.split('?')[0]
                        if identity in seen:continue
                        # Signed children are used exactly as emitted by the server.
                        child=urlsplit(urljoin('http://capacity'+path,uri));childpath=child.path+('?' + child.query if child.query else '')
                        code,oh,payload=await request(childpath);metrics['segments']+=1;metrics['statuses'][str(code)]=metrics['statuses'].get(str(code),0)+1;metrics['bytes']+=len(payload)
                        if code!=200:raise RuntimeError(f'object {code}')
                        expected_payload=expected_init if '-init-' in child.path else expected_media
                        if payload!=expected_payload:raise RuntimeError('HLS object bytes mismatch')
                        seen.add(identity);objects[identity]=(childpath,oh.get('etag'),len(payload));counter+=1
                        if counter%10==0:
                            for headers,expected in [({'Range':'bytes=0-99'},206),({'If-None-Match':oh.get('etag','')},304),({'Range':f'bytes={len(payload)+1}-'},416)]:
                                c,_,b=await request(childpath,headers);metrics['statuses'][str(c)]=metrics['statuses'].get(str(c),0)+1;metrics['bytes']+=len(b)
                                if c!=expected:raise RuntimeError(f'HTTP semantics {c} expected {expected}')
                                if c==206 and b!=payload[:100]:raise RuntimeError('Range payload mismatch')
                                if c==304 and b:raise RuntimeError('304 contained body')
                    # Bound per-client history independently of run duration.
                    keep=set(u.split('?')[0] for u in uris);seen.intersection_update(keep);objects={k:v for k,v in objects.items() if k in keep}
                elif status!=304:raise RuntimeError(f'playlist {status}')
                scheduled=start+1;await asyncio.sleep(max(0,scheduled-time.monotonic()));metrics['lag_max_seconds']=max(metrics['lag_max_seconds'],time.monotonic()-scheduled)
        except asyncio.CancelledError:raise
        except Exception as e:
            metrics['errors']+=1
            if len(metrics['error_details'])<20:metrics['error_details'].append({'client':index,'error':str(e),'unix_seconds':time.time()})
        finally:metrics['active']-=1
    with (out/'hls-clients.jsonl').open('x') as log:
        while True:
            control=current();target=control['hls_target']
            while len(tasks)>target:
                t,retired=tasks.pop();retired.set();t.cancel()
                done,_=await asyncio.wait([t],timeout=2)
                if not done:
                    t.cancel();done,_=await asyncio.wait([t],timeout=2)
                    if not done:raise RuntimeError('HLS client failed to stop')
                await asyncio.gather(t,return_exceptions=True)
            for _ in range(min(25,target-len(tasks))):
                retired=asyncio.Event();tasks.append((asyncio.create_task(client(len(tasks),retired)),retired))
            log.write(json.dumps(dict(metrics,unix_seconds=time.time(),phase=control['phase'],requested=target))+'\n');log.flush();metrics['lag_max_seconds']=0
            await asyncio.sleep(1)
if __name__=='__main__':
    out=pathlib.Path(sys.argv[2])
    if sys.argv[1]=='publish':publish(out)
    else:asyncio.run(clients(out))
