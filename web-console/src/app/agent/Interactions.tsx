import { useTranslation } from '../../locale/react';
import { useCallback, useState } from 'react';
import type { AppServerClient } from '../../client/app-server';
import type { ClientView, SessionView } from '../../client/contracts';
import { interactionKey } from '../../client/contracts';
import type { Fleet, FleetCardResult, InteractionKind, RoutedInteraction, RuntimeClientInteractionHeader, RuntimeClientApprovalSummary } from '../../../../protocol/app-server/v108';
import { sessionDisplayTitle } from '../../bindings/session-title';
import { CODE_MODE_TOOL_ID } from '../../../../protocol/app-server/code-mode';
import { json } from '../../bindings/projection';
import { ApprovalTakeover } from '../../presentation/agent/ApprovalTakeover';
import { Questionnaire } from './Questionnaire';
import { useReadSnapshot } from '../useReadSnapshot';
import { questionPanelKey, useQuestionPanels } from './QuestionPanels';
import { Button } from '@/components/ui/button';
type Props = { client: AppServerClient; state: ClientView; view: SessionView };

type Header = RuntimeClientInteractionHeader;
type ApprovalPage = Awaited<ReturnType<AppServerClient['nextApprovalPage']>>;

function panelKeys(item: Header, body?: RoutedInteraction) {
  const { conversation_id: conversation, interaction_id: id } = item.interaction;
  const keys = [questionPanelKey(conversation, 'interaction', id)];
  const invocation = body?.request.kind.type === 'questionnaire' ? body.request.kind.invocation_id : undefined;
  if (invocation?.caller === 'agent') keys.push(questionPanelKey(conversation, 'call', invocation.call_id));
  if (invocation?.caller === 'programmatic') keys.push(questionPanelKey(conversation, 'call',
    JSON.stringify([invocation.parent.assistant_message_id, invocation.parent.block_index, invocation.child_sequence])));
  return keys;
}

function InteractionButton({ client, id, item, index, selected }: {
  client: AppServerClient; id: string; item: Header; index: number; selected: boolean;
}) {
  const tx = useTranslation(), register = useQuestionPanels()?.register;
  const select = useCallback(() => client.selectInteraction(id, item.interaction), [client, id, item]);
  const bind = useCallback((node: HTMLElement | null) => {
    if (!node || selected || item.kind === 'approval') return;
    return register?.(panelKeys(item, client.interactionBody(id, item)), select);
  }, [client, id, item, register, selected, select]);
  return <Button ref={bind} variant={selected ? 'outline' : 'ghost'} aria-pressed={selected} onClick={select}>
    {item.kind === 'approval' ? tx('interactions:approval-takeover.approval')
      : item.kind === 'review' ? tx('interactions:review.title') : tx('interactions:questionnaire.questionnaire')} {index + 1}
  </Button>;
}

export function Interactions(props: Props) {
  const { client, view } = props;
  const pending = client.pendingInteractions(view.id);
  const selected = view.selectedInteraction && interactionKey(view.selectedInteraction);
  const current = pending.find(row => interactionKey(row.interaction) === selected) ?? pending[0];
  if (!current) return null;
  const delivery = view.target && client.callbacks.deliveryId(view.target.conversation_id, current.interaction);
  return <>
    {pending.length > 1 && <div className="flex flex-wrap gap-1">
      {pending.map((item, index) => <InteractionButton key={interactionKey(item.interaction)} client={client}
        id={view.id} item={item} index={index} selected={item === current}/>)}
    </div>}
    <Interaction key={JSON.stringify([interactionKey(current.interaction), delivery])} {...props} item={current}/>
  </>;
}

