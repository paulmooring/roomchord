#!/usr/bin/env python3
"""Disposable TLS chat health and S2 browser voice with a verified tc step."""
import json
import math
import os
from pathlib import Path
import signal
import subprocess
import time
import statistics
from s7_chat_client import Chat, PASSWORD

os.chdir(Path(__file__).resolve().parent)
setup_only = os.environ.get("S7_CHAT_SETUP_ONLY") == "1"
run_id = "s7-chat-setup" if setup_only else "s7-chat"
raw = Path("results/raw") / run_id
raw.mkdir(parents=True, exist_ok=False)
name = "moq-s7-chat-db"
server = os.environ["S7_CHAT_BINARY"]
children = []
db_owned = False
router_owned = False
samples = []
summary = {}
chat_client = None


def run(args, **kwargs):
    return subprocess.run(args, check=True, capture_output=True, text=True, **kwargs).stdout


def launch(label, args, env=None):
    with (raw/f"{label}.log").open("w") as log:
        p = subprocess.Popen(args, stdout=log, stderr=log, env=env)
    children.append(p)
    return p


def stop(p, sig=signal.SIGTERM):
    if p.poll() is None:
        p.send_signal(sig)
        try:
            p.wait(timeout=15)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()


def tree(p):
    if p.poll() is not None:
        return None
    rss, cpu = run(["ps","-p",str(p.pid),"-o","rss=,time="]).split()
    return {"rss":int(rss)/1024,"cpu":sum(float(x)*60**i for i,x in enumerate(reversed(cpu.split(":"))))}


def health(relay, chat, phase):
    before = time.monotonic()
    try:
        # Wall-clock includes local process startup; curl also reports HTTP elapsed.
        response = run(["curl","-fsS","--max-time","3","--cacert","certs/localhost.pem","-o","/dev/null",
                        "-w","%{http_code} %{time_total}","https://127.0.0.1:4452/health"])
        code, elapsed = response.split()
    except subprocess.CalledProcessError:
        code, elapsed = "error", "0"
    row = {"time":time.time(),"phase":phase,"code":code,"httpMs":float(elapsed)*1000,
           "wallMs":(time.monotonic()-before)*1000,"relay":tree(relay),"chat":tree(chat)}
    if chat_client is not None and phase != "startup":
        try:
            prior=chat_client.resync
            row["message"]=chat_client.roundtrip()
            row["resyncDelta"]=chat_client.resync-prior
        except Exception as error:
            row["messageError"]=type(error).__name__ + ": " + str(error)
    samples.append(row)
    with (raw/"health.jsonl").open("a") as f:
        f.write(json.dumps(row)+"\n")


def wait_health(relay,chat):
    for _ in range(60):
        health(relay,chat,"startup")
        if samples[-1]["code"] == "204":
            return
        time.sleep(.5)
    raise RuntimeError("chat did not become healthy")


def summarize(phase):
    rows=[r for r in samples if r["phase"]==phase]
    times=sorted(r["httpMs"] for r in rows if r["code"]=="204")
    result={"samples":len(rows),"success":len(times),"p95Ms":times[math.ceil(.95*len(times))-1] if times else None,
            "medianMs":statistics.median(times) if times else None}
    messages=[r["message"] for r in rows if "message" in r]
    result["messageAttempts"]=sum("message" in r or "messageError" in r for r in rows)
    result["messageAcks"]=len(messages)
    for key in ["ackMs","recipientMs"]:
        values=sorted(m[key] for m in messages)
        result[key]={"p95":values[math.ceil(.95*len(values))-1],"max":max(values)} if values else None
    for role in ["relay","chat"]:
        active=[r for r in rows if r[role]]
        if len(active)>1:
            result[role]={"peakRSSMiB":max(r[role]["rss"] for r in active),
                          "meanCores":(active[-1][role]["cpu"]-active[0][role]["cpu"])/(active[-1]["time"]-active[0]["time"])}
    return result


def interrupted(signum, frame):
    raise KeyboardInterrupt


signal.signal(signal.SIGTERM, interrupted)
signal.signal(signal.SIGINT, interrupted)


