// Load the existing web build beside the voice harness without a relay or account.
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { createServer } from "vite";

const root = fileURLToPath(new URL("./browser/", import.meta.url));
const server = await createServer({
  root,
  server: { host: "127.0.0.1", port: 5179, strictPort: true, fs: { allow: [root, process.cwd() + "/node_modules"] } },
});
let browser;
try {
  await server.listen();
  browser = await chromium.launch();
  const page = await browser.newPage();
  // Serve only the two generated files, without expanding Vite's file access.
  for (const file of ["chat_core.js", "chat_core_bg.wasm"]) {
    const path = fileURLToPath(new URL("../../web/src/generated/" + file, import.meta.url));
    await page.route("http://127.0.0.1:5179/" + file, route => route.fulfill({ path }));
  }
  await page.goto("http://127.0.0.1:5179/voice.html");
  await page.click("#unlock");
  await page.waitForFunction(() => window.ready?.(), null, { timeout: 10000 });
  await page.evaluate(async () => {
    const wasm = await import("/chat_core.js");
    await wasm.default();
    const client = new wasm.BrowserClient();
    try {
      const consent = await window.prepare("A");
      if (consent.state !== "running") throw new Error("Audio graph did not start");
    } finally {
      client.free();
      await window.stopVoice();
    }
  });
  console.log("PASS Chromium", browser.version(), "BrowserClient + voice worklet");
} finally {
  await browser?.close();
  await server.close();
}
