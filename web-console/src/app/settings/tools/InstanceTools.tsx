import { useState, useSyncExternalStore } from 'react';
import { useReadSnapshot } from '../../useReadSnapshot';
import { domainItems, domainValue } from '../../../../../protocol/app-server/domain-observation';
import { checkpointReadCutKey } from '../../../../../protocol/app-server/content-identity';
import type { AgentInspection, ExecutionPermissionMode, RuntimeClientAgent } from '../../../../../protocol/app-server/v103';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Choice } from '../primitives/aria';
import { EffectiveTools } from './EffectiveTools';

/** Source settings are prospective. A separate explicit selection reads the
 * attached Session's adopted configuration or child's checkpoint, never the saved Profile. */
export function InstanceTools({ client, profile, directory }: { client: AppServerClient; profile?: string; directory?: string }) {
  const tx = useTranslation();
  const views = useSyncExternalStore(client.subscribe, () => client.getSnapshot().views);
  const [session, setSession] = useState('');
  const [revision, refresh] = useState(0);
  const choices = Object.values(views).filter(view => view.attachmentObservation && (!directory || view.summary?.cwd === directory));
  const selected = choices.find(view => view.id === session);
  const proof = selected?.attachmentObservation;
  if (!choices.length) return null;
  return <div className="grid gap-2">
    <Choice label={tx('settings:tools-page.session')} value={selected?.id ?? ''} onChange={setSession}
      options={[['', tx('settings:tools-page.select-session')], ...choices.map(view => [view.id, view.summary?.name || view.id] as const)]} />
    {proof && <Button type="button" className="justify-self-start" size="sm" variant="outline" onClick={() => refresh(value => value + 1)}>{tx('resources:refresh')}</Button>}
    {proof && <AttachedTools key={JSON.stringify([session, proof.generation, proof.target.attachment_id, profile, revision])}
      client={client} session={session} profile={profile} />}
  </div>;
}

function AttachedTools({ client, session, profile }: { client: AppServerClient; session: string; profile?: string }) {
  const tx = useTranslation();
  const [agentId, setAgent] = useState('');
  const [children, setChildren] = useState(!!profile);
  const proof = client.getSnapshot().views[session]?.attachmentObservation;
  const listing = children && !agentId;
  const list = useReadSnapshot<{ agents: RuntimeClientAgent[]; failed: boolean }>((signal, publish, previous) => {
    if (!proof) return;
    const current = () => !signal.aborted && client.isAttachmentObservationCurrent(session, proof);
    const target = proof.target;
    if (previous?.failed) publish({ agents: previous.agents, failed: false });
    const reader = client.reads.domainReader(target, current);
    void (async () => {
      let { page } = await client.request({ method: 'agent/list', params: { target } }, 'domain_page', undefined, current, signal);
      const agents: RuntimeClientAgent[] = [];
      for (;;) {
        const items = await domainItems<RuntimeClientAgent>(page, reader);
        agents.push(...items.filter(item => !profile || item.agent === profile));
        if (page.next_offset == null) break;
        const next = await reader.page(page, Number(page.next_offset));
        if (checkpointReadCutKey(next.read_cut) !== checkpointReadCutKey(page.read_cut) || next.domain !== page.domain
          || next.next_offset != null && Number(next.next_offset) <= Number(page.next_offset)) throw new Error('Invalid Agent page');
        page = next;
      }
      if (current()) publish({ agents, failed: !agents.length });
    })().catch(() => { if (current()) publish({ agents: previous?.agents ?? [], failed: true }); });
  }, [client, session, profile, proof], listing);
  const result = useReadSnapshot<{ inspection: AgentInspection | null; mode: ExecutionPermissionMode; activation?: string } | null>((signal, publish) => {
    if (!proof) return;
    const current = () => !signal.aborted && client.isAttachmentObservationCurrent(session, proof);
    const target = proof.target;
    void (async () => {
      if (!agentId) {
        const effective = await client.reads.effectiveConfigurationRead(target, current);
        if (current()) publish({ inspection: effective.resources.main ?? null, mode: effective.approval_mode });
        return;
      }
      const { observation } = await client.request({ method: 'agent/observe', params: { target, agent_id: agentId, after: null } },
        'agent_observe', undefined, current, signal);
      if (observation.type !== 'checkpoint' || observation.agent_id !== agentId) throw new Error('No Agent checkpoint');
      const { checkpoint, activation_id: activation } = observation;
      if (!checkpoint || checkpoint.snapshot.settings_evidence === 'historical_partial') throw new Error('No settings evidence');
      const cut = checkpoint.read_cut;
      const domain = 'resources.inspection.main';
      const { page } = await client.request({ method: 'conversation/checkpointPage', params: {
        target, agent_id: agentId, cut, domain, offset: 0, limit: 1,
      } }, 'checkpoint_page', undefined, current, signal);
      if (page.domain !== domain || checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(cut)) throw new Error('Replaced inspection');
      const inspection = await domainValue<AgentInspection | null>(page, client.reads.domainReader(target, current, agentId));
      if (current()) publish({ inspection, mode: checkpoint.snapshot.effective_approval_mode, activation });
    })().catch(() => { if (current()) publish(null); });
  }, [client, session, profile, proof, agentId, children], !listing);
  const failed = listing ? list?.failed : result === null;
  return <>
    {!profile && <Choice label={tx('settings:tools-page.principal')} value={children ? 'child' : 'root'}
      options={[['root', tx('resources:source-policy.root')], ['child', tx('settings:tools-page.instance')]]}
      onChange={next => { setChildren(next === 'child'); setAgent(''); }} />}
    {children && <Choice label={tx('settings:tools-page.instance')} value={agentId} onChange={setAgent}
      options={[['', tx('settings:tools-page.select-instance')], ...(list?.agents ?? []).map(agent => [agent.agent_id, `${agent.agent} · ${agent.title} · ${agent.agent_id}`] as const)]} />}
    {failed && <p role="status" className="text-xs">{tx('settings:tools-page.no-inspection')}</p>}
    {result && <>
      {result.activation && <code className="text-xs">{result.activation}</code>}
      <EffectiveTools inspection={result.inspection} mode={result.mode} context="instance" />
    </>}
  </>;
}
