#!/usr/bin/env python3
"""Solo-safe device measurements. Raw captures are intentionally local."""
import json
import subprocess as sp
import time
import wave
from pathlib import Path
import numpy as np

ROOT = Path(__file__).resolve().parent / 'results'
RAW = ROOT / 'raw-f4'
RATE = 48000

def cmd(*args):
    return sp.check_output(args, text=True).strip()

def snapshot(name):
    (RAW / name).write_text(cmd('pw-dump'))

def record(source):
    return sp.Popen(['parec', '-d', source, '--format=s16le', '--rate=48000', '--channels=1', '--latency-msec=20', '--client-name=spec009-f4'], stdout=sp.PIPE)

def stop(p):
    if p.poll() is None:
        p.terminate()
    p.wait(timeout=5)

def wav(name, data):
    with wave.open(str(RAW / name), 'wb') as f:
        f.setparams((1, 2, RATE, 0, 'NONE', 'not compressed'))
        f.writeframes(data)

def normalized(data):
    return np.frombuffer(data, dtype='<i2').astype(float) / 32768

def db(v):
    return float(20 * np.log10(max(v, 1e-10)))

def stats(data):
    x = normalized(data)
    spectrum = np.abs(np.fft.rfft(x * np.hanning(len(x)))) ** 2
    freq = np.fft.rfftfreq(len(x), 1 / RATE)
    total = max(spectrum.sum(), 1e-20)
    return dict(seconds=len(x)/RATE, rmsDbfs=db(np.sqrt(np.mean(x*x))), peakDbfs=db(np.max(abs(x))), nonzeroFraction=float(np.count_nonzero(x)/len(x)), bandPowerPercent={f'{a}-{b}':float(100*spectrum[(freq>=a)&(freq<b)].sum()/total) for a,b in [(0,80),(80,300),(300,1000),(1000,4000),(4000,8000),(8000,24001)]})

def capture(source, name):
    p = record(source)
    try:
        data = p.stdout.read(RATE*2*30)
        assert len(data) == RATE*2*30
        wav(name, data)
        return stats(data)
    finally:
        stop(p)

original = cmd('pactl','get-default-source')
sink = cmd('pactl','get-default-sink')
assert 'HyperX' in original and 'HyperX' in sink
card = next(l.split()[1] for l in cmd('pactl','list','short','cards').splitlines() if 'NexiGo' in l)
profile = next(c['active_profile'] for c in json.loads(cmd('pactl','-f','json','list','cards')) if c['name']==card)
metadata = cmd('pw-metadata','-n','default')
configured = next(line.split("value:'")[1].split("' type:")[0] for line in metadata.splitlines() if "key:'default.configured.audio.source'" in line)
modules = cmd('pactl','list','short','modules')
mode = cmd('kscreen-doctor','-o')
(RAW/'baseline.txt').write_text('\n'.join([original,sink,profile,metadata,modules,mode]))
result = {'started':time.strftime('%Y-%m-%d %H:%M:%S %Z'), 'capture':{}}
try:
    result['capture']['hyperx'] = capture('@DEFAULT_SOURCE@','hyperx.wav')
    sp.check_call(['pactl','set-card-profile',card,'input:analog-stereo'])
    webcam = next(l.split()[1] for l in cmd('pactl','list','short','sources').splitlines() if 'NexiGo' in l)
    result['capture']['nexigo'] = capture(webcam,'nexigo.wav')
    # 12 seconds, 24 x 75 ms pulses, peak <= -18 dBFS, explicitly routed.
    t = np.arange(RATE*12)/RATE
    phase = t % .5
    envelope = np.clip(np.minimum(phase/.003,(.075-phase)/.003),0,1)
    ref = envelope * .04 * sum(np.sin(2*np.pi*f*phase) for f in (400,2200,4000))
    ref = (ref*32767).astype('<i2').tobytes()
    wav('far.wav',ref)
    p = record(original)
    play = None
    try:
        prefix = p.stdout.read(RATE*2)
        play = sp.Popen(['paplay','-d',sink,'--client-name=spec009-f4','--volume=32768',str(RAW/'far.wav')])
        snapshot('duplex.json')
        data = prefix + p.stdout.read(RATE*2*14)
        assert play.wait(timeout=5)==0
        wav('bleed.wav',data)
        x = normalized(data); r = normalized(ref)
        # Full-reference matched projection over all valid alignment offsets.
        n = 1 << (len(x)+len(r)-1).bit_length()
        dot = np.fft.irfft(np.fft.rfft(x,n)*np.conj(np.fft.rfft(r,n)),n)[:len(x)-len(r)+1]
        lag = int(np.argmax(abs(dot)))
        seg = x[lag:lag+len(r)]
        projection = float(dot[lag]/np.dot(r,r))
        result['bleed'] = dict(stats(data), referencePeakDbfs=db(np.max(abs(r))), projectedRmsDbfs=db(abs(projection)*np.sqrt(np.mean(r*r))), correlation=float(dot[lag]/(np.linalg.norm(seg)*np.linalg.norm(r))) if np.linalg.norm(seg) else None, lagMs=lag/RATE*1000, streamVolumePercent=50, nonzeroSeconds=1.8)
    finally:
        if play is not None: stop(play)
        stop(p)
    # Check a persistent default-target stream's route and delivered PCM.
    p=record('@DEFAULT_SOURCE@')
    try:
        p.stdout.read(RATE*2)
        result['switch'] = []
        for target in (webcam,original):
            start=time.monotonic()
            sp.check_call(['pactl','set-default-source',target])
            expected=next(l.split()[0] for l in cmd('pactl','list','short','sources').splitlines() if l.split()[1]==target)
            observations=[]
            while time.monotonic()-start < 2.5:
                chunk=p.stdout.read(RATE*2//20)
                streams=json.loads(cmd('pactl','-f','json','list','source-outputs'))
                owned=next(s for s in streams if s['properties'].get('application.process.id')==str(p.pid))
                elapsed=time.monotonic()-start
                observations.append([elapsed, str(owned['source'])==expected,stats(chunk)['rmsDbfs']])
                if observations[-1][1]: break
            result['switch'].append(dict(target='nexigo' if target==webcam else 'hyperx',observations=observations))
    finally:
        stop(p)
finally:
    sp.call(['pactl','set-default-source',original])
    sp.call(['pactl','set-card-profile',card,profile])
    sp.call(['pw-metadata','-n','default','0','default.configured.audio.source',configured,'Spa:String:JSON'])
    result['cleanup'] = dict(defaultRestored=cmd('pactl','get-default-source')==original, modulesUnchanged=cmd('pactl','list','short','modules')==modules, displayUnchanged=cmd('kscreen-doctor','-o')==mode)
    result['ended']=time.strftime('%Y-%m-%d %H:%M:%S %Z')
    (ROOT/'fedora-f4-audio.json').write_text(json.dumps(result,indent=2)+'\n')
