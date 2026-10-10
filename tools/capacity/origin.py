#!/usr/bin/env python3
"""Two local paced MP3 origins with independently controllable availability."""
import asyncio, json, pathlib, signal, sys, time
from control import current
async def main():
    control=pathlib.Path(sys.argv[1]);out=open(sys.argv[2],'x');stop=asyncio.Event();state={'active':0,'attempts':0,'bytes':0,'errors':0,'control_errors':[],'lag_max_seconds':0}
    availability={'primary':True,'backup':True}
    tone=pathlib.Path('/fixtures/icecast/2.5.0/tone.mp3').read_bytes()
    async def handle(reader,writer,role):
        state['attempts']+=1;state['active']+=1
        try:
            await asyncio.wait_for(reader.readuntil(b'\r\n\r\n'),5)
            if not availability[role]:
                writer.write(b'HTTP/1.0 503 Unavailable\r\nContent-Length: 0\r\n\r\n');await writer.drain();return
            writer.write(b'HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n');offset=0;index=0;started=time.monotonic()
            while not stop.is_set() and availability[role]:
                scheduled=started+index*.064;await asyncio.sleep(max(0,scheduled-time.monotonic()))
                state['lag_max_seconds']=max(state['lag_max_seconds'],time.monotonic()-scheduled)
                data=bytes(tone[(offset+i)%len(tone)] for i in range(1024));offset=(offset+1024)%len(tone)
                writer.write(data);await writer.drain();state['bytes']+=len(data);index+=1
        except (OSError,asyncio.TimeoutError):state['errors']+=1
        finally:
            writer.close();state['active']-=1
    servers=[await asyncio.start_server(lambda r,w:handle(r,w,'primary'),'127.0.0.1',8100),await asyncio.start_server(lambda r,w:handle(r,w,'backup'),'127.0.0.1',8101)]
    for sig in (signal.SIGINT,signal.SIGTERM):asyncio.get_running_loop().add_signal_handler(sig,stop.set)
    control_ready=False
    try:
        while not stop.is_set():
            try:
                availability.update(await asyncio.to_thread(current));control_ready=True
            except Exception as e:
                if control_ready and len(state['control_errors'])<20:state['control_errors'].append(str(e))
            out.write(json.dumps(dict(state,availability=availability,unix_seconds=time.time()))+'\n');out.flush();state['lag_max_seconds']=0
            try:await asyncio.wait_for(stop.wait(),1)
            except asyncio.TimeoutError:pass
    finally:
        for s in servers:s.close();await s.wait_closed()
        out.close()
if __name__=='__main__':asyncio.run(main())
