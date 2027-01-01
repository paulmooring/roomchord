#!/usr/bin/env python3
"""New-admission cutoff and bounded drain while media sessions are active."""
from datetime import datetime
import importlib.util
import os
import signal
import time

run_id=os.environ.get("S7_SHUTDOWN_ID","s7-shutdown")
os.environ["S7_RAW"]="results/raw/"+run_id
os.environ["S7_SUMMARY"]="results/"+run_id+"-summary.json"
spec=importlib.util.spec_from_file_location("s7_measure","s7-measure.py")
m=importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


def interrupted(signum,frame):
    raise KeyboardInterrupt


signal.signal(signal.SIGTERM,interrupted)
signal.signal(signal.SIGINT,interrupted)
try:
    for name,port,internal,embed in [("standalone",4443,4463,False),("embedded",4445,4465,True)]:
        relay,_=m.relay(name,port,internal,embedded=embed)
        echo=m.request(port,"/echo",True) if embed else None
        source=m.peer(name+"-source",port,["spike/shutdown/voice"])
        time.sleep(.7)
        watcher=m.peer(name+"-watcher",port,subscribe=["spike/shutdown/voice"])
        time.sleep(3)
        before=m.received(name+"-watcher")
        start=time.monotonic()
        start_wall=time.time()
        relay.send_signal(signal.SIGUSR1 if embed else signal.SIGTERM)
        time.sleep(.25)
        attempt_ms=(time.monotonic()-start)*1000
        newcomer=m.peer(name+"-newcomer",port,["spike/shutdown/new"])
        time.sleep(max(0,1.25-(time.monotonic()-start)))
        late_attempt_ms=(time.monotonic()-start)*1000
        latecomer=m.peer(name+"-latecomer",port,["spike/shutdown/late"])
        canary=None
        task_return_ms=None
        deadline=start+14
        while relay.poll() is None and time.monotonic()<deadline:
            if embed and task_return_ms is None and "relay task returned" in (m.RUN/f"{name}.log").read_text():
                task_return_ms=(time.monotonic()-start)*1000
                canary=m.request(4451,"/health")
            time.sleep(.05)
        exit_ms=(time.monotonic()-start)*1000
        log=(m.RUN/f"{name}.log").read_text()
        accepted_after_signal=[]
        for line in log.splitlines():
            if "session accepted" in line:
                elapsed=(datetime.fromisoformat(line.split(" ",1)[0]).timestamp()-start_wall)*1000
                if elapsed>=0:
                    accepted_after_signal.append(elapsed)
        m.summary[name]={"echo":echo,"beforeBytes":before,"newAdmissionAttemptMs":attempt_ms,
            "newcomerEvents":m.events(name+"-newcomer"),"newcomerExit":newcomer.poll(),
            "lateAdmissionAttemptMs":late_attempt_ms,"latecomerEvents":m.events(name+"-latecomer"),
            "latecomerExit":latecomer.poll(),"acceptedAfterSignalMs":accepted_after_signal,
            "relayTaskReturnMs":task_return_ms,"processExitMs":exit_ms,
            "processExit":relay.poll(),"canaryAfterRelayTaskReturn":canary}
        for p in [source,watcher,newcomer,latecomer,relay]:
            m.stop(p)
        m.save()
finally:
    for p in reversed(m.processes):
        m.stop(p)
    m.save()
