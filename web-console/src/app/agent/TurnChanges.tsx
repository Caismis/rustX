import { useContext, useMemo } from 'react';
import type { ChangesSummary } from '../../../../protocol/app-server/v90';
import { useReadSnapshot } from '../useReadSnapshot';
import { ChangedFiles } from '../../presentation/attachments/ChangedFiles';
import { useObservationSource, observationSourceIdentity } from './ObservationSource';
import { ChangesReviewContext, changesReviewOwner, type ChangesReviewRequest } from '../changes-review';
import { ChangeComparison, useChangePage } from '../components/ChangesReview';
import { useConversationPreferences } from '../conversation-preferences';

/** A completed native Attempt's actual changes, unavailable after its runtime retires. */
export function TurnChanges({attemptId,conversationId,turn}: {attemptId:string;conversationId:string;turn?:number}) {
  const source=useObservationSource(), open=useContext(ChangesReviewContext);
  const [preferences]=useConversationPreferences();
  const identity=JSON.stringify([observationSourceIdentity(source),attemptId,conversationId]);
  const view=source&&'target' in source ? source.client.getSnapshot().views[source.target.session_id] : undefined;
  const observation=view?.attachmentObservation;
  const outlineTurn=view?.turnOutline?.page?.turns.find(item => item.id.conversation_id === conversationId && item.id.attempt_id === attemptId)?.ordinal;
  const reviewOwned=useMemo(()=>source&&'target' in source ? changesReviewOwner(source.client,source.target) : ()=>false,[identity,source?.client,observation]);
  const active=preferences.codingView && !!source?.owned() && source.cut()?.conversation_id===conversationId;
  const summary=useReadSnapshot<ChangesSummary | null>((signal,publish)=>{
    if(!source||!('target' in source)||source.agentId||!active)return;
    const owned=()=>!signal.aborted&&source.owned();
    void source.client.request({method:'conversation/changes',params:{target:source.target,attempt_id:attemptId,offset:0}},'workspace_changes',undefined,owned,signal)
      .then(value=>{if(owned())publish(value.summary ?? null);},()=>{});
  },[identity,source?.client,source?.owned,active]);
  if(!source||!('target' in source)||source.agentId||!active||!summary?.files.length)return null;

  // Never use a current runtime's records for a different historical lineage.
  const cut=source.cut();
  if(cut && cut.conversation_id!==conversationId)return null;
  const request:ChangesReviewRequest={client:source.client,target:source.target,attemptId,summary,index:0,turn:outlineTurn ?? turn,owned:reviewOwned};
  return <ChangesCard key={identity} request={request} open={open}/>;
}

function ChangesCard({request,open}:{request:ChangesReviewRequest;open: ((request:ChangesReviewRequest)=>void) | undefined}) {
  const {summary, controls}=useChangePage(request);
  const page={...request,summary};
  return <><ChangedFiles key={summary.offset} changes={summary} openReview={index=>open?.({...page,index})} preview={index=><ChangeComparison request={page} index={index} preview/>}/>{controls}</>;
}
