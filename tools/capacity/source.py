#!/usr/bin/env python3
"""Separate deterministic paced real-media producers. Failures remain evidence."""
import asyncio, base64, json, pathlib, signal, sys, time
SECRET = 'disposable-capacity-source-credential'
AUTH = base64.b64encode(('source:'+SECRET).encode()).decode()
CODECS = {
    'mp3': ('/fixtures/icecast/2.5.0/tone.mp3', 'audio/mpeg', 'mp3'),
    'aac': ('/fixtures/icecast/2.4.4-media-complete/aac.adts', 'audio/aac', 'adts'),
    'vorbis': ('/fixtures/icecast/2.4.4-media-complete/vorbis.ogg', 'application/ogg', 'ogg'),
    'opus': ('/fixtures/icecast/2.4.4-media-complete/opus.ogg', 'application/ogg', 'ogg'),
    'flac': ('/fixtures/flac/ffmpeg-native.flac', 'audio/flac', 'flac'),
    'ogg-flac': ('/fixtures/ogg-flac/ffmpeg.ogg', 'application/ogg', 'ogg'),
}

async def feed(mount, codec, kbps, state, stop):
    fixture, mime, fmt = CODECS[codec]
    writer = proc = None; admitted=False
    try:
        reader, writer = await asyncio.wait_for(asyncio.open_connection('127.0.0.1',8000),10)
        writer.write(f'PUT {mount} HTTP/1.0\r\nAuthorization: Basic {AUTH}\r\nContent-Type: {mime}\r\n\r\n'.encode())
        await writer.drain()
        header = await asyncio.wait_for(reader.readuntil(b'\r\n\r\n'),10)
        if b' 200 ' not in header.split(b'\r\n')[0]:
            raise RuntimeError(header[:128].decode(errors='replace'))
        state['connected'] += 1; admitted=True
        if codec in ('mp3','aac'):
            # Repeating frame fixtures at a known nominal rate; exact bytes are
            # independently checked by MP3 readers, including late joiners.
            data=pathlib.Path(fixture).read_bytes(); offset=0; size=1024
            # Pacing comes from the frozen fixture probe (MP3 baseline: 128).
            interval=size*8/(kbps*1000); start=time.monotonic(); index=0
            while not stop.is_set():
                scheduled=start+index*interval
                await asyncio.sleep(max(0,scheduled-time.monotonic()))
                lag=time.monotonic()-scheduled
                state['schedule_lag_max_seconds']=max(state['schedule_lag_max_seconds'],lag)
                if lag>1:raise RuntimeError('source generator scheduling interruption; refusing catch-up burst')
                chunk=bytes(data[(offset+i)%len(data)] for i in range(size))
                writer.write(chunk); await asyncio.wait_for(writer.drain(),5)
                state['bytes']+=len(chunk); offset=(offset+size)%len(data); index+=1
        else:
            # FFmpeg creates valid growing granule/sample timelines. Native FLAC
            # is reencoded so one header precedes continuous frames.
            argv=['ffmpeg','-nostdin','-hide_banner','-loglevel','error','-re','-stream_loop','-1','-i',fixture,
                  '-c:a','flac' if codec in ('flac','ogg-flac') else 'copy','-flush_packets','1','-f',fmt,'pipe:1']
            state['commands'].append(argv)
            proc=await asyncio.create_subprocess_exec(*argv,stdout=asyncio.subprocess.PIPE)
            while not stop.is_set():
                chunk=await asyncio.wait_for(proc.stdout.read(4096),10)
                if not chunk: raise RuntimeError(f'encoder EOF: {await proc.wait()}')
                writer.write(chunk); await asyncio.wait_for(writer.drain(),5); state['bytes']+=len(chunk)
    except asyncio.CancelledError:
        raise
    except Exception as e:
        state['errors'].append({'mount':mount,'error':str(e),'unix_seconds':time.time()})
    finally:
        if admitted: state['connected']-=1
        if writer:
            writer.close()
            try: await writer.wait_closed()
            except OSError: pass
        if proc and proc.returncode is None:
            proc.terminate()
            try: await asyncio.wait_for(proc.wait(),5)
            except asyncio.TimeoutError: proc.kill(); await proc.wait()

async def main():
    scenario=json.loads(pathlib.Path(sys.argv[1]).read_text())
    state={'connected':0,'bytes':0,'errors':[],'schedule_lag_max_seconds':0,'commands':[]}
    stop=asyncio.Event(); loop=asyncio.get_running_loop()
    for sig in (signal.SIGTERM,signal.SIGINT): loop.add_signal_handler(sig,stop.set)
    tasks=[asyncio.create_task(feed(m,scenario['codec'],scenario['source_kbps'],state,stop)) for m in scenario['direct_mounts']]
    with open(sys.argv[2],'x') as out:
        try:
            while not stop.is_set():
                out.write(json.dumps(dict(state,unix_seconds=time.time()))+'\n'); out.flush()
                state['schedule_lag_max_seconds']=0
                try: await asyncio.wait_for(stop.wait(),1)
                except asyncio.TimeoutError: pass
        finally:
            stop.set()
            for t in tasks: t.cancel()
            await asyncio.gather(*tasks,return_exceptions=True)
            out.write(json.dumps(dict(state,unix_seconds=time.time(),final=True))+'\n')
    if state['errors']: raise RuntimeError('source errors; see source.jsonl')
if __name__=='__main__': asyncio.run(main())
