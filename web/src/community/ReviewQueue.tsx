import { Avatar } from "../components/Icon";
import {createSignal, For, onCleanup, Show} from "solid-js";
import type {ViewState} from "../bridge/types";
import {HttpError} from "../bridge/wasm";
import {communityApi, communityError} from "./api";

export function ReviewQueue(props:{view:()=>ViewState;current:()=>boolean;sessionLost:()=>void}) {
  const communityId=props.view().community!.id;
  const [reviews,setReviews]=createSignal<Record<string,string>>({});
  const [denied,setDenied]=createSignal(false);
  const [notice,setNotice]=createSignal("");
  const running=new Set<string>();
  const controller=new AbortController();
  let active=true;
  const current=()=>active&&!denied()&&props.current()&&!!props.view().review&&props.view().community?.id===communityId;
  onCleanup(()=>{active=false;controller.abort();running.clear();setReviews({});});
  async function review(id:string,operation:"approve"|"reject",name:string) {
    if(!current()||running.has(id)||reviews()[id]==="Submitted"||!props.view().queue?.some(row=>row.id===id))return;
    running.add(id);setReviews(old=>({...old,[id]:"Working…"}));setNotice("");
    try {
      await communityApi(`/api/v1/communities/${communityId}/join-requests/${id}/${operation}`,"POST",undefined,controller.signal);
      if(current()){setReviews(old=>({...old,[id]:"Submitted"}));setNotice(`${name}: decision submitted. Waiting for membership update.`);}
    } catch(error) {
      if(!current())return;
      if(error instanceof HttpError&&error.status===401)props.sessionLost();
      else if(error instanceof HttpError&&error.status===403){setDenied(true);setReviews({});setNotice("Review permission is no longer available.");}
      else if(error instanceof HttpError&&error.status===409){setReviews(old=>({...old,[id]:"Submitted"}));setNotice(`${name}: already reviewed. Waiting for membership update.`);}
      else {setReviews(old=>({...old,[id]:communityError(error)}));setNotice(communityError(error));}
    } finally {running.delete(id);}
  }
  return <section class="admin-card" id="admin-review">
    <header><h3>Pending join requests</h3><span class="badge">{denied()?0:props.view().queue?.length??0}</span></header>
    <p role="status">{notice()}</p>
    <ul class="admin-list"><For each={denied()?[]:props.view().queue??[]} keyed={row=>row.id}>{row=><li>
      <div class="settings-person"><Avatar name={row().username}/><div><strong>{row().display_name}</strong><small>@{row().username}</small></div></div>
      <div class="toolbar">
        <button disabled={reviews()[row().id]==="Working…"||reviews()[row().id]==="Submitted"} onClick={()=>void review(row().id,"approve",row().display_name)}>Approve</button>
        <button disabled={reviews()[row().id]==="Working…"||reviews()[row().id]==="Submitted"} onClick={()=>void review(row().id,"reject",row().display_name)}>Reject</button>
        <small role="status">{reviews()[row().id]}</small>
      </div>
    </li>}</For></ul>
    <Show when={!denied()&&!props.view().queue?.length}><p class="muted">No pending requests.</p></Show>
  </section>;
}
