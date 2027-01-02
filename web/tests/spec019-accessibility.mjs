// Keyboard-only production UI, shared across Chromium and WebKit.
import assert from "node:assert/strict";
import { chromium, webkit } from "playwright";
const engine=process.env.SQUELCH_TEST_ENGINE === "chromium"?chromium:webkit;
const browser=await engine.launch();
try {
  const page=await browser.newPage({viewport:{width:1100,height:800},reducedMotion:"reduce"});
  const errors=[];page.on("pageerror",error=>errors.push(error.message));
  const requests=[];page.on("request",request=>requests.push(request.url()));
  const origin=process.env.SQUELCH_TEST_ORIGIN??"http://127.0.0.1:4173";
  await page.addInitScript(()=>{
    const callbacks=new Map(),listeners=new Map();let next=0,instance=null,token=false;
    const permission=["view_channel","send_messages","manage_channels","moderate_messages"];
    const long="LongUnbrokenFixtureName".repeat(8);
    const actor={account_id:"ada",display_name:long},other={account_id:"bob",display_name:"Bob"};
    const channel={id:"general",kind:"channel",name:"general",label:"general",category_id:"category",position:0,access_mode:"community",participants:[],archived:false,can_send:true,can_manage:true,scope_permissions:permission,read_seq:1,unread_count:0,has_unread:false,has_unread_threads:false};
    const row={message_id:"m1",seq:1,author_display_name:long,author_account_id:"ada",body:"Keyboard fixture message",edited:false,deleted_at:null,deleted:false,can_edit:true,can_delete:true,can_start_thread:true,thread:null};
    let pane={...channel,messages:[row],pending:[],history_loading:false,history_exhausted:true};
    const state={synchronized:true,generation:1,state:"member",account_id:"ada",username:"ada",community:{id:"home",name:long,settings:{approval_required:true}},owner:true,settings:true,invite:true,review:true,leave:false,roster:[],queue:[],categories:[{id:"category",name:long,position:0,access_mode:"community",can_manage:true,scope_permissions:permission,channels:[channel]}],uncategorized_channels:[],dms:[],group_dms:[],active_conversation:pane,active_thread:null,users:[actor,other],roles:[{id:"user",name:"User",system_kind:"user",community_id:"home",permissions:["view_channel"]}],role_scopes:[],can_manage_channels:true,action_busy:false,feedback:"",error:"",accessible_conversation_ids:["general"]};
    const emit=()=>callbacks.get(listeners.get("core:view_updated"))?.({payload:JSON.stringify(state)});
    window.commands=[];
    window.openFixtureThread=()=>{state.active_thread={...channel,id:"thread",kind:"thread",label:"Keyboard thread",name:"Keyboard thread",parent_message_id:"m1",parent_message_preview:{body:row.body,deleted:false,deleted_at:null},parent_archived:false,can_archive:true,messages:[],pending:[],history_exhausted:true};state.accessible_conversation_ids.push("thread");emit()};
    window.revoke=()=>{state.generation++;state.can_manage_channels=false;state.categories[0].can_manage=false;channel.can_manage=false;state.active_conversation.can_manage=false;emit()};
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
    window.__TAURI_INTERNALS__={
      transformCallback(fn){const id=++next;callbacks.set(id,fn);return id;},
      async invoke(name,args){
        if(name==="plugin:event|listen"){listeners.set(args.event,args.handler);return ++next;}
        if(name==="plugin:event|unlisten")return;
        const cmd=args.cmd;window.commands.push(cmd.type==="command"?cmd.payload.type:cmd.type);
        if(cmd.type==="set_instance"){instance=cmd.instance_url;}
        if(cmd.type==="login"){token=true;return {ok:true,has_token:true};}
        if(["bootstrap","connect","set_instance"].includes(cmd.type)){
          if(cmd.type==="connect")emit();
          return {instance_url:instance,has_token:token,ephemeral:false};
        }
        if(cmd.type==="api")return {status:200,body:[]};
        if(cmd.type==="list_sessions")return {ok:true,devices:{current_session_id:"00000000-0000-7000-8000-000000000001",sessions:[]}};
        if(cmd.type==="close_thread"){state.active_thread=null;emit();}
        if(cmd.type==="command"&&cmd.payload.type==="delete_message"){
          pane={...pane,messages:[{...row,deleted_at:"2027-01-01T00:00:00Z",deleted:true,can_edit:false,can_delete:false,can_start_thread:false}]};state.active_conversation=pane;emit();
        }
        return true;
      }
    };
  });
  const button=(root,name)=>root.getByRole("button",{name,exact:true});
  async function tabTo(locator){
    await locator.waitFor();
    for(let i=0;i<140;i++){
      if(await locator.evaluate(element=>element===document.activeElement))return;
      await page.keyboard.press(engine===webkit?"Alt+Tab":"Tab");
    }
    throw Error("Could not reach keyboard target: "+await locator.evaluate(el=>el.getAttribute("aria-label")||el.textContent||el.tagName));
  }
  async function activate(locator){await tabTo(locator);await page.keyboard.press("Enter");}
  await page.goto(origin);
  await tabTo(page.getByLabel("Instance address or invitation link"));await page.keyboard.type("https://keyboard.example.invalid");await page.keyboard.press("Enter");
  await tabTo(page.getByLabel("Username"));await page.keyboard.type("ada");
  await tabTo(page.getByLabel("Password"));await page.keyboard.type("fixture-only");
  await activate(page.locator("form").getByRole("button",{name:"Sign in",exact:true}));
  await page.getByRole("heading",{name:"# general"}).waitFor();
  const message=page.locator(".message-row").first();
  await activate(button(page,"Go to conversation"));
  assert.equal(await page.getByRole("heading",{name:"# general"}).evaluate(el=>el===document.activeElement),true);
  await tabTo(page.getByRole("region",{name:"Message timeline"}));
  await page.keyboard.press("PageDown");
  await activate(button(message,"Edit"));
  assert.equal(await page.getByLabel("Edit message").evaluate(el=>el===document.activeElement),true);
  await activate(button(message,"Cancel"));
  await button(message,"Edit").waitFor();
  await page.waitForFunction(()=>document.activeElement?.textContent==="Edit");
  await activate(button(message,"Delete"));
  const confirm=page.getByRole("dialog",{name:"Delete this message?"});
  await confirm.waitFor();
  await page.keyboard.press("Shift+Tab");
  assert.equal(await button(confirm,"Delete").evaluate(el=>el===document.activeElement),true);
  await page.keyboard.press("Tab");
  assert.equal(await button(confirm,"Cancel").evaluate(el=>el===document.activeElement),true);
  await page.keyboard.press("Escape");
  await page.waitForFunction(()=>document.activeElement?.textContent==="Delete");
  await activate(button(message,"Delete"));
  await activate(button(confirm,"Delete"));
  await page.getByText("Message deleted",{exact:true}).waitFor();
  await page.waitForFunction(()=>document.activeElement?.classList.contains("message-row"));
  // Picker and scoped grants stay keyboard operable in the overlaid navigator.
  await page.setViewportSize({width:800,height:600});
  await activate(button(page,"Open navigation"));
  const drawer=page.getByRole("dialog",{name:"Conversation navigation"});
  await activate(button(drawer,"New DM / Group DM"));
  const picker=page.getByRole("dialog",{name:"New DM / Group DM"});
  await picker.waitFor();
  await tabTo(picker.getByLabel("Exact usernames (one per line)"));
  await page.keyboard.type("bob");
  await page.keyboard.press("Escape");
  await picker.waitFor({state:"hidden"});
  await page.waitForFunction(()=>document.activeElement?.id==="navigation-toggle");
  await activate(button(page,"Open navigation"));
  const channel=drawer.locator(".nav-row").filter({hasText:"# general"});
  await activate(button(channel,"Conversation menu"));
  const menu=drawer.getByRole("menu",{name:"Conversation options"});
  await menu.getByRole("menuitem",{name:"Open channel"}).waitFor();
  await page.keyboard.press("ArrowDown");await page.keyboard.press("ArrowDown");await page.keyboard.press("Enter");
  const scope=page.getByRole("dialog",{name:"Role permissions"});
  await tabTo(scope.getByRole("combobox"));
  await scope.getByRole("combobox").press("u");
  assert.equal(await scope.getByRole("combobox").inputValue(),"user");
  await scope.getByText("Additional permissions for this scope.").waitFor();
  await tabTo(scope.getByRole("checkbox",{name:/view channel/}));await page.keyboard.press("Space");
  await page.evaluate(()=>window.revoke());
  await scope.waitFor({state:"hidden"});
  await page.evaluate(()=>window.openFixtureThread());
  await page.getByRole("region",{name:"Thread conversation"}).waitFor();
  await activate(button(page,"Close thread"));
  await page.getByRole("region",{name:"Thread conversation"}).waitFor({state:"hidden"});
  // Reflow at the equivalent 200% CSS viewport and enlarged text, with long labels.
  for(const [width,height] of [[1440,900],[1100,800],[800,600],[400,300]]){
    await page.setViewportSize({width,height});
    if(width===400)await page.evaluate(()=>document.documentElement.style.fontSize="24px");
    await page.waitForFunction(()=>document.documentElement.scrollWidth<=innerWidth+1);
    await page.getByLabel("Message",{exact:true}).focus();
    assert.equal(await page.getByLabel("Message",{exact:true}).evaluate(el=>el===document.activeElement),true);
    await page.getByLabel("Message",{exact:true}).scrollIntoViewIfNeeded();
    const inputBounds=await page.getByLabel("Message",{exact:true}).boundingBox();
    assert.ok(inputBounds && inputBounds.y < height && inputBounds.y+inputBounds.height > 0);
    if(process.env.SQUELCH_TEST_SCREENSHOT_DIR)await page.screenshot({path:process.env.SQUELCH_TEST_SCREENSHOT_DIR+"/"+engine.name()+"-"+width+".png"});
  }
  assert.equal(await page.evaluate(()=>matchMedia("(prefers-reduced-motion: reduce)").matches),true);
  const contrast=await page.evaluate(()=>{
    const root=getComputedStyle(document.documentElement);
    // Normal token contrast measured with the author palette.
    const color=name=>root.getPropertyValue(name).trim();
    const lum=hex=>{const p=hex.match(/[a-f\d]{2}/gi).map(v=>parseInt(v,16)/255).map(v=>v<=.04045?v/12.92:((v+.055)/1.055)**2.4);return .2126*p[0]+.7152*p[1]+.0722*p[2];};
    return [["--text","--surface",4.5],["--muted","--surface",4.5],["--on-accent","--accent",4.5],["--control-border","--surface-raised",3]].map(([a,b,threshold])=>{const x=lum(color(a)),y=lum(color(b));return [(Math.max(x,y)+.05)/(Math.min(x,y)+.05),threshold];});
  });
  for(const [ratio,threshold] of contrast)assert.ok(ratio>=threshold);
  if(engine===chromium){await page.emulateMedia({forcedColors:"active",reducedMotion:"reduce"});assert.equal(await page.evaluate(()=>matchMedia("(forced-colors: active)").matches),true);}
  assert.ok(requests.every(url=>url.startsWith(origin+"/")),"production fixture must request only local assets");
  assert.deepEqual(errors,[]);
  console.log("PASS:",engine.name(),"keyboard onboarding, skip target, editable and destructive focus, picker, permissions, compact thread, 200% layout pressure, high contrast and reduced motion");
} finally {await browser.close();}
