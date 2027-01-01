#!/usr/bin/env python3
"""Isolated desktop onboarding smoke and 60-second process-tree baseline."""
import json
import os
from pathlib import Path
import signal
import subprocess as sp
import time
import psutil

results = Path(__file__).resolve().parent / 'results'
raw = results / 'raw-f4'
binary = results.parents[2] / 'desktop/src-tauri/target/release/squelch-desktop'
env = os.environ.copy()
for name in ('CONFIG', 'DATA', 'CACHE', 'STATE'):
    directory = raw / ('xdg-' + name.lower())
    directory.mkdir(exist_ok=True)
    env['XDG_'+name+'_HOME'] = str(directory)
result = {'started':time.strftime('%Y-%m-%d %H:%M:%S %Z')}
with (raw/'desktop.log').open('w') as log:
    p = sp.Popen([binary], env=env, start_new_session=True, stdout=log, stderr=log)
    root = psutil.Process(p.pid)
    known = set()
    def sample():
        processes = [root]+root.children(recursive=True)
        cpu = {}
        rss = 0
        for proc in processes:
            try:
                times = proc.cpu_times()
                key = (proc.pid,proc.create_time())
                known.add(key)
                cpu[key] = times.user+times.system
                rss += proc.memory_info().rss
            except psutil.NoSuchProcess:
                pass
        return time.monotonic(), cpu, rss
    try:
        time.sleep(12)
        result['aliveAt12s'] = p.poll() is None
        assert result['aliveAt12s']
        screenshot = raw/'onboarding.png'
        shot = sp.run(['spectacle','-b','-a','-n','-o',str(screenshot)],capture_output=True,timeout=15)
        result['screenshotExit'] = shot.returncode
        if screenshot.exists():
            result['screenshotBytes'] = screenshot.stat().st_size
            result['screenshotFormat'] = sp.check_output(['file','-b',str(screenshot)],text=True).strip()
        samples = [sample()]
        for _ in range(60):
            time.sleep(1)
            samples.append(sample())
        result['aliveAtEnd'] = p.poll() is None
        cores = [sum(v-a[1].get(k,0) for k,v in b[1].items())/(b[0]-a[0]) for a,b in zip(samples,samples[1:])]
        result.update(seconds=samples[-1][0]-samples[0][0], samples=len(samples), meanCpuCores=sum(cores)/len(cores), peakCpuCores=max(cores), meanRssMiB=sum(s[2] for s in samples)/len(samples)/2**20, peakRssMiB=max(s[2] for s in samples)/2**20, peakProcesses=max(len(s[1]) for s in samples))
    finally:
        os.killpg(p.pid,signal.SIGTERM)
        p.wait(timeout=10)
        time.sleep(2)
        result['exitCode']=p.returncode
        result['remainingOwnedProcesses']=sum(psutil.pid_exists(pid) and psutil.Process(pid).create_time()==created and psutil.Process(pid).status()!=psutil.STATUS_ZOMBIE for pid,created in known)
        result['ended']=time.strftime('%Y-%m-%d %H:%M:%S %Z')
        (results/'fedora-f4-gui.json').write_text(json.dumps(result,indent=2)+'\n')
