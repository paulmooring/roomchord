// Production renderer at the native IPC boundary, with synthetic external metadata.
import assert from "node:assert/strict";
import {webkit} from "playwright";
const origin=process.env.SQUELCH_TEST_ORIGIN??"http://127.0.0.1:4173";
const browser=await webkit.launch();
try {
  const page=await browser.newPage({viewport:{width:1280,height:900},reducedMotion:"reduce"});
  const errors=[],external=[];page.on("pageerror",error=>errors.push(error.message));
  page.on("request",request=>{if(!request.url().startsWith(origin))external.push(request.url());});
  await page.addInitScript(()=>{
    const callbacks=new Map(),listeners=new Map();let serial=0;
    const user={account_id:"ada",display_name:"Ada"};
    const channel={id:"general",kind:"channel",name:"general",label:"general",participants:[],position:0,archived:false,can_send:true,can_manage:true,read_seq:1,unread_count:0,has_unread:false,has_unread_threads:false};
    const gif="R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
    const media="https://media.giphy.com/media/example/giphy.gif";
    const message={message_id:"one",seq:1,version:2,author_account_id:"ada",author_display_name:"Ada",body:media,edited:false,deleted:false,deleted_at:null,can_edit:true,can_delete:true,can_start_thread:true,can_react:true,can_pin:true,thread:null,preview_checked:true,preview:{url:media,title:"Fixture GIF",gif_base64:gif}};
    const second={...message,message_id:"two",version:3,seq:2,body:"https://example.com/",preview_checked:false,preview:null};
    const state={synchronized:true,generation:1,state:"member",account_id:"ada",username:"ada",community:{id:"community",name:"Workshop",settings:{}},categories:[],uncategorized_channels:[channel],dms:[],group_dms:[],users:[user],roles:[],role_scopes:[],can_manage_channels:true,accessible_conversation_ids:[channel.id],active_conversation:{...channel,messages:[message,second],pending:[],history_exhausted:true},active_thread:null,feedback:"",error:"",action_busy:false,link_previews:true,giphy_enabled:true,preview_busy:false};
    const emit=()=>callbacks.get(listeners.get("core:view_updated"))?.({payload:JSON.stringify(state)});
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
    window.__TAURI_INTERNALS__={transformCallback(fn){const id=++serial;callbacks.set(id,fn);return id;},async invoke(name,args){
      if(name==="plugin:event|listen"){listeners.set(args.event,args.handler);return ++serial;}
      if(name==="plugin:event|unlisten")return;
      const cmd=args.cmd;
      if(["bootstrap","connect","reconnect"].includes(cmd.type)){if(cmd.type!=="bootstrap")emit();return {instance_url:"https://workshop.example.invalid",has_token:true,ephemeral:false};}
      if(cmd.type==="api")return {status:200,body:[]};
      if(cmd.type==="command"){
        const p=cmd.payload;
        if(p.type==="link_preview"&&p.message_id==="two"){second.preview_checked=true;second.preview={url:"https://example.com/",title:"Example Domain"};emit();}
        if(p.type==="search_gifs"){state.gif_results={query:p.query,enabled:true,gifs:[{title:"Fixture result",url:media}]};emit();}
      }
      return true;
    }};
  });
  await page.goto(origin);
  const first=page.locator('[data-message-id="one"]');await first.locator(".link-preview img").waitFor();
  assert.match(await first.locator(".link-preview img").getAttribute("src"),/^data:image\/gif;base64,/);
  await first.getByRole("button",{name:"Dismiss link preview"}).click();await first.locator(".link-preview").waitFor({state:"detached"});
  const second=page.locator('[data-message-id="two"]');await second.getByText("Example Domain",{exact:true}).waitFor();
  await page.getByRole("button",{name:"GIF",exact:true}).click();
  await page.getByLabel("Search GIFs").fill("fixture");await page.locator(".gif-picker").getByRole("button",{name:"Search",exact:true}).click();
  await page.getByRole("button",{name:"Fixture result",exact:true}).click();
  assert.match(await page.getByLabel("Message",{exact:true}).inputValue(),/https:\/\/media\.giphy\.com/);
  assert.deepEqual(external,[]);assert.deepEqual(errors,[]);
  console.log("PASS: native renderer metadata, inline GIF, dismiss, on-demand preview, GIPHY selection and no direct external requests");
} finally {await browser.close();}
