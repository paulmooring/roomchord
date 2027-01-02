// Production frontend at the Tauri IPC boundary, including authoritative
// navigation and first-reply acknowledgements.
import assert from "node:assert/strict";
import { webkit } from "playwright";
import { planPosition } from "../src/workspace/ordering.ts";

// Duplicated and saturated positions occur in existing installations. Rank
// planning must generate an ordered result or decline without unauthorized edits.
const rank=(id,position,can_manage=true)=>({id,position,can_manage});
const tied=[rank("a",0),rank("b",0),rank("c",0),rank("d",1)];
const changes=planPosition(tied,tied[3],1);
assert.ok(changes);
for(const patch of changes)tied.find(row=>row.id===patch.id).position=patch.position;
assert.deepEqual(tied.sort((a,b)=>a.position-b.position||a.id.localeCompare(b.id)).map(row=>row.id),["a","d","b","c"]);
assert.equal(planPosition([rank("a",0,false),rank("b",0,false)],rank("c",0),1),undefined);
const browser = await webkit.launch();
try {
  const page = await browser.newPage({viewport:{width:1100,height:800},reducedMotion:"reduce"});
  const errors = [];
  const external = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("request", request => { if (!request.url().startsWith(process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173")) external.push(request.url()); });
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    let next = 0, serial = 0;
    const alice={account_id:"ada",display_name:"Ada"}, bob={account_id:"bob",display_name:"Bob"};
    const channel=(id,name,category_id,position,can_manage=true)=>({id,kind:"channel",name,label:name,category_id,position,access_mode:"community",participants:[],archived:false,can_send:true,can_manage,read_seq:0,unread_count:0,has_unread:false,has_unread_threads:false});
    const alpha=channel("alpha","alpha","open",0), beta=channel("beta","beta","open",1024), gamma=channel("gamma","gamma","private",0);
    const category=(id,name,position,channels)=>({id,name,position,channels,access_mode:id==="private"?"scoped":"community",can_manage:true});
    const one=category("open","Open",0,[alpha,beta]), two=category("private","Restricted",1024,[gamma]);
    const msg=(id,seq,body)=>({message_id:id,seq,author_account_id:"ada",author_display_name:"Ada",body,edited:false,deleted:false,deleted_at:null,can_edit:true,can_delete:true,can_start_thread:true,thread:null});
    let messages=[msg("m1",1,"**bold** _italic_ ~~strike~~ `inline`\n\n```javascript\nconst answer = 42;\n```\n\n<img src=\"https://external.invalid/track\" onerror=\"window.evil=true\"> [bad](javascript:alert(1))"),msg("m2",2,"Parent message")];
    const dm={...channel("dm",null,null,0,false),kind:"dm",label:"Bob",participants:[alice,bob]};
    const state={synchronized:true,generation:1,state:"member",account_id:"ada",username:"ada",community:{id:"community",name:"Workshop",settings:{}},
      categories:[one,two],uncategorized_channels:[],dms:[dm],group_dms:[],users:[alice,bob],roles:[],role_scopes:[],can_manage_channels:true,
      active_conversation:{...alpha,messages,pending:[],history_exhausted:true},active_thread:null,feedback:"",error:"",action_busy:false};
    const emit=()=>callbacks.get(listeners.get("core:view_updated"))?.({payload:JSON.stringify(state)});
    const all=()=>[...state.uncategorized_channels,...state.categories.flatMap(c=>c.channels)];
    const sort=()=>{state.categories.sort((a,b)=>a.position-b.position||a.id.localeCompare(b.id));for(const c of state.categories)c.channels.sort((a,b)=>a.position-b.position||a.id.localeCompare(b.id));state.uncategorized_channels.sort((a,b)=>a.position-b.position||a.id.localeCompare(b.id));};
    const outcome=(kind,ok,message="Action completed")=>{state.action_busy=false;state.feedback=message;state.command_outcome={request_id:"r"+(++serial),kind,ok,message};emit();};
    window.commands=[];
    window.failThread=false;
    window.notify=()=>outcome("channel_updated",true);
    window.setPermissions=(allowed)=>{state.can_manage_channels=allowed;one.can_manage=allowed;two.can_manage=allowed;alpha.can_manage=allowed;beta.can_manage=allowed;gamma.can_manage=allowed;emit();};
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
    window.__TAURI_INTERNALS__={
      transformCallback(fn){const id=++next;callbacks.set(id,fn);return id;},
      async invoke(name,args){
        if(name==="plugin:event|listen"){listeners.set(args.event,args.handler);return ++next;}
        if(name==="plugin:event|unlisten")return;
        const cmd=args.cmd;
        if(cmd.type==="bootstrap"||cmd.type==="connect"||cmd.type==="reconnect"){if(cmd.type!=="bootstrap")emit();return {instance_url:"https://workshop.example.invalid",has_token:true,ephemeral:false};}
        if(cmd.type==="api")return {status:200,body:[]};
        if(cmd.type==="set_seen_seq")return true;
        window.commands.push(structuredClone(cmd));
        if(cmd.type==="close_thread"){state.active_thread=null;emit();return true;}
        if(cmd.type==="open_thread"){state.active_thread={...channel("thread","Replies",null,0,false),kind:"thread",label:"Replies",parent_message_id:"m2",parent_archived:false,can_archive:true,parent_message_preview:{body:"Parent message",deleted:false,deleted_at:null},messages:[],pending:[],history_exhausted:true};emit();return true;}
        if(cmd.type==="select_conversation"){const c=all().find(row=>row.id===cmd.id)??dm;state.active_conversation={...c,messages:c.id==="alpha"?messages:[],pending:[],history_exhausted:true};state.active_thread=null;emit();return true;}
        if(cmd.type==="send_to"){return true;}
        if(cmd.type==="command"){
          const p=cmd.payload;
          state.action_busy=true;state.command_outcome=null;state.feedback="";emit();
          await new Promise(resolve=>setTimeout(resolve,75));
          if(p.type==="create_category"){state.categories.push(category("new-cat-"+serial,p.name,p.position,[]));sort();outcome("category_created",true);}
          if(p.type==="create_channel"){const created=channel("new-channel-"+serial,p.name,p.category_id,p.position);(state.categories.find(c=>c.id===p.category_id)?.channels??state.uncategorized_channels).push(created);sort();outcome("channel_created",true);}
          if(p.type==="update_category"){const c=state.categories.find(row=>row.id===p.category_id);Object.assign(c,{position:p.position});sort();outcome("category_updated",true);}
          if(p.type==="update_channel"){
            const c=all().find(row=>row.id===p.conversation_id);
            if("category_id" in p && p.category_id!==c.category_id){
              const source=state.categories.find(cat=>cat.id===c.category_id)?.channels??state.uncategorized_channels;
              source.splice(source.indexOf(c),1);c.category_id=p.category_id;
              (state.categories.find(cat=>cat.id===p.category_id)?.channels??state.uncategorized_channels).push(c);
            }
            c.position=p.position;sort();outcome("channel_updated",true);
          }
          if(p.type==="create_thread"){
            if(window.failThread){outcome("thread_created",false,"Thread creation rejected");return true;}
            messages=messages.map(m=>m.message_id===p.parent_message_id?{...m,can_start_thread:false,thread:{id:"thread",name:p.name,reply_count:0,archived:false,unread_count:0,has_unread:false}}:m);
            state.active_conversation={...state.active_conversation,messages};
            state.active_thread={...channel("thread","Replies",null,0,false),kind:"thread",label:"Replies",parent_message_id:p.parent_message_id,parent_archived:false,can_archive:true,parent_message_preview:{body:"Parent message",deleted:false,deleted_at:null},messages:[],pending:[],history_exhausted:true};
            outcome("thread_created",true);
          }
          return true;
        }
        return true;
      }
    };
  });
  const button=(name,root=page)=>root.getByRole("button",{name,exact:true});
  const menu=page.getByRole("menu");
  const commandCount=type=>page.evaluate(type=>commands.filter(c=>c.type==="command"&&c.payload.type===type).length,type);
  const row=name=>page.locator(".nav-row").filter({has:page.getByTitle("# "+name,{exact:true})});
  const section=name=>page.locator(".category").filter({has:page.getByRole("button",{name,exact:true})});
  await page.goto(process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173");
  const first=page.locator('[data-message-id="m1"]');
  await first.locator("strong").filter({hasText:"bold"}).waitFor();
  assert.equal(await first.locator("em").textContent(),"italic");
  assert.equal(await first.locator("s").textContent(),"strike");
  assert.equal(await first.locator("pre code").textContent(),"const answer = 42;\n");
  assert.equal(await first.locator("pre .hljs-keyword").count(),1);
  assert.equal(await first.locator("img").count(),0);
  assert.equal(await first.locator("a[href^='javascript:']").count(),0);
  assert.equal(await page.evaluate(()=>!!window.evil),false);
  const composer=page.getByLabel("Message",{exact:true});
  await composer.fill("hello world");
  await composer.evaluate(el=>{el.setSelectionRange(0,5);el.dispatchEvent(new Event("select",{bubbles:true}));});
  await button("Bold").click();
  assert.equal(await composer.inputValue(),"**hello** world");
  await composer.evaluate(el=>{el.setSelectionRange(el.value.length,el.value.length);el.dispatchEvent(new Event("select",{bubbles:true}));});
  await button("Insert emoji").click();
  await page.getByRole("searchbox",{name:"Search emoji"}).fill("grinning face");
  await button("grinning face").click();
  assert.equal(await composer.inputValue(),"**hello** world😀");
  await button("Send",page.locator(".conversation-slot")).click();
  await page.waitForFunction(()=>window.commands.some(c=>c.type==="send_to"&&c.body==="**hello** world😀"));
  await page.getByRole("heading",{name:"# alpha"}).focus();
  await page.getByRole("toolbar",{name:"Message formatting"}).waitFor({state:"detached"});
  await button("New category").click();
  await page.getByLabel("Category name").fill("New top");
  assert.equal(await page.getByLabel("Position").count(),0);
  await page.getByRole("form",{name:"New category"}).getByRole("button",{name:"Create",exact:true}).click();
  await button("New top").waitFor();
  assert.equal(await page.locator(".category-heading .section-toggle").first().textContent()," New top");
  await button("New top").dragTo(button("Restricted"),{targetPosition:{x:35,y:19}});
  await page.waitForFunction(()=>Array.from(document.querySelectorAll(".category-heading .section-toggle")).map(x=>x.textContent.trim()).slice(0,3).join(",")==="Open,Restricted,New top");
  await button("New channel in Open").click();
  await page.getByLabel("Channel name").fill("new-channel");
  await page.getByRole("form",{name:"New channel"}).getByRole("button",{name:"Create",exact:true}).click();
  await row("new-channel").waitFor();
  assert.equal(await section("Open").locator(".nav-item").first().getAttribute("title"),"# new-channel");
  await page.getByTitle("# alpha",{exact:true}).click({button:"right"});
  await menu.getByRole("menuitem",{name:"Edit",exact:true}).waitFor();
  await menu.getByRole("menuitem",{name:"Roles",exact:true}).waitFor();
  await page.keyboard.press("Escape");await menu.waitFor({state:"detached"});
  await page.getByTitle("# alpha",{exact:true}).dragTo(page.getByTitle("# beta",{exact:true}),{targetPosition:{x:60,y:30}});
  await page.waitForFunction(()=>Array.from(document.querySelectorAll(".category")).some(c=>Array.from(c.querySelectorAll(".nav-item")).map(x=>x.title).join(",")==="# new-channel,# beta,# alpha"));
  const before=await commandCount("update_channel");
  await page.getByTitle("# alpha",{exact:true}).dragTo(button("Restricted"));
  let confirm=page.getByRole("dialog",{name:"Move channel?"});
  await confirm.waitFor(); await button("Cancel",confirm).click();
  assert.equal(await commandCount("update_channel"),before);
  await page.getByTitle("# alpha",{exact:true}).dragTo(button("Restricted"));
  await confirm.waitFor(); await page.evaluate(()=>window.setPermissions(false)); await button("Move channel",confirm).click();
  assert.equal(await commandCount("update_channel"),before);
  await page.evaluate(()=>window.setPermissions(true));
  await page.getByTitle("# alpha",{exact:true}).dragTo(button("Restricted"));
  await confirm.waitFor(); await button("Move channel",confirm).click();
  await page.waitForFunction(()=>Array.from(document.querySelectorAll(".category")).some(c=>c.textContent.includes("Restricted")&&Array.from(c.querySelectorAll(".nav-item")).some(b=>b.title==="# alpha")));
  await page.evaluate(()=>window.setPermissions(false));
  await page.getByTitle("# alpha",{exact:true}).click({button:"right"});
  assert.equal(await menu.getByRole("menuitem",{name:"Edit",exact:true}).count(),0);
  await page.keyboard.press("Escape");
  await page.evaluate(()=>window.setPermissions(true));
  await page.getByTitle("# alpha",{exact:true}).click();
  await page.locator('[data-message-id="m2"]').getByRole("button",{name:"Reply",exact:true}).click();
  assert.equal(await commandCount("create_thread"),0);
  const reply=page.getByLabel("Thread message",{exact:true});
  await reply.fill("retained draft");
  await button("Close thread").click();
  assert.equal(await commandCount("create_thread"),0);
  await page.locator('[data-message-id="m2"]').getByRole("button",{name:"Reply",exact:true}).click();
  assert.equal(await reply.inputValue(),"retained draft");
  await reply.fill("first reply");
  await page.evaluate(()=>window.failThread=true);
  await reply.press("Enter");
  await page.getByText("Thread creation rejected",{exact:true}).last().waitFor();
  assert.equal(await reply.inputValue(),"first reply");
  await page.evaluate(()=>window.failThread=false);
  await reply.press("Enter");
  await page.waitForFunction(()=>window.commands.filter(c=>c.type==="send_to"&&c.id==="thread"&&c.body==="first reply").length===1);
  await button("Archive").waitFor();
  await button("Close thread").click();
  await page.locator('[data-message-id="m2"]').getByTitle("Open replies").click();
  await button("Archive").waitFor();
  assert.equal(await commandCount("create_thread"),2);
  await button("Close thread").click();
  await page.locator(".nav-row").filter({hasText:"Bob"}).getByRole("button",{name:"Conversation menu"}).click();
  await menu.getByRole("menuitem",{name:"View profile"}).click();
  await page.getByRole("region",{name:"User profile"}).getByText("Bob",{exact:true}).waitFor();
  await button("Close profile").click();
  await button("Community settings").click();
  const admin=page.getByRole("dialog",{name:"Community settings"});
  await button("Channels & access",admin).click();
  await button("New category",admin).click();
  const advanced=page.getByRole("dialog",{name:"New category"});
  await advanced.getByLabel("Name").fill("Admin category");
  await advanced.getByLabel("Access mode").selectOption("scoped");
  await button("Save category",advanced).click();
  await advanced.waitFor({state:"detached"});
  await button("Admin category").waitFor();
  const banner=page.locator(".chat-app > .feedback-banner");
  await page.evaluate(()=>window.notify());
  await banner.waitFor();await banner.waitFor({state:"detached",timeout:6500});
  await page.evaluate(()=>window.notify());
  await banner.waitFor();await banner.getByRole("button",{name:"Dismiss notification"}).click();await banner.waitFor({state:"detached"});
  await page.evaluate(()=>window.setPermissions(true));
  assert.equal(await banner.count(),0);
  assert.equal(external.length,0);
  assert.deepEqual(errors,[]);
  console.log("PASS: safe Markdown and emoji, formatting selection, inline create, drag reorder/move confirmation, permissions, first-reply retry, profile and dismissible feedback");
} finally { await browser.close(); }
