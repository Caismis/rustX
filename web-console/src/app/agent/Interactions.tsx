import { useTranslation } from '../../locale/react';
import { useEffect, useRef, useState } from 'react';
import type { AppServerClient } from '../../client/app-server';
import type { ClientView, SessionView } from '../../client/contracts';
import { interactionKey } from '../../client/contracts';
import { validateInteractionBody } from '../../../../protocol/app-server/interaction';
import type { InteractionKind, RoutedInteraction, RuntimeClientInteractionHeader, RuntimeClientApprovalSummary } from '../../../../protocol/app-server/v95';
import { CODE_MODE_TOOL_ID } from '../../../../protocol/app-server/code-mode';
import { parseJson } from '../../presentation/primitives/json';
import { json } from '../../bindings/projection';
import { ApprovalTakeover } from '../../presentation/agent/ApprovalTakeover';
import { Questionnaire, type QuestionnaireProps } from './Questionnaire';
import { useReadSnapshot } from '../useReadSnapshot';
import { questionPanelKey, useQuestionPanels } from './QuestionPanels';
import { Button } from '@/components/ui/button';
export function Interactions({ client, state, view }: {
  client: AppServerClient; state: ClientView; view: SessionView;
}) {
  const tx = useTranslation();
  const ownership=useRef({live:true,generation:0});
  const [failure, setFailure] = useState<{ key: string; message: string }>();
  const [loading,setLoading]=useState(false);
  const [bodyRetry,setBodyRetry]=useState(0);
  const pending=client.pendingInteractions(view.id);
  const selected=pending===view.interactionPage?.rows?view.interactionPage:undefined;
  const cut=selected?.page.read_cut??view.checkpoint?.read_cut;
  // Unrelated publication cuts do not replace the immutable pending body.
  // Retain its original read cut while fencing the exact attachment and source.
  const identity=JSON.stringify([state.generation,state.authorityRevision,view.id,view.target,view.attachmentObservation,
    cut?.conversation_id,cut?.activation_id,cut?.domain_revisions.pending_interactions??cut?.revision,
    cut?.collection_cuts?.pending_primary,cut?.collection_cuts?.pending_children,selected?.offset??0,
    pending.map(({body,...header})=>header)]);
  useEffect(()=>{
    ownership.current={live:true,generation:ownership.current.generation+1};
    setFailure(undefined);setLoading(false);
    return()=>{ownership.current.live=false;ownership.current.generation++;};
  },[identity]);
  const run = (key: string, action: () => Promise<unknown>) => {
    const captured=ownership.current.generation;
    setFailure(undefined);
    void action().catch(cause=>{if(ownership.current.live&&ownership.current.generation===captured)setFailure({key,message:String(cause).slice(0,512)});});
  };
  const frontier=view.checkpoint?.collections.find(value=>value.domain==='pending_interactions');
  const next=selected?selected.page.next_offset:frontier?.next_offset;
  const page=(offset:number)=>{
    const captured=ownership.current.generation;
    const current=()=>ownership.current.live&&ownership.current.generation===captured;
    setLoading(true);setFailure(undefined);
    void client.interactionPage(view.id,offset).catch(error=>{if(current())setFailure({key:'page',message:String(error).slice(0,512)});}).finally(()=>{if(current())setLoading(false);});
  };
  const missingBody=pending.findIndex(item=>!client.interactionBody(view.id,item)&&!(item.kind==='approval'&&item.approval));
  useEffect(()=>{
    if(missingBody<0)return;
    let active=true;const current=()=>active&&ownership.current.live;
    const key=interactionKey(pending[missingBody].interaction);
    void client.loadInteractionBody(view.id,missingBody,current).catch(error=>{if(current())setFailure({key,message:String(error).slice(0,512)});});
    return()=>{active=false;};
  },[client,view.id,identity,missingBody,bodyRetry]);
  return <>{pending.map((item,index) => {
    const key = interactionKey(item.interaction);
    const operation = state.interactionOperations[key]?.status;
    const disabled = !client.isAttachmentControlCurrent(view.id, view.attachmentObservation) || !!operation;
    const status = operation === 'uncertain' ? tx('interactions:copy.needs-verification-your-response-may-have-been-received')
      : operation === 'acknowledged' ? tx('interactions:copy.response-received-updating')
      : operation === 'in-flight' ? tx('interactions:copy.sending-response') : disabled ? tx('interactions:copy.reconnect-to-respond') : tx('interactions:copy.waiting-for-your-response');
    const body=client.interactionBody(view.id,item);
    const approval = body?.request.kind.type === 'approval' ? body.request.kind : item.kind === 'approval' ? item.approval : undefined;
    if (approval) {
      const respond = (decision: 'allow' | 'deny') => run(key, () => client.answer(view.id, item.interaction, { type: 'approval',
        decision: decision === 'allow' ? { type: 'allow' } : { type: 'deny', reason: 'Denied by developer in rustX Web Console.' } }));
      return <div key={key} className="interaction">
        {failure?.key === key && <p role="alert">{failure.message}</p>}
        {item.source.type === 'subagent' && <small className="inset muted">{tx('interactions:interactions.subagent-request')}</small>}
        <Approval client={client} view={view} index={index} identity={key} header={item}
          approval={approval} disabled={disabled} status={status} respond={respond}/>
      </div>;
    }
    if(!body)return <section key={key} className="interaction">
      {failure?.key===key ? <><p role="alert">{failure.message}</p><Button variant="ghost" disabled={disabled} onClick={()=>{setFailure(undefined);setBodyRetry(value=>value+1);}}>{tx('interactions:interactions.retry-details')}</Button></>
        : <p role="status">{tx('common:activity.loading')}</p>}
    </section>;
    const kind = body.request.kind;
    if (kind.type === 'approval') return null;
    const panelKeys = [questionPanelKey(item.interaction.conversation_id, 'interaction', item.interaction.interaction_id)];
    if (kind.type === 'questionnaire') {
      const invocation = kind.invocation_id;
      if (invocation.caller === 'agent') panelKeys.push(questionPanelKey(item.interaction.conversation_id, 'call', invocation.call_id));
      if (invocation.caller === 'programmatic') panelKeys.push(questionPanelKey(item.interaction.conversation_id, 'call',
        JSON.stringify([invocation.parent.assistant_message_id, invocation.parent.block_index, invocation.child_sequence])));
    }
    const response = (answer: Parameters<AppServerClient['answer']>[2]) => run(key, () => client.answer(view.id, item.interaction, answer));
    return <div key={key} className="interaction">
      {failure?.key === key && <p role="alert">{failure.message}</p>}
      {item.source.type === 'subagent' && <small className="inset muted">{tx('interactions:interactions.subagent-request')}</small>}
      {kind.type === 'questionnaire' ? <PendingQuestionnaire panelKeys={panelKeys} key={key} questions={kind.questionnaire.questions} disabled={disabled}
          status={operation || disabled ? status : undefined} submitting={operation === 'in-flight'}
          onSubmit={value => response({ type: 'questionnaire', response: { type: 'submitted', value } })}
          onDecline={() => response({ type: 'questionnaire', response: { type: 'declined' } })} />
          // A Workflow Human Input: its actions are the options; dismissing it cancels.
          : <PendingQuestionnaire panelKeys={panelKeys} key={key} questions={kind.review.questionnaire.questions} disabled={disabled}
            form={{ eyebrow: `${kind.review.instance.block.definition.workflow_id} · ${kind.review.instance.node}`, title: tx('interactions:review.title') }}
            status={operation || disabled ? status : undefined} submitting={operation === 'in-flight'}
            onSubmit={submission => response({ type: 'review', response: { instance: kind.review.instance, subject_digest: kind.subject_digest, submission } })}
            onDecline={() => run(key, () => client.answer(view.id, item.interaction))} />}
    </div>;
  })}
  {failure?.key==='page'&&<p role="alert">{failure.message}</p>}
  {selected&&selected.offset>0&&<Button variant="ghost" disabled={loading} onClick={()=>page(0)}>{tx('common:activity.first-interactions')}</Button>}
  {next!=null&&<Button variant="ghost" disabled={loading||!client.isAttachmentControlCurrent(view.id,view.attachmentObservation)} onClick={()=>page(Number(next))}>{tx('common:activity.next-interactions')}</Button>}
  </>;
}
function PendingQuestionnaire({ panelKeys, ...props }: QuestionnaireProps & { panelKeys: string[] }) {
  const panel = useRef<{ reveal: () => void }>(null), panels = useQuestionPanels();
  const key = JSON.stringify(panelKeys), register = panels?.register;
  useEffect(() => register?.(JSON.parse(key), () => panel.current?.reveal()), [register, key]);
  return <Questionnaire {...props} ref={panel}/>;
}
type ApprovalRequest = Extract<InteractionKind, { type: 'approval' }> | RuntimeClientApprovalSummary;
function Approval({ client, view, index, identity, header, approval, disabled, status, respond }: {
  client: AppServerClient; view: SessionView; index: number; identity: string; header: RuntimeClientInteractionHeader; approval: ApprovalRequest;
  disabled: boolean; status: string; respond: (decision: 'allow' | 'deny') => void;
}) {
  const tx = useTranslation(), [retry, setRetry] = useState(0);
  const inline = 'arguments' in approval;
  const owner = JSON.stringify([view.target, view.attachmentObservation, identity, approval.tool_id, approval.approval_mode, approval.mode]);
  const cut = view.checkpoint?.read_cut;
  const key = JSON.stringify([owner, cut?.domain_revisions.pending_interactions ?? cut?.revision, view.interactionPage?.offset, index, retry]);
  const shown = useReadSnapshot<
    { key: string; request: Extract<InteractionKind, { type: 'approval' }>; error?: never } | { key: string; error: string; request?: never }
  >((signal, publish) => {
    const decoder = new TextDecoder('utf-8', { ignoreBOM: true, fatal: true });
    void (async () => {
      const parts: string[] = [];
      let offset: number | undefined = 0, end: number | undefined;
      do {
        const chunk = await client.interactionValueChunk(view.id, index, [], offset, () => !signal.aborted);
        if (signal.aborted) return;
        if (end !== undefined && end !== chunk.readableEnd) throw Error('Approval input changed.');
        end = chunk.readableEnd;
        parts.push(decoder.decode(chunk.bytes, { stream: chunk.next !== undefined }));
        offset = chunk.next;
      } while (offset !== undefined);
      const body = parseJson(parts.join('')) as RoutedInteraction;
      validateInteractionBody(header, body);
      const kind = body.request.kind;
      if (kind.type !== 'approval' || kind.approval_mode !== approval.approval_mode || kind.mode !== approval.mode
        || (approval.tool_id != null && kind.tool_id !== approval.tool_id)) throw Error('Approval request changed.');
      publish({ key, request: kind });
    })().catch(error => publish({ key, error: String(error).slice(0, 512) }));
  }, [client, owner], !inline, key);
  const request = inline ? approval : shown?.request;
  const input = request?.arguments;
  const error = !inline && shown?.key === key ? shown.error : undefined;
  const ready = (inline || shown?.key === key) && input !== undefined && !error;
  const mode = request?.approval_mode;
  const program = request?.tool_id === CODE_MODE_TOOL_ID ? input?.code : request?.tool_id === 'tool-bash' ? input?.command : undefined;
  return <ApprovalTakeover title={request?.tool_name ?? approval.tool_name} description={request?.reason ?? approval.reason} status={status} disabled={disabled}
    allowDisabled={!ready || !mode} onAllow={() => respond('allow')} onDeny={() => respond('deny')} detail={<>
      <div>{tx('interactions:approval-takeover.target')} · {[header.interaction.conversation_id, request?.cwd, request?.tool_id, request?.origin && request.origin !== 'builtin' && json(request.origin)].filter(Boolean).join(' · ')}</div>
      {mode && <div>{tx('interactions:approval-takeover.mode')} · {tx(mode === 'plan' ? 'agent:permission-select.plan' : mode === 'automatic' ? 'agent:permission-select.automatic' : 'agent:permission-select.full-access')}</div>}
      {request?.elevation_reason && <div className="whitespace-pre-wrap">{tx('interactions:approval-takeover.elevation')} · {request?.elevation_reason}</div>}
      {typeof program === 'string' && <pre>{program}</pre>}
      {input !== undefined && <><div>{tx('interactions:approval-takeover.input')}</div><pre aria-busy={!ready}>{json(input)}</pre></>}
      {!ready && input === undefined && !error && <p role="status">{tx('common:activity.loading')}</p>}
      {error && <><p role="alert">{error}</p><Button variant="ghost" onClick={() => setRetry(value => value + 1)}>{tx('interactions:interactions.retry-details')}</Button></>}
    </>}/>;
}
