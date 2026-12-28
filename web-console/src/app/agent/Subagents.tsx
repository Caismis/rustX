/* Copyright (c) 2026 DeepSeek. MIT. Header layout adapted from ui-subagent/SubagentHeaderLineage; see PROVENANCE.md. */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import type { AttachmentTarget, CheckpointPage, RuntimeClientAgent, AgentStatistics } from '../../../../protocol/app-server/v105';
import type { AppServerClient } from '../../client/app-server';
import { useClientSelector } from '../../client/selectors';
import { useTranslation } from '../../locale/react';
import { useAgentCatalog } from './useAgentCatalog';
import { SubagentMenu } from './SubagentCatalog';
import { SubagentObservationNotice } from './SubagentObservationNotice';
import { AgentCard } from '../components/ActivityCards';
import { agentDot, agentStatus } from './subagent-state';
import { StateDot } from '../../presentation/primitives/StateDot';
import { blockCss } from '../../presentation/agent/blockCss';
import { conversationCss } from '../../presentation/agent/conversationCss';

import { SubagentContext as Context, useSubagents } from './subagent-context';
import { meterDemand, type MeterScope } from '../../client/agent-meters';
import { domainValue } from '../../../../protocol/app-server/domain-observation';
import type { Activation } from '../../bindings/subagent-tool-details';
import { workflowChildren } from '../../bindings/workflow-children';
import { sameWorkflowView, useWorkflowContent } from './useWorkflowContent';

type TaskLease = { once?: boolean };
const NO_AGENTS: RuntimeClientAgent[] = [];
const WORKFLOW_ASIDE = 'workflow-child:';

function workflowHeader(page: CheckpointPage, target: AttachmentTarget, id: string, activation: string): RuntimeClientAgent {
  const header = page.items[0]?.value as unknown as RuntimeClientAgent | undefined;
  if (page.items.length !== 1 || page.read_cut.conversation_id !== target.conversation_id
    || page.domain !== `workflow_children.${activation}` || header?.agent_id !== id || header.activation_id !== activation) {
    throw new Error('Workflow child source changed.');
  }
  return header;
}

