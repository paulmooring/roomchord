// S4 counter/paint probe with two explicitly configured high-resolution rungs.
import { readFileSync, writeFileSync } from "node:fs";
const result={};
for (const row of ["s7-1440","s7-4k"]) {
  const directory="results/raw/s7-quality-"+row;
  try {
    const [trial]=JSON.parse(readFileSync(directory+"/summary.json"));
    const environment=JSON.parse(readFileSync(directory+"/environment.jsonl","utf8").trim().split("\n")[0]);
    const keys=["completed","seconds","joinMs","expectedFrames","generated","distinct","distinctFps",
      "windowCompliance","missingLatePercent","latencyMs","clockBoundMs","clockAlignment",
      "payloadMbps","receiveMbps","publisherResources","watcherResources","observedGeometry","transport","protocol","errors"];
    result[row]={config:environment.config, ...Object.fromEntries(keys.map(key=>[key,trial[key]])),
      hardwareLog:trial.backend[0].filter(line=>line.includes("hardware")).map(line=>line.trim()),
      decoderProperties:trial.backend[1].media.flatMap(item=>item.properties??[]).filter(p=>
        ["kVideoDecoderName","kIsPlatformVideoDecoder"].includes(p.name))};
  } catch(error) {
    result[row]={error:String(error)};
  }
}
writeFileSync("results/s7-quality-summary.json",JSON.stringify(result,null,2)+"\n");