function Interaction({ client, state, view, item }: Props & { item: Header }) {
  const tx = useTranslation();
  const [retry, setRetry] = useState(0);
  const [failure, setFailure] = useState<string>();
  const key = interactionKey(item.interaction);
  const body = client.interactionBody(view.id, item);
  const [offset, setOffset] = useState(0);
  const observed = useReadSnapshot<{ error?: string; page?: ApprovalPage }>((_, publish, previous) => {
    const read = offset && previous?.page?.next === offset
      ? client.nextApprovalPage(view.id, item, previous.page)
      : client.loadInteractionBody(view.id, item);
    void read.then(result => publish('request' in result ? {} : { page: result }),
      error => publish({ error: String(error).slice(0, 512) }));
  }, [client, view.id, view.target, view.attachmentObservation, item, retry],
  !body && !!view.attachmentObservation && state.connection === 'connected', offset);
  const reload = () => { setOffset(0); setRetry(value => value + 1); };
  const register = useQuestionPanels()?.register;
  const panel = useCallback((handle: { reveal: () => void } | null) => {
    if (handle) return register?.(panelKeys(item, client.interactionBody(view.id, item)), handle.reveal);
  }, [client, view.id, item, register]);
  const run = (answer?: Parameters<AppServerClient['answer']>[2]) => {
    if (!client.pendingInteractions(view.id).includes(item)) return;
    setFailure(undefined);
    void client.answer(view.id, item.interaction, answer).catch(error => setFailure(String(error).slice(0, 512)));
  };
  const operation = state.interactionOperations[key]?.status;
  const disabled = !client.isAttachmentControlCurrent(view.id, view.attachmentObservation) || !!operation || !view.target || !client.callbacks.canAnswer(view.target.conversation_id, item.interaction);
  const status = operation === 'uncertain' ? tx('interactions:copy.needs-verification-your-response-may-have-been-received')
    : operation === 'in-flight' ? tx('interactions:copy.sending-response') : disabled ? tx('interactions:copy.reconnect-to-respond') : tx('interactions:copy.waiting-for-your-response');
  const approval = body?.request.kind.type === 'approval' ? body.request.kind : item.kind === 'approval' ? item.approval : undefined;
  if (approval) {
    const respond = (decision: 'allow' | 'deny') => run({ type: 'approval',
      decision: decision === 'allow' ? { type: 'allow' } : { type: 'deny', reason: 'Denied by developer in rustX Web Console.' } });
    return <div key={key} className="interaction">
      {failure && <p role="alert">{failure}</p>}
      {item.source.type === 'subagent' && <small className="inset muted">{tx('interactions:interactions.subagent-request')}</small>}
      <Approval client={client} header={item} error={observed?.error} retry={reload} page={observed?.page} offset={offset} selectPage={setOffset}
        approval={approval} disabled={disabled} status={status} respond={respond}/>
    </div>;
  }
  if(!body)return <section key={key} className="interaction">
    {observed?.error ? <><p role="alert">{observed.error}</p><Button variant="ghost" disabled={disabled} onClick={reload}>{tx('interactions:interactions.retry-details')}</Button></>
      : <p role="status">{tx('common:activity.loading')}</p>}
  </section>;
  const kind = body.request.kind;
  if (kind.type === 'approval') return null;
  return <div key={key} className="interaction">
    {failure && <p role="alert">{failure}</p>}
    {item.source.type === 'subagent' && <small className="inset muted">{tx('interactions:interactions.subagent-request')}</small>}
    {kind.type === 'questionnaire' ? <Questionnaire ref={panel} draftKey={view.questionnaireDraftKeys?.get(key) ?? item.interaction} key={key} questions={kind.questionnaire.questions} disabled={disabled}
        mcpServer={typeof kind.requester.origin === 'object' && 'mcp' in kind.requester.origin ? kind.requester.origin.mcp.server_id : undefined}
        status={operation || disabled ? status : undefined} submitting={operation === 'in-flight'}
        onSubmit={value => run({ type: 'questionnaire', response: { type: 'submitted', value } })}
        onDecline={() => run({ type: 'questionnaire', response: { type: 'declined' } })} />
        : <Questionnaire ref={panel} draftKey={item} key={key} questions={kind.review.questionnaire.questions} disabled={disabled}
          form={{ eyebrow: `${kind.review.instance.block.definition.workflow_id} · ${kind.review.instance.node}`, title: tx('interactions:review.title') }}
          status={operation || disabled ? status : undefined} submitting={operation === 'in-flight'}
          onSubmit={submission => run({ type: 'review', response: { instance: kind.review.instance, subject_digest: kind.subject_digest, submission } })}
          onDecline={() => run()} />}
  </div>;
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
function Approval({ client, header, approval, disabled, status, respond, error, retry, page, offset, selectPage }: {
  page?: ApprovalPage; offset: number; selectPage: (offset: number) => void;
  client: AppServerClient; header: RuntimeClientInteractionHeader; approval: ApprovalRequest;
  disabled: boolean; status: string; respond: (decision: 'allow' | 'deny') => void; error?: string; retry: () => void;
}) {
  const tx = useTranslation();
  const request = 'arguments' in approval ? approval : undefined;
  const input = request?.arguments;
  const invocation = request?.invocation_id;
  const ready = (input !== undefined || page?.offset === offset) && !error;
  const mode = approval.approval_mode;
  const program = request?.tool_id === CODE_MODE_TOOL_ID ? input?.code : request?.tool_id === 'tool-bash' ? input?.command : undefined;
  return <ApprovalTakeover title={request?.tool_name ?? approval.tool_name} description={request?.reason ?? approval.reason} status={status} disabled={disabled}
    allowDisabled={!ready || !mode} onAllow={() => respond('allow')} onDeny={() => respond('deny')} detail={<>
      <div>{tx('interactions:approval-takeover.target')} · {[header.interaction.conversation_id, request?.cwd, request?.tool_id, request?.origin && request.origin !== 'builtin' && json(request.origin)].filter(Boolean).join(' · ')}</div>
      {invocation?.caller === 'programmatic' && <code>{invocation.attempt_id} · {invocation.parent.assistant_message_id} · {invocation.parent.block_index} · #{invocation.child_sequence}</code>}
      {invocation?.caller === 'workflow' && <code>{invocation.node.block.definition.workflow_id} · {[...invocation.node.block.definition.blocks, invocation.node.node].join('/')}{invocation.node.block.invocations.length > 0 && ` [${invocation.node.block.invocations.join('/')}]`} · {tx('interactions:approval-takeover.visit', {
        run: invocation.node.block.run.invocation, visit: invocation.node.visit, retry: invocation.retry ?? 0,
      })}</code>}
      {mode && <div>{tx('interactions:approval-takeover.mode')} · {tx(mode === 'plan' ? 'agent:permission-select.plan' : mode === 'automatic' ? 'agent:permission-select.automatic' : 'agent:permission-select.full-access')}</div>}
      {typeof program === 'string' && <pre>{program}</pre>}
      {ready && request?.tool_id === FLEET_MANAGE_TOOL_ID && <FleetManagePreview client={client} input={input}/>}
      {ready && request?.tool_id === FLEET_SPAWN_TOOL_ID && <FleetSpawnPreview client={client} input={input}/>}
      {input !== undefined && <><div>{tx('interactions:approval-takeover.input')}</div><pre aria-busy={!ready}>{json(input)}</pre></>}
      {page && <>
        <div>{tx('interactions:approval-takeover.byte-range', { start: page.offset + 1, end: page.next ?? page.end, total: page.end })}</div>
        <Button variant="ghost" disabled={disabled || !ready || !page.offset} onClick={() => selectPage(0)}>{tx('interactions:approval-takeover.first-range')}</Button>
        {page.next !== undefined && <Button variant="ghost" disabled={disabled || !ready}
          onClick={() => selectPage(page.next!)}>{tx('interactions:approval-takeover.next-range')}</Button>}
        <pre aria-busy={!ready}>{page.text}</pre>
      </>}
      {!ready && input === undefined && !error && <p role="status">{tx('common:activity.loading')}</p>}
      {error && <><p role="alert">{error}</p><Button variant="ghost" onClick={retry}>{tx('interactions:interactions.retry-details')}</Button></>}
    </>}/>;
}
