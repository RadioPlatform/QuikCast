#!/usr/bin/env python3
"""Bounded loopback real-client delivery proof; FFmpeg is an external decoder."""
import argparse, base64, hashlib, json, os, pathlib, signal, socket, subprocess, time
ROOT=pathlib.Path(__file__).resolve().parents[2]
SECRET='disposable-media-proof-only-0123456789'

def port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1',0));return sock.getsockname()[1]

def pages(data):
    result=[];offset=0
    while offset<len(data):
        if data[offset:offset+4]!=b'OggS' or len(data)-offset<27: raise ValueError('not a complete Ogg page')
        n=data[offset+26];length=27+n+sum(data[offset+27:offset+27+n])
        if length>len(data)-offset: raise ValueError('truncated page')
        result.append(data[offset:offset+length]);offset+=length
    return result

def head(sock):
    result=bytearray()
    while not result.endswith(b'\r\n\r\n'):
        block=sock.recv(1)
        if not block: raise RuntimeError("EOF before response head")
        result.extend(block)
        if len(result)>16384: raise RuntimeError('response head limit')
    return bytes(result)

def run(out):
    out.mkdir(parents=True,exist_ok=False)
    listen,admin=port(),port()
    config=out/'quikcast.toml'
    config.write_text(f'listen="127.0.0.1:{listen}"\nadmin_listen="127.0.0.1:{admin}"\nlog_filter="error"\n[limits]\nmax_connections=64\nmax_handshakes=16\nmax_listeners=32\nlisteners_per_mount=32\nsource_timeout_ms=10000\n[[mounts]]\npath="/test"\nusername="source"\nsecret="{SECRET}"\n')
    binary=ROOT/'target/debug/quikcast'
    argv=[str(binary),'--config',str(config.resolve())]
    proc=subprocess.Popen(argv,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
    report={'command':argv,'binary_sha256':hashlib.sha256(binary.read_bytes()).hexdigest(),'ffmpeg':subprocess.check_output(['ffmpeg','-version']).decode(),'cases':{}}
    source=None;listener=None
    try:
        for _ in range(100):
            if proc.poll() is not None: raise RuntimeError('server exited before readiness')
            try:
                with socket.create_connection(('127.0.0.1',listen),.2): break
            except OSError: time.sleep(.05)
        else: raise RuntimeError('server readiness timeout')
        fixtures=ROOT/'fixtures/icecast/2.4.4-media-complete'
        for name,mime,path in [('mp3','audio/mpeg',ROOT/'fixtures/icecast/2.5.0/tone.mp3'),('aac','audio/aac',fixtures/'aac.adts'),('aacp','audio/aacp',fixtures/'aacp.adts'),('vorbis','audio/ogg',fixtures/'vorbis.ogg'),('vorbis-application','application/ogg',fixtures/'vorbis-application.ogg'),('opus','audio/ogg',fixtures/'opus.ogg')]:
            audio=path.read_bytes();ogg=path.suffix=='.ogg';source=socket.create_connection(('127.0.0.1',listen),3)
            auth=base64.b64encode(('source:'+SECRET).encode()).decode()
            request=f'PUT /test HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {auth}\r\nContent-Type: {mime}\r\n\r\n'.encode()
            source.sendall(request);admission=head(source)
            if b'200' not in admission.split(b'\r\n')[0]: raise RuntimeError(admission)
            upstream=pages(audio) if ogg else None
            payload=b''.join(upstream[:-1]) if ogg else audio
            for offset in range(0,len(payload),4096):source.sendall(payload[offset:offset+4096])
            time.sleep(.15)
            listener=socket.create_connection(('127.0.0.1',listen),3)
            get=b'GET /test HTTP/1.1\r\nHost: localhost\r\n\r\n';listener.sendall(get);response=head(listener)
            if b'200' not in response.split(b'\r\n')[0]:raise RuntimeError(response)
            if ('content-type: '+mime).encode() not in response.lower():raise RuntimeError('content type mismatch')
            listener.settimeout(.3);body=bytearray()
            try:
                while len(body)<1024*1024:
                    block=listener.recv(min(16384,1024*1024-len(body)))
                    if not block:break
                    body.extend(block)
            except socket.timeout:pass
            if not body or len(body)>=1024*1024:raise RuntimeError('capture bound or empty body')
            if ogg:
                delivered=pages(body)
                if delivered[:2]!=upstream[:2] or not all(p in upstream for p in delivered):raise RuntimeError('Ogg header/page byte mismatch')
            elif bytes(body) not in audio:raise RuntimeError('opaque suffix mismatch')
            for suffix,data in [('source.request.bin',request+payload),('source.response.bin',admission),('listener.request.bin',get),('listener.response.bin',response+body),('audio',body)]: (out/(name+'.'+suffix)).write_bytes(data)
            decode=['ffmpeg','-hide_banner','-loglevel','error','-i',str(out/(name+'.audio')),'-f','null','-']
            result=subprocess.run(decode,capture_output=True,timeout=8)
            (out/(name+'.decode.log')).write_bytes(result.stderr)
            report['cases'][name]={'mime':mime,'source_asset':str(path.relative_to(ROOT)),'source_sha256':hashlib.sha256(audio).hexdigest(),'accepted_bytes':len(payload),'delivered_bytes':len(body),'external_decode_command':decode,'external_decode_exit_code':result.returncode,'byte_preservation':True,'late_join':True}
            if result.returncode:raise RuntimeError('external decoder failed: '+name)
            listener.close();listener=None;source.close();source=None;time.sleep(.1)
        report['result']='passed'
    finally:
        if listener:listener.close()
        if source:source.close()
        proc.send_signal(signal.SIGTERM)
        try:stdout,stderr=proc.communicate(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();stdout,stderr=proc.communicate();report['shutdown']='killed';raise
        (out/'server.stdout').write_bytes(stdout);(out/'server.stderr').write_bytes(stderr)
        report['server_exit_code']=proc.returncode
        report['sources']={str(p.relative_to(ROOT)):hashlib.sha256(p.read_bytes()).hexdigest() for p in list((ROOT/'src').rglob('*.rs'))+[ROOT/'Cargo.toml',ROOT/'Cargo.lock']}
        (out/'report.json').write_text(json.dumps(report,indent=2)+'\n')
        (out/'manifest.json').write_text(json.dumps({p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in out.iterdir() if p.is_file() and p.name!='manifest.json'},indent=2)+'\n')

if __name__=='__main__':
    parser=argparse.ArgumentParser();parser.add_argument('--output',type=pathlib.Path,required=True);args=parser.parse_args();run(args.output)
