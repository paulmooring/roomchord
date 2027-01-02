// Production account UI with a mocked Tauri command/event boundary.
import assert from "node:assert/strict";
import { webkit } from "playwright";
const browser = await webkit.launch();
try {
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    const current = "00000000-0000-7000-8000-000000000001";
    const remote = "00000000-0000-7000-8000-000000000002";
    let next = 0, token = true;
    const state = { synchronized:true, generation:1, state:"lobby", account_id:"ada", username:"ada", ephemeral:true, users:[], roles:[], role_scopes:[], categories:[], uncategorized_channels:[], dms:[], group_dms:[], active_conversation:null, active_thread:null, can_manage_channels:false, action_busy:false, feedback:"", error:"" };
    let rows = [{id:current,device_label:"This desktop",created_at:"2027-01-01 12:00:00.123456+00"},{id:remote,device_label:null}];
    window.commands = [];
    window.listStatus = 200;
    window.resetStatus = "invalid_code";
    window.delayList = 0;
    const emit = () => callbacks.get(listeners.get("core:view_updated"))?.({payload:JSON.stringify(state)});
    window.changeAccount = () => { state.account_id = "other"; state.generation++; emit(); };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      transformCallback(fn) { const id=++next;callbacks.set(id,fn);return id; },
      async invoke(name,args) {
        if(name==="plugin:event|listen"){listeners.set(args.event,args.handler);return ++next;}
        if(name==="plugin:event|unlisten")return;
        const cmd=args.cmd;
        window.commands.push({type:cmd.type,origin:cmd.expected_origin,id:cmd.session_id,resetFields:!!cmd.code&&!!cmd.new_password});
        if(["bootstrap","connect","reconnect"].includes(cmd.type)) {
          if(cmd.type!=="bootstrap")emit();
          return {instance_url:"https://signal.example.invalid",has_token:token,ephemeral:true};
        }
        if(cmd.type==="list_sessions") {
          const response={ok:true,devices:{current_session_id:current,sessions:rows}};
          await new Promise(resolve=>setTimeout(resolve,window.delayList));
          if(window.listStatus===401){token=false;return {ok:false,status:401,code:"invalid_credentials"};}
          if(window.listStatus===403)return {ok:false,status:403,code:"forbidden"};
          return response;
        }
        if(cmd.type==="revoke_session"){rows=rows.filter(row=>row.id!==cmd.session_id);return {ok:false,status:404,code:"not_found"};}
        if(cmd.type==="logout"){token=false;return {local_cleared:false,server_revoked:false};}
        if(cmd.type==="reset_password") {
          if(window.resetStatus==="success")return {ok:true,local_cleared:false};
          return {ok:false,status:window.resetStatus==="rate_limited"?429:400,code:window.resetStatus};
        }
        return true;
      }
    };
  });
  await page.goto(process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173");
  const button=(root,name)=>root.getByRole("button",{name,exact:true});
  const panel=page.getByRole("dialog",{name:"Account settings"});
  await button(page,"Account settings").click();
  await button(panel,"Devices").click();
  await panel.getByText("Current session",{exact:true}).waitFor();
  assert.equal(await panel.getByText("Unnamed device",{exact:true}).count(),1);
  assert.equal(await button(panel,"Revoke session").count(),1);
  await button(panel,"My account").click();
  assert.equal(await panel.getByText("System keyring unavailable. Credentials are kept in memory only for this session.").count(),1);
  await button(panel,"Devices").click();
  await panel.getByText("Current session",{exact:true}).waitFor();
  for(const [width,height] of [[1440,900],[1100,800],[800,600]]) {
    await page.setViewportSize({width,height});
    const bounds=await panel.boundingBox();
    assert.ok(bounds.x>=0&&bounds.y>=0&&bounds.x+bounds.width<=width&&bounds.y+bounds.height<=height);
    if(process.env.SQUELCH_TEST_SCREENSHOT_DIR)await page.screenshot({path:process.env.SQUELCH_TEST_SCREENSHOT_DIR+"/account-"+width+".png"});
  }
  await page.evaluate(()=>document.documentElement.style.fontSize="24px");
  await button(panel,"Revoke session").focus();
  await page.keyboard.press("Enter");
  const confirmation=page.getByRole("dialog",{name:"Revoke session?"});
  await confirmation.getByText("Unnamed device will be signed out of this instance and will need to sign in again.").waitFor();
  await button(confirmation,"Cancel").click();
  assert.equal(await page.evaluate(()=>commands.filter(c=>c.type==="revoke_session").length),0);
  await button(panel,"Revoke session").click();
  await button(confirmation,"Revoke session").click();
  await panel.getByText("Unnamed device is already unavailable. Refreshing devices.").waitFor();
  assert.equal(await button(panel,"Revoke session").count(),0);
  const revoke=await page.evaluate(()=>commands.find(c=>c.type==="revoke_session"));
  assert.equal(revoke.origin,"https://signal.example.invalid");
  assert.equal(revoke.id,"00000000-0000-7000-8000-000000000002");
  await page.evaluate(()=>window.listStatus=403);
  await button(panel,"Refresh devices").click();
  await panel.getByText("Device sessions are no longer available to this account.").waitFor();
  assert.equal(await panel.getByText("Current session",{exact:true}).count(),0);
  await page.evaluate(()=>{window.listStatus=200;window.delayList=300;});
  await button(panel,"Refresh devices").click();
  await page.evaluate(()=>window.changeAccount());
  await panel.waitFor({state:"hidden"});
  await page.waitForTimeout(400);
  assert.equal(await page.getByText("This desktop",{exact:true}).count(),0);
  await button(page,"Account settings").click();
  await button(panel,"Devices").click();
  await panel.getByText("Current session",{exact:true}).waitFor();
  await button(panel,"My account").click();
  await button(panel,"Sign out").click();
  const signout=page.getByRole("dialog",{name:"Sign out of this device?"});
  await signout.getByText(/Local drafts will be cleared/).waitFor();
  await button(signout,"Sign out").click();
  await page.getByText(/Could not confirm cleanup of the system keyring/).waitFor();
  await button(page,"Reset password").click();
  await page.getByLabel("Operator code").fill("transient-test-code");
  await page.getByLabel("New password").fill("transient-test-secret");
  await button(page,"Sign in").click();
  await button(page,"Reset password").click();
  assert.equal(await page.getByLabel("Operator code").inputValue(),"");
  assert.equal(await page.getByLabel("New password").inputValue(),"");
  async function reset(){
    await page.getByLabel("Username").fill("ada");
    await page.getByLabel("Operator code").fill("only-test-code");
    await page.getByLabel("New password").fill("only-test-secret");
    await button(page,"Reset and return to sign in").click();
  }
  await reset();
  await page.getByText("Invalid or expired operator code. Ask your instance operator for a new code.").waitFor();
  assert.equal(await page.getByLabel("Operator code").inputValue(),"");
  assert.equal(await page.getByLabel("New password").inputValue(),"");
  await page.evaluate(()=>window.resetStatus="rate_limited");
  await reset();
  await page.getByText("Too many requests. Try again later.").waitFor();
  await page.evaluate(()=>window.resetStatus="success");
  await reset();
  await page.getByText(/Password reset. Every device must sign in again/).waitFor();
  assert.equal(await page.getByLabel("Operator code").count(),0);
  assert.equal(await page.getByLabel("New password").count(),0);
  await page.reload();
  await button(page,"Account settings").click();
  await button(panel,"Devices").click();
  await panel.getByText("Current session",{exact:true}).waitFor();
  await page.evaluate(()=>window.listStatus=401);
  await button(panel,"Refresh devices").click();
  await page.getByText("Sign in to continue",{exact:true}).waitFor();
  assert.equal(await panel.count(),0);
  assert.equal(await page.getByText("This desktop",{exact:true}).count(),0);
  assert.deepEqual(errors,[]);
  console.log("PASS: account layout, keyboard, current device, revoke confirmation/conflict, 403 and stale list clearance, keyring failure and reset states");
} finally {await browser.close();}
