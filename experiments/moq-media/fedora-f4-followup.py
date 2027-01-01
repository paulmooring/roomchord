import subprocess as s,json,time,wave, numpy as np
from pathlib import Path
r=Path(__file__).resolve().parent / 'results/raw-f4'
cmd=lambda *a:s.check_output(a,text=True).strip()
orig=cmd('pactl','get-default-source'); sink=cmd('pactl','get-default-sink'); card=next(l.split()[1] for l in cmd('pactl','list','short','cards').splitlines() if 'NexiGo' in l)
assert 'HyperX' in orig and 'HyperX' in sink
meta=next(l.split("value:'")[1].split("' type:")[0] for l in cmd('pw-metadata','-n','default').splitlines() if "key:'default.configured.audio.source'" in l)
processes=[]
result={}
def rec(source):
 p=s.Popen(['parec','-d',source,'--format=s16le','--rate=48000','--channels=1','--latency-msec=20','--client-name=spec009-f4-followup'],stdout=s.PIPE);processes.append(p);return p
def level(b):
 x=np.frombuffer(b,dtype='<i2').astype(float)/32768;return 20*np.log10(max(1e-10,np.sqrt(np.mean(x*x))))
try:
 # Start from a confirmed HyperX default before introducing webcam.
 s.check_call(['pactl','set-default-source',orig]); p=rec('@DEFAULT_SOURCE@'); p.stdout.read(96000)
 s.check_call(['pactl','set-card-profile',card,'input:analog-stereo']); webcam=next(l.split()[1] for l in cmd('pactl','list','short','sources').splitlines() if 'NexiGo' in l)
 result['switch']={}
 for target,label in [(webcam,'nexigo'),(orig,'hyperx')]:
  start=time.monotonic();s.check_call(['pactl','set-default-source',target]); expected=next(l.split()[0] for l in cmd('pactl','list','short','sources').splitlines() if l.split()[1]==target);obs=[]
  while time.monotonic()-start<2.5:
   b=p.stdout.read(4800); streams=json.loads(cmd('pactl','-f','json','list','source-outputs')); owned=next(x for x in streams if x['properties'].get('application.process.id')==str(p.pid)); obs.append([time.monotonic()-start,str(owned['source'])==expected,float(level(b))])
  result['switch'][label]=obs
 p.terminate();p.wait();s.check_call(['pactl','set-card-profile',card,'off'])
 # 4 s additional (0.6 s audible pulses), sample active graph.
 with wave.open(str(r/'far.wav')) as f: frames=f.readframes(48000*4)
 with wave.open(str(r/'far-short.wav'),'wb') as f:f.setparams((1,2,48000,0,'NONE','not compressed'));f.writeframes(frames)
 p=rec(orig); p.stdout.read(48000)
 play=s.Popen(['paplay','-d',sink,'--client-name=spec009-f4-followup','--volume=32768',str(r/'far-short.wav')]);processes.append(play)
 p.stdout.read(96000); d=json.loads(cmd('pw-dump'));(r/'duplex-active.json').write_text(json.dumps(d));
 nodes={o['id']:o['info'] for o in d if o['type'].endswith(':Node')}; links=[o['info'] for o in d if o['type'].endswith(':Link')];
 ids={i for i,n in nodes.items() if 'HyperX' in n.get('props',{}).get('node.name','') or n.get('props',{}).get('application.name')=='spec009-f4-followup'}
 result['nodes']=[{'id':i,'class':nodes[i]['props'].get('media.class'),'state':nodes[i]['state']} for i in sorted(ids)]
 result['links']=[{'from':l['output-node-id'],'to':l['input-node-id'],'state':l['state']} for l in links if l['output-node-id'] in ids and l['input-node-id'] in ids]
 p.stdout.read(96000*4);result['playExit']=play.wait(timeout=5)
finally:
 for p in processes:
  if p.poll() is None:p.terminate()
  p.wait(timeout=5)
 s.call(['pactl','set-default-source',orig]);s.call(['pactl','set-card-profile',card,'off']);s.call(['pw-metadata','-n','default','0','default.configured.audio.source',meta,'Spa:String:JSON']);result['defaultRestored']=cmd('pactl','get-default-source')==orig
 (r.parent/'fedora-f4-followup.json').write_text(json.dumps(result,indent=2)+'\n')
