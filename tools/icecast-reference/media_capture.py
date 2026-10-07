#!/usr/bin/env python3
"""Bounded audio/container reference captures; external encoders only."""
import argparse
import hashlib
import json
import pathlib
import platform
import socket
import subprocess
import time

import capture

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def pages(data):
    result = []
    position = 0
    while position < len(data):
        if data[position:position + 4] != b'OggS' or position + 27 > len(data):
            raise ValueError('invalid Ogg fixture')
        count = data[position + 26]
        end = position + 27 + count
        size = 27 + count + sum(data[position + 27:end])
        if position + size > len(data):
            raise ValueError('truncated Ogg fixture')
        result.append(data[position:position + size])
        position += size
    return result


def run(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    image = 'quikcast-reference:' + args.release
    provenance = {'release': args.release, 'suite': 'media', 'started_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
                  'image': json.loads(capture.command(['docker','image','inspect',image]))[0],
                  'host': platform.platform(), 'python': platform.python_version(),
                  'ffmpeg_version': capture.command(['ffmpeg','-version']), 'commands': []}
    (out / 'icecast.xml').write_bytes((HERE / 'icecast.xml').read_bytes())
    (out / 'harness.py').write_bytes(pathlib.Path(__file__).read_bytes())
    (out / 'shared-harness.py').write_bytes((HERE / 'capture.py').read_bytes())
    media = [('aac','audio/aac','aac','adts'), ('aacp','audio/aacp','aac','adts'),
             ('vorbis','audio/ogg','libvorbis','ogg'), ('vorbis-application','application/ogg','libvorbis','ogg'),
             ('opus','audio/ogg','libopus','ogg')]
    for name, mime, codec, mux in media:
        argv=['ffmpeg','-hide_banner','-loglevel','error','-f','lavfi','-i','sine=frequency=440:sample_rate=48000',
              '-t','30','-ac','2','-c:a',codec,'-b:a','96k','-f',mux,str(out/(name+'.'+mux))]
        provenance['commands'].append(argv)
        if codec == 'libvorbis':
            encoder_image = 'quikcast-proof:milestone-4'
            provenance['vorbis_encoder_image'] = json.loads(capture.command(['docker','image','inspect',encoder_image]))[0]
            provenance['vorbis_encoder_version'] = capture.command(['docker','run','--rm','--network=none','--entrypoint','ffmpeg',encoder_image,'-version'])
            argv = ['docker','run','--rm','--network=none','--read-only','--cap-drop=ALL','--security-opt=no-new-privileges','--memory=256m','--pids-limit=32','--entrypoint','ffmpeg',encoder_image] + argv[1:-1] + ['-fs','1048576','pipe:1']
            provenance['commands'][-1] = argv
            encoded = subprocess.check_output(argv,stderr=subprocess.PIPE,timeout=30)
            if len(encoded) > 1024 * 1024: raise RuntimeError('encoder output ceiling')
            (out/(name+'.'+mux)).write_bytes(encoded)
        else:
            capture.command(argv)
    container = harness = source = None
    try:
        argv=['docker','run','--detach','--rm','--read-only','--cap-drop=ALL','--security-opt=no-new-privileges',
              '--memory=128m','--pids-limit=64','--tmpfs','/tmp:rw,noexec,nosuid,size=16m','--publish','127.0.0.1::8000',image]
        provenance['commands'].append(argv)
        container=capture.command(argv).strip()
        provenance['container_id']=container
        port=int(capture.command(['docker','port',container,'8000/tcp']).strip().rsplit(':',1)[1])
        provenance['host_port']=port
        for _ in range(30):
            try:
                with socket.create_connection(('127.0.0.1',port), timeout=0.2): break
            except OSError: time.sleep(0.1)
        else: raise RuntimeError('reference readiness timeout')
        provenance['binary_version']=capture.command(['docker','exec',container,'cat','/sources/binary-version.txt'])
        (out/'packages.txt').write_text(capture.command(['docker','exec',container,'cat','/sources/packages.txt']))
        capture.RUN_START=time.monotonic()
        harness=capture.Harness(port,out,b'')
        for name,mime,codec,mux in media:
            audio=(out/(name+'.'+mux)).read_bytes()
            if len(audio)>1024*1024: raise RuntimeError('test asset ceiling')
            path='/'+name+'.'+('aac' if mux=='adts' else 'ogg')
            source=harness.wire(name+'-source')
            source.send(capture.header_bytes('PUT',path,extra={'Content-Type':mime}))
            source.read(0.2)
            source.event('before_first_audio')
            # Send a complete encoded stream but keep source TCP open during observations.
            for chunk in (audio[i:i+4096] for i in range(0,len(audio),4096)):
                source.send(chunk)
            source.read(0.2)
            harness.record(name+'-source',source.received)
            for icy in [False,True]:
                case=name+('-icy' if icy else '-plain')
                raw=harness.get(case,path,icy=icy,seconds=1.5,target=200000)
                body=raw.partition(b'\r\n\r\n')[2]
                interval = int(harness.results[case]['headers'].get('icy-metaint', '0'))
                if interval:
                    decoded_audio = bytearray()
                    position = 0
                    while position < len(body):
                        end = min(position + interval, len(body))
                        decoded_audio.extend(body[position:end]); position = end
                        if position < len(body): position += 1 + body[position] * 16
                    body = bytes(decoded_audio)
                if body:
                    (out/(case+'.audio')).write_bytes(body)
                    decoded=subprocess.run(['ffmpeg','-hide_banner','-loglevel','error','-i',str(out/(case+'.audio')),
                                            '-f','null','-'],capture_output=True,timeout=5)
                    (out/(case+'-decode.log')).write_bytes(decoded.stderr)
                    harness.results[case]['external_decode_exit_code']=decoded.returncode
                harness.results[case]['source_mime']=mime
                harness.results[case]['audio_matches_fixture']=None
                if mux=='ogg' and body.startswith(b'OggS'):
                    upstream=pages(audio)
                    try:
                        delivered=pages(body)
                        harness.results[case]['ogg_pages']=len(delivered)
                        harness.results[case]['all_pages_match_source']=all(page in upstream for page in delivered)
                    except ValueError:
                        harness.results[case]['partial_ogg_capture']=True
            harness.get(name+'-metadata',path='/admin/metadata?mount='+path+'&mode=updinfo&song=Updated',auth=capture.AUTH,seconds=0.3)
            source.close();source=None
        provenance['result']='captured'
    finally:
        if source: source.close()
        if harness: harness.save()
        if container:
            try:
                (out/'server.log').write_bytes(subprocess.check_output(['docker','logs',container],timeout=5))
                (out/'icecast-error.log').write_bytes(subprocess.check_output(['docker','exec',container,'cat','/tmp/error.log'],timeout=5))
            finally:
                capture.command(['docker','stop','--timeout','3',container],timeout=10)
        provenance['finished_utc']=time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime())
        provenance['media_sha256']={p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in out.iterdir() if p.suffix in ['.ogg','.adts']}
        (out/'provenance.json').write_text(json.dumps(provenance,indent=2)+'\n')
        (out/'manifest.json').write_text(json.dumps({p.name:{'bytes':p.stat().st_size,'sha256':hashlib.sha256(p.read_bytes()).hexdigest()} for p in out.iterdir() if p.is_file() and p.name!='manifest.json'},indent=2)+'\n')


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--release',choices=['2.4.4','2.5.0'],required=True)
    parser.add_argument('--output',type=pathlib.Path,required=True)
    run(parser.parse_args())
