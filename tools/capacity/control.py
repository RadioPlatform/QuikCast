"""Read the small private listener-generator control endpoint, bypassing host file IPC."""
import json,urllib.request
def current():
    req=urllib.request.Request('http://127.0.0.1:9010/',headers={'X-Capacity-Control':'disposable-capacity-control'})
    with urllib.request.urlopen(req,timeout=3) as reply:return json.loads(reply.read(65537))