try:
    run(["docker","run","-d","--rm","--name",name,"-p","127.0.0.1:55439:5432",
         "-e","POSTGRES_USER=s7","-e","POSTGRES_PASSWORD=s7-disposable","-e","POSTGRES_DB=s7_chat","postgres:19.0"])
    db_owned=True
    for _ in range(60):
        try:
            run(["docker","exec",name,"pg_isready","-U","s7","-d","s7_chat"])
            break
        except subprocess.CalledProcessError:
            time.sleep(.5)
    env={**os.environ,"DATABASE_URL":"postgres://s7:s7-disposable@127.0.0.1:55439/s7_chat",
         "LISTEN_ADDR":"127.0.0.1:4452","CHAT_ORIGIN":"https://127.0.0.1:4452",
         "TLS_CERT_PATH":str(Path("certs/localhost.pem").resolve()),"TLS_KEY_PATH":str(Path("certs/localhost.key").resolve())}
    relay=launch("relay",["bin/bin/moq-relay","relay.toml"])
    chat=launch("chat",[server],env)
    wait_health(relay,chat)
    try:
        run([server,"admin","create-owner","s7owner","--password-stdin"],env=env,input=PASSWORD+"\n")
        chat_client=Chat()
    except Exception as error:
        summary["messageSetupBlocked"]=type(error).__name__+": "+str(error)
    for _ in range(3 if setup_only else 30):
        health(relay,chat,"baseline")
        time.sleep(1)
    if not setup_only:
        # Refuse existing router/network before taking ownership.
        for args in [["docker","container","inspect","moq-s2-router"],["docker","network","inspect","moq-s2-private"]]:
            if subprocess.run(args,capture_output=True).returncode == 0:
                raise RuntimeError("S2 router or network already exists")
        router_owned=True
        run(["./voice-router.sh","start"])
        run(["curl","-fsS","--max-time","5","--cacert","certs/localhost.pem","https://127.0.0.1:4444/certificate.sha256"])
        voice=launch("voice",["node","browser-voice.mjs","probe"],{**os.environ,
            "VOICE_ID":"s7-step","VOICE_PROBE_SECONDS":"300","VOICE_URL":"https://127.0.0.1:4444",
            "VOICE_ROUTER":"moq-s2-router","VOICE_RELAY_PID":str(relay.pid),"VOICE_STEP":"1"})
        while voice.poll() is None:
            health(relay,chat,"voice")
            time.sleep(1)
        summary["voiceExit"]=voice.returncode
        voice_summary=Path("results/raw/s7-step-probe/summary.json")
        if voice_summary.exists():
            interval=json.loads(voice_summary.read_text())[0]
            start,end=interval["measuredStart"]/1000,interval["measuredEnd"]/1000
            for row in samples:
                if row["phase"]=="voice" and not start<=row["time"]<=end:
                    row["phase"]="voiceTransition"
            summary["measuredVoiceSeconds"]=end-start
        # Kill a standalone relay while chat remains live.
        stop(relay,signal.SIGKILL)
        for _ in range(10):
            health(relay,chat,"relayKilled")
            time.sleep(1)
finally:
    if chat_client is not None:
        summary["involuntaryResyncs"]=chat_client.resync
        summary["resyncEvents"]=chat_client.resync_events
        chat_client.close()
    for p in reversed(children):
        stop(p)
    if router_owned:
        for args in [["docker","rm","-f","moq-s2-router"],["docker","network","rm","moq-s2-private"]]:
            subprocess.run(args,capture_output=True)
    if db_owned:
        try:
            if chat_client is not None:
                summary["committedMessages"]=int(run(["docker","exec",name,"psql","-U","s7","-d","s7_chat","-Atc","SELECT count(*) FROM messages"]).strip())
            run(["docker","exec",name,"psql","-U","s7","-d","postgres","-c","DROP DATABASE IF EXISTS s7_chat WITH (FORCE)"])
            summary["scratchDatabaseDropped"]=True
        finally:
            run(["docker","rm","-f",name])
    for phase in ["baseline","voice","relayKilled"]:
        summary[phase]=summarize(phase)
    Path("results/"+run_id+"-summary.json").write_text(json.dumps(summary,indent=2)+"\n")