export function SubagentScope({ client, sessionId, children, openAside, onMode }: { client: AppServerClient; sessionId?: string; children: ReactNode; onMode?: (mode: 'chat' | 'trajectory') => void; openAside?: (id: string, title: string) => void }) {
  const tx = useTranslation();
  const agents = useClientSelector(client, state => sessionId ? state.views[sessionId]?.snapshot?.agents : undefined) ?? NO_AGENTS;
  const agentRevision = useClientSelector(client, state => sessionId ? state.views[sessionId]?.checkpoint?.read_cut.domain_revisions.agents : undefined);
  const workflowRevision = useClientSelector(client, state => sessionId ? state.views[sessionId]?.snapshot?.workflows.revision : undefined);
  const workflowView = useClientSelector(client, state => sessionId ? state.views[sessionId] : undefined, sameWorkflowView);
  const workflows = useWorkflowContent(client, workflowView, true);
  const workflowCatalog = useMemo(() => workflowChildren(workflows.snapshot?.runs, workflowView?.target?.conversation_id), [workflows.snapshot, workflowView?.target?.conversation_id]);
  const generation = useClientSelector(client, state => state.generation);
  const target = useClientSelector(client, state => sessionId ? state.views[sessionId]?.target : undefined);
  const intent = useClientSelector(client, state => sessionId ? state.views[sessionId]?.attachmentIntent : undefined);
  const admission = useClientSelector(client, state => sessionId ? state.views[sessionId]?.attachmentObservation : undefined);
  const owner = JSON.stringify([generation, sessionId, target, admission]);
  const catalogRequest = useMemo<{ current?: AbortController }>(() => ({}), [owner]);
  const catalog = useAgentCatalog(client, sessionId, owner, agents, catalogRequest);
  const inventoryRef = useRef(agents);
  const scope = useMemo<MeterScope>(() => ({
    target,
    current: () => !!sessionId && client.isAttachmentObservationCurrent(sessionId, admission),
    inventory: () => inventoryRef.current,
  }), [client, owner, admission]);
  const [headerError, setHeaderError] = useState<{owner:string;id:string;lease?:object;message:string}>();
  const [headerWork, setHeaderWork] = useState(0);
  const headerReads = useRef<{owner:string;seen:Map<string,{revision:string;lease?:object}>;flight?:object}>({owner,seen:new Map()});
  const currentOwner = useRef(owner); currentOwner.current = owner;
  if(headerReads.current.owner !== owner) { headerReads.current.owner=owner; headerReads.current.seen.clear(); }
  const [selection, setSelection] = useState<{ owner: string; id?: string; opened: RuntimeClientAgent[]; leases?: Map<string, TaskLease>; oneShot?: Set<string>; full?: boolean }>();
  const [observations, setObservations] = useState<{ owner: string; leases: Map<object, RuntimeClientAgent> }>();
  const observeWorkflow = useCallback((agent: RuntimeClientAgent) => {
    if (currentOwner.current !== owner || !scope.current()) return;
    const lease = {};
    setObservations(previous => ({ owner, leases: new Map([...(previous?.owner === owner ? previous.leases : []), [lease, agent]]) }));
    return () => setObservations(previous => {
      if (previous?.owner !== owner || !previous.leases.has(lease)) return previous;
      const leases = new Map(previous.leases);
      leases.delete(lease);
      return { owner, leases };
    });
  }, [owner, scope]);
  const id = selection?.owner === owner ? selection.id : undefined;
  const residents = selection?.owner === owner ? selection.opened : NO_AGENTS;
  const residentLeases = useRef(selection); residentLeases.current=selection;
  // A receipt can narrow controls before the next native header arrives.
  const inventory = [...agents, ...residents.filter(value => !agents.some(agent => agent.agent_id === value.agent_id))]
    .map(agent => selection?.owner === owner && selection.leases?.get(agent.agent_id)?.once && !agent.once
      ? { ...agent, once: true } : agent);
  const navigationAgents = catalog ? [...new Map([...catalog.agents, ...inventory].map(agent => [agent.agent_id, agent])).values()] : inventory;
  const observedAgents = observations?.owner === owner ? [...observations.leases.values()] : NO_AGENTS;
  const meterInventory = [...new Map([...observedAgents, ...inventory].map(agent => [agent.agent_id, agent])).values()];
  inventoryRef.current = meterInventory;
  const navigation = useRef(0);
  const open = (id?: string, source?: RuntimeClientAgent, inspection = false) => { navigation.current++; setSelection(previous => {
    const opened = previous?.owner === owner ? previous.opened : [];
    const leases=previous?.owner===owner ? previous.leases??new Map<string, TaskLease>() : new Map<string, TaskLease>();
    const oneShot = new Set(previous?.owner === owner ? previous.oneShot : []);
    if (inspection && id) oneShot.add(id);
    if (!id) return { owner, opened, leases, oneShot };
    const agent = source ?? navigationAgents.find(value => value.agent_id === id) ?? opened.find(value => value.agent_id === id);
    if (!agent) return previous;
    if (opened.some(value => value.agent_id === id)) return { owner, id, opened, oneShot,
      leases: agent.once && !leases.get(id)?.once ? new Map(leases).set(id, { once: true }) : leases };
    if (opened.length === 8) return { owner, id: previous?.id, opened, leases, oneShot, full: true };
    return { owner, id, opened: [...opened, agent], oneShot, leases: new Map(leases).set(id, { once: agent.once }) };
  }); };
  const openTask = async (activation: Activation, once: boolean) => {
    if (!target || !scope.current()) return;
    const id = activation.instance;
    const intent = ++navigation.current;
    const current = () => currentOwner.current === owner && navigation.current === intent && scope.current();
    let agent = navigationAgents.find(value => value.agent_id === id);
    if (!agent) {
      const { page } = await client.request({ method: 'agent/status', params: { target, agent_id: id } }, 'domain_page', undefined, current);
      if (!current()) return;
      if (page.domain !== `agents.${id}` || page.items.length !== 1 || page.read_cut.conversation_id !== target.conversation_id) {
        throw new Error('Agent source changed.');
      }
      agent = await domainValue<RuntimeClientAgent>(page, client.reads.domainReader(target, current));
      if (!current()) return;
    }
    const matches = (value: RuntimeClientAgent) => value.agent_id === id && value.child_conversation_id === activation.conversation
      && value.activation_id === activation.nativeId;
    const live = inventoryRef.current.find(value => value.agent_id === id);
    if (!agent || !matches(agent) || (live && !matches(live))) throw new Error('Agent activation changed.');
    open(id, once ? { ...agent, once: true } : agent);
    onMode?.('chat');
  };
  const openWorkflow = async (id: string, activation: string, title: string) => {
    if (!target || !scope.current()) return;
    const intent = ++navigation.current;
    const current = () => currentOwner.current === owner && navigation.current === intent && scope.current();
    const { page } = await client.request({ method: 'agent/status', params: { target, agent_id: id } }, 'domain_page', undefined, current);
    if (!current()) return;
    open(id, { ...workflowHeader(page, target, id, activation), title }, true);
    onMode?.('chat');
  };
  const close = (id: string) => setSelection(previous => previous?.owner === owner ? { owner, oneShot: new Set([...previous.oneShot ?? []].filter(key => key !== id)), id: previous.id === id ? undefined : previous.id, opened: previous.opened.filter(value => value.agent_id !== id), leases:new Map([...previous.leases??[]].filter(([key])=>key!==id)) } : previous);
  useEffect(() => {
    const reads=headerReads.current, residentIds=new Set(residents.map(value=>value.agent_id));
    for(const id of reads.seen.keys()) if(!residentIds.has(id)) reads.seen.delete(id);
    if(reads.flight || !target || !scope.current()) return;
    const revision=JSON.stringify([agentRevision, workflowRevision]);
    const source=residents.find(value=>!agents.some(agent=>agent.agent_id===value.agent_id)&&(reads.seen.get(value.agent_id)?.revision!==revision||reads.seen.get(value.agent_id)?.lease!==selection?.leases?.get(value.agent_id)));
    if(!source) return;
    const lease=selection?.leases?.get(source.agent_id);
    const token={};reads.flight=token;reads.seen.set(source.agent_id,{revision,lease});
    const current=()=>currentOwner.current===owner&&residentLeases.current?.leases?.get(source.agent_id)===lease&&scope.current()&&inventoryRef.current.some(value=>value.agent_id===source.agent_id)&&(sessionId?client.getSnapshot().views[sessionId]?.checkpoint?.read_cut.domain_revisions.agents:undefined)===agentRevision&&(sessionId?client.getSnapshot().views[sessionId]?.snapshot?.workflows.revision:undefined)===workflowRevision;
    void client.request({method:'agent/status',params:{target,agent_id:source.agent_id}},'domain_page',undefined,current).then(({page})=>{
      if(!current()) return;
      const inspection = selection?.oneShot?.has(source.agent_id);
      if (!inspection && page.read_cut.domain_revisions.agents !== (agentRevision ?? '0')) return;
      const value=page.items[0]?.value;
      if(page.items.length!==1 || page.read_cut.conversation_id!==target.conversation_id || !value || typeof value!=='object' || !('agent_id' in value) || value.agent_id!==source.agent_id || !('activation_id' in value) || !('child_conversation_id' in value)) throw new Error('Native Agent header source changed.');
      const header = inspection ? workflowHeader(page, target, source.agent_id, source.activation_id) : value as unknown as RuntimeClientAgent;
      setSelection(previous=>previous?.owner===owner&&previous.leases?.get(source.agent_id)===lease?{...previous,opened:previous.opened.map(agent=>agent.agent_id===header.agent_id?{ ...header, title: inspection ? source.title : header.title }:agent)}:previous);
      setHeaderError(previous=>previous?.owner===owner&&previous.lease===lease?undefined:previous);
    }).catch(error=>{if(current())setHeaderError({owner,id:source.agent_id,lease,message:String(error).slice(0,512)});}).finally(()=>{if(reads.flight===token)reads.flight=undefined;setHeaderWork(value=>value+1);});
  },[client,owner,target,scope,agentRevision,workflowRevision,agents,residents,headerWork]);
  const attached = useClientSelector(client, state => sessionId ? state.views[sessionId]?.attachment : undefined);
  const deleting = useClientSelector(client, state => sessionId ? state.views[sessionId]?.deleting : undefined);
  useLayoutEffect(() => () => {
    catalogRequest.current?.abort();
    client.agentMeters.retire(scope);
  }, [client, scope, catalogRequest]);
  useLayoutEffect(() => { client.agentMeters.update(scope, id); }, [client, scope, agents, residents, observations, attached, intent, deleting, id]);
  const readings = useSyncExternalStore(client.agentMeters.subscribe, client.agentMeters.getSnapshot);
  const metrics: Record<string, AgentStatistics> = {}, metricErrors: Record<string, string> = {};
  if (readings.scope === scope && scope.current()) for (const agent of meterInventory) {
    const reading = readings.readings.get(agent.agent_id);
    if (reading?.demand === meterDemand(agent)) {
      if (reading.metrics) metrics[agent.agent_id] = reading.metrics;
      if (reading.error) metricErrors[agent.agent_id] = reading.error;
    } else if (readings.blocked) metricErrors[agent.agent_id] = tx('agent:usage.reads-unresolved');
  }
  return <Context value={{ owner, client, sessionId, onMode, catalog, agents: navigationAgents, workflows, workflowChildren: workflowCatalog, metrics, metricErrors, observeWorkflow, full: selection?.owner === owner && selection.full, headerError: headerError?.owner===owner&&selection?.leases?.get(headerError.id)===headerError.lease?headerError.message:undefined, oneShot: selection?.owner === owner ? selection.oneShot : undefined, openTask: target && scope.current() ? openTask : undefined, openWorkflow: target && scope.current() ? openWorkflow : undefined,
    openWorkflowAside: openAside && target && scope.current() ? child => {
      openAside(WORKFLOW_ASIDE + JSON.stringify([child.agentId, child.activationId]), child.title);
    } : undefined,
    close, selected: inventory.find(agent => agent.agent_id === id), openAside: openAside ? (id: string) => {
      const agent = navigationAgents.find(agent => agent.agent_id === id);
      if (agent && !(selection?.owner === owner && selection.oneShot?.has(id))) openAside(agent.agent_id, agent.title);
    } : undefined, opened: residents.map(value => inventory.find(agent => agent.agent_id === value.agent_id) ?? value), open }}>{children}</Context>;
}
export function SubagentHeader({ title }: { title: string }) {
  const tx = useTranslation(), scope = useSubagents();
  if (!scope) return <span id="session-title">{title}</span>;
  const { selected, open } = scope;
  const agents = (selected ? scope.agents : scope.catalog?.agents ?? scope.agents).filter(agent => !scope.oneShot?.has(agent.agent_id));
  const workflowEntries = scope.workflowChildren ?? [];
  const workflowSelection = selected && workflowEntries.find(child => child.agentId === selected.agent_id && child.activationId === selected.activation_id);
  const workflowSiblings = workflowSelection ? workflowEntries.filter(child => child.runKey === workflowSelection.runKey) : [];
  const limited = scope.workflows?.loading || !!scope.workflows?.error || !!scope.workflows?.snapshot?.omitted_runs || scope.workflows?.snapshot?.runs.some(run => run.omitted_instances > 0);
  const ancestors: RuntimeClientAgent[] = [];
  let parent = selected && agents.find(agent => agent.agent_id === selected.parent_agent_id);
  while (parent && !ancestors.includes(parent)) { ancestors.unshift(parent); parent = agents.find(agent => agent.agent_id === parent!.parent_agent_id); }
  const siblings = selected ? agents.filter(agent => agent.parent_agent_id === selected.parent_agent_id) : agents.filter(agent => !agents.some(parent => parent.agent_id === agent.parent_agent_id));
  const children = selected ? agents.filter(agent => agent.parent_agent_id === selected.agent_id) : [];
  const count = (scope.catalog?.total ?? siblings.length) + workflowEntries.length;
  const countLabel = limited && count === 0 ? tx('common:subagents.records') : tx(limited ? 'common:subagents.count-at-least' : 'common:subagents.count', { count });
  return <div className="flex flex-1 items-center gap-[10px] min-w-0">
    {selected ? <><button type="button" className="overflow-hidden text-ellipsis whitespace-nowrap max-w-[min(360px,40%)] max-[640px]:max-w-[35%] inline-flex items-center min-w-0 min-h-[28px] px-[2px] py-[3px] border-0 bg-transparent text-muted-foreground cursor-pointer hover:text-foreground" onClick={() => open()}>{title}</button><span className="text-muted-foreground">/</span>
      {ancestors.map(agent => <span key={agent.agent_id} className="inline-flex items-center gap-[10px] min-w-0"><SubagentMenu agents={agents.filter(sibling => sibling.parent_agent_id === agent.parent_agent_id)} selected={agent.agent_id} label={agent.title} openTitle={() => open(agent.agent_id)} openChild={open}/><span className="text-muted-foreground">/</span></span>)}
      <SubagentMenu agents={scope.oneShot?.has(selected.agent_id) ? [] : siblings} workflowChildren={workflowSiblings} selected={selected.agent_id} label={selected.title} openChild={open}/>
      {!!children.length && <SubagentMenu agents={children} label={tx('common:subagents.count', { count: children.length })} openChild={open}/>}</>
      : <><span id="session-title" aria-label={tx(scope.sessionId ? 'agent:conversation-header.session-title' : 'agent:conversation-header.product-title')} className="overflow-hidden text-ellipsis whitespace-nowrap max-w-[360px] max-[640px]:max-w-[150px]">{title}</span>
        {(count > 0 || limited) && <SubagentMenu catalog={scope.catalog} agents={siblings} workflowChildren={workflowEntries} limited={limited} label={countLabel} openChild={open}/>}</>}
  </div>;
}
function ChildProgress({ agent, embedded = false }: { agent: RuntimeClientAgent; embedded?: boolean }) {
  const tx = useTranslation();
  const calls = agent.observation.counters.tool_executions;
  return <div className={`${blockCss.row} ${blockCss.rowText} shrink-0 px-3 ${embedded ? '' : 'min-[601px]:hidden'}`}>
    <span className={blockCss.leading}><StateDot state={agentDot(agent)} size={14}/></span>
    <span role="status">{agentStatus(agent, tx)}</span>
    {calls > 0 && <><span className={blockCss.separator}/><span className={`${blockCss.summary} tabular-nums`}>
      {tx(calls === 1 ? 'trajectory:summary.tool-calls.one' : 'trajectory:summary.tool-calls.other', { count: calls })}
    </span></>}
  </div>;
}

