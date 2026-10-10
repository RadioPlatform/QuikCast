#!/usr/bin/env python3
"""Bounded nonreading clients alongside normal readers, without server tuning."""
import argparse,json,pathlib,socket,time
p=argparse.ArgumentParser();p.add_argument('output',type=pathlib.Path);p.add_argument('--count',type=int,default=8);p.add_argument('--seconds',type=int,default=480);a=p.parse_args()
if not 1<=a.count<=16 or not 1<=a.seconds<=900:p.error('bounded slow-client scenario required')
sockets=[];result={'count':a.count,'seconds':a.seconds,'started_unix':time.time(),'admitted':0,'eof_after_hold':0,'still_open_after_hold':0,'errors':[],'receive_buffer_bytes':[],'post_hold_receive_buffer_bytes':[]}
try:
    for _ in range(a.count):
        s=socket.socket();s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,1024);s.settimeout(5);s.connect(('127.0.0.1',8000));s.sendall(b'GET /m0 HTTP/1.0\r\nHost: capacity\r\nUser-Agent: quikcast-capacity\r\n\r\n');raw=b''
        while not raw.endswith(b'\r\n\r\n'):
            b=s.recv(1)
            if not b:raise RuntimeError('header EOF')
            raw+=b
            if len(raw)>16384:raise RuntimeError('header size')
        if b' 200 ' not in raw.split(b'\r\n')[0]:raise RuntimeError(raw[:128])
        sockets.append(s);result['admitted']+=1;result['receive_buffer_bytes'].append(s.getsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF))
    time.sleep(a.seconds)
    # Drain only after the pathological hold, to observe already queued FIN/RST.
    for s in sockets:
        # Enlarge only the observer's post-hold window so queued data cannot
        # hide an already sent FIN. The pathological hold uses the tiny window.
        s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,1048576)
        result['post_hold_receive_buffer_bytes'].append(s.getsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF))
        deadline=time.monotonic()+3;eof=False;s.settimeout(.5)
        while time.monotonic()<deadline:
            try:
                if not s.recv(65536):eof=True;break
            except ConnectionResetError:eof=True;break
            except socket.timeout:break
        result['eof_after_hold' if eof else 'still_open_after_hold']+=1
except Exception as e:result['errors'].append(str(e))
finally:
    for s in sockets:s.close()
    result['ended_unix']=time.time();(a.output/'slow-clients.json').write_text(json.dumps(result,indent=2)+'\n')
