import { useState } from 'react';
import { fleetWrite } from './fleetWrite';
import { IdCardIcon, PlusIcon, UserMinusIcon } from 'lucide-react';
import type { AgentCard, Fleet, FleetCardResult } from '../../../protocol/app-server/v103';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { DrawerDescription, DrawerFooter, DrawerHeader, DrawerPanel, DrawerTitle } from '@/components/ui/drawer';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { Textarea } from '@/components/ui/textarea';
import { actionError } from '../bindings/action-error';
import { deriveSessionActivity, deriveSessionProductState } from '../bindings/session-product';
import type { AppServerClient } from '../client/app-server';
import { sameValue, useClientSelector } from '../client/selectors';
import { useTranslation } from '../locale/react';
import { StateDot, type StateDotState } from '../presentation/primitives/StateDot';
import { fleetCss, initials } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

type Member = Fleet['members'][number];
export type FleetCards = { cards?: Map<string, AgentCard>; error?: string };

/** Read every AgentCard page for the roster. Card facts are bounded claims and native observations. */
export function useFleetCards(client: AppServerClient, fleet: Fleet, refresh: number): FleetCards {
  const { fleet_id, members } = fleet;
  const result = useReadSnapshot<Map<string, AgentCard> | { error: string }>((signal, publish) => {
    async function read() {
      const roster = new Map<string, AgentCard>();
      let after: string | null = null;
      do {
        const response: { result: FleetCardResult } = await client.request({ method: 'fleet/card', params: { fleet_id, request: { kind: 'list', after, limit: 100 } } }, 'fleet_card', undefined, () => !signal.aborted, signal);
        for (const card of response.result.peers) roster.set(card.membership_id, card);
        after = response.result.next ?? null;
      } while (after && !signal.aborted);
      publish(roster);
    }
    void read().catch(cause => publish({ error: actionError(cause) }));
  }, [client, fleet_id], !!members.length && !fleet.closing, `${refresh}:${fleet.revision}`);
  return result instanceof Map ? { cards: result } : { error: result?.error };
}

/** Current native activity of the bound Conversation; never inferred from a stale card when the Session is observed. */
export function useMemberActivity(client: AppServerClient, member: Member, card?: AgentCard): { label: string; tone: StateDotState } {
  const tx = useTranslation();
  return useClientSelector(client, state => {
    const { session_id, conversation_id } = member;
    const view = state.views[session_id];
    const observed = view?.threadStatus;
    const entry = observed?.threadId === conversation_id ? observed : state.sessions.find(row => row.id === session_id)?.thread_status;
    if (state.connection !== 'connected') return { label: tx('sidebar:fleet.unavailable'), tone: 'idle' };
    if (view?.target?.conversation_id === conversation_id) {
      const product = deriveSessionProductState(tx, state, view);
      if (product.label) return { label: product.label, tone: product.severity === 'error' ? 'error' : product.severity === 'warning' ? 'warning' : 'idle' };
    }
    if (entry?.threadId !== conversation_id) {
      const status = card?.status;
      if (!status) return { label: '', tone: 'idle' };
      if (typeof status === 'object') {
        const waiting = [status.active.approval && tx('workspace:status.waitingApproval'), status.active.user_input && tx('workspace:status.waitingAnswer')].filter(Boolean).join(' · ');
        return { label: waiting || tx('workspace:status.running'), tone: waiting ? 'warning' : 'ongoing' };
      }
      if (status === 'unavailable') return { label: tx('sidebar:fleet.unavailable'), tone: 'idle' };
      if (status === 'not_loaded') return { label: tx('workspace:status.notLoaded'), tone: 'idle' };
      return status === 'idle' ? { label: tx('workspace:status.idle'), tone: 'idle' } : { label: tx('workspace:status.systemError'), tone: 'error' };
    }
    const status = entry.status;
    if (status.type !== 'active') return { label: tx(`workspace:status.${status.type}`), tone: status.type === 'systemError' ? 'error' : 'idle' };
    const activity = deriveSessionActivity(tx, status.activeFlags, view);
    return { label: activity.labels.join(' · ') || tx('workspace:status.running'), tone: activity.status === 'waiting' ? 'warning' : 'ongoing' };
  }, sameValue);
}

