import * as Publish from "@moq/publish";
import * as Watch from "@moq/watch";
import { Clock, Connection, Origin, Path } from "@moq/net";

const events = [];
const now = () => performance.timeOrigin + performance.now();
const clock = (context) => {
  const before = now();
  const frame = context.currentTime * context.sampleRate;
  const after = now();
  return { frame, time: (before + after) / 2, span: after - before, rate: context.sampleRate };
};
const record = (type, context, data) => events.push({ type, ...data, clock: clock(context) });

let sourceContext, source, destination, capture, encoder, publish, watch, sync, decoder, selection, session;
let outgoing, incoming, playbackContext, timer, started, failure, attempts = [];
let playbackSink, sinkMode;
let consent;
const initialize = async () => {
  sourceContext = new AudioContext({ sampleRate: 48000 });
  await sourceContext.resume();
  await sourceContext.audioWorklet.addModule("/pulses.js");
  consent = { time: now(), state: sourceContext.state, activation: navigator.userActivation?.hasBeenActive };
};
document.querySelector("#unlock").onclick = () => initialize().catch(e => { failure = String(e); });
window.prepare = async (peer) => {
  source = new AudioWorkletNode(sourceContext, "pulse-source", {
    numberOfInputs: 0, outputChannelCount: [1], processorOptions: { peer },
  });
  destination = new MediaStreamAudioDestinationNode(sourceContext, { channelCount: 1 });
  source.connect(destination);
  source.port.onmessage = ({ data }) => record("sent", sourceContext, data);
  // Keep the graph running with an explicitly silent destination.
  const silent = new GainNode(sourceContext, { gain: 0 });
  source.connect(silent).connect(sourceContext.destination);
  return consent;
};
window.ready = () => consent || failure;
window.voiceStarted = () => started;
window.startVoice = async ({ peer, run, url, hash, mode }) => {
  started = now();
  // Observe browser connection attempts without changing their behavior.
  for (const name of ["WebTransport", "WebSocket"]) {
    if (!globalThis[name]) continue;
    globalThis[name] = new Proxy(globalThis[name], {
      construct(target, args, newTarget) {
        attempts.push({ name, time: now() });
        return Reflect.construct(target, args, newTarget);
      },
    });
  }
  outgoing = new Origin.Producer();
  incoming = new Origin.Producer();
  publish = new Publish.Broadcast({ origin: outgoing, name: Path.from("spike", run, peer + ".hang"), onDemand: "off" });
  capture = new Publish.Audio.Capture({ source: { track: destination.stream.getAudioTracks()[0], kind: "voice" }, sampleRate: 48000, channelCount: 1 });
  encoder = new Publish.Audio.Encoder("audio/voice", { broadcast: publish, capture, config: { codec: { mime: "opus", bitrate: 32000 } } });
  watch = new Watch.Broadcast({ origin: incoming, name: Path.from("spike", run, (peer === "A" ? "B" : "A") + ".hang") });
  sync = new Watch.Sync({ delay: Clock.Duration.millis(100) });
  selection = new Watch.Audio.Source({ broadcast: watch });
  decoder = new Watch.Audio.Decoder({ source: selection, sync });
  timer = setInterval(async () => {
    const context = decoder.out.context.peek();
    const root = decoder.out.root.peek();
    if (context && root && playbackContext !== context) {
      playbackContext = context;
      try {
        await context.resume();
        await context.audioWorklet.addModule("/pulses.js");
        const detector = new AudioWorkletNode(context, "pulse-detect");
        detector.port.onmessage = ({ data }) => record("played", context, data);
        // A real-time digital destination is kept active by consuming its
        // track in the already-running source context. The downstream gain is
        // zero; the graph never connects remote PCM to an audible output.
        const digital = context.createMediaStreamDestination();
        root.connect(detector).connect(digital);
        const monitor = sourceContext.createMediaStreamSource(digital.stream);
        const silent = new GainNode(sourceContext, { gain: 0 });
        monitor.connect(silent).connect(sourceContext.destination);
        playbackSink = { digital, monitor, silent };
        sinkMode = "digital-stream";

      } catch (e) { failure = String(e); }
    }
  }, 10);
  source.port.postMessage("start");
  try {
    session = await Connection.connect({
      url: new URL(url), publish: outgoing.consume(), consume: incoming,
      webtransport: { serverCertificateHashes: [{ value: hash }] },
      websocket: { enabled: mode !== "wt" },
      timeout: Clock.Duration.secs(8),
    });
  } catch (e) { failure = String(e); }
};
window.sampleVoice = async () => ({
  now: now(), started, consent, failure, attempts, sinkMode, transport: session?.transport, protocol: session?.version,
  encoder: encoder?.out.stats.peek(), catalog: encoder?.out.catalog.peek(),
  decoder: decoder?.out.stats.peek(), selected: selection?.out.config.peek(),
  errors: [encoder?.out.error.peek(), decoder?.out.error.peek(), watch?.out.error.peek(), selection?.out.error.peek()].filter(Boolean).map(String),
  stalled: decoder?.out.stalled.peek(), sourceClock: sourceContext && clock(sourceContext),
  playbackClock: playbackContext && clock(playbackContext),
  events: events.splice(0), transportStats: session && await session.stats().catch(() => undefined),
});
window.stopVoice = async () => {
  clearInterval(timer);
  playbackSink?.monitor.disconnect();
  playbackSink?.silent.disconnect();
  decoder?.close(); selection?.close(); sync?.close(); watch?.close(); encoder?.close(); capture?.close(); publish?.close();
  await session?.close();
  incoming?.close(); outgoing?.close();
  await sourceContext?.close();
};
