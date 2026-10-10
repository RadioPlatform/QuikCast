import socket, subprocess, tempfile, pathlib, time, json, http.client
root = pathlib.Path('/Users/joey/Herd/quikcast')
def port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0)); return s.getsockname()[1]
def req(p, method, path, payload=None):
    c=http.client.HTTPConnection('127.0.0.1',p,timeout=2)
    try:
        body=json.dumps(payload) if payload is not None else None
        c.request(method,path,body,{'X-Quikcast-UI':'1','Content-Type':'application/json'})
        r=c.getresponse(); data=r.read(); return {'status':r.status,'body':data.decode()}
    except Exception as e: return {'error':type(e).__name__}
    finally: c.close()
with tempfile.TemporaryDirectory(prefix='quikcast-audit-') as d:
    d=pathlib.Path(d); pub, adm=port(),port()
    (d/'password').write_text('x')
    (d/'config.toml').write_text(f'''listen="127.0.0.1:{pub}"
admin_listen="127.0.0.1:{adm}"
[[mounts]]
path="/audit.mp3"
secret="disposable-source-secret-0123456789"
[limits]
max_connections=16
max_listeners=8
listeners_per_mount=8
max_handshakes=4
header_timeout_ms=5000
[ui]
enabled=true
mode="private"
username="admin"
password_file="password"
secure_cookie=false
''')
    with (d/'log').open('w') as log:
        process=subprocess.Popen([str(root/'target/debug/quikcast'),'--config',str(d/'config.toml')],stdout=subprocess.DEVNULL,stderr=log)
        try:
            for _ in range(1200):
                if req(adm,'GET','/health/live').get('status')==200: break
                if process.poll() is not None: raise RuntimeError((d/'log').read_text())
                time.sleep(.1)
            out={'one_character_password_login':req(pub,'POST','/ui/login',{'username':'admin','password':'x'})}
            time.sleep(1.1)
            out['invalid_logins']=[req(pub,'POST','/ui/login',{'username':'admin','password':'wrong'}) for _ in range(5)]
            out['correct_login_after_invalid_attempts']=req(pub,'POST','/ui/login',{'username':'admin','password':'x'})
            time.sleep(1.1)
            out['correct_login_after_window']=req(pub,'POST','/ui/login',{'username':'admin','password':'x'})
            out['admin_before']=req(adm,'GET','/health/live')
            held=[socket.create_connection(('127.0.0.1',pub),timeout=2) for _ in range(4)]
            for s in held: s.sendall(b'GET /ui HTTP/1.1\r\nHost: localhost\r\n')
            time.sleep(.1)
            out['admin_with_public_handshakes_held']=req(adm,'GET','/health/live')
            for s in held: s.close()
            time.sleep(.1)
            out['admin_after']=req(adm,'GET','/health/live')
            print(json.dumps(out,indent=2))
        except Exception:
            print(json.dumps(locals().get('out', {}), indent=2))
            print((d/'log').read_text())
            raise
        finally:
            process.terminate()
            try: process.wait(timeout=3)
            except subprocess.TimeoutExpired: process.kill(); process.wait()
