// Real HTTPS fixture plus the concurrent native device_security_live test.
import assert from "node:assert/strict";
import { chromium } from "playwright";
const origin = process.env.SQUELCH_TEST_ORIGIN;
const username = process.env.SQUELCH_TEST_OWNER;
const password = process.env.SQUELCH_TEST_PASSWORD;
const newPassword = process.env.SQUELCH_TEST_NEW_PASSWORD;
const resetCode = process.env.SQUELCH_TEST_RESET_CODE;
const expiredCode = process.env.SQUELCH_TEST_EXPIRED_CODE;
const signupCode = process.env.SQUELCH_TEST_SIGNUP_CODE;
assert.ok(origin && username && password && newPassword && resetCode && expiredCode && signupCode);
const browser = await chromium.launch({ channel: "chromium" });
let stage = "initialization";
const button = (root, name) => root.getByRole("button", { name, exact: true });
const text = (root, value) => root.getByText(value, { exact: true });
const panel = page => page.getByRole("dialog", { name: "Account settings" });
const wait = locator => locator.waitFor({ timeout: 30000 });
async function page() {
  const tab = await (await browser.newContext()).newPage();
  await tab.goto(origin);
  return tab;
}
async function login(tab, user, pass) {
  await tab.getByLabel("Username").fill(user);
  await tab.getByLabel("Password").fill(pass);
  await button(tab, "Connect").click();
}
async function call(tab, path, method = "GET", body) {
  return tab.evaluate(async ({path, method, body}) => {
    const response = await fetch(path, { method, credentials: "same-origin", headers: { "X-Squelch-Client": "web", ...(body ? {"Content-Type":"application/json"} : {}) }, ...(body ? {body:JSON.stringify(body)} : {}) });
    return { status: response.status, body: await response.json().catch(() => null) };
  }, {path, method, body});
}
async function openAccount(tab) {
  await wait(text(tab,"Connected"));
  await button(tab, "Account settings").click();
  await wait(panel(tab));
  await button(panel(tab), "Devices").click();
}
async function reset(tab, code, user = username) {
  await tab.getByLabel("Username").fill(user);
  await tab.getByLabel("Operator code").fill(code);
  await tab.getByLabel("New password").fill(newPassword);
  await button(tab, "Reset and return to sign in").click();
}
try {
  stage = "separate account and native device listing";
  const owner = await page(), other = await page();
  await login(owner, username, password);
  await wait(button(owner, "Account settings"));
  stage = "owner authentication";
  await wait(text(owner,"Connected"));
  await button(other, "Create account").click();
  await button(other, "Register with signup code").click();
  await other.getByLabel("Username").fill("isolated018");
  await other.getByLabel("Password").fill("disposable-other-password-018!");
  await other.getByLabel("Signup code", { exact: true }).fill(signupCode);
  await button(other, "Register").click();
  await wait(button(other, "Account settings"));
  stage = "other authentication";
  await wait(text(other,"Connected"));
  stage = "open owner account";
  await openAccount(owner);
  stage = "list native devices";
  for (let attempt = 0; attempt < 90 && !await text(panel(owner), "Spec 018 Desktop B").isVisible(); attempt++) {
    await button(panel(owner), "Refresh devices").click();
    await owner.waitForTimeout(500);
  }
  stage = "desktop A row";
  await wait(text(panel(owner), "Spec 018 Desktop A"));
  stage = "desktop B row";
  await wait(text(panel(owner), "Spec 018 Desktop B"));
  assert.equal(await text(panel(owner), "Current session").count(), 1);
  stage = "account isolation";
  const ownerList = (await call(owner,"/api/v1/auth/sessions")).body;
  const otherList = (await call(other,"/api/v1/auth/sessions")).body;
  assert.equal(otherList.sessions.length, 1);
  assert.ok(!ownerList.sessions.some(session => session.id === otherList.current_session_id));
  assert.equal((await call(other,"/api/v1/auth/sessions/" + ownerList.current_session_id,"DELETE")).status,404);
  assert.equal((await call(owner,"/api/v1/auth/sessions/" + otherList.current_session_id,"DELETE")).status,404);
  await openAccount(other);
  assert.equal(await text(panel(other), "Spec 018 Desktop A").count(), 0);
  await button(panel(other), "Back to conversations").click();
  stage = "browser revokes live desktop; desktop revokes browser";
  const row = panel(owner).getByRole("listitem").filter({hasText:"Spec 018 Desktop A"});
  await button(row, "Revoke session").click();
  const confirm = owner.getByRole("dialog", { name: "Revoke session?" });
  await button(confirm, "Cancel").click();
  await wait(row);
  await button(row, "Revoke session").click();
  await button(confirm, "Revoke session").click();
  await wait(button(owner,"Connect"));
  assert.equal(await panel(owner).count(),0);
  assert.equal((await call(owner,"/api/v1/auth/sessions")).status,401);
  console.log("PASS: browser revocation of native device, native revocation of browser and account isolation");

  stage = "expired, invalid and successful reset with concurrent login";
  const stale = await page();
  await login(stale, username, password);
  await wait(button(stale, "Account settings"));
  const race = await page();
  await button(owner,"Reset password").click();
  await reset(owner, expiredCode);
  await wait(text(owner,"Invalid or expired operator code. Ask your instance operator for a new code."));
  assert.equal(await owner.getByLabel("Operator code").inputValue(),"");
  assert.equal(await owner.getByLabel("New password").inputValue(),"");
  await reset(owner, "invalid-disposable-code");
  await wait(text(owner,"Invalid or expired operator code. Ask your instance operator for a new code."));
  await reset(owner, resetCode, "unregistered018");
  await wait(text(owner,"Invalid or expired operator code. Ask your instance operator for a new code."));
  await Promise.all([
    reset(owner, resetCode),
    call(race,"/api/v1/auth/login","POST",{username,password,device_label:"Concurrent browser"}),
  ]);
  await wait(text(owner,"Password reset. Every device must sign in again."));
  await wait(button(stale,"Connect"));
  assert.equal((await call(stale,"/api/v1/auth/sessions")).status,401);
  assert.equal((await call(race,"/api/v1/auth/connect-ticket","POST")).status,401);
  await login(owner, username, password);
  await wait(text(owner,"Invalid username or password."));
  await login(owner, username, newPassword);
  await wait(button(owner,"Account settings"));
  await owner.getByLabel("Message",{exact:true}).fill("Unsent security draft");
  await openAccount(owner);
  await wait(text(panel(owner),"Current session"));
  assert.equal(await text(panel(owner),"Current session").count(),1);
  await button(panel(owner),"My account").click();
  await button(panel(owner),"Sign out").click();
  const signout = owner.getByRole("dialog",{name:"Sign out of this device?"});
  await wait(signout.getByText(/Local drafts will be cleared/));
  await button(signout,"Cancel").click();
  await button(panel(owner),"Back to conversations").click();
  assert.equal(await owner.getByLabel("Message",{exact:true}).inputValue(),"Unsent security draft");
  await openAccount(owner);
  await button(panel(owner),"My account").click();
  await button(panel(owner),"Sign out").click();
  await button(signout,"Sign out").click();
  await wait(button(owner,"Connect"));
  await login(owner, username, newPassword);
  await wait(owner.getByLabel("Message",{exact:true}));
  assert.equal(await owner.getByLabel("Message",{exact:true}).inputValue(),"");
  await openAccount(owner);
  await button(panel(owner),"My account").click();
  await button(panel(owner),"Sign out").click();
  await button(signout,"Sign out").click();
  await wait(button(owner,"Connect"));
  await button(owner,"Reset password").click();
  await reset(owner, resetCode);
  await wait(text(owner,"Invalid or expired operator code. Ask your instance operator for a new code."));
  assert.equal((await call(other,"/api/v1/auth/sessions")).status,200);
  console.log("PASS: reset invalid/expired/reused code, stale sessions, concurrent login, old password rejection, new login and current device logout");
} catch (error) {
  console.log("FAIL:", stage, String(error.stack).match(/spec018-account-browser\.mjs:\d+:\d+/)?.[0] ?? "");
  process.exitCode = 1;
} finally { await browser.close(); }
