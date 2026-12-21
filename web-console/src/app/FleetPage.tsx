import { useState } from 'react';
import { fleetWrite } from './fleetWrite';
import type { AgentCard, Fleet, FleetAction, FleetOutcome, SessionSummary } from '../../../protocol/app-server/v101';
import type { SessionSummary as CatalogSession } from '../client/contracts';
import type { AppServerClient } from '../client/app-server';
import { actionError } from '../bindings/action-error';
import { sessionDisplayTitle } from '../bindings/session-title';
import { useTranslation } from '../locale/react';
import { CatalogHeader } from '../presentation/catalog/CatalogHeader';
import { catalogCss } from '../presentation/catalog/catalogCss';
import { Modal } from '../presentation/primitives/Modal';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { deriveSessionActivity, deriveSessionProductState } from '../bindings/session-product';
import { useClientSelector } from '../client/selectors';
import { FleetTasks } from './FleetTasks';
import { FleetCard, FleetRoster } from './FleetCard';
import { FleetBoard } from './FleetBoard';
import { useReadSnapshot } from './useReadSnapshot';

type Props = { currentSession?: string; client: AppServerClient; sessions: readonly CatalogSession[]; openSession: (id: string, conversationId: string) => void };
type Confirmation = { title: string; target: string; fleet: Fleet; action: FleetAction };

function ConnectivityPreview({ fleet, action }: Confirmation) {
  const tx = useTranslation();
  if (action.kind === 'stop') return <>
    <p>{tx('sidebar:fleet.stopImpact')}</p>
    <p>{action.interrupt ? tx('sidebar:fleet.interrupt') : tx('sidebar:fleet.continue')}</p>
    {action.interrupt && <ul>{fleet.members.map(member => <li key={member.membership_id}><code>{member.session_id}</code></li>)}</ul>}
  </>;
  const leaving = action.kind === 'remove' ? action.membership_id : undefined;
  const identities = new Map(fleet.members.map(member => [member.membership_id, member.session_id]));
  const removed = fleet.edges.filter(edge => action.kind === 'set_edge'
    ? edge.source === action.source && edge.target === action.target
    : !leaving || edge.source === leaving || edge.target === leaving);
  const neighbors = new Map(fleet.members.map(member => [member.membership_id, new Set<string>()]));
  const dropped = new Set(removed);
  for (const edge of fleet.edges) {
    if (dropped.has(edge)) continue;
    neighbors.get(edge.source)?.add(edge.target);
    neighbors.get(edge.target)?.add(edge.source);
  }
  // Only the component touched by the removed connections can split.
  const affected = new Set(removed.flatMap(edge => [edge.source, edge.target]));
  const groups: string[][] = [];
  const disconnected: string[] = [];
  for (const id of affected) {
    if (id === leaving || action.kind === 'disband') continue;
    const group = new Set([id]);
    for (const member of group) {
      affected.delete(member);
      for (const peer of neighbors.get(member) ?? []) group.add(peer);
    }
    if (group.size === 1) disconnected.push(id);
    else groups.push([...group]);
  }
  return <div className="wrap-anywhere">
    {action.kind !== 'set_edge' && <p>{tx('sidebar:fleet.impact')}</p>}
    {action.kind === 'disband' && <p>{tx('sidebar:fleet.disbandImpact')}</p>}
    {removed.length > 0 && <>
      <p>{tx('sidebar:fleet.removedEdges')}</p>
      <ul>{removed.map(({ source, target }) =>
        <li key={JSON.stringify([source, target])}><code>{identities.get(source)} → {identities.get(target)}</code></li>)}</ul>
    </>}
    {disconnected.length > 0 && <>
      <p>{tx('sidebar:fleet.newlyDisconnected')}</p>
      <ul>{disconnected.map(id => <li key={id}><code>{identities.get(id)}</code></li>)}</ul>
    </>}
    {groups.length > 0 && groups.length + disconnected.length > 1 && <>
      <p>{tx('sidebar:fleet.groups')}</p>
      <ul>{groups.map(group => <li key={group[0]}><code>{group.map(id => identities.get(id)).join(', ')}</code></li>)}</ul>
    </>}
  </div>;
}

