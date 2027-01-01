// Matched baseline and candidate production assets, using the native bridge fixture.
import assert from "node:assert/strict";
import { chromium, webkit } from "playwright";
const engine = process.env.SQUELCH_TEST_ENGINE === "chromium" ? chromium : webkit;
const browser = await engine.launch();
const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
try {
  const page = await browser.newPage({viewport:{width:1100,height:800}});
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    let next=0;
    const tracked = new Map();
    const add = window.addEventListener.bind(window), remove = window.removeEventListener.bind(window);
    window.addEventListener = (type, callback, options) => {
      if (["scroll","resize"].includes(type)) {
        if (!tracked.has(type)) tracked.set(type,new Set());
        tracked.get(type).add(callback);
      }
      return add(type,callback,options);
    };
    window.removeEventListener = (type, callback, options) => {
      tracked.get(type)?.delete(callback);
      return remove(type,callback,options);
    };
    window.listenerCount = () => [...tracked.values()].reduce((sum, items)=>sum+items.size,0);
    const row = seq => ({message_id:"m"+seq,seq,author_account_id:"ada",author_display_name:"Ada",created_at:"2027-01-01T00:00:00Z", body:"Fixture message "+seq+" with a line of representative text.",edited:false,deleted_at:null,deleted:false,can_edit:true,can_delete:true,can_start_thread:true,thread:null});
    const conversation=(id,name)=>({id,kind:"channel",name,label:name,participants:[],archived:false,can_send:true,can_manage:false,read_seq:0,unread_count:0,has_unread:false,has_unread_threads:false});
    const a=conversation("a","alpha"),b=conversation("b","beta");
    let alpha={...a,messages:[],pending:[],history_loading:false,history_exhausted:true};
    const beta={...b,messages:[],pending:[],history_loading:false,history_exhausted:true};
    const state={synchronized:true,generation:1,state:"member",account_id:"ada",username:"ada",feedback:"",error:"",action_busy:false,community:{id:"community",name:"Performance fixture",settings:{}},categories:[],uncategorized_channels:[a,b],dms:[],group_dms:[],accessible_conversation_ids:["a","b"],active_conversation:alpha,active_thread:null,users:[],roles:[],role_scopes:[],can_manage_channels:false};
    const emit=()=>callbacks.get(listeners.get("core:view_updated"))?.({payload:JSON.stringify(state)});
    const populate=count=>{alpha={...alpha,messages:Array.from({length:count},(_,index)=>row(index+1))}; if(state.active_conversation.id==="a")state.active_conversation=alpha;emit();};
    window.populate=populate;
    window.burst=()=>{alpha={...alpha,messages:[...alpha.messages,...Array.from({length:100},(_,i)=>row(alpha.messages.length+i+1))]};state.active_conversation=alpha;emit();};
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
    window.__TAURI_INTERNALS__={
      transformCallback(fn){const id=++next;callbacks.set(id,fn);return id;},
      async invoke(name,args){
        if(name==="plugin:event|listen"){listeners.set(args.event,args.handler);return ++next;}
        if(name==="plugin:event|unlisten"){listeners.delete(args.event);return;}
        const cmd=args.cmd;
        if(["bootstrap","connect","reconnect"].includes(cmd.type)){
          if(cmd.type!=="bootstrap")emit();
          return {instance_url:"https://performance.example.invalid",has_token:true,ephemeral:false};
        }
        if(cmd.type==="select_conversation"){state.active_conversation=cmd.id==="a"?alpha:beta;state.generation++;emit();}
        if(cmd.type==="api")return {status:200,body:[]};
        return true;
      }
    };
  });
  const start=performance.now();
  await page.goto(origin);
  await page.getByRole("heading",{name:"# alpha"}).waitFor();
  const startup=Math.round(performance.now()-start);
  const populateStart=performance.now();
  await page.evaluate(()=>window.populate(1000));
  await page.waitForFunction(()=>document.querySelectorAll(".message-row").length===200);
  const render=Math.round(performance.now()-populateStart);
  await page.getByRole("button",{name:"Jump to latest",exact:true}).click();
  await page.waitForFunction(()=>document.querySelector('[data-seq="1000"]'));
  const scroll=await page.evaluate(async()=>{
    const list=document.querySelector(".timeline");
    const elapsed=[];
    let previous=performance.now();
    for(let i=0;i<40;i++){
      await new Promise(requestAnimationFrame);
      const now=performance.now();elapsed.push(now-previous);previous=now;
      list.scrollTop=(list.scrollHeight-list.clientHeight)*(i/39);
      list.dispatchEvent(new Event("scroll"));
    }
    elapsed.sort((a,b)=>a-b);
    return {p95:Math.round(elapsed[Math.floor(elapsed.length*.95)]),max:Math.round(elapsed.at(-1))};
  });
  const burstStart=performance.now();
  await page.evaluate(()=>window.burst());
  await page.waitForFunction(()=>document.querySelectorAll(".message-row").length===200 && !!document.querySelector('[data-seq="1100"]'));
  const burst=Math.round(performance.now()-burstStart);
  const before=await page.evaluate(()=>window.listenerCount());
  const switchesStart=performance.now();
  for(let i=0;i<10;i++){
    await page.getByRole("button",{name:"# beta",exact:true}).click();
    await page.getByRole("heading",{name:"# beta"}).waitFor();
    await page.getByRole("button",{name:"# alpha",exact:true}).click();
    await page.waitForFunction(()=>document.querySelectorAll(".message-row").length===200 && !!document.querySelector('[data-seq="1100"]'));
  }
  const switches=Math.round(performance.now()-switchesStart);
  const after=await page.evaluate(()=>window.listenerCount());
  assert.equal(after,before,"window scroll and resize listeners must be reclaimed");
  console.log(JSON.stringify({engine:engine.name(),startup_ms:startup,render_1000_loaded_ms:render,scroll_p95_ms:scroll.p95,scroll_max_ms:scroll.max,burst_100_ms:burst,twenty_switches_ms:switches,window_listeners_before:before,window_listeners_after:after}));
} finally {await browser.close();}
