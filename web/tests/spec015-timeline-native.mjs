// Production shared frontend through the Tauri command/event boundary.
import assert from "node:assert/strict";
import { webkit } from "playwright";
const browser = await webkit.launch();
const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
try {
  const page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("dialog", dialog => dialog.dismiss());
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    let next = 0;
    const row = seq => ({ message_id: "m"+seq, seq, author_account_id: "ada", author_display_name: "Ada",
      created_at: "2026-12-31T12:00:00Z", body: "Message "+seq, edited: false, deleted_at: null, deleted: false,
      can_edit: true, can_delete: true, can_start_thread: false, thread: null });
    const conversation = (id, name) => ({id, kind:"channel", name, label:name, participants:[], archived:false, can_send:true,
      can_manage:false, read_seq:65, unread_count:35, has_unread:true, has_unread_threads:false});
    const a = conversation("a","alpha"), b = conversation("b","beta");
    let alpha = {...a, messages:Array.from({length:50},(_,i)=>row(i+51)), pending:[], history_loading:false, history_exhausted:false};
    const beta = {...b, messages:[], pending:[], history_exhausted:true};
    const state = { synchronized:true, generation:1, state:"member", account_id:"ada", feedback:"", error:"", action_busy:false,
      community:{id:"community", name:"Test",settings:{}}, categories:[], uncategorized_channels:[a,b], dms:[], group_dms:[],
      accessible_conversation_ids:["a","b"], active_conversation:alpha, active_thread:null, users:[], roles:[], role_scopes:[], can_manage_channels:false };
    const commandLog = []; window.commands = commandLog;
    const emit = () => callbacks.get(listeners.get("core:view_updated"))?.({payload:JSON.stringify(state)});
    const setAlpha = update => { alpha={...alpha,...update}; if(state.active_conversation?.id==="a") state.active_conversation=alpha; emit(); };
    window.prepend = () => setAlpha({messages:[...Array.from({length:50},(_,i)=>row(i+1)), ...alpha.messages],history_loading:false,history_error:false,history_exhausted:true});
    window.historyFailed = () => setAlpha({history_loading:false,history_error:true});
    window.longHistory = () => setAlpha({messages:Array.from({length:1000},(_,i)=>row(i+1)), history_exhausted:true});
    window.resetPaged = () => setAlpha({messages:Array.from({length:100},(_,i)=>row(i+901)), history_exhausted:false});
    window.prependPage = () => {
      const first=alpha.messages[0].seq-100;
      setAlpha({messages:[...Array.from({length:100},(_,i)=>row(first+i)),...alpha.messages],history_loading:false,history_error:false,history_exhausted:first===1});
    };
    window.append = () => setAlpha({messages:[...alpha.messages,row(alpha.messages.at(-1).seq+1)]});
    window.pending = pending => setAlpha({pending});
    window.revoke = () => { state.accessible_conversation_ids=["b"]; state.uncategorized_channels=[b]; state.active_conversation=beta; state.generation++; emit(); };
    window.restore = () => { state.accessible_conversation_ids=["a","b"]; state.uncategorized_channels=[a,b]; state.active_conversation=alpha; state.generation++; emit(); };
    window.reconnectFixture = () => { state.synchronized=false; state.generation++; emit(); setTimeout(()=>{state.synchronized=true;state.generation++;emit()},100); };
    window.sendAccepted = true; window.sendDelay=180;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
    window.__TAURI_INTERNALS__={
      transformCallback(fn){ const id=++next;callbacks.set(id,fn);return id; },
      async invoke(name,args) {
        if(name==="plugin:event|listen"){listeners.set(args.event,args.handler);return ++next;}
        if(name==="plugin:event|unlisten")return;
        const cmd=args.cmd; commandLog.push(cmd);
        if(cmd.type==="bootstrap" || cmd.type==="connect" || cmd.type==="reconnect"){
          if(cmd.type!=="bootstrap")emit();
          return {instance_url:"https://timeline.example.invalid",has_token:true,ephemeral:false};
        }
        if(cmd.type==="api")return {status:200,body:[]};
        if(cmd.type==="select_conversation"){state.active_conversation=cmd.id==="a"?alpha:beta;state.generation++;emit();}
        if(cmd.type==="load_older")setAlpha({history_loading:true,history_error:false});
        if(cmd.type==="send_to"){ const result=window.sendAccepted; await new Promise(resolve=>setTimeout(resolve,window.sendDelay)); return result; }
        return true;
      }
    };
  });
  const timeline=page.locator(".timeline"), row=seq=>page.locator('[data-seq="'+seq+'"]');
  const button=name=>page.getByRole("button",{name,exact:true});
  const composer=page.getByLabel("Message",{exact:true});
  await page.goto(origin);
  await row(66).waitFor();
  await page.waitForFunction(()=>document.querySelector(".unread-boundary")?.closest("li")?.dataset.seq==="66");
  assert.equal(await row(66).locator("time").count(),1);
  const anchor=async seq=>row(seq).evaluate(el=>el.getBoundingClientRect().top-el.closest(".timeline").getBoundingClientRect().top);
  await row(70).evaluate(el=>{let t=el.closest(".timeline");t.scrollTop+=el.getBoundingClientRect().top-t.getBoundingClientRect().top; t.dispatchEvent(new Event("scroll"));});
  const before=await anchor(70);
  await button("Load older messages").evaluate(el=>el.click());
  await page.getByText("Loading messages…").waitFor();
  await page.evaluate(()=>window.historyFailed());
  await page.getByText("Could not load messages.").waitFor();
  await button("Retry history").evaluate(el=>el.click());
  await page.getByText("Loading messages…").waitFor();
  await page.evaluate(()=>window.prepend());
  await row(1).waitFor();
  await page.waitForFunction(()=>document.querySelectorAll(".message-row").length===100);
  await page.waitForFunction(()=>Math.abs(document.querySelector('[data-seq="70"]').getBoundingClientRect().top-document.querySelector(".timeline").getBoundingClientRect().top)<4);
  assert.ok(Math.abs(await anchor(70)-before)<4);
  assert.equal(await page.locator("ol[role=log]").count(),0);
  assert.equal(await page.locator(".timeline-container > [role=status]").first().textContent(),"");
  await page.evaluate(()=>window.append());
  await row(101).waitFor();
  await page.getByText("1 new message received",{exact:true}).waitFor();
  assert.ok(Math.abs(await anchor(70)-before)<4);
  assert.equal(await page.locator(".unread-boundary").count(),1);
  for (const [width,height] of [[1440,900],[800,600],[1100,800]]) {
    await page.setViewportSize({width,height});
    await page.waitForFunction(w=>innerWidth===w,width);
    await page.waitForFunction(()=>{const row=document.querySelector('[data-seq="70"]'), t=document.querySelector(".timeline"); return Math.abs(row.getBoundingClientRect().top-t.getBoundingClientRect().top)<5});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth <= innerWidth));
    assert.ok(await page.evaluate(()=>document.querySelector(".composer button").getBoundingClientRect().bottom <= innerHeight+1));
  }
  await button("Jump to latest").click();
  await page.evaluate(()=>window.append());
  await row(102).waitFor();
  await page.waitForFunction(()=>{let t=document.querySelector(".timeline");return t.scrollHeight-t.clientHeight-t.scrollTop<4});
  await composer.fill("draft alpha");
  await page.getByRole("button",{name:/# beta/}).click();
  await composer.fill("draft beta");
  await page.getByRole("button",{name:/# alpha/}).click();
  assert.equal(await composer.inputValue(),"draft alpha");
  await page.evaluate(()=>window.reconnectFixture());
  await composer.waitFor();
  await page.waitForFunction(()=>document.querySelector("#message")?.value==="draft alpha");
  await composer.fill("  ");
  assert.equal(await button("Send").isEnabled(),false);
  await composer.fill("IME");
  await composer.evaluate(el=>{el.dispatchEvent(new CompositionEvent("compositionstart"));el.dispatchEvent(new KeyboardEvent("keydown",{key:"Enter",bubbles:true,isComposing:true}));el.dispatchEvent(new CompositionEvent("compositionend"));});
  assert.equal(await page.evaluate(()=>commands.filter(c=>c.type==="send_to").length),0);
  await composer.press("Shift+Enter");
  assert.ok((await composer.inputValue()).includes("\n"));
  await composer.fill("first revision");
  await composer.press("Enter");
  await composer.fill("typed while sending");
  await composer.press("Enter");
  await page.waitForFunction(()=>commands.filter(c=>c.type==="send_to").length===1);
  await page.waitForFunction(()=>!document.querySelector(".composer button").disabled);
  assert.equal(await composer.inputValue(),"typed while sending");
  assert.equal(await page.evaluate(()=>commands.filter(c=>c.type==="send_to").length),1);
  await page.evaluate(()=>window.sendAccepted=false);
  await button("Send").click();
  await page.getByText("Message could not be submitted. Check your input and permissions.").waitFor();
  assert.equal(await composer.inputValue(),"typed while sending");
  await page.evaluate(()=>window.sendAccepted=true);
  await button("Send").click();
  await page.waitForFunction(()=>document.querySelector("#message").value==="");
  await page.evaluate(()=>window.pending([{id:"unknown",body:"uncertain",status:"Delivery unknown"},{id:"rejected",body:"rejected",status:"Rejected"}]));
  await button("Send again").click();
  await page.getByRole("dialog",{name:"Send again?"}).getByRole("button",{name:"Cancel"}).click();
  assert.equal(await page.evaluate(()=>commands.filter(c=>c.type==="send_again").length),0);
  await composer.fill("private draft");
  await row(102).getByRole("button",{name:"Edit",exact:true}).click();
  await page.evaluate(()=>window.revoke());
  await page.getByRole("heading",{name:"# beta"}).waitFor();
  assert.equal(await page.getByLabel("Edit message").count(),0);
  await page.evaluate(()=>window.restore());
  await page.getByRole("heading",{name:"# alpha"}).waitFor();
  assert.equal(await composer.inputValue(),"");
  const start=performance.now();
  await page.evaluate(()=>window.longHistory());
  await page.waitForFunction(()=>document.querySelectorAll(".message-row").length===200);
  console.log("1000-loaded-message bounded DOM render:",Math.round(performance.now()-start),"ms");
  await button("Jump to latest").click();
  await row(1000).waitFor();
  const reached = new Set();
  const history = async () => {
    const seqs = await page.locator(".message-row").evaluateAll(rows=>rows.map(row=>Number(row.dataset.seq)));
    assert.equal(seqs.length,200);
    assert.equal(new Set(seqs).size,200);
    for (const seq of seqs) reached.add(seq);
    return seqs;
  };
  let seqs=await history();
  assert.equal(seqs[0],801);
  await composer.fill("long-history draft");
  for(let first=701;first>=1;first-=100){
    await button("Show older loaded messages").click();
    await page.waitForFunction(seq=>Number(document.querySelector(".message-row")?.dataset.seq)===seq,first);
    seqs=await history();
  }
  assert.equal(reached.size,1000,"each loaded message remains reachable");
  assert.equal(await button("Show older loaded messages").count(),0);
  await page.evaluate(()=>window.append());
  assert.equal(await row(1001).count(),0,"live append must not displace earlier history");
  await button("Show newer loaded messages").click();
  await page.waitForFunction(()=>Number(document.querySelector(".message-row")?.dataset.seq)===101);
  await row(150).evaluate(el=>{let t=el.closest(".timeline");t.scrollTop+=el.getBoundingClientRect().top-t.getBoundingClientRect().top;t.dispatchEvent(new Event("scroll"));});
  const longAnchor=await anchor(150);
  await page.getByRole("button",{name:/# beta/}).click();
  await page.getByRole("button",{name:/# alpha/}).click();
  await row(150).waitFor();
  await page.waitForFunction(offset=>Math.abs(document.querySelector('[data-seq="150"]').getBoundingClientRect().top-document.querySelector(".timeline").getBoundingClientRect().top-offset)<5,longAnchor);
  assert.equal(await composer.inputValue(),"long-history draft");
  await button("Jump to latest").click();
  await row(1001).waitFor();
  await page.waitForFunction(()=>document.querySelector(".timeline").scrollHeight-document.querySelector(".timeline").clientHeight-document.querySelector(".timeline").scrollTop<5);
  assert.equal(await page.locator(".message-row").count(),200);
  await page.evaluate(()=>window.append());
  await row(1002).waitFor();
  assert.equal(await row(802).count(),0,"following the end slides the bounded window");
  // Exercise actual server-page-shaped updates through the original Load older
  // action, including every transition beyond the render cap.
  await page.evaluate(()=>window.resetPaged());
  await row(901).waitFor();
  for(let first=801;first>=1;first-=100){
    const previous=first+100;
    await row(previous).evaluate(el=>{const t=el.closest(".timeline");t.scrollTop+=el.getBoundingClientRect().top-t.getBoundingClientRect().top;t.dispatchEvent(new Event("scroll"));});
    const offset=await anchor(previous);
    await button("Load older messages").evaluate(el=>el.click());
    await page.evaluate(()=>window.prependPage());
    await row(first).waitFor();
    await page.waitForFunction(({previous,offset})=>Math.abs(document.querySelector(`[data-seq="${previous}"]`).getBoundingClientRect().top-document.querySelector(".timeline").getBoundingClientRect().top-offset)<5,{previous,offset});
    assert.equal(await page.locator(".message-row").count(),200);
  }
  assert.equal(await button("Load older messages").count(),0);
  await button("Jump to latest").click();
  await row(1000).waitFor();
  assert.equal(await row(1).count(),0);
  // Explicit navigation wins over a late older-history response.
  await page.evaluate(()=>window.resetPaged());
  await row(901).waitFor();
  await row(901).evaluate(el=>{const t=el.closest(".timeline");t.scrollTop+=el.getBoundingClientRect().top-t.getBoundingClientRect().top;t.dispatchEvent(new Event("scroll"));});
  await button("Load older messages").evaluate(el=>el.click());
  await button("Jump to latest").click();
  await page.evaluate(()=>window.prependPage());
  await row(801).waitFor();
  await page.waitForFunction(()=>{const t=document.querySelector(".timeline");return t.scrollHeight-t.clientHeight-t.scrollTop<5});
  await page.evaluate(()=>window.append());
  await row(1001).waitFor();
  await page.waitForFunction(()=>{const t=document.querySelector(".timeline");return t.scrollHeight-t.clientHeight-t.scrollTop<5});
  assert.deepEqual(errors,[]);
  console.log("PASS: 100-row prepend anchor, unread boundary, live follow/hold, draft switching/reconnect, IME, revision, rejection, canceled retry and revocation");
} finally { await browser.close(); }
