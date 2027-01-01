#!/usr/bin/python3
"""Matched unpaced H.264 encode control on a temporary captured chart segment."""
import json
import os
import subprocess
import sys
import time

segment, software_ffmpeg, software_libs = sys.argv[1:]
frames = os.path.getsize(segment) // (1920 * 1080 * 3 // 2)
if not frames:
    raise RuntimeError("no captured chart segment")
results = []
query = ["nvidia-smi", "--query-gpu=utilization.gpu,utilization.encoder,memory.used", "--format=csv,noheader,nounits"]
for encoder, binary, env, tuning in [
    ("h264_nvenc", "/usr/bin/ffmpeg", os.environ.copy(), ["-preset","p4","-tune","ull","-rc","cbr"]),
    ("libx264", software_ffmpeg, dict(os.environ, LD_LIBRARY_PATH=software_libs), ["-preset","veryfast","-tune","zerolatency"]),
]:
    command = [binary, "-hide_banner","-loglevel","verbose","-nostdin","-stream_loop","19",
               "-f","rawvideo","-pixel_format","yuv420p","-video_size","1920x1080","-framerate","60","-i",segment,
               "-c:v",encoder,*tuning,"-b:v","8M","-maxrate","8M","-bufsize","8M","-g","60","-bf","0",
               "-f","null","-"]
    baseline = subprocess.check_output(query,text=True).strip()
    start = time.monotonic()
    with open("logs/fedora-f2b-"+encoder+".log","w") as log:
        process = subprocess.Popen(["/usr/bin/time","-f","F2B_RESOURCE %U %S %M",*command],env=env,stdout=log,stderr=log)
        samples = []
        while process.poll() is None:
            samples.append(subprocess.check_output(query,text=True).strip())
            time.sleep(.15)
        elapsed = time.monotonic()-start
    logs = open("logs/fedora-f2b-"+encoder+".log").read().splitlines()
    usage = next((line.split()[1:] for line in logs if line.startswith("F2B_RESOURCE ")), ["0","0","0"])
    results.append(dict(source=os.environ.get("F2B_SOURCE", "portal-captured chart segment"),encoder=encoder,status=process.returncode,sourceFrames=frames,encodedFrames=frames*20 if process.returncode==0 else None,
                        elapsedSeconds=elapsed,fps=frames*20/elapsed if process.returncode==0 else None,
                        meanCores=(float(usage[0])+float(usage[1]))/elapsed,
                        peakRSSMiB=float(usage[2])/1024,baselineGPU=baseline,gpuSamples=samples,
                        gpuColumns=["gpu_percent","encoder_percent","memory_MiB"],
                        evidence=[line for line in logs if any(k in line.lower() for k in ["nvenc","libx264","frames encoded","error","failed","speed="])][-25:]))
    print(json.dumps(results[-1]),flush=True)
with open("results/fedora-f2b-encode.json","w") as output:
    json.dump(results,output,indent=2)