/** Eight resident Child views retain drafts until explicitly closed. */
export function SubagentSurface({ children, mode = 'chat' }: { children: ReactNode; mode?: 'chat' | 'trajectory' }) {
  const scope = useSubagents(), tx = useTranslation();
  return <>{scope?.full && <p role="status">{tx('common:subagents.view-capacity')}</p>}{scope?.headerError && <p role="alert">{scope.headerError}</p>}<div className="contents [&[hidden]]:hidden" hidden={!!scope?.selected}>{children}</div>
    {scope?.opened.map(agent => <div key={`${scope.sessionId}:${agent.agent_id}`} hidden={scope.selected?.agent_id !== agent.agent_id} className={`${conversationCss.scrollBody} [&[hidden]]:hidden`} data-conversation-scroll>
      <ChildProgress agent={agent}/>
      <AgentCard oneShot={scope.oneShot?.has(agent.agent_id)} close={() => scope.close(agent.agent_id)} onMode={scope.onMode} mode={mode} visible={scope.selected?.agent_id === agent.agent_id} agent={agent} metrics={scope.metrics[agent.agent_id]} metricsError={scope.metricErrors[agent.agent_id]} client={scope.client} sessionId={scope.sessionId}/>
    </div>)}</>;
}

/** Sidebar tabs carry the exact finite activation independently of main-chat selection. */
export function SubagentAside({ id, visible }: { id: string; visible: boolean }) {
  const scope = useSubagents(), tx = useTranslation();
  if (!scope) return <p role="status">{tx('common:activity.unavailable')}</p>;
  if (id.startsWith(WORKFLOW_ASIDE)) {
    const [agentId, activation] = JSON.parse(id.slice(WORKFLOW_ASIDE.length)) as [string, string];
    return <WorkflowSubagentAside key={id} client={scope.client} sessionId={scope.sessionId} id={agentId} activation={activation} visible={visible}/>;
  }
  return <CatalogAside key={JSON.stringify([scope.owner, id])} id={id} visible={visible}/>;
}

