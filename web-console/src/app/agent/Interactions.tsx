import { useTranslation } from '../../locale/react';
import { useEffect, useRef, useState } from 'react';
import type { AppServerClient } from '../../client/app-server';
import type { ClientView, SessionView } from '../../client/contracts';
import { interactionKey } from '../../client/contracts';
import { validateInteractionBody } from '../../../../protocol/app-server/interaction';
import type { Fleet, FleetCardResult, InteractionKind, RoutedInteraction, RuntimeClientInteractionHeader, RuntimeClientApprovalSummary } from '../../../../protocol/app-server/v107';
import { sessionDisplayTitle } from '../../bindings/session-title';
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
          mcpServer={typeof kind.requester.origin === 'object' && 'mcp' in kind.requester.origin ? kind.requester.origin.mcp.server_id : undefined}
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
const FLEET_SPAWN_TOOL_ID = 'native.fleet_spawn';
const FLEET_MANAGE_TOOL_ID = 'native.fleet_manage';
const fleetActionKinds = ['invite', 'leave', 'retire', 'stop', 'set_edge', 'set_limit', 'set_duties'] as const;
const fleetActionFields = ['membership_id', 'session_id', 'source', 'target', 'enabled', 'max_active_members', 'duties'] as const;
type FleetManageInput = {
  operation_id: string; expected_revision: string;
  action: { kind: typeof fleetActionKinds[number] } & Partial<Record<typeof fleetActionFields[number], unknown>>;
  review: { fleet_id: string; name: string; run_id: string; membership_id: string;
    affected_edges: { source: string; target: string }[]; groups_before: number; groups_after: number };
};
const record = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value);
const strings = (value: Record<string, unknown>, ...keys: string[]) => keys.every(key => typeof value[key] === 'string');
/** Narrows reviewed native.fleet_manage arguments; anything else keeps only the complete input. */
function parseFleetManage(input: unknown): FleetManageInput | undefined {
  if (!record(input) || !strings(input, 'operation_id', 'expected_revision')) return undefined;
  const { action, review } = input;
  if (!record(action) || !fleetActionKinds.includes(action.kind as never)) return undefined;
  if (!record(review) || !strings(review, 'fleet_id', 'name', 'run_id', 'membership_id')
    || !Number.isSafeInteger(review.groups_before) || !Number.isSafeInteger(review.groups_after)
    || !Array.isArray(review.affected_edges) || !review.affected_edges.every(edge => record(edge) && strings(edge, 'source', 'target'))) return undefined;
  return input as FleetManageInput;
}
/** Member names of the Fleet that owns a membership, read from the AgentCard roster. Unknown IDs stay unnamed. */
function useFleetNames(client: AppServerClient, membership?: string, fleetId?: string) {
  return useReadSnapshot<ReadonlyMap<string, string>>((signal, publish) => {
    void (async () => {
      let after: string | null = null, fleet: Fleet | undefined;
      do {
        const page: { fleets: Fleet[]; next?: string | null } = await client.request({ method: 'fleet/list', params: { after } }, 'fleets', undefined, () => !signal.aborted, signal);
        fleet = page.fleets.find(team => team.fleet_id === fleetId || team.members.some(member => member.membership_id === membership));
        after = fleet ? null : page.next ?? null;
      } while (after);
      if (!fleet) return publish(new Map());
      const names = new Map<string, string>();
      let next: string | null = null;
      do {
        const { result }: { result: FleetCardResult } = await client.request({ method: 'fleet/card', params: { fleet_id: fleet.fleet_id, request: { kind: 'list', after: next, limit: 100 } } }, 'fleet_card', undefined, () => !signal.aborted, signal);
        for (const card of result.peers) names.set(card.membership_id, card.name);
        next = result.next ?? null;
      } while (next);
      publish(names);
    })().catch(() => publish(new Map()));
  }, [client, membership, fleetId], !!(membership || fleetId));
}
function FleetManagePreview({ client, input }: { client: AppServerClient; input: unknown }) {
  const tx = useTranslation(), change = parseFleetManage(input);
  const names = useFleetNames(client, change?.review.membership_id, change?.review.fleet_id);
  if (!change) return null;
  const { action, review } = change;
  const member = (id: string) => names?.get(id) ?? tx('interactions:fleet-approval.member', { id: id.slice(0, 8) });
  const value = (field: typeof fleetActionFields[number], item: unknown) => field === 'enabled' && typeof item === 'boolean'
    ? tx(item ? 'interactions:fleet-approval.enabled' : 'interactions:fleet-approval.disabled')
    : (field === 'membership_id' || field === 'source' || field === 'target') && typeof item === 'string' ? member(item)
    : field === 'session_id' && typeof item === 'string' ? sessionDisplayTitle(tx, client.getSnapshot().sessions.find(row => row.id === item) ?? { id: item })
    : typeof item === 'string' ? item : JSON.stringify(item);
  return <div role="group" aria-label={tx('interactions:fleet-approval.preview')} className="flex flex-col gap-[4px] py-[4px]">
    <div>{tx('interactions:fleet-approval.action')} · {tx(`interactions:fleet-approval.kind.${action.kind}`)}</div>
    {fleetActionFields.filter(field => action[field] !== undefined).map(field =>
      <div key={field}>{tx(`interactions:fleet-approval.field.${field}`)} · {value(field, action[field])}</div>)}
    <div>{tx('interactions:fleet-approval.caller')} · {member(review.membership_id)}</div>
    <div>{tx('interactions:fleet-approval.fleet')} · {review.name}</div>
    <div>{tx('interactions:fleet-approval.edges')}</div>
    {review.affected_edges.length > 0
      ? <ul aria-label={tx('interactions:fleet-approval.edges')}>{review.affected_edges.map(({ source, target }) =>
        <li key={JSON.stringify([source, target])}>{member(source)} → {member(target)}</li>)}</ul>
      : <div>{tx('interactions:fleet-approval.no-edges')}</div>}
    <div>{tx('interactions:fleet-approval.groups', { before: review.groups_before, after: review.groups_after })}</div>
    {action.kind !== 'invite' && review.groups_after > review.groups_before && <p role="note" className="m-0 text-warning-foreground">{tx('interactions:fleet-approval.split')}</p>}
  </div>;
}
type FleetSpawnInput = {
  operation_id: string; expected_revision: string; name: string; brief: string;
  workspace?: { kind: 'inherit' | 'existing' | 'template' };
  review: { fleet: string; creator_name: string; creator_mode: string; target_mode: string;
    workspace_name: string; workspace_id: string; bidirectional_with: string; incoming: string[]; outgoing: string[] };
};
function parseFleetSpawn(input: unknown): FleetSpawnInput | undefined {
  if (!record(input) || !strings(input, 'operation_id', 'expected_revision', 'name', 'brief')) return undefined;
  const { workspace, review } = input;
  if (workspace !== undefined && (!record(workspace) || (workspace.kind !== 'inherit' && workspace.kind !== 'existing' && workspace.kind !== 'template'))) return undefined;
  if (!record(review) || !strings(review, 'fleet', 'creator_name', 'creator_mode', 'target_mode', 'workspace_name', 'workspace_id', 'bidirectional_with')
    || ![review.incoming, review.outgoing].every(peers => Array.isArray(peers) && peers.every(peer => typeof peer === 'string'))) return undefined;
  return input as FleetSpawnInput;
}
function FleetSpawnPreview({ client, input }: { client: AppServerClient; input: unknown }) {
  const tx = useTranslation(), spawn = parseFleetSpawn(input);
  const names = useFleetNames(client, spawn?.review.bidirectional_with);
  if (!spawn) return null;
  const { review } = spawn;
  const source = spawn.workspace?.kind ?? 'inherit';
  const member = (id: string) => names?.get(id) ?? tx('interactions:fleet-approval.member', { id: id.slice(0, 8) });
  const mode = (value: string) => ['plan', 'automatic', 'full_access'].includes(value) ? tx(`settings:permission.${value === 'full_access' ? 'full-access' : value as 'plan' | 'automatic'}`) : value;
  return <div role="group" aria-label={tx('interactions:fleet-spawn.preview')} className="flex flex-col gap-[4px] py-[4px]">
    <div>{tx('interactions:fleet-approval.fleet')} · {review.fleet}</div>
    <div>{tx('interactions:fleet-spawn.creator')} · {review.creator_name}</div>
    <div>{tx('interactions:fleet-spawn.creator-mode')} · {mode(review.creator_mode)}</div>
    <div>{tx('interactions:fleet-spawn.target-mode')} · {mode(review.target_mode)}</div>
    <div>{tx('interactions:fleet-spawn.workspace')} · {tx(`interactions:fleet-spawn.source.${source}`)} · {review.workspace_name}</div>
    <div>{tx('interactions:fleet-spawn.name')} · {spawn.name}</div>
    <div className="whitespace-pre-wrap">{tx('interactions:fleet-spawn.brief')} · {spawn.brief}</div>
    <div>{tx('interactions:fleet-spawn.incoming')} · {review.incoming.map(member).join(', ') || tx('interactions:fleet-spawn.none')}</div>
    <div>{tx('interactions:fleet-spawn.outgoing')} · {review.outgoing.map(member).join(', ') || tx('interactions:fleet-spawn.none')}</div>
  </div>;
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
  const invocation = request?.invocation_id;
  const error = !inline && shown?.key === key ? shown.error : undefined;
  const ready = (inline || shown?.key === key) && input !== undefined && !error;
  const mode = request?.approval_mode;
  const program = request?.tool_id === CODE_MODE_TOOL_ID ? input?.code : request?.tool_id === 'tool-bash' ? input?.command : undefined;
  return <ApprovalTakeover title={request?.tool_name ?? approval.tool_name} description={request?.reason ?? approval.reason} status={status} disabled={disabled}
    allowDisabled={!ready || !mode} onAllow={() => respond('allow')} onDeny={() => respond('deny')} detail={<>
      <div>{tx('interactions:approval-takeover.target')} · {[header.interaction.conversation_id, request?.cwd, request?.tool_id, request?.origin && request.origin !== 'builtin' && json(request.origin)].filter(Boolean).join(' · ')}</div>
      {invocation?.caller === 'programmatic' && <code>{invocation.attempt_id} · {invocation.parent.assistant_message_id} · {invocation.parent.block_index} · #{invocation.child_sequence}</code>}
      {invocation?.caller === 'workflow' && <code>{invocation.node.block.definition.workflow_id} · {[...invocation.node.block.definition.blocks, invocation.node.node].join('/')}{invocation.node.block.invocations.length > 0 && ` [${invocation.node.block.invocations.join('/')}]`} · {tx('interactions:approval-takeover.visit', {
        run: invocation.node.block.run.invocation, visit: invocation.node.visit, retry: invocation.retry ?? 0,
      })}</code>}
      {mode && <div>{tx('interactions:approval-takeover.mode')} · {tx(mode === 'plan' ? 'agent:permission-select.plan' : mode === 'automatic' ? 'agent:permission-select.automatic' : 'agent:permission-select.full-access')}</div>}
      {request?.elevation_reason && <div className="whitespace-pre-wrap">{tx('interactions:approval-takeover.elevation')} · {request?.elevation_reason}</div>}
      {typeof program === 'string' && <pre>{program}</pre>}
      {ready && request?.tool_id === FLEET_MANAGE_TOOL_ID && <FleetManagePreview client={client} input={input}/>}
      {ready && request?.tool_id === FLEET_SPAWN_TOOL_ID && <FleetSpawnPreview client={client} input={input}/>}
      {input !== undefined && <><div>{tx('interactions:approval-takeover.input')}</div><pre aria-busy={!ready}>{json(input)}</pre></>}
      {!ready && input === undefined && !error && <p role="status">{tx('common:activity.loading')}</p>}
      {error && <><p role="alert">{error}</p><Button variant="ghost" onClick={() => setRetry(value => value + 1)}>{tx('interactions:interactions.retry-details')}</Button></>}
    </>}/>;
}
