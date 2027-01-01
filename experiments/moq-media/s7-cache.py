#!/usr/bin/env python3
"""Fetch 4 MiB groups through an upstream relay and observe actual cache gauges."""
import importlib.util
import json
import os
import signal
import subprocess
import time

run_id=os.environ.get("S7_CACHE_ID","s7-cache")
os.environ["S7_RAW"]="results/raw/"+run_id
os.environ["S7_SUMMARY"]="results/"+run_id+"-summary.json"
spec=importlib.util.spec_from_file_location("s7_measure","s7-measure.py")
m=importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


def fetch(group):
    out=m.command(["curl","-sS","--max-time","10","--cacert","certs/localhost.pem","-o","/dev/null",
                   "-w","%{http_code} %{size_download}","https://127.0.0.1:4443/fetch/spike/cache/data?group="+str(group)])
    code,size=out.split()
    return {"group":group,"status":int(code),"bytes":int(size)}


def gauges():
    return {k:int(v) for k,v in (line.split() for line in m.request(4463,"/metrics").splitlines()
                                if line.startswith("moq_relay_cache_"))}


def interrupted(signum,frame):
    raise KeyboardInterrupt


signal.signal(signal.SIGTERM,interrupted)
signal.signal(signal.SIGINT,interrupted)
try:
    relay,_=m.relay("relay",4443,4463,embedded=os.environ.get("S7_CACHE_EMBED")=="1")
    with (m.RUN/"publisher.log").open("w") as log:
        pub=subprocess.Popen(["target/release/s7-cache"],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=log,text=True)
        m.processes.append(pub)
        assert pub.stdout.readline().strip()=="joined"
        time.sleep(.5)
        groups=[]
        m.summary["groups"]=groups
        for i in range(12):
            pub.stdin.write("next\n")
            pub.stdin.flush()
            assert pub.stdout.readline().strip()==str(i)
            # Timed MoQ groups are keyed by their first timestamp in the
            # advertised millisecond timescale, not an ordinal group number.
            result=fetch(i*250)
            result["gauges"]=gauges()
            groups.append(result)
            m.save()
            if i==0:
                m.summary["immediateRefetch"]=fetch(0)
        time.sleep(2.1)
        m.summary["settled"]=gauges()
        m.summary["oldAfterGrace"]=fetch(0)
        m.summary["latestAfterGrace"]=fetch(11*250)
        pub.stdin.close()
        pub.wait(timeout=5)
finally:
    for p in reversed(m.processes):
        m.stop(p)
    m.save()