function SessionPicker({ client, fleets, close, join }: Pick<Props, 'client'> & {
  fleets: Fleet[]; close: () => void; join: (session: SessionSummary) => void;
}) {
  const tx = useTranslation();
  const [query, search] = useState('');
  const [offset, page] = useState(0);
  const result = useReadSnapshot<{ sessions: SessionSummary[]; next_offset?: number | null } | { error: string }>((signal, publish) => {
    void client.request({ method: 'session/list', params: { offset, limit: 32, query } }, 'sessions', undefined, () => !signal.aborted, signal)
      .then(publish, error => publish({ error: actionError(error) }));
  }, [client, query, offset]);
  const bound = new Set(fleets.flatMap(team => team.members.map(member => member.session_id)));
  const available = result && 'sessions' in result && result.sessions.filter(session => !bound.has(session.id));
  return <Modal open title={tx('sidebar:fleet.join')} closeLabel={tx('sidebar:fleet.cancel')} onClose={close}>
    <label>{tx('sidebar:fleet.search')}<Input value={query} onChange={event => { page(0); search(event.target.value); }}/></label>
    {!result ? <Spinner aria-label={tx('sidebar:fleet.search')}/> : 'error' in result ? <p role="alert">{result.error}</p> :
      <>
        <ul className={catalogCss.list}>{available && available.map(session =>
          <li key={session.id} className="flex flex-wrap items-center gap-2 py-2">
            <div className="min-w-0 flex-1 wrap-anywhere">{sessionDisplayTitle(tx, session)}<div className={catalogCss.muted}><code>{session.id}</code></div></div>
            <Button variant="outline" onClick={() => join(session)}>{tx('sidebar:fleet.join')}</Button>
          </li>)}</ul>
        {available && !available.length && <p>{tx('sidebar:fleet.none')}</p>}
        <div className={catalogCss.controlsLeft}>
          <Button variant="outline" disabled={!offset} onClick={() => page(Math.max(0, offset - 32))}>{tx('sidebar:fleet.previous')}</Button>
          <Button variant="outline" disabled={result.next_offset == null} onClick={() => page(result.next_offset!)}>{tx('sidebar:fleet.next')}</Button>
        </div>
      </>}
  </Modal>;
}

function MemberActivity({ client, member, card }: Pick<Props, 'client'> & { member: Fleet['members'][number]; card?: AgentCard }) {
  const tx = useTranslation();
  const label = useClientSelector(client, state => {
    const { session_id, conversation_id } = member;
    const view = state.views[session_id];
    const observed = view?.threadStatus;
    const entry = observed?.threadId === conversation_id ? observed : state.sessions.find(row => row.id === session_id)?.thread_status;
    if (state.connection !== 'connected') return tx('sidebar:fleet.unavailable');
    if (view?.target?.conversation_id === conversation_id) {
      const product = deriveSessionProductState(tx, state, view);
      if (product.label) return product.label;
    }
    if (entry?.threadId !== conversation_id) {
      const status = card?.status;
      if (!status) return '';
      if (typeof status === 'object') return [status.active.approval && tx('workspace:status.waitingApproval'), status.active.user_input && tx('workspace:status.waitingAnswer')].filter(Boolean).join(' · ') || tx('workspace:status.running');
      if (status === 'unavailable') return tx('sidebar:fleet.unavailable');
      if (status === 'not_loaded') return tx('workspace:status.notLoaded');
      return status === 'idle' ? tx('workspace:status.idle') : tx('workspace:status.systemError');
    }
    const status = entry.status;
    if (status.type !== 'active') return tx(`workspace:status.${status.type}`);
    return deriveSessionActivity(tx, status.activeFlags, view).labels.join(' · ') || tx('workspace:status.running');
  });
  return label && <Badge variant="secondary">{label}</Badge>;
}

