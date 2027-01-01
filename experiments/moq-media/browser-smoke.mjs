import { X509Certificate } from "node:crypto";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { createServer } from "vite";

const root = fileURLToPath(new URL("./browser/", import.meta.url));
const cert = new X509Certificate(await readFile(new URL("./certs/localhost.pem", import.meta.url)));
const hash = cert.fingerprint256.replaceAll(":", "").toLowerCase();
const server = await createServer({
  root,
  server: { host: "127.0.0.1", port: 5179, strictPort: true, fs: { deny: ["**/certs/**", "**/*.key", "**/*.pem"] } },
});
let browser;
try {
  await server.listen();
  browser = await chromium.launch({ headless: true });
  console.log(`Chromium ${browser.version()}`);
  const page = await browser.newPage();
  page.on("console", (message) => console.log(`browser ${message.type()}: ${message.text()}`));
  page.on("pageerror", (error) => console.error(error));
  await page.goto("http://127.0.0.1:5179/", { timeout: 10000 });
  await page.waitForFunction(() => typeof window.smoke === "function", null, { timeout: 10000 });
  const result = await page.evaluate((hash) => window.smoke(hash), hash);
  console.log(result);
  if (!result.startsWith("PASS browser transport=webtransport")) process.exitCode = 1;
} finally {
  await browser?.close();
  await server.close();
}
