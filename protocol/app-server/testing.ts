/** Test-only projection of a native Session/node fixture into Thread metadata. */
import type { SessionSnapshot, SessionSummary, Thread, ThreadStatusEntry } from './v101.ts';
export const emptyHostCatalog: Thread['dynamicTools'] = {
  count: 0,
  revision: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
};

export function threadFor(session: SessionSnapshot): Thread {
  return {id:session.active_conversation_id,sessionId:session.id,nodeId:session.active_node,name:null,archived:false,dynamicTools:emptyHostCatalog,status:{type:'notLoaded'},statusRevision:'0'};
}

export function summaryFor<T extends Omit<SessionSummary,'thread_id'>>(summary:T,threadId=summary.active_node.replace(/^node_/,'conv_')):T&{thread_id:string;thread_status:ThreadStatusEntry} {
  return Object.assign({thread_id:threadId,thread_status:{threadId,status:{type:'notLoaded' as const},revision:'0',runtimeIncarnation:null}},summary);
}