export function FleetPage({ client, sessions, openSession, currentSession }: Props) {
  const tx = useTranslation();
  const [query, search] = useState('');
  const [name, rename] = useState('');
  const [refresh, reload] = useState(0);
  const [busy, saving] = useState(false);
  const [error, fail] = useState('');
  const [confirmation, confirm] = useState<Confirmation>();
  const [outcomes, report] = useState<Record<string, FleetOutcome['interruptions']>>({});
  const [adding, pick] = useState<string>();
  const result = useReadSnapshot<{ fleets: Fleet[]; revision: number } | { error: string }>((signal, publish) => {
    void client.request({ method: 'fleet/list', params: {} }, 'fleets', undefined, () => !signal.aborted, signal)
      .then(({ fleets }) => publish({ fleets, revision: refresh }), cause => publish({ error: actionError(cause) }));
  }, [client], true, String(refresh));
  const fleets = result && 'fleets' in result ? result.fleets : undefined;
  const visible = fleets?.filter(team => team.name.toLowerCase().includes(query.trim().toLowerCase()));
  const current = visible?.find(team => team.members.some(member => member.session_id === currentSession));
  if (current) visible?.sort((a,b) => Number(b === current) - Number(a === current));
  const loading = !result || ('revision' in result && result.revision !== refresh);
  const unavailable = busy || !!error || !fleets || loading;
  async function send(action: FleetAction) {
    if (unavailable) return false;
    confirm(undefined);
    pick(undefined);
    saving(true);
    try {
      const { outcome } = await fleetWrite(client, action, command_id =>
        client.request({ method: 'fleet/command', params: { command: { command_id, action } } }, 'fleet_command'));
      if (action.kind === 'create') { rename(''); search(''); }
      if (action.kind === 'stop' || action.kind === 'start' || action.kind === 'disband') {
        report(previous => {
          const next = { ...previous };
          if (action.kind === 'stop' && action.interrupt) next[action.fleet_id] = outcome.interruptions;
          else delete next[action.fleet_id];
          return next;
        });
      }
      reload(value => value + 1);
      return true;
    } catch (cause) {
      fail(actionError(cause));
      return false;
    } finally {
      saving(false);
    }
  }
  return <section className={`primary-page ${catalogCss.surface}`} aria-label={tx('sidebar:navigation.fleets')}>
    <div className={catalogCss.library}>
      <CatalogHeader title={tx('sidebar:navigation.fleets')} query={query} onQuery={search}
        refreshDisabled={busy} onRefresh={() => { fail(''); reload(value => value + 1); }}/>
      <form className="flex flex-wrap items-end gap-3 mb-6" onSubmit={event => {
        event.preventDefault();
        void send({ kind: 'create', name: name.trim(), max_active_members: Number(new FormData(event.currentTarget).get('limit')) });
      }}>
        <label>{tx('sidebar:fleet.name')}<Input required value={name} disabled={busy} onChange={event => rename(event.target.value)}/></label>
        <label>{tx('sidebar:fleet.limit')}<Input type="number" max={4294967295} required name="limit" min={1} defaultValue={4} disabled={busy}/></label>
        <Button type="submit" disabled={unavailable || !name.trim()}>{tx('sidebar:fleet.create')}</Button>
      </form>
      {loading && <Spinner aria-label={tx('sidebar:fleet.loading')}/>}
      {result && 'error' in result && <p role="alert">{result.error}</p>}
      {busy && <p role="status">{tx('sidebar:fleet.saving')}</p>}
      {error && <p role="alert">{error} {tx('sidebar:fleet.review')}</p>}
      {visible?.length === 0 && <p className={catalogCss.state}>{tx('sidebar:fleet.empty')}</p>}
      {visible?.map(fleet => {
        const { fleet_id, name, members, edges, max_active_members } = fleet;
        const disabled = unavailable || fleet.closing;
        const interruptions = outcomes[fleet_id];
        const label = (id: string) => sessionDisplayTitle(tx, sessions.find(row => row.id === id) ?? { id });
        return <section key={fleet_id} className="grid gap-3 border-t py-6 wrap-anywhere">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-base font-semibold">{name}</h2>
            <Badge variant="secondary">{fleet.closing ? tx('sidebar:fleet.closing') : fleet.run_id ? tx('sidebar:fleet.running') : tx('sidebar:fleet.stopped')}</Badge>
            <span>{members.length} / {max_active_members}</span>
            {fleet.run_id ? [false, true].map(interrupt => {
              const title = interrupt ? tx('sidebar:fleet.stopAll') : tx('sidebar:fleet.stop');
              return <Button key={title} variant="outline" disabled={disabled} onClick={() => confirm({ fleet, title, target: [name, fleet.run_id].join(' · '),
                action: { kind: 'stop', fleet_id, expected_revision: fleet.revision, interrupt } })}>{title}</Button>;
            }) : <Button disabled={disabled} onClick={() => void send({ kind: 'start', fleet_id, expected_revision: fleet.revision })}>{tx('sidebar:fleet.start')}</Button>}
            <Button className="ms-auto" variant="outline" disabled={disabled || members.length >= max_active_members} onClick={() => pick(fleet_id)}>{tx('sidebar:fleet.join')}</Button>
            <Button variant="outline" disabled={disabled} onClick={() => confirm({ fleet, title: tx('sidebar:fleet.disband'), target: [name, fleet_id].join(' · '), action: { kind: 'disband', fleet_id, expected_revision: fleet.revision } })}>{tx('sidebar:fleet.disband')}</Button>
          </div>
          {fleet.run_id && <p className={catalogCss.muted}>{tx('sidebar:fleet.run')} <code>{fleet.run_id}</code></p>}
          {!fleet.run_id && interruptions && <div role="status">
            <h3>{tx('sidebar:fleet.results')} ({interruptions.length})</h3>
            <ul>{interruptions.map(({ membership_id, attempt_id, status }) => <li key={membership_id}>
              <code>{members.find(member => member.membership_id === membership_id)?.session_id ?? membership_id}</code>
              {attempt_id && <> · <code>{attempt_id}</code></>} · {tx(`sidebar:fleet.${status}`)}
            </li>)}</ul>
          </div>}
          <FleetTasks client={client} fleet={fleet} refresh={refresh} disabled={disabled} label={label}/>
          <FleetBoard client={client} fleet={fleet} refresh={refresh} disabled={disabled} label={label} send={send}/>
          <form className="flex flex-wrap items-end gap-2" onSubmit={event => {
            event.preventDefault();
            void send({ kind: 'set_limit', fleet_id, max_active_members: Number(new FormData(event.currentTarget).get('limit')) });
          }}>
            <label>{tx('sidebar:fleet.limit')}<Input key={max_active_members} disabled={disabled} type="number" max={4294967295} min={Math.max(1, members.length)} name="limit" required defaultValue={max_active_members}/></label>
            <Button type="submit" variant="outline" disabled={disabled}>{tx('sidebar:fleet.save')}</Button>
          </form>
          <p className={catalogCss.muted}>{tx('sidebar:fleet.guidance')}</p>
          <FleetRoster client={client} fleet={fleet} refresh={refresh}>{(member, card) => {
            const { membership_id: source, session_id } = member;
            const connected = edges.some(edge => edge.source === source || edge.target === source);
            return <li key={source} data-member-session={session_id} className="grid gap-2 py-3">
              <div className="flex flex-wrap items-center gap-2">
                <Button variant="ghost" className="max-w-full" onClick={() => openSession(session_id, member.conversation_id)}><span className="truncate">{card && card.name !== session_id ? card.name : label(session_id)}</span></Button>
                <MemberActivity client={client} member={member} card={card}/>
                <Badge variant="outline">{connected ? tx('sidebar:fleet.connected') : tx('sidebar:fleet.isolated')}</Badge>
                <Button className="ms-auto" variant="outline" disabled={disabled} onClick={() => confirm({ fleet, title: tx('sidebar:fleet.remove'), target: [name, session_id].join(' · '), action: { kind: 'remove', fleet_id, expected_revision: fleet.revision, membership_id: source } })}>{tx('sidebar:fleet.remove')}</Button>
              </div>
              <code className={catalogCss.muted}>{session_id}</code>
              {card?.claims.duties && <p>{tx('sidebar:fleet.claims')} · {card.claims.duties}</p>}
              <FleetCard client={client} fleet={fleet} member={member} refresh={refresh} disabled={disabled} changed={() => reload(value => value + 1)} openSession={id => openSession(id, member.conversation_id)}/>
              {members.length > 1 && <details>
                <summary className="cursor-pointer">{tx('sidebar:fleet.edges')} ({edges.filter(edge => edge.source === source).length})</summary>
                {members.filter(member => member.membership_id !== source).map(({ membership_id: target, session_id: id }) => {
                  const enabled = edges.some(edge => edge.source === source && edge.target === target);
                  return <div className="flex items-center gap-2 py-1" key={target}>
                    <span className="min-w-0 flex-1">{label(id)} <code>{id}</code></span>
                    <Button size="sm" variant="outline" disabled={disabled} onClick={() => {
                      const action: FleetAction = { kind: 'set_edge', fleet_id, source, target, enabled: !enabled, expected_revision: fleet.revision };
                      if (enabled) confirm({ fleet, title: tx('sidebar:fleet.drop'), target: name, action });
                      else void send(action);
                    }}>
                      {enabled ? tx('sidebar:fleet.drop') : tx('sidebar:fleet.add')}
                    </Button>
                  </div>;
                })}
              </details>}
            </li>;
          }}</FleetRoster>
        </section>;
      })}
      {adding && fleets && <SessionPicker client={client} fleets={fleets} close={() => pick(undefined)} join={session => void send({ kind: 'join', fleet_id: adding, session_id: session.id, conversation_id: session.thread_id })}/>}
      {confirmation && <Modal open title={confirmation.title} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => confirm(undefined)}
        footer={<><Button variant="outline" onClick={() => confirm(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
          <Button variant="destructive" onClick={() => void send(confirmation.action)}>{confirmation.title}</Button></>}>
        <p className="wrap-anywhere">{confirmation.target}</p><ConnectivityPreview {...confirmation}/>
      </Modal>}
    </div>
  </section>;
}
