// Reduce gitignored raw trial summaries to a portable, sanitized gate report.
import { readFileSync, writeFileSync } from "node:fs";
import { measureVoice, stats } from "./voice-measure.mjs";

const ids = process.argv.slice(2);
const [id, recheck, retry] = ids;
if (!id || ids.length > 3 || new Set(ids).size !== ids.length || ids.some(value => !/^[\w-]+$/.test(value))) {
  throw new Error("Usage: node summarize-voice.mjs <matrix-id> [clean-recheck-id] [fallback-retry-id]");
}
const performanceTrials = [
  ...Array.from({ length: 10 }, (_, i) => "join-" + (i + 1)),
  "steady-1", "steady-2", "steady-3",
];
const rows = {
  probe: ["probe"],
  clean: performanceTrials,
  shaped: performanceTrials,
  fallback: performanceTrials,
  restore: ["restore"],
  "bad-cert": ["bad-cert"],
  webkit: ["steady"],
};
const read = path => {
  try { return readFileSync(path, "utf8"); }
  catch(e) { if(e.code==="ENOENT") return ""; throw e; }
};

const count = (text, handle) => {
  const m = text?.match(new RegExp("qdisc netem "+handle+":[^\\n]*\\n\\s*Sent (\\d+) bytes (\\d+) pkt \\(dropped (\\d+)"));
  return m ? {bytes:Number(m[1]), packets:Number(m[2]), drops:Number(m[3])} : null;
};
const drop = text => {
  const m = text?.match(/^\s*(\d+)\s+(\d+)\s+DROP\s+(?:udp|17)\s+.*dpt:4443/m);
  return m ? {packets:Number(m[1]),bytes:Number(m[2])} : null;
};
const delta = (before,after) => before && after ? Object.fromEntries(Object.keys(before).map(k=>[k,after[k]-before[k]])) : null;
function summarize(id, row) {
  const exits = read("logs/"+id+"-exits.log");
  const raw = "results/raw/"+id+"-"+row;
  const source = read(raw+"/summary.json");
  const data = source ? JSON.parse(source) : [];
  const trials = data.map(trial => {
    // Preserve the original runner status and score every row from its raw samples
    // with the same calibrated calculation.
    const runnerStatus = trial.status;
    const samples=["A","B"].map(peer=>read(raw+"/"+trial.name+"-"+peer+".jsonl").trim().split("\n").filter(Boolean).map(JSON.parse));
    measureVoice(row,trial,samples);
    const {name, status, steadySeconds, actualSeconds, completedAt, directions, participants, relay, transports, protocols, measurementBlocked} = trial;
    const result = {run:id,name,status,runnerStatus,calibration:trial.calibration,steadySeconds,actualSeconds,completedAt,directions,participants,relay,transports,protocols,measurementBlocked,
      attempts:trial.attempts?.map(peer=>peer.map(a=>a.name)),
      errorCounts:trial.failures?.map(peer=>peer.length)};
    if (steadySeconds) {
      result.windowMs = trial.measuredEnd - trial.measuredStart;
      result.steadySamples = samples.map(items => items.filter(s => s.phase === "steady").length);
      if (status === "PASS" && row !== "probe" &&
          (steadySeconds !== (row === "webkit" ? 900 : 300) ||
           result.windowMs !== 1000 * steadySeconds || actualSeconds < 30 + steadySeconds ||
           samples.some(items => !items.some(s => s.phase === "tail")))) {
        result.status = "BLOCKED";
        result.incomplete = true;
      }
    }
    const browserLog = read(raw+"/"+trial.name+"-browser.jsonl").trim().split("\n")
      .filter(Boolean).map(JSON.parse);
    for (const [i,peer] of ["A","B"].entries()) {
      if (browserLog.some(event=>event.peer===peer &&
          (event.attempt?.name==="WebSocket" || event.text?.includes("WebSocket connection to 'wss://")))) {
        result.attempts[i] = [...new Set([...result.attempts[i],"WebSocket"])];
      }
    }
    // A rejected positive-control certificate means ordinary trusted TLS was
    // never established. Keep the runner failure but classify that setup as
    // blocked, unless this is the deliberately untrusted negative control.
    if (["fallback","webkit"].includes(row) && result.transports.every(t=>!t.length) &&
        browserLog.some(event=>/ERR_CERT_AUTHORITY_INVALID|certificate.*(?:invalid|untrusted)/i.test(event.text ?? ""))) {
      result.tlsSetupError = true;
      result.status = "BLOCKED";
    }
    if (row==="shaped" || (row==="probe" && trial.networkBefore)) {
      result.impairment = ["10","20"].map(handle=>delta(count(trial.networkBefore?.tc,handle),count(trial.networkAfter?.tc,handle)));
      if (!result.impairment.every(q=>q && q.packets>0 && (!steadySeconds || q.drops>0))) result.status="BLOCKED";
    }
    if (row==="fallback") {
      result.udpDrop=delta(drop(trial.networkBefore?.firewall),drop(trial.networkAfter?.firewall));
      if (!result.udpDrop || result.udpDrop.packets<=0) result.status="BLOCKED";
    }
    return result;
  });

  const exitLines = exits.split("\n").filter(line=>line.split(" ")[1]===row);
  const line = exitLines.at(-1);
  const exitCode = line && /^\d+$/.test(line.split(" ")[2]) ? Number(line.split(" ")[2]) : null;
  const joins = trials.filter(t=>t.name.startsWith("join-") || ["restore","bad-cert"].includes(row));
  const joinMs = [0, 1].map(i => {
    const values = joins.map(t => t.directions[i]?.joinMs);
    return stats(values.every(Number.isFinite) ? values : []);
  });
  const joinP95Ms = joinMs.map(s => s.p95);
  const result = {exitCode, runnerExits:exitLines, raw, joinMs, joinP95Ms, trials};
  if (row === "fallback" || row === "shaped") {
    // The supervisor only launches these rows after curl succeeds.
    result.tcpControl = /^[a-f0-9]{64}$/i.test(read("logs/"+id+"-tcp-control.log").trim().slice(-64));
  }
  return result;
}

