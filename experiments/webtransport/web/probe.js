const status = document.querySelector("#status");
const client = new URLSearchParams(location.search).get("client") ?? "browser";

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function withDeadline(promise, milliseconds, message) {
  let timer;
  try {
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(message)), milliseconds);
    });
    return await Promise.race([promise, deadline]);
  } finally {
    clearTimeout(timer);
  }
}

async function connectWebTransport(hash) {
  const session = new WebTransport(`https://${location.host}/session`, {
    serverCertificateHashes: [{ algorithm: "sha-256", value: hash }],
  });
  // A failed handshake can reject both promises.
  void session.closed.catch(() => {});
  try {
    await withDeadline(session.ready, 1000, "WebTransport handshake timed out");
    return session;
  } catch (error) {
    session.close();
    throw error;
  }
}

async function webTransportExchange(session, cursor, expectedEvents) {
  try {
    await withDeadline((async () => {
      const stream = await session.createBidirectionalStream();
      const writer = stream.writable.getWriter();
      await writer.write(new TextEncoder().encode(`after ${cursor}`));
      await writer.close();
      check(await new Response(stream.readable).text() === "ok", "Unexpected reply");

      const reader = session.incomingUnidirectionalStreams.getReader();
      const { value, done } = await reader.read();
      reader.releaseLock();
      check(!done, "Missing event stream");
      check(await new Response(value).text() === expectedEvents, "Unexpected events");

      session.close({ closeCode: 0, reason: "probe reconnect" });
      await session.closed;
    })(), 5000, `WebTransport exchange after ${cursor} timed out`);
  } finally {
    session.close();
  }
}

async function webSocketExchange(cursor, expectedEvents) {
  const url = new URL("/ws", location.href);
  url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
  const socket = new WebSocket(url);
  const expected = ["ok", expectedEvents];
  let received = 0;
  try {
    const exchange = new Promise((resolve, reject) => {
      socket.onopen = () => socket.send(`after ${cursor}`);
      socket.onmessage = ({ data }) => {
        if (received >= expected.length || data !== expected[received]) {
          reject(new Error("Unexpected WebSocket message"));
          return;
        }
        received += 1;
      };
      socket.onerror = () => reject(new Error("WebSocket connection failed"));
      socket.onclose = ({ code, wasClean }) => {
        if (code === 1000 && wasClean && received === expected.length) resolve();
        else reject(new Error("WebSocket closed before completing the exchange"));
      };
    });
    await withDeadline(exchange, 5000, `WebSocket exchange after ${cursor} timed out`);
  } finally {
    socket.close();
  }
}

async function run() {
  let hash;
  if (isSecureContext && typeof WebTransport === "function") {
    const response = await fetch("/fingerprint");
    const fingerprint = await response.text();
    check(response.ok && /^[0-9a-f]{64}$/.test(fingerprint), "Invalid certificate fingerprint");
    hash = Uint8Array.from(fingerprint.match(/../g), (byte) => parseInt(byte, 16));
  }

  const transports = [];
  for (const [cursor, events] of [[0, "1 first\n2 second\n"], [2, "3 third\n"]]) {
    let session;
    if (hash) {
      try {
        session = await connectWebTransport(hash);
      } catch (error) {
        console.info("WebTransport unavailable, using WebSocket", error);
        hash = undefined;
      }
    }
    if (session) {
      await webTransportExchange(session, cursor, events);
      transports.push("WebTransport");
    } else {
      await webSocketExchange(cursor, events);
      transports.push("WebSocket");
    }
  }
  return transports.join(" → ");
}

try {
  const transports = await run();
  status.textContent = `${client}: PASS via ${transports} (request, events 1–2, close, reconnect, event 3)`;
} catch (error) {
  status.textContent = `${client}: FAIL (${error.name}: ${error.message})`;
}
await fetch("/result", { method: "POST", body: status.textContent });