export function MemberStatus({ client, member, card }: { client: AppServerClient; member: Member; card?: AgentCard }) {
  const { label, tone } = useMemberActivity(client, member, card);
  return label && <Badge variant={tone === 'warning' ? 'warning' : tone === 'error' ? 'error' : tone === 'ongoing' ? 'info' : 'secondary'}>
    <StateDot state={tone} size={8}/>{label}
  </Badge>;
}

export function MemberDot({ client, member, card }: { client: AppServerClient; member: Member; card?: AgentCard }) {
  return <StateDot state={useMemberActivity(client, member, card).tone} size={8}/>;
}

export function permissionLabel(tx: ReturnType<typeof useTranslation>, mode: NonNullable<AgentCard['effective']>['mode']) {
  return tx(`settings:permission.${mode === 'full_access' ? 'full-access' : mode}`);
}

type MembersProps = {
  client: AppServerClient;
  fleet: Fleet;
  cards: FleetCards;
  disabled: boolean;
  name: (membershipId: string) => string;
  join: () => void;
  remove: (member: Member) => void;
  inspect: (member: Member) => void;
  openSession: (member: Member) => void;
};

export function FleetMembers({ client, fleet, cards, disabled, name, join, remove, inspect, openSession }: MembersProps) {
  const tx = useTranslation();
  const { members, edges, max_active_members } = fleet;
  return <div className={fleetCss.scroll}>
    <div className={fleetCss.toolbar}>
      <div className="me-auto grid max-w-xl gap-0.5">
        <p className={fleetCss.hint}>{tx('sidebar:fleet.memberHint')}</p>
        <p className={fleetCss.hint}>{tx('sidebar:fleet.guidance')}</p>
      </div>
      <Button variant="outline" disabled={disabled || members.length >= max_active_members} onClick={join}>
        <PlusIcon aria-hidden="true"/>{tx('sidebar:fleet.join')}
      </Button>
    </div>
    {cards.error && <p role="alert" className="mb-3 text-destructive-foreground">{cards.error}</p>}
    {!members.length ? <p className={fleetCss.hint}>{tx('sidebar:fleet.noMembers')}</p> : <ul className={fleetCss.cards}>{members.map(member => {
      const card = cards.cards?.get(member.membership_id);
      const peers = new Set(edges.flatMap(edge => edge.source === member.membership_id ? [edge.target] : edge.target === member.membership_id ? [edge.source] : []));
      const effective = card?.effective;
      const title = name(member.membership_id);
      return <li key={member.membership_id} data-member-session={member.session_id} className={fleetCss.card}>
        <div className="flex min-w-0 items-center gap-3">
          <span className={fleetCss.avatar} aria-hidden="true">{initials(title)}</span>
          <div className="flex min-w-0 flex-1 flex-col">
            <button type="button" data-card-open className={fleetCss.cardOpen} onClick={() => openSession(member)}>{title}</button>
            <code className="truncate text-xs text-muted-foreground">{member.session_id}</code>
          </div>
          <MemberStatus client={client} member={member} card={card}/>
        </div>
        {card && (card.claims.duties
          ? <p className={fleetCss.clamp}>{card.claims.duties}</p>
          : <p className={`${fleetCss.clamp} text-muted-foreground`}>{tx('sidebar:fleet.noDuties')}</p>)}
        {effective && <div className={fleetCss.tags}>
          <Badge variant="outline">{permissionLabel(tx, effective.mode)}</Badge>
          {effective.model && <Badge variant="outline" className="max-w-full"><span className="truncate">{effective.model}{effective.reasoning_level && ` · ${effective.reasoning_level}`}</span></Badge>}
          {effective.skills.slice(0, 2).map(skill => <Badge key={skill.name} variant="secondary">{skill.name}</Badge>)}
          {effective.skills.length > 2 && <Badge variant="secondary">+{effective.skills.length - 2}</Badge>}
        </div>}
        <div className={fleetCss.cardFoot}>
          <Badge variant="outline">{peers.size ? tx('sidebar:fleet.connected') : tx('sidebar:fleet.isolated')}</Badge>
          {peers.size > 0 && <span className="min-w-0 flex-1 truncate">{[...peers].map(name).join(', ')}</span>}
          <div className={`${fleetCss.cardRaised} ms-auto flex items-center gap-1`}>
            <Button size="sm" variant="ghost" onClick={() => inspect(member)}><IdCardIcon aria-hidden="true"/>{tx('sidebar:fleet.card')}</Button>
            <Button size="sm" variant="ghost" disabled={disabled} onClick={() => remove(member)}><UserMinusIcon aria-hidden="true"/>{tx('sidebar:fleet.remove')}</Button>
          </div>
        </div>
      </li>;
    })}</ul>}
  </div>;
}