function score(row, result) {
  const { trials } = result;
  result.missing = rows[row].filter(name => !trials.some(t => t.name === name));
  // Only invalid timing intervals can be replaced. Never drop a failed repeat.
  const required = rows[row].filter(name => name.startsWith("steady")).length;
  const valid = trials.filter(t => t.steadySeconds && t.status !== "BLOCKED");
  result.validSteadyIntervals = valid.length;
  const blocked = result.tcpControl === false || result.missing.length || valid.length < required ||
    trials.some(t => t.status === "BLOCKED" && !(t.steadySeconds && t.measurementBlocked));
  result.status = trials.some(t => t.status === "FAIL") ? "FAIL" : blocked ? "BLOCKED" : "PASS";
  return result;
}

const report = {};
for (const row of Object.keys(rows)) {
  const initial = summarize(id, row);
  if (row === "clean" && recheck) {
    const extra = summarize(recheck, row);
    if (!extra.trials.length || extra.trials.some(t => !t.steadySeconds)) {
      throw new Error("Clean recheck must contain steady intervals only");
    }
    initial.supplementalRaw = extra.raw;
    initial.runnerExits.push(...extra.runnerExits);
    initial.trials.push(...extra.trials);
  }
  report[row] = score(row, initial);
  if (row === "fallback" && retry) {
    const replacement = score(row, summarize(retry, row));
    replacement.original = report[row];
    if (replacement.original.status === "FAIL") replacement.status = "FAIL";
    report[row] = replacement;
  }
}
const probe = report.probe;
delete report.probe;
const statuses = Object.values(report).map(row => row.status);
const status = statuses.includes("FAIL") ? "FAIL" : statuses.includes("BLOCKED") ? "PARTIAL" : "PASS";
const out = {run:id,generatedAt:new Date().toISOString(),status,diagnostic:probe,rows:report};
writeFileSync("results/"+id+"-summary.json",JSON.stringify(out,null,2)+"\n");
