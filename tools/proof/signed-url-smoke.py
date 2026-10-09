#!/usr/bin/env python3
"""Local real-daemon signed continuous/HLS playback and SIGHUP proof; no token output."""
import argparse, base64, hashlib, hmac, http.client, json, pathlib, signal, socket, subprocess, tempfile, threading, time
ROOT = pathlib.Path(__file__).resolve().parents[2]

def query(key, identity, expiry):
    sig = base64.urlsafe_b64encode(hmac.new(key, f'{identity}\n{expiry}'.encode(), hashlib.sha256).digest()).decode().rstrip('=')
    return f'expires={expiry}&sig={sig}'

def port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]

def head(s):
    data = b''
    while not data.endswith(b'\r\n\r\n'):
        byte = s.recv(1)
        if not byte: raise RuntimeError('early EOF')
        data += byte
        if len(data) > 16384: raise RuntimeError('large response')
    return int(data.split()[1])

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--output', type=pathlib.Path, default=ROOT/'evidence/signed-listener-urls/proof.json')
    args = parser.parse_args()
    public, admin = port(), port()
    binary = ROOT/'target/debug/quikcast'
    # Public development keys only, discarded after the local proof.
    key = b'0123456789abcdef0123456789abcdef'
    rotated = b'rotated-signing-key-0123456789abcdef'
    machine = 'source-machine-secret-0123456789abcdef'
    producer = 'hls-machine-secret-0123456789abcdef'
    token = 'management-machine-token-0123456789abcdef'
    report = {'date_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest()}
    logs, signatures = [], []
    def signed(identity, ttl=60, signing_key=key):
        q = query(signing_key, identity, int(time.time()) + ttl)
        signatures.append(q.split('sig=')[1])
        return q
    def request(endpoint, method, path, headers=None, body=b''):
        conn = http.client.HTTPConnection('127.0.0.1', endpoint, timeout=3)
        try:
            conn.request(method, path, body=body, headers=headers or {})
            reply = conn.getresponse()
            return reply.status, dict(reply.getheaders()), reply.read()
        finally: conn.close()
    def wait(check):
        end = time.monotonic()+5
        while time.monotonic()<end:
            try:
                result = check()
                if result: return result
            except (OSError, http.client.HTTPException): pass
            time.sleep(.03)
        raise RuntimeError('condition timed out')
    with tempfile.TemporaryDirectory(prefix='quikcast-signed-proof-') as folder:
        temp = pathlib.Path(folder)
        (temp/'key').write_bytes(key)
        config = f"listen='127.0.0.1:{public}'\nadmin_listen='127.0.0.1:{admin}'\nlog_filter='quikcast=trace,hyper=trace'\n[management]\ntoken='{token}'\n[hls]\nsecret='{producer}'\n[hls.listener_auth.\"/hls/private\"]\ntype='signed_url'\nsecret_file='key'\nmax_ttl_seconds=100\n[[mounts]]\npath='/private-radio'\nsecret='{machine}'\n[mounts.listener_auth]\ntype='signed_url'\nsecret_file='key'\nmax_ttl_seconds=100\n"
        (temp/'quikcast.toml').write_text(config)
        proc = subprocess.Popen([str(binary),'--config',str(temp/'quikcast.toml')], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        collector = threading.Thread(target=lambda: logs.extend(proc.stdout), daemon=True)
        collector.start()
        source = listener = None
        try:
            wait(lambda: request(admin,'GET','/health/ready')[0]==200)
            basic = base64.b64encode(f'source:{machine}'.encode()).decode()
            source = socket.create_connection(('127.0.0.1',public),timeout=3)
            source.sendall(f'PUT /private-radio HTTP/1.0\r\nAuthorization: Basic {basic}\r\nContent-Type: audio/mpeg\r\n\r\n'.encode())
            assert head(source)==200
            q = signed('/private-radio',2)
            listener = socket.create_connection(('127.0.0.1',public),timeout=3)
            listener.sendall(f'GET /private-radio?{q} HTTP/1.0\r\n\r\n'.encode())
            assert head(listener)==200
            audio = (ROOT/'fixtures/icecast/2.5.0/tone.mp3').read_bytes()[:4096]
            def flow():
                source.sendall(audio)
                data = b''
                while len(data)<len(audio): data += listener.recv(len(audio)-len(data))
                assert data==audio
                return len(data)
            first = flow()
            assert request(public,'GET','/private-radio')[0]==403
            while int(time.time())<=int(q.split('&')[0].split('=')[1]): time.sleep(.05)
            after_expiry = flow()
            assert request(public,'HEAD',f'/private-radio?{q}')[0]==403
            auth = {'Authorization':f'Bearer {token}'}
            old = signed('/private-radio')
            (temp/'key').write_bytes(rotated)
            proc.send_signal(signal.SIGHUP)
            wait(lambda: json.loads(request(admin,'GET','/api/server',auth)[2])['config_generation']==2)
            assert request(public,'HEAD',f'/private-radio?{old}')[0]==403
            new = signed('/private-radio',signing_key=rotated)
            assert request(public,'HEAD',f'/private-radio?{new}')[0]==200
            after_rotation = flow()
            (temp/'key').write_bytes(b'')
            proc.send_signal(signal.SIGHUP)
            wait(lambda: b'config_reload_failures_total 1\n' in request(admin,'GET','/metrics')[2])
            assert request(public,'HEAD',f'/private-radio?{new}')[0]==200
            report['continuous'] = {'before_expiry_bytes':first,'after_expiry_bytes':after_expiry,'after_rotation_bytes':after_rotation,'missing_and_expired_status':403,'rotation_new_key_status':200,'rotation_old_key_status':403,'failed_reload_preserved_key':True}
            hls_auth = {'Authorization':'Basic '+base64.b64encode(f'hls:{producer}'.encode()).decode(),'Content-Type':'application/json'}
            base = '/internal/v1/hls/streams/private'
            status,_,body = request(admin,'PUT',base,hls_auth)
            assert status==201
            g = json.loads(body)['generation']
            hls_auth['X-Hls-Generation']=g
            status,_,body = request(admin,'PUT',base+'/renditions/audio',hls_auth,json.dumps({'target_duration':3,'window_segments':3,'bandwidth':96000,'codecs':'mp4a.40.2','format':'fmp4'}).encode())
            assert status==201
            r = json.loads(body)['generation']
            hls_auth['X-Hls-Rendition-Generation']=r
            init = (ROOT/'fixtures/hls-audio/aac-init.mp4').read_bytes()
            media = (ROOT/'fixtures/hls-audio/aac-0.m4s').read_bytes()
            obj_auth = dict(hls_auth, **{'Content-Type':'audio/mp4'})
            assert request(admin,'PUT',base+'/renditions/audio/initializations/1',obj_auth,init)[0]==201
            obj_auth.update({'X-Hls-Duration-Ms':'2000','X-Hls-Initialization':'1'})
            assert request(admin,'PUT',base+'/renditions/audio/segments/0',obj_auth,media)[0]==201
            publication = {'expected_revision':0,'initialization':1,'segments':[{'sequence':0,'duration_ms':2000}],'end':True}
            assert request(admin,'PUT',base+'/renditions/audio/publication',hls_auth,json.dumps(publication).encode())[0]==200
            assert request(admin,'PUT',base+'/master',hls_auth,json.dumps({'expected_revision':0,'renditions':['audio']}).encode())[0]==200
            hq = signed('/hls/private',2,rotated)
            playlist = '/hls/private/audio/index.m3u8'
            status,headers,body = request(public,'GET',f'{playlist}?{hq}&unrelated=discard')
            assert status==200 and hq.encode() in body and b'unrelated' not in body
            assert f'URI="{r}-init-1.mp4?{hq}"'.encode() in body
            master = request(public,'GET',f'/hls/private/master.m3u8?{hq}')[2]
            assert f'audio/index.m3u8?{hq}'.encode() in master
            segment = f'/hls/private/audio/{r}-0.m4s'
            status,headers,body = request(public,'GET',f'{segment}?{hq}')
            assert status==200 and body==media
            assert request(public,'GET',f'/hls/private/audio/{r}-init-1.mp4?{hq}')[2]==init
            assert request(public,'GET',f'{segment}?{hq}',{'Range':'bytes=0-9'})[0]==206
            assert request(public,'GET',f'{segment}?{hq}',{'If-None-Match':headers['etag']})[0]==304
            assert request(public,'GET',segment,{'If-None-Match':headers['etag'],'Range':'bytes=0-9'})[0]==403
            while int(time.time())<=int(hq.split('&')[0].split('=')[1]): time.sleep(.05)
            assert request(public,'GET',f'{segment}?{hq}')[0]==403
            info = request(admin,'GET','/api/server',auth)[2]
            assert key not in info and rotated not in info and b'secret_file' not in info
            report['hls'] = {'format':'fmp4-aac','media_bytes':len(media),'init_bytes':len(init),'master_and_map_query_propagation':True,'range_status':206,'conditional_status':304,'unsigned_conditional_status':403,'expired_child_status':403,'protected_cache_control':headers['cache-control']}
        finally:
            if listener: listener.close()
            if source: source.close()
            proc.send_signal(signal.SIGTERM)
            proc.wait(timeout=10)
            collector.join(timeout=3)
        joined = ''.join(logs)
        assert all(sig not in joined for sig in signatures)
        assert key.decode() not in joined and rotated.decode() not in joined
        assert proc.returncode==0, 'daemon failed'
        report['logging'] = {'query_tokens_absent_at_trace_level':True,'captured_lines':len(logs),'secret_contents_absent':True}
        report['daemon_exit']=proc.returncode
    args.output.parent.mkdir(parents=True,exist_ok=True)
    args.output.write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps(report,indent=2))

if __name__=='__main__': main()
