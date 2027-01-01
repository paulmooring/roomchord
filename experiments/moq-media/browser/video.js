import * as Publish from "@moq/publish";
import * as Watch from "@moq/watch";
import { Clock, Connection, Origin, Path } from "@moq/net";

const now = () => performance.timeOrigin + performance.now();
const canvas = document.querySelector("#chart");
const events = [];
let capture, encoder, publish, watch, sync, selection, decoder, renderer, session;
let outgoing, incoming, timer, animation, stopped = false, failure, started;
let lastId, lastObserved, disposePaint;

// Capture actual WebCodecs configurations and observable output metadata.
// Hardware acceleration preference is merely a request, not a backend report.
const configs = [];
for (const name of ["VideoEncoder", "VideoDecoder"]) {
  const prototype = globalThis[name].prototype;
  const original = prototype.configure;
  prototype.configure = function(config) {
    configs.push({name, config: {...config, description: undefined}});
    return original.call(this, config);
  };
}
const backgrounds = new Map();
function draw(ctx, width, height, id, time, highMotion) {
  const phase = highMotion ? id % 31 : Math.floor(id / 2) % 7;
  if (!backgrounds.has(phase)) {
    const bg = new OffscreenCanvas(width,height);
    const tiles = bg.getContext("2d");
    if (highMotion) {
      const gradient = tiles.createLinearGradient(0,0,width,height);
      gradient.addColorStop(0, `hsl(${phase*13},70%,30%)`);
      gradient.addColorStop(1, `hsl(${phase*13+150},70%,65%)`);
      tiles.fillStyle = gradient;
      tiles.fillRect(0,0,width,height);
      for (let y=32; y<height; y+=8) {
        for (let x=0; x<width; x+=8) {
          if ((Math.floor(x/128)+Math.floor(y/128))%3!==0) continue;
          const noise = Math.imul(x+phase*31,73856093)^Math.imul(y,19349663);
          const v = (noise>>>16)&255;
          tiles.fillStyle = `rgb(${v},${v},${v})`;
          tiles.fillRect(x,y,8,8);
        }
      }
    } else for (let y = 0; y < height; y += 32) {
      for (let x = 0; x < width; x += 32) {
        const v = 32 + ((x / 32 * 17 + y / 32 * 31 + phase) % 7) * 30;
        tiles.fillStyle = `rgb(${v},${v},${v})`;
        tiles.fillRect(x, y, 32, 32);
      }
    }
    backgrounds.set(phase,bg);
  }
  ctx.drawImage(backgrounds.get(phase),0,0);
  ctx.fillStyle = "white";
  ctx.fillRect(id * 13 % (width - 160), 32 + id * 7 % (height - 192), 160, 160);
  for (let bit = 0; bit < 56; bit++) {
    const value = bit < 24 ? id >>> bit : (time >>> 0) >>> (bit - 24);
    ctx.fillStyle = value & 1 ? "white" : "black";
    ctx.fillRect(bit * 16, 0, 16, 16);
  }
}
window.startVideo = async ({ run, url, hash, publisher, width, height, fps, bitrate, codec, paintedObserver = true, cellWidth = 16, cellHeight = 16, high_motion = false }) => {
  started = now();
  try {
    canvas.width = width;
    canvas.height = height;
    outgoing = new Origin.Producer();
    incoming = new Origin.Producer();
    const name = Path.from("spike", run, "video.hang");
    if (publisher) {
      const ctx = canvas.getContext("2d");
      publish = new Publish.Broadcast({ origin: outgoing, name, onDemand: "off" });
      let controller;
      const frames = new ReadableStream({start(c){controller=c;}, cancel(){stopped=true;}});
      capture = new Publish.Video.Capture({ source: { frames, frameRate:fps } });
      encoder = new Publish.Video.Encoder("video/main", {
        broadcast: publish, capture,
        config: { codec, maxBitrate: bitrate, frameRate: fps, join: Clock.Duration.secs(1) },
      });
      const base = now();
      let last = -1;
      const tick = () => {
        if (stopped) return;
        const time = now();
        const id = Math.floor((time - base) * fps / 1000);
        if (id !== last) {
          draw(ctx, width, height, id, time, high_motion);
          if (controller.desiredSize > 0) controller.enqueue(new VideoFrame(canvas,{timestamp:Math.round(Publish.MediaClock.now().asMicros())}));
          events.push({kind:"sent", id, time});
          last = id;
        }
        timer = setTimeout(tick, Math.max(0, base + (id + 1) * 1000 / fps - now()));
      };
      tick();
    } else {
      watch = new Watch.Broadcast({origin: incoming, name});
      sync = new Watch.Sync({delay: Clock.Duration.millis(100)});
      selection = new Watch.Video.Source({broadcast: watch});
      decoder = new Watch.Video.Decoder({source: selection, sync});
      // This is the same upstream Canvas2D renderer. Request a readback-
      // optimized surface before it opens the context for the measurement.
      const ctx = canvas.getContext("2d", {willReadFrequently: paintedObserver});
      renderer = new Watch.Video.Renderer({decoder, canvas, visible:"always", backend:"2d"});
      const readCounter = timestamp => {
        if (stopped || timestamp === undefined) return;
        try {
          const pixels = ctx.getImageData(0, Math.floor(cellHeight/2), Math.ceil(56*cellWidth), 1).data;
          let id = 0, stamp = 0;
          for (let bit = 0; bit < 56; bit++) {
            const on = pixels[Math.floor((bit + 0.5) * cellWidth) * 4] > 128 ? 1 : 0;
            if (bit < 24) id |= on << bit;
            else stamp |= on << (bit - 24);
          }
          if (id !== lastId) {
            events.push({kind:"rendered", id, stamp:stamp >>> 0, time:now(),
              pts:timestamp.asMicros(), width:canvas.width,height:canvas.height});
            lastId = id;
            lastObserved = {id,stamp:stamp >>> 0};
          }
        } catch (e) { failure = String(e); }
      };
      // Watch's renderer reports the timestamp only after painting. An
      // independent animation callback can miss media-timed canvas paints.
      if (paintedObserver) disposePaint = renderer.out.timestamp.subscribe(readCounter);
      let rafId;
      const observe = () => {
        if (stopped) return;
        if (!paintedObserver) readCounter(renderer.out.timestamp.peek());
        else if (lastObserved && rafId !== lastObserved.id) {
          events.push({kind:"raf",...lastObserved,time:now()});
          rafId = lastObserved.id;
        }
        animation = requestAnimationFrame(observe);
      };
      animation = requestAnimationFrame(observe);
    }
    session = await Connection.connect({
      url: new URL(url), publish: outgoing.consume(), consume: incoming,
      webtransport: {serverCertificateHashes:[{value:hash}]},
      websocket:{enabled:false}, timeout: Clock.Duration.secs(8),
    });
  } catch (e) { failure = String(e); }
};
window.sampleVideo = () => ({
  now: now(), started, failure, transport:session?.transport, protocol:session?.version,
  encoder:encoder?.out.stats.peek(), catalog:encoder?.out.catalog.peek() ?? selection?.out.config.peek(),
  resolved:encoder?.out.resolved.peek(), decoder:decoder?.out.stats.peek(),
  errors:[encoder,watch,selection,decoder,renderer].map(v=>v?.out.error.peek()).filter(Boolean).map(String),
  configs:configs.splice(0), events:events.splice(0),
});
window.stopVideo = async () => {
  stopped = true;
  clearTimeout(timer); cancelAnimationFrame(animation);
  disposePaint?.(); renderer?.close(); decoder?.close(); selection?.close(); sync?.close(); watch?.close();
  encoder?.close(); capture?.close(); publish?.close();
  await session?.close(); outgoing?.close(); incoming?.close();
};