function CatalogAside({ id, visible }: { id: string; visible: boolean }) {
  const scope = useSubagents()!, tx = useTranslation();
  const current = scope.agents.find(agent => agent.agent_id === id);
  const [retained, setRetained] = useState(current);
  if (current && current !== retained) setRetained(current);
  const agent = current ?? retained;
  return agent ? <SubagentAsideView agent={agent} visible={visible} oneShot={scope.oneShot?.has(id)}/> : <p role="status">{tx('common:activity.unavailable')}</p>;
}

function WorkflowSubagentAside({ client, sessionId, id, activation, visible }: { client: AppServerClient; sessionId?: string; id: string; activation: string; visible: boolean }) {
  const tx = useTranslation();
  const admission = useClientSelector(client, state => sessionId ? state.views[sessionId]?.attachmentObservation : undefined);
  const revision = useClientSelector(client, state => sessionId ? state.views[sessionId]?.snapshot?.workflows.revision : undefined);
  const [read, setRead] = useState<{ owner: NonNullable<typeof admission>; agent?: RuntimeClientAgent; error?: unknown }>();
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    if (!visible || !sessionId || !admission) return;
    const controller = new AbortController();
    const current = () => !controller.signal.aborted && client.isAttachmentObservationCurrent(sessionId, admission);
    if (!current()) return;
    const target = admission.target;
    void client.request({ method: 'agent/status', params: { target, agent_id: id } }, 'domain_page', undefined, current, controller.signal)
      .then(({ page }) => { if (current()) setRead({ owner: admission, agent: workflowHeader(page, target, id, activation) }); })
      .catch(error => { if (current()) setRead({ owner: admission, error }); });
    return () => controller.abort();
  }, [client, sessionId, admission, revision, id, activation, visible, retry]);
  const current = read?.owner === admission ? read : undefined;
  if (current?.agent) return <SubagentAsideView agent={current.agent} visible={visible} oneShot/>;
  if (current) return <SubagentObservationNotice error={current.error} loading={false} disabled={!visible} retry={() => { setRead(undefined); setRetry(value => value + 1); }}/>;
  return <p role="status">{tx(admission ? 'common:activity.loading' : 'common:activity.unavailable')}</p>;
}