export function MemberDrawer({ client, fleet, member, refresh, disabled, name, changed, openSession, remove, connections }: {
  connections?: React.ReactNode;
  client: AppServerClient; fleet: Fleet; member: Member; refresh: number; disabled: boolean;
  name: (membershipId: string) => string; changed: () => void; openSession: () => void; remove: () => void;
}) {
  const tx = useTranslation();
  const { fleet_id, edges } = fleet;
  const { membership_id, session_id } = member;
  const [draft, edit] = useState<{ expected_revision?: number; name?: string; duties?: string; supplemental?: string }>({});
  const [busy, saving] = useState(false);
  const [error, fail] = useState('');
  const card = useReadSnapshot<AgentCard | { error: string }>((signal, publish) => {
    void client.request({ method: 'fleet/card', params: { fleet_id, request: { kind: 'describe', membership_id } } }, 'fleet_card', undefined, () => !signal.aborted, signal)
      .then(({ result }) => publish(result.peers[0] ?? { error: tx('sidebar:fleet.unavailable') }), cause => publish({ error: actionError(cause) }));
  }, [client, fleet_id, membership_id], true, String(refresh));
  async function save() {
    if (draft.expected_revision === undefined) return;
    const request = { kind: 'update' as const, membership_id, ...draft, expected_revision: draft.expected_revision };
    saving(true);
    fail('');
    try {
      await fleetWrite(client, { fleet_id, request }, operation_id =>
        client.request({ method: 'fleet/card', params: { fleet_id, request: { ...request, operation_id } } }, 'fleet_card'));
      edit({});
      changed();
    } catch (cause) { fail(actionError(cause)); }
    finally { saving(false); }
  }
  const unavailable = tx('sidebar:fleet.unavailable');
  const absent = tx('sidebar:fleet.absent');
  const outgoing = edges.filter(edge => edge.source === membership_id).map(edge => name(edge.target));
  const incoming = edges.filter(edge => edge.target === membership_id).map(edge => name(edge.source));
  const loaded = card && !('error' in card) ? card : undefined;
  return <>
    <DrawerHeader className="pe-12">
      <div className="flex min-w-0 items-center gap-3">
        <span className={fleetCss.avatar} aria-hidden="true">{initials(name(membership_id))}</span>
        <div className="min-w-0">
          <DrawerTitle className="truncate">{name(membership_id)}</DrawerTitle>
          <DrawerDescription>{tx('sidebar:fleet.card')} · <code>{membership_id}</code></DrawerDescription>
        </div>
      </div>
      {loaded && <div className="mt-2"><MemberStatus client={client} member={member} card={loaded}/></div>}
    </DrawerHeader>
    <DrawerPanel className="grid content-start gap-6">
      {connections}
      {!card ? <Spinner aria-label={tx('sidebar:fleet.card')}/> : 'error' in card ? <p role="alert">{card.error}</p> : <>
        <section className={fleetCss.section} aria-label={tx('sidebar:fleet.effective')}>
          <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.effective')}</h3>
          {!card.effective ? <p>{unavailable}</p> : <>
            {card.effective.description && <p className="m-0 whitespace-pre-wrap text-[13px]">{card.effective.description}</p>}
            <dl className={fleetCss.facts}>
              <dt>{tx('sidebar:fleet.model')}</dt><dd>{card.effective.model ?? unavailable}</dd>
              <dt>{tx('sidebar:fleet.reasoning')}</dt><dd>{card.effective.reasoning_level ?? (card.effective.model ? absent : unavailable)}</dd>
              <dt>{tx('sidebar:fleet.mode')}</dt><dd>{permissionLabel(tx, card.effective.mode)}</dd>
              {(['skills', 'workflows'] as const).map(field => {
                const entries = card.effective?.[field];
                return [<dt key={`${field}:term`}>{tx(`sidebar:fleet.${field}`)}</dt>, <dd key={field}>
                  {!entries ? unavailable : !entries.length ? absent : <ul className={fleetCss.capabilityList}>{entries.map(item => <li key={item.name}>
                    <code>{item.name}</code>{item.description && <span className="text-muted-foreground"> · {item.description}</span>}
                  </li>)}</ul>}
                </dd>];
              })}
            </dl>
          </>}
        </section>
        {!connections && <section className={fleetCss.section} aria-label={tx('sidebar:fleet.connections')}>
          <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.connections')}</h3>
          <dl className={fleetCss.facts}>
            <dt>{tx('sidebar:fleet.sendsTo')}</dt><dd>{outgoing.join(', ') || absent}</dd>
            <dt>{tx('sidebar:fleet.receivesFrom')}</dt><dd>{incoming.join(', ') || absent}</dd>
          </dl>
        </section>}
        <form className="grid gap-3" aria-label={tx('sidebar:fleet.claims')} onSubmit={event => { event.preventDefault(); void save(); }}>
          <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.claims')}</h3>
          <p className={fleetCss.hint}>{tx('sidebar:fleet.claimsHint')}</p>
          <label className="grid gap-1">{tx('sidebar:fleet.cardName')}<Input disabled={disabled || busy} value={draft.name ?? card.name} onChange={event => edit({ expected_revision: card.revision, ...draft, name: event.target.value })}/></label>
          {(['duties', 'supplemental'] as const).map(field => <label key={field} className="grid gap-1">{tx(`sidebar:fleet.${field}`)}
            <Textarea disabled={disabled || busy} value={draft[field] ?? card.claims[field] ?? ''} onChange={event => edit({ expected_revision: card.revision, ...draft, [field]: event.target.value })}/>
          </label>)}
          {error && <p role="alert" className="m-0 text-destructive-foreground">{error}</p>}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" disabled={disabled || busy || !Object.keys(draft).length}>{tx('sidebar:fleet.saveCard')}</Button>
            {Object.keys(draft).length > 0 && <Button type="button" variant="ghost" disabled={busy} onClick={() => edit({})}>{tx('sidebar:fleet.cancel')}</Button>}
          </div>
        </form>
      </>}
      <p className={fleetCss.hint}>{tx('sidebar:fleet.session')} · <code>{session_id}</code></p>
    </DrawerPanel>
    <DrawerFooter>
      <Button variant="outline" disabled={disabled} onClick={remove}><UserMinusIcon aria-hidden="true"/>{tx('sidebar:fleet.remove')}</Button>
      <Button onClick={openSession}>{tx('sidebar:fleet.openSession')}</Button>
    </DrawerFooter>
  </>;
}
