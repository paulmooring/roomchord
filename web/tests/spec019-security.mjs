// Inspect the production bundle and Tauri capability boundary without modifying CSP.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
const root=new URL("../..",import.meta.url);
const config=JSON.parse(readFileSync(new URL("desktop/src-tauri/tauri.conf.json",root),"utf8"));
const permissions=JSON.parse(readFileSync(new URL("desktop/src-tauri/capabilities/default.json",root),"utf8"));
assert.equal(config.app.security.csp,"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost https://* wss://*; object-src 'none'; base-uri 'none'; form-action 'self'");
assert.deepEqual(permissions.permissions,["core:event:allow-listen","core:event:allow-unlisten","core:webview:allow-set-webview-zoom"]);
const dist=new URL("web/dist/",root);
for(const name of readdirSync(new URL("assets/",dist))){
  if(!/\.(js|css)$/.test(name))continue;
  const text=readFileSync(new URL(join("assets",name),dist),"utf8");
  for(const marker of ["View as Owner","Fail next save","Sample community data","only-test-secret","private-test-token","performance.example.invalid","keyboard.example.invalid"])assert.ok(!text.includes(marker));
  if(name.endsWith(".css")){
    for(const match of text.matchAll(/url\(([^)]+)\)/g))assert.ok(!/^['"]?https?:\/\//i.test(match[1]),"externally hosted visual asset");
  }
}
const html=readFileSync(new URL("index.html",dist),"utf8");
for(const match of html.matchAll(/(?:src|href)="([^"]+)"/g))assert.ok(match[1].startsWith("/assets/"));
console.log("PASS: production CSP unchanged, narrow zoom capability, local asset references and no fixture controls or test credential markers");
