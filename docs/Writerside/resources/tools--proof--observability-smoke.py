#!/usr/bin/env python3
"""Bounded local daemon observability proof. Discards all credentials and signed queries."""
import base64
from collections import deque
import hashlib
import http.client
import json
from pathlib import Path
import signal
import socket
import socketserver
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / 'evidence/observability'
AUDIO = (ROOT / 'fixtures/icecast/2.5.0/tone.mp3').read_bytes()[:4096]
SECRET = 'local-source-proof-secret-0123456789abcdef'
TOKEN = 'local-management-proof-token-0123456789abcdef'
PRODUCER = 'local-hls-proof-secret-0123456789abcdef'
KEY = b'local-signing-proof-secret-0123456789abcdef'


def port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def wait(check):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        try:
            value = check()
            if value:
                return value
        except (OSError, http.client.HTTPException):
            pass
        time.sleep(.03)
    raise RuntimeError('observability condition timed out')


def header(sock):
    data = bytearray()
    while not data.endswith(b'\r\n\r\n'):
        byte = sock.recv(1)
        if not byte:
            raise RuntimeError('early EOF')
        data.extend(byte)
        if len(data) > 16384:
            raise RuntimeError('large header')
    return int(data.split()[1])


class Origin(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            self.request.recv(16384)
            if self.server.fail.is_set():
                self.request.sendall(b'HTTP/1.0 503 Unavailable\r\nContent-Length: 0\r\n\r\n')
                return
            self.request.sendall(b'HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n')
            while not self.server.fail.wait(.04):
                self.request.sendall(AUDIO)
        except OSError:
            pass


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    logs = deque(maxlen=400)
    origins = [Origin(('127.0.0.1', 0), Handler) for _ in range(2)]
    for origin in origins:
        origin.fail = threading.Event()
        threading.Thread(target=origin.serve_forever, daemon=True).start()
    public, admin = port(), port()
    if public == admin:
        admin = port()
    sockets = []
    binary = ROOT / 'target/debug/quikcast'
    report = {'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(), 'date_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}
    with tempfile.TemporaryDirectory(prefix='quikcast-observability-') as folder:
        temp = Path(folder)
        (temp/'key').write_bytes(KEY)
        text = f'''listen='127.0.0.1:{public}'
admin_listen='127.0.0.1:{admin}'
log_filter='quikcast=debug'
[management]
token='{TOKEN}'
[limits]
max_connections=64
max_handshakes=16
max_listeners=32
listeners_per_mount=32
ring_bytes=65536
ring_entries=128
join_bytes=0
source_timeout_ms=30000
write_timeout_ms=1000
[hls]
secret='{PRODUCER}'
[hls.listener_auth."/hls/private"]
type='signed_url'
secret_file='key'
max_ttl_seconds=100
'''
        for name in ['/radio', '/main', '/signed', '/relay', '/slow', '/blocked']:
            text += f"[[mounts]]\npath='{name}'\nsecret='{SECRET}'\n"
            if name in ['/main', '/signed']:
                text += "fallback='/radio'\n"
            if name == '/signed':
                text += "[mounts.listener_auth]\ntype='signed_url'\nsecret_file='key'\nmax_ttl_seconds=100\n"
            if name == '/blocked':
                text += "[mounts.access]\nip_deny=['127.0.0.1']\n[mounts.source_access]\nip_deny=['127.0.0.1']\n"
        urls = [f'http://127.0.0.1:{o.server_address[1]}/audio' for o in origins]
        text += f"[[relays]]\nmount='/relay'\nurls={json.dumps(urls)}\ninitial_backoff_ms=100\nmax_backoff_ms=500\n"
        config = temp/'quikcast.toml'
        config.write_text(text)
        proc = subprocess.Popen([str(binary), '--config', str(config)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        def collect():
            for line in proc.stdout:
                logs.append(line.rstrip())
        collector = threading.Thread(target=collect, daemon=True)
        collector.start()
        def request(endpoint, method, path, headers=None, body=b''):
            conn = http.client.HTTPConnection('127.0.0.1', endpoint, timeout=3)
            try:
                conn.request(method, path, body=body, headers=headers or {})
                response = conn.getresponse()
                return response.status, dict(response.getheaders()), response.read()
            finally:
                conn.close()
        def inspect(path):
            status, _, body = request(admin, 'GET', path, {'Authorization': f'Bearer {TOKEN}'})
            assert status == 200
            return json.loads(body)
        def source(path):
            sock = socket.create_connection(('127.0.0.1', public), timeout=3)
            sockets.append(sock)
            auth = base64.b64encode(f'source:{SECRET}'.encode()).decode()
            sock.sendall(f'PUT {path} HTTP/1.0\r\nAuthorization: Basic {auth}\r\nContent-Type: audio/mpeg\r\n\r\n'.encode())
            assert header(sock) == 200
            return sock
        def listener(path):
            sock = socket.create_connection(('127.0.0.1', public), timeout=3)
            sockets.append(sock)
            sock.sendall(f'GET {path} HTTP/1.0\r\n\r\n'.encode())
            assert header(sock) == 200
            return sock
        def signed(identity):
            import hmac
            expiry = int(time.time()) + 90
            sig = base64.urlsafe_b64encode(hmac.new(KEY, f'{identity}\n{expiry}'.encode(), hashlib.sha256).digest()).decode().rstrip('=')
            return f'expires={expiry}&sig={sig}'
        try:
            wait(lambda: request(admin, 'GET', '/health/ready')[0] == 200)
            encoder = source('/radio')
            players = [listener('/radio'), listener('/radio'), listener('/main')]
            encoder.sendall(AUDIO)
            for player in players:
                received = bytearray()
                while len(received) < len(AUDIO):
                    received.extend(player.recv(len(AUDIO)-len(received)))
                assert received == AUDIO
            wait(lambda: inspect('/api/stats')['listener_body_bytes_sent_total'] == 3*len(AUDIO))
            wait(lambda: inspect('/api/relays/relay')['state'] == 'connected')
            wait(lambda: inspect('/api/mounts/relay')['source']['bytes_received'] >= len(AUDIO))
            basic = 'Basic ' + base64.b64encode(f'hls:{PRODUCER}'.encode()).decode()
            headers = {'Authorization': basic, 'Content-Type': 'application/json'}
            base = '/internal/v1/hls/streams/private'
            status, _, body = request(admin, 'PUT', base, headers)
            assert status == 201
            generation = json.loads(body)['generation']
            headers['X-Hls-Generation'] = generation
            data = {'format':'fmp4','target_duration':3,'window_segments':3,'bandwidth':96000,'codecs':'mp4a.40.2'}
            status, _, body = request(admin, 'PUT', base+'/renditions/audio', headers, json.dumps(data).encode())
            assert status == 201
            rendition = json.loads(body)['generation']
            headers['X-Hls-Rendition-Generation'] = rendition
            obj_headers = dict(headers, **{'Content-Type':'audio/mp4'})
            init = (ROOT/'fixtures/hls-audio/aac-init.mp4').read_bytes()
            media = (ROOT/'fixtures/hls-audio/aac-0.m4s').read_bytes()
            assert request(admin, 'PUT', base+'/renditions/audio/initializations/1', obj_headers, init)[0] == 201
            obj_headers.update({'X-Hls-Duration-Ms':'2000', 'X-Hls-Initialization':'1'})
            assert request(admin, 'PUT', base+'/renditions/audio/segments/0', obj_headers, media)[0] == 201
            publication = {'expected_revision':0,'initialization':1,'segments':[{'sequence':0,'duration_ms':2000}],'end':True}
            assert request(admin, 'PUT', base+'/renditions/audio/publication', headers, json.dumps(publication).encode())[0] == 200
            hls_query = signed('/hls/private')
            path = f'/hls/private/audio/{rendition}-0.m4s?{hls_query}'
            status, response_headers, body = request(public, 'GET', path)
            assert status == 200 and body == media
            assert request(public, 'GET', path, {'Range':'bytes=3-12'})[2] == media[3:13]
            assert request(public, 'HEAD', path)[2] == b''
            assert request(public, 'GET', path, {'If-None-Match':response_headers['etag']})[0] == 304
            assert request(public, 'GET', path, {'Range':'bytes=999999-'})[0] == 416
            snapshot = {'stats':inspect('/api/stats'),'mounts':inspect('/api/mounts'),'listeners':inspect('/api/listeners?mount=%2Fradio'),'relay':inspect('/api/relays/relay'),'hls':inspect('/api/hls/private/renditions/audio')}
            assert snapshot['stats']['hls_ingest_bytes_total'] == len(init)+len(media)
            assert snapshot['stats']['hls_body_bytes_sent_total'] == len(media)+10
            assert snapshot['stats']['hls']['object_count'] == 2
            assert len(snapshot['listeners']['items']) == 3
            assert sum(m['active_listeners'] for m in snapshot['mounts']) == snapshot['stats']['active_listeners']
            (OUT/'active-snapshot.json').write_text(json.dumps(snapshot, indent=2)+'\n')
            (OUT/'active-metrics.prom').write_bytes(request(admin, 'GET', '/metrics')[2])
            report['simultaneous_snapshot'] = {'direct_source':True,'direct_listeners':2,'fallback_listeners':1,'relay_active':True,'hls_objects':2,'source_payload_bytes':len(AUDIO),'listener_body_bytes':3*len(AUDIO),'hls_ingest_bytes':len(init)+len(media),'hls_served_bytes':len(media)+10}
            old = snapshot['relay']['connected_since']
            origins[0].fail.set()
            wait(lambda: inspect('/api/relays/relay')['current_upstream_index'] == 1 and inspect('/api/relays/relay')['state'] == 'connected')
            relay = inspect('/api/relays/relay')
            assert relay['failovers_total'] == 1 and relay['upstream_failures_total'] == 1
            assert relay['connected_since'] != old
            report['relay_failover'] = {k:relay[k] for k in ['current_upstream_index','failovers_total','upstream_failures_total','last_failure','connected_since']}
            for endpoint, path in [(public, '/signed'), (public, f'/hls/private/audio/{rendition}-0.m4s'), (public, '/blocked')]:
                assert request(endpoint, 'GET', path)[0] == 403
            assert request(public, 'PUT', '/blocked', {'Content-Type':'audio/mpeg'})[0] == 403
            assert request(public, 'PUT', '/radio', {'Content-Type':'audio/mpeg'})[0] == 401
            stats = inspect('/api/stats')
            for name in ['listener_signed_auth_denials_total','hls_signed_auth_denials_total','listener_acl_denials_total','source_acl_denials_total','source_auth_denials_total']:
                assert stats[name] == 1
            assert stats['hls_body_bytes_sent_total'] == len(media)+10
            report['denials'] = {name:stats[name] for name in ['listener_signed_auth_denials_total','hls_signed_auth_denials_total','listener_acl_denials_total','source_acl_denials_total','source_auth_denials_total']}
            before = inspect('/api/mounts/radio')
            config.write_text(text.replace(f"path='/radio'\nsecret='{SECRET}'\n", f"path='/radio'\nsecret='{SECRET}'\n[mounts.source_access]\nip_allow=['127.0.0.1']\n"))
            proc.send_signal(signal.SIGHUP)
            wait(lambda: inspect('/api/server')['config_generation'] == 2)
            after = inspect('/api/mounts/radio')
            for name in ['bytes_ingested','bytes_served','listeners_accepted_total','source_generations_started_total']:
                assert before[name] == after[name]
            config.write_text('invalid TOML [')
            proc.send_signal(signal.SIGHUP)
            wait(lambda: b'config_reload_failures_total 1\n' in request(admin, 'GET', '/metrics')[2])
            assert inspect('/api/server')['config_generation'] == 2
            assert inspect('/api/mounts/radio')['bytes_ingested'] == before['bytes_ingested']
            config.write_text(text)
            report['reload_preserves_counters'] = True
            report['failed_reload_preserves_counters'] = True
            encoder.close()
            wait(lambda: inspect('/api/mounts/radio')['source'] is None)
            wait(lambda: inspect('/api/mounts/radio')['active_listeners'] == 0)
            encoder = source('/radio')
            encoder.sendall(AUDIO)
            wait(lambda: inspect('/api/mounts/radio')['source']['bytes_received'] == len(AUDIO))
            after = inspect('/api/mounts/radio')
            assert after['bytes_ingested'] == 2*len(AUDIO)
            assert after['source_generations_started_total'] == 2
            assert after['last_source_disconnect_reason'] == 'source_disconnected'
            report['reconnect'] = {'generation':after['source']['generation'],'generation_bytes':after['source']['bytes_received'],'mount_bytes':after['bytes_ingested'],'last_disconnect_reason':after['last_source_disconnect_reason']}
            slow_source = source('/slow')
            slow_listener = listener('/slow')
            for _ in range(4096):
                slow_source.sendall(AUDIO)
            wait(lambda: inspect('/api/stats')['slow_consumer_disconnects'] >= 1)
            slow = inspect('/api/mounts/slow')
            assert slow['listener_disconnects_total']['slow_consumer'] >= 1
            report['slow_consumer'] = slow['slow_consumer_disconnects_total']
            assert request(admin, 'POST', '/api/server/drain', {'Authorization':f'Bearer {TOKEN}'})[0] == 200
            before = inspect('/api/mounts/radio')['bytes_ingested']
            encoder.sendall(AUDIO)
            wait(lambda: inspect('/api/mounts/radio')['bytes_ingested'] == before+len(AUDIO))
            assert inspect('/api/stats')['state'] == 'draining'
            report['draining_stats_continue'] = True
            (OUT/'lifecycle-stats.json').write_text(json.dumps(inspect('/api/stats'), indent=2)+'\n')
        finally:
            for sock in sockets:
                sock.close()
            proc.send_signal(signal.SIGTERM)
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            collector.join(timeout=2)
            for origin in origins:
                origin.fail.set()
                origin.shutdown()
                origin.server_close()
        content = '\n'.join(logs)
        assert all(secret not in content for secret in [SECRET,TOKEN,PRODUCER,KEY.decode()])
        assert 'sig=' not in content
        assert 'server shutdown complete' in content
        report['logs_redacted'] = True
        report['shutdown_summary'] = True
        # Keep bounded lifecycle summaries only, never request strings or authorization.
        selected = [line for line in logs if any(event in line for event in ['source closed','listener closed','relay failing over','server shutdown complete'])]
        (OUT/'lifecycle.log').write_text('\n'.join(selected[-30:])+'\n')
        (OUT/'proof.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