function SubagentAsideView({ agent, visible, oneShot }: { agent: RuntimeClientAgent; visible: boolean; oneShot?: boolean }) {
  const scope = useSubagents()!, tx = useTranslation();
  const [mode, setMode] = useState<'chat' | 'trajectory'>('chat');
  useLayoutEffect(() => {
    if (visible) return scope.observeWorkflow?.(agent);
  }, [scope.observeWorkflow, visible, agent]);
  return <section className={`conversation-panel ${conversationCss.body} ${conversationCss.embeddedBody}`} data-content-phase="active">
    <div className={conversationCss.tabs} role="tablist" aria-label={tx('agent:conversation-header.conversation-view')}>{(['chat', 'trajectory'] as const).map(value => <button type="button" key={value} role="tab" aria-selected={value === mode} className={`${conversationCss.tab} ${value === mode ? conversationCss.tabActive : ''}`} onClick={() => setMode(value)}>{tx(value === 'chat' ? 'agent:conversation-header.chat' : 'agent:conversation-header.trajectory')}</button>)}</div>
    <ChildProgress agent={agent} embedded/>
    <div className={`${conversationCss.scrollBody} relative h-full min-h-0`} data-conversation-scroll><AgentCard oneShot={oneShot} onMode={setMode} mode={mode} embedded visible={visible} agent={agent} metrics={scope.metrics[agent.agent_id]} metricsError={scope.metricErrors[agent.agent_id]} client={scope.client} sessionId={scope.sessionId}/></div>
  </section>;
}
