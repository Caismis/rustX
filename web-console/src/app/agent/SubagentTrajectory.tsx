import { useEffect, useState, useImperativeHandle, useRef, type Ref, useSyncExternalStore } from 'react';
import type { RuntimeClientAgent, TraceToolLocator } from '../../../../protocol/app-server/v103';
import type { AppServerClient } from '../../client/app-server';
import type { Observation } from '../../client/session-lifecycle/port';
import { AgentTraceReader } from '../../client/agent-trace';
import { detachTraceTransport, type TraceCache } from '../../client/trace';
import { Trajectory } from '../trajectory/Trajectory';
import { TraceErrorNotice } from '../trajectory/TraceErrorNotice';
import { useTranslation } from '../../locale/react';
import { blockCss } from '../../presentation/agent/blockCss';
import { StateDot } from '../../presentation/primitives/StateDot';
const noSubscription = () => () => {};
const noop = () => {};
export interface SubagentTraceHandle { locate: (locator: TraceToolLocator) => Promise<boolean> }
export function SubagentTrajectory({ agent, client, sessionId, visible, ref, observationRevision }: { agent: RuntimeClientAgent; client: AppServerClient; sessionId: string; visible: boolean; observationRevision?: string; ref?: Ref<SubagentTraceHandle> }) {
  const tx = useTranslation();
  const proof = useSyncExternalStore(client.subscribe, () => client.getSnapshot().views[sessionId]?.attachmentObservation);
  const connected = useSyncExternalStore(client.subscribe, () => client.getSnapshot().connection === 'connected');
  const [domain, setDomain] = useState<{ proof: Observation; reader: AgentTraceReader }>();
  const reader = domain?.proof === proof ? domain?.reader : undefined;
  useEffect(() => {
    if (!proof) return;
    const reader = new AgentTraceReader(client, sessionId, proof, agent);
    setDomain({ proof, reader });
    return () => reader.retire();
  }, [client, sessionId, proof, agent.agent_id,agent.child_conversation_id,agent.activation_id]);
  useImperativeHandle(ref, () => ({ locate: locator => reader?.locate(locator) ?? Promise.resolve(false) }), [reader]);
  const cache = useSyncExternalStore(reader?.subscribe ?? noSubscription, () => reader?.snapshot());
  const childKey = JSON.stringify([sessionId, agent.agent_id, agent.child_conversation_id, agent.activation_id ?? null]);
  const retained = useRef<{ client: AppServerClient; key: string; cache: TraceCache } | undefined>(undefined);
  if (retained.current && (retained.current.client !== client || retained.current.key !== childKey)) retained.current = undefined;
  if (reader && cache && (cache.page.records.length > 0 || !cache.loading)) {
    retained.current = { client, key: childKey, cache };
  }

  useEffect(() => { if (visible) void reader?.refresh(agent.state).then(() => reader.initial()); }, [reader, visible, agent.activation_id, agent.state, agent.observation.revision, observationRevision]);
  const reading = <div role="status" className={`${blockCss.row} ${blockCss.rowText} shrink-0 px-3`}>
    <span className={blockCss.leading}><StateDot state={connected ? 'ongoing' : 'warning'} size={14}/></span>
    <span className={blockCss.summary}>{tx(connected ? 'trajectory:state.loading' : 'trajectory:state.offline')}</span>
  </div>;
  if (!reader || !cache) {
    if (retained.current) {
      return <Trajectory cache={detachTraceTransport(retained.current.cache)} offline conversationId={agent.child_conversation_id} onSelect={noop} loadEarlier={noop} onLoadDetail={noop} />;
    }
    return <section aria-label={tx('trajectory:view.trajectory')}>{reading}</section>;
  }
  return <>
    {connected && cache.loading && cache.page.records.length === 0 && reading}
    {cache.error && <TraceErrorNotice className={`${blockCss.detail} px-3 py-1 wrap-anywhere text-destructive-foreground`} error={cache.error} errorKind={cache.errorKind} onRetry={() => void reader.refresh()} retryLabel={tx('trajectory:toolbar.refresh')} />}
    <Trajectory cache={cache} offline={!connected} conversationId={agent.child_conversation_id} onLatest={() => void reader.latest().then(() => reader.initial())} onSelect={reader.select} loadEarlier={before => void reader.earlier(false, before)} onLoadDetail={id => { if (connected) void reader.detail(id); }} onRetryDetail={id => void reader.detail(id, { force: true })}/></>;
}
