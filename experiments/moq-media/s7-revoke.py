#!/usr/bin/env python3
"""Exercise the upstream HTTP admission/revalidation hook on each topology."""
import importlib.util
import json
import os
import signal
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs

os.environ["S7_RAW"] = "results/raw/s7-revoke"
os.environ["S7_SUMMARY"] = "results/s7-revoke-summary.json"
spec = importlib.util.spec_from_file_location("s7_measure", "s7-measure.py")
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
revoked = set()
requests = []


class Auth(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        principal = parse_qs(req.get("query") or "").get("principal", [""])[0]
        event = req["event"]
        allowed = principal in {"allowed", "revocable"} and principal not in revoked
        requests.append({"time":time.time(),"principal":principal,"event":event,"allowed":allowed,
                         "reason":req.get("reason"),"bytes":req.get("bytes")})
        if event == "end":
            self.send_response(204)
            self.end_headers()
            return
        if not allowed:
            self.send_response(403)
            self.end_headers()
            return
        grant = {"publish":[f"spike/A/{'source' if principal=='allowed' else 'revocable'}"],
                 "subscribe":["spike/A/**"],"expires":int(time.time())+30,"revalidate":1}
        body = json.dumps(grant).encode()
        self.send_response(200)
        self.send_header("Content-Type","application/json")
        self.send_header("Content-Length",str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def case(name, port, internal, embedded):
    revoked.clear()
    requests.clear()
    p,_ = m.relay(name,port,internal,embedded=embedded,auth_url="http://127.0.0.1:4460/")
    allowed=m.peer(name+"-allowed",port,["spike/A/source"],["spike/A/revocable"],"allowed")
    rev=m.peer(name+"-revocable",port,["spike/A/revocable"],["spike/A/source","spike/B/forbidden"],"revocable")
    time.sleep(5)
    before={label:m.received(name+"-"+label) for label in ["allowed","revocable"]}
    revoked.add("revocable")
    at=time.time()
    time.sleep(4)
    retry=m.peer(name+"-retry",port,["spike/A/revocable"],["spike/A/source"],"revocable")
    time.sleep(3)
    result={"before":before,"revokedAt":at,"after":{label:m.received(name+"-"+label) for label in ["allowed","revocable"]},
            "revocableEvents":m.events(name+"-revocable")[-8:],"retryEvents":m.events(name+"-retry"),
            "retryExit":retry.poll(),"revocableExit":rev.poll(),
            "authEvents":[{"afterRevokeMs":(r["time"]-at)*1000, **{k:v for k,v in r.items() if k!="time"}} for r in requests if r["principal"]=="revocable"]}
    for client in [allowed,rev,retry]:
        m.stop(client)
    if embedded:
        p.send_signal(signal.SIGUSR1)
        deadline=time.monotonic()+13
        while time.monotonic()<deadline:
            if "relay task returned" in (m.RUN/f"{name}.log").read_text():
                result["canaryAfterRelayTaskReturn"]=m.request(4451,"/health")
                break
            time.sleep(.1)
        p.wait(timeout=4)
    else:
        m.stop(p,signal.SIGTERM)
    m.summary[name]=result
    m.save()


def interrupted(signum, frame):
    raise KeyboardInterrupt


signal.signal(signal.SIGTERM, interrupted)
signal.signal(signal.SIGINT, interrupted)


http=ThreadingHTTPServer(("127.0.0.1",4460),Auth)
threading.Thread(target=http.serve_forever,daemon=True).start()
try:
    case("standalone",4443,4463,False)
    case("embedded",4445,4465,True)
finally:
    for p in reversed(m.processes):
        m.stop(p)
    http.shutdown()
    http.server_close()
    m.save()
