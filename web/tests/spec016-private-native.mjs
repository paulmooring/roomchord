// Production UI via the native Tauri IPC boundary.
import assert from "node:assert/strict";
import { webkit } from "playwright";
const browser=await webkit.launch();
const origin=process.env.SQUELCH_TEST_ORIGIN??"http://127.0.0.1:4173";
try {
  const page=await browser.newPage({viewport:{width:1100,height:800}});
  const errors=[]; page.on("pageerror",e=>errors.push(e.message));
  page.on("dialog",d=>d.accept());
  await page.addInitScript(()=>{
    const callbacks=new Map(),listeners=new Map();let next=0;
    const ada={account_id:"ada",display_name:"Ada"},bob={account_id:"bob",display_name:"Bob"},carol={account_id:"carol",display_name:"Carol"},dana={account_id:"dana",display_name:"Dana"};
    const conv=(id,kind,label,participants)=>({id,kind,label,name:kind==="dm"?null:label,participants,archived:false,can_send:true,can_manage:false,read_seq:0,unread_count:0,has_unread:false,has_unread_threads:false});
    const dm=conv("dm","dm","Bob",[ada,bob]),group=conv("group","group_dm","Squad",[ada,bob]);
    const message=(id,seq)=>({message_id:id,seq,author_display_name:"Ada",body:"parent "+seq,edited:false,deleted_at:null,deleted:false,can_edit:true,can_delete:true,can_start_thread:true,thread:null});
    let messages=[message("m1",51),message("m2",52)];
    let exhausted=false;
    const pane=()=>({...dm,messages,pending:[],history_exhausted:exhausted});
    const groupPane=()=>({...group,messages:[],pending:[],history_exhausted:true});
    const state={synchronized:true,generation:1,state:"lobby",account_id:"ada",username:"ada",group_dm_max_participants:3,accessible_conversation_ids:["dm","group"],command_outcome:null,
      feedback:"",error:"",action_busy:false,categories:[],uncategorized_channels:[],dms:[dm],group_dms:[group],active_conversation:pane(),active_thread:null,users:[ada,bob,carol,dana],roles:[],role_scopes:[],can_manage_channels:false};
    const emit=()=>callbacks.get(listeners.get("core:view_updated"))?.({payload:JSON.stringify(state)});
    const choose=id=>{state.active_conversation=id==="dm"?pane():groupPane();state.active_thread=null;state.generation++;emit();};
    const threadPane=id=>({...conv(id,"thread",id==="t1"?"First":"Second",[]),parent_message_id:id==="t1"?"m1":"m2",parent_archived:false,can_archive:true,
      parent_message_preview:{body:id==="t1"?"parent 1":"parent 2",deleted:false,deleted_at:null},messages:[],pending:[],history_exhausted:true});
    const attach=(messageId,id,title)=>{messages=messages.map(m=>m.message_id===messageId?{...m,can_start_thread:false,thread:{id,name:title,reply_count:0,archived:false,unread_count:0,has_unread:false}}:m);state.accessible_conversation_ids.push(id);state.active_conversation=pane();state.active_thread=threadPane(id);};
    window.commands=[];window.emitPrivate=changes=>{Object.assign(state,changes);emit();};
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
    window.__TAURI_INTERNALS__={
      transformCallback(fn){const id=++next;callbacks.set(id,fn);return id;},
      async invoke(name,args){
        if(name==="plugin:event|listen"){listeners.set(args.event,args.handler);return ++next;}
        if(name==="plugin:event|unlisten")return;
        const cmd=args.cmd;window.commands.push(cmd);
        if(["bootstrap","connect","reconnect"].includes(cmd.type)){if(cmd.type!=="bootstrap")emit();return {instance_url:"https://private.example.invalid",has_token:true,ephemeral:false};}
        if(cmd.type==="api")return {status:200,body:[]};
        if(cmd.type==="select_conversation")choose(cmd.id);
        if(cmd.type==="open_thread"){state.active_thread=threadPane(cmd.id);emit();}
        if(cmd.type==="close_thread"){state.active_thread=null;emit();}
        if(cmd.type==="load_older"){messages=[message("older",50),...messages];exhausted=true;state.active_conversation=pane();emit();}
        if(cmd.type==="command"){
          const p=cmd.payload;const kinds={create_dm:"dm_ready",create_group_dm:"group_dm_created",add_group_dm_member:"group_dm_member_added",update_group_dm:"group_dm_updated",create_thread:"thread_created",archive_thread:"thread_updated",leave_group_dm:"group_dm_left"};
          state.action_busy=true;state.feedback="";state.command_outcome=null;emit();
          await new Promise(resolve=>setTimeout(resolve,60));
          state.action_busy=false;
          let ok=true,feedback="Action completed";
          if(p.type==="create_dm"&&p.username==="missing"){ok=false;feedback="No matching local account. Check the exact username.";}
          if(p.type==="create_dm"&&ok)choose("dm");
          if(p.type==="create_group_dm")choose("group");
          if(p.type==="add_group_dm_member"){group.participants=[ada,bob,carol];state.group_dms=[group];state.active_conversation=groupPane();}
          if(p.type==="create_thread")attach(p.parent_message_id,p.parent_message_id==="m1"?"t1":"t2",p.name);
          if(p.type==="archive_thread")state.active_thread={...state.active_thread,archived:p.archived,can_send:!p.archived};
          if(p.type==="leave_group_dm"){state.accessible_conversation_ids=state.accessible_conversation_ids.filter(id=>id!=="group");state.group_dms=[];choose("dm");}
          state.feedback=feedback;state.command_outcome={request_id:String(++next),kind:kinds[p.type],ok,message:feedback};emit();
        }
        return true;
      }
    };
  });
  const button=name=>page.getByRole("button",{name,exact:true});
  const heading=name=>page.getByRole("heading",{name,exact:true});
  const picker=()=>page.getByRole("dialog",{name:"New DM / Group DM"});
  const commands=type=>page.evaluate(type=>window.commands.filter(c=>c.type==="command"&&c.payload.type===type).map(c=>c.payload),type);
  await page.goto(origin);await heading("Bob").waitFor();
  await button("New DM / Group DM").click();
  await picker().getByLabel("Exact usernames (one per line)").fill("ada");
  await picker().getByRole("button",{name:"Open direct message"}).click();
  await picker().getByText("Choose another account. You are already included.").waitFor();
  assert.equal((await commands("create_dm")).length,0);
  await picker().getByLabel("Exact usernames (one per line)").fill("missing");
  await picker().getByRole("button",{name:"Open direct message"}).click();
  await picker().getByText("No matching local account. Check the exact username.").waitFor();
  await picker().getByLabel("Exact usernames (one per line)").fill("");
  await picker().getByLabel("Search known accounts").fill("Bob");
  await picker().getByRole("checkbox",{name:"Bob",exact:true}).check();
  await picker().getByRole("button",{name:"Open direct message"}).click();
  await picker().waitFor({state:"detached"});
  assert.deepEqual((await commands("create_dm")).at(-1),{type:"create_dm",target_account_id:"bob"});
  await button("New DM / Group DM").click();
  await picker().getByLabel("Exact usernames (one per line)").fill("bob\ncarol\ndana");
  await picker().getByText("4 / 3 participants (including you)").waitFor();
  await picker().getByRole("button",{name:"Create group DM"}).click();
  await picker().getByText("This group would exceed the participant limit.").waitFor();
  assert.equal((await commands("create_group_dm")).length,0);
  await picker().getByLabel("Exact usernames (one per line)").fill("bob");
  await picker().getByLabel("Create group DM").check();
  await picker().getByLabel("Group name (optional)").fill("Squad");
  for(const [width,height] of [[1440,900],[800,600],[1100,800]]) {
    await page.setViewportSize({width,height});
    await page.waitForFunction(w=>innerWidth===w,width);
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    const modal=await picker().boundingBox();
    const action=await picker().getByRole("button",{name:"Create group DM"}).boundingBox();
    assert.ok(modal.x>=0&&modal.y>=0&&modal.x+modal.width<=width+1&&modal.y+modal.height<=height+1);
    assert.ok(action.y+action.height<=modal.y+modal.height+1);
    assert.ok(await picker().locator(".recipient-list").evaluate(el=>el.clientHeight>=32));
  }
  await picker().getByRole("button",{name:"Create group DM"}).click();
  await heading("Squad").waitFor();
  assert.deepEqual((await commands("create_group_dm")).at(-1),{type:"create_group_dm",name:"Squad",members:[{username:"bob"}]});
  await button("Add member").click();
  const add=page.getByRole("dialog",{name:"Add member"});
  assert.equal(await add.getByRole("checkbox",{name:"Bob",exact:true}).count(),0);
  await add.getByRole("checkbox",{name:"Carol",exact:true}).check();
  await add.getByRole("button",{name:"Add member",exact:true}).click();
  await add.waitFor({state:"detached"});
  assert.equal(await button("Add member").isEnabled(),false);
  assert.deepEqual((await commands("add_group_dm_member")).at(-1),{type:"add_group_dm_member",conversation_id:"group",account_id:"carol"});
  await page.getByLabel("Message",{exact:true}).fill("group draft");
  await button("Leave").click();
  await page.getByRole("dialog",{name:"Leave this group DM?"}).getByRole("button",{name:"Leave",exact:true}).click();await heading("Bob").waitFor();
  assert.equal(await page.getByText("group draft",{exact:true}).count(),0);
  const row=id=>page.locator('[data-message-id="'+id+'"]');
  for(const [id,title] of [["m1","First"],["m2","Second"]]){
    await row(id).getByRole("button",{name:"Reply"}).click();
    const thread=page.getByRole("region",{name:"Thread conversation"});
    await thread.getByText("Start the conversation here.").waitFor();
    assert.equal((await commands("create_thread")).length,id==="m1"?0:1);
    await page.getByLabel("Thread message",{exact:true}).fill(title+" opening reply");
    await thread.getByRole("button",{name:"Send",exact:true}).click();
    await thread.getByRole("button",{name:"Archive",exact:true}).waitFor();
    await page.waitForFunction(({id,title})=>window.commands.some(c=>c.type==="send_to"&&c.id===id&&c.body===title+" opening reply"),{id:id==="m1"?"t1":"t2",title});
    await page.waitForFunction(()=>document.querySelector("#thread-message")?.value==="");
    assert.equal((await commands("create_thread")).at(-1).name,"Replies");
    await page.getByLabel("Thread message",{exact:true}).fill(title+" draft");
    if(id==="m1"){
      await page.locator(".conversation-slot").getByRole("button",{name:"Load older messages"}).evaluate(el=>el.click());
      await row("older").waitFor();
      assert.equal(await page.getByLabel("Thread message",{exact:true}).inputValue(),"First draft");
      assert.equal((await page.evaluate(()=>window.commands.filter(c=>c.type==="load_older"))).at(-1).id,"dm");
    }
    await button("Close thread").click();
    await page.waitForFunction(()=>document.activeElement?.title==="Open replies");
  }
  await row("m1").getByTitle("Open replies").click();
  assert.equal(await page.getByLabel("Thread message",{exact:true}).inputValue(),"First draft");
  await button("Archive").click();await button("Unarchive").waitFor();
  assert.equal(await page.getByLabel("Thread message",{exact:true}).isEnabled(),false);
  assert.deepEqual((await commands("archive_thread")).at(-1),{type:"archive_thread",conversation_id:"t1",archived:true});
  await page.setViewportSize({width:800,height:600});
  await page.waitForFunction(()=>document.querySelector(".conversation-slot")?.hidden);
  await button("Close thread").click();await page.waitForFunction(()=>document.activeElement?.title==="Open replies");
  assert.deepEqual(errors,[]);
  console.log("PASS: native recipient picker, exact IPC, cap, participant updates, group leave, thread creation, independent drafts, archive and compact focus");
} finally {await browser.close();}
