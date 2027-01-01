"""Minimal Spec 003 WSS probe using disposable authenticated accounts."""
import json
import ssl
import time
import urllib.request
import uuid
import websocket

BASE="https://127.0.0.1:4452"
CERT="certs/localhost.pem"
PASSWORD="disposable s7 validation password"


def api(path, token=None, body=None, post=False):
    # The Squelch rename changed the native client header.
    headers={"x-squelch-client":"native","Content-Type":"application/json"}
    if token:
        headers["Authorization"]="Bearer "+token
    request=urllib.request.Request(BASE+path,headers=headers,
        data=json.dumps(body).encode() if body is not None else (b"" if post else None))
    with urllib.request.urlopen(request,context=ssl.create_default_context(cafile=CERT),timeout=5) as response:
        data=response.read()
        return json.loads(data) if data else None


def session(token):
    ticket=api("/api/v1/auth/connect-ticket",token,post=True)["ticket"]
    ws=websocket.create_connection(BASE.replace("https:","wss:")+"/chat",timeout=5,
                                   sslopt={"ca_certs":CERT},origin=BASE)
    ws.send(json.dumps({"type":"hello","versions":[2],"ticket":ticket,"client":{"name":"s7","version":"1"}}))
    snapshot={}
    while True:
        message=json.loads(ws.recv())
        if message["type"]=="error":
            raise RuntimeError(message["code"])
        for key in ["communities","conversations"]:
            snapshot.setdefault(key,[]).extend(message.get(key,[]))
        if message["type"]=="snapshot_end":
            return ws,snapshot


class Chat:
    def __init__(self):
        owner=api("/api/v1/auth/login",body={"username":"s7owner","password":PASSWORD,"device_label":"s7-owner"})["token"]
        owner_ws,snapshot=session(owner)
        community=snapshot["communities"][0]["id"]
        self.channel=next(c["id"] for c in snapshot["conversations"] if c["name"]=="general")
        path=f"/api/v1/communities/{community}"
        invite=api(path+"/invites",owner,{"kind":"link","max_uses":1})["share_url"].rsplit("/",1)[-1]
        member=api("/api/v1/auth/register",body={"username":"s7member","password":PASSWORD,
                    "device_label":"s7-member","invite_token":invite})["token"]
        pending=api(path+"/join-requests",owner)
        api(path+"/join-requests/"+pending[0]["id"]+"/approve",owner,post=True)
        member_ws,member_snapshot=session(member)
        assert any(c["id"]==self.channel for c in member_snapshot["conversations"])
        self.sockets=[owner_ws,member_ws]
        self.sequence=0
        self.resync=0
        self.resync_events=[]

    def receive(self,ws,predicate):
        while True:
            message=json.loads(ws.recv())
            if message["type"]=="error":
                raise RuntimeError(message["code"])
            if message.get("kind")=="resync_required":
                self.resync+=1
                self.resync_events.append({"time":time.time(),"sequence":self.sequence})
            if predicate(message):
                return message

    def roundtrip(self):
        sender=self.sequence%2
        request_id=str(uuid.uuid7())
        self.sequence+=1
        begin=time.monotonic()
        self.sockets[sender].send(json.dumps({"type":"send_message","request_id":request_id,
                  "conversation_id":self.channel,"body":f"S7 synthetic {self.sequence}"}))
        ack=self.receive(self.sockets[sender],lambda m:m.get("request_id")==request_id)
        ack_ms=(time.monotonic()-begin)*1000
        assert ack["type"]=="ack"
        event=self.receive(self.sockets[1-sender],lambda m:m.get("kind")=="message_created" and
                           m.get("data",{}).get("message_id")==ack["message_id"])
        assert event["data"]["seq"]==ack["seq"]==self.sequence
        return {"ackMs":ack_ms,"recipientMs":(time.monotonic()-begin)*1000,"seq":ack["seq"]}

    def close(self):
        for ws in self.sockets:
            ws.close()
