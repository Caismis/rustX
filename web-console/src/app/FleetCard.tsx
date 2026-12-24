import { useState } from 'react';
import { fleetWrite } from './fleetWrite';
import { IdCardIcon, PencilIcon, TriangleAlertIcon, UserMinusIcon, UserPlusIcon } from 'lucide-react';
import type { AgentCard, Fleet, FleetCardResult, FleetTask } from '../../../protocol/app-server/v104';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { DrawerFooter, DrawerHeader, DrawerPanel, DrawerTitle } from '@/components/ui/drawer';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { Textarea } from '@/components/ui/textarea';
import { actionError } from '../bindings/action-error';
import { deriveSessionActivity, deriveSessionProductState } from '../bindings/session-product';
import type { AppServerClient } from '../client/app-server';
import type { ClientView } from '../client/contracts';
import { sameValue, useClientSelector } from '../client/selectors';
import { useTranslation } from '../locale/react';
import type { Translate } from '../locale/translation';
import { StateDot, type StateDotState } from '../presentation/primitives/StateDot';
import { fleetCss, initials } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

type Member = Fleet['members'][number];
export type FleetCards = { cards?: Map<string, AgentCard>; error?: string };
/** `need` marks a member that waits for the user: a pending approval or question, or a failed Attempt. */
export type Activity = { label: string; tone: StateDotState; need?: 'waiting' | 'error' };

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
function memberActivity(tx: Translate, state: ClientView, member: Member, card?: AgentCard): Activity {
  const { session_id, conversation_id } = member;
  const view = state.views[session_id];
  const observed = view?.threadStatus;
  const entry = observed?.threadId === conversation_id ? observed : state.sessions.find(row => row.id === session_id)?.thread_status;
  if (state.connection !== 'connected') return { label: tx('sidebar:fleet.unavailable'), tone: 'idle' };
  if (view?.target?.conversation_id === conversation_id) {
    const product = deriveSessionProductState(tx, state, view);
    if (product.label) return product.severity === 'error' ? { label: product.label, tone: 'error', need: 'error' }
      : { label: product.label, tone: product.severity === 'warning' ? 'warning' : 'idle' };
  }
  if (entry?.threadId !== conversation_id) {
    const status = card?.status;
    if (!status) return { label: '', tone: 'idle' };
    if (typeof status === 'object') {
      const waiting = [status.active.approval && tx('workspace:status.waitingApproval'), status.active.user_input && tx('workspace:status.waitingAnswer')].filter(Boolean).join(' · ');
      return waiting ? { label: waiting, tone: 'warning', need: 'waiting' } : { label: tx('workspace:status.running'), tone: 'ongoing' };
    }
    if (status === 'unavailable') return { label: tx('sidebar:fleet.unavailable'), tone: 'idle' };
    if (status === 'not_loaded') return { label: tx('workspace:status.notLoaded'), tone: 'idle' };
    return status === 'idle' ? { label: tx('workspace:status.idle'), tone: 'idle' } : { label: tx('workspace:status.systemError'), tone: 'error', need: 'error' };
  }
  const status = entry.status;
  if (status.type !== 'active') return status.type === 'systemError'
    ? { label: tx('workspace:status.systemError'), tone: 'error', need: 'error' }
    : { label: tx(`workspace:status.${status.type}`), tone: 'idle' };
  const activity = deriveSessionActivity(tx, status.activeFlags, view);
  return activity.status === 'waiting'
    ? { label: activity.labels.join(' · ') || tx('workspace:status.running'), tone: 'warning', need: 'waiting' }
    : { label: activity.labels.join(' · ') || tx('workspace:status.running'), tone: 'ongoing' };
}

export function useMemberActivity(client: AppServerClient, member: Member, card?: AgentCard): Activity {
  const tx = useTranslation();
  return useClientSelector(client, state => memberActivity(tx, state, member, card), sameValue);
}

/** Activity for a whole roster, keyed by membership ID. */
export function useMemberActivities(client: AppServerClient, members: readonly Member[], cards?: Map<string, AgentCard>): Record<string, Activity> {
  const tx = useTranslation();
  return useClientSelector(client, state => Object.fromEntries(members.map(member =>
    [member.membership_id, memberActivity(tx, state, member, cards?.get(member.membership_id))])), sameValue);
}

export function ActivityBadge({ activity: { label, tone } }: { activity: Activity }) {
  return label && <Badge variant={tone === 'warning' ? 'warning' : tone === 'error' ? 'error' : tone === 'ongoing' ? 'info' : 'secondary'}>
    <StateDot state={tone} size={8}/>{label}
  </Badge>;
}

export function MemberStatus({ client, member, card }: { client: AppServerClient; member: Member; card?: AgentCard }) {
  return <ActivityBadge activity={useMemberActivity(client, member, card)}/>;
}

export function MemberDot({ client, member, card }: { client: AppServerClient; member: Member; card?: AgentCard }) {
  return <StateDot state={useMemberActivity(client, member, card).tone} size={8}/>;
}

export function permissionLabel(tx: Translate, mode: NonNullable<AgentCard['effective']>['mode']) {
  return tx(`settings:permission.${mode === 'full_access' ? 'full-access' : mode}`);
}

/** Tasks currently assigned to each member. */
export function inProgress(tasks: readonly FleetTask[] | undefined, membershipId: string) {
  return tasks?.filter(task => task.status === 'in_progress' && task.assignee === membershipId) ?? [];
}

type MembersProps = {
  client: AppServerClient;
  fleet: Fleet;
  cards: FleetCards;
  tasks?: readonly FleetTask[];
  disabled: boolean;
  name: (membershipId: string) => string;
  join: () => void;
  changeLimit: () => void;
  connect: (member: Member) => void;
  remove: (member: Member) => void;
  inspect: (member: Member) => void;
  openSession: (member: Member) => void;
};

export function FleetMembers({ client, fleet, cards, tasks, disabled, name, join, changeLimit, connect, remove, inspect, openSession }: MembersProps) {
  const tx = useTranslation();
  const { members, edges, max_active_members } = fleet;
  const activities = useMemberActivities(client, members, cards.cards);
  const full = members.length >= max_active_members;
  return <div className={fleetCss.scroll}>
    <div className={fleetCss.toolbar}>
      {full && <p className={`${fleetCss.hint} ms-auto`}>{tx('sidebar:fleet.limitReached')}</p>}
      {full && <Button size="sm" variant="ghost" disabled={disabled} onClick={changeLimit}>{tx('sidebar:fleet.changeLimit')}</Button>}
      <Button className={full ? undefined : 'ms-auto'} disabled={disabled || full} onClick={join}>
        <UserPlusIcon aria-hidden="true"/>{tx('sidebar:fleet.join')}
      </Button>
    </div>
    {cards.error && <p role="alert" className="mb-3 text-destructive-foreground">{cards.error}</p>}
    {!members.length ? <p className="py-10 text-center text-muted-foreground">{tx('sidebar:fleet.noMembers')}</p> : <ul className={fleetCss.cards}>{members.map(member => {
      const card = cards.cards?.get(member.membership_id);
      const outgoing = edges.filter(edge => edge.source === member.membership_id).length;
      const incoming = edges.filter(edge => edge.target === member.membership_id).length;
      const working = inProgress(tasks, member.membership_id).length;
      const effective = card?.effective;
      const title = name(member.membership_id);
      return <li key={member.membership_id} data-member-session={member.session_id} className={fleetCss.card}>
        <div className="flex min-w-0 items-center gap-3">
          <span className={fleetCss.avatar} aria-hidden="true">{initials(title)}</span>
          <button type="button" data-card-open className={`${fleetCss.cardOpen} flex-1`} onClick={() => openSession(member)}>{title}</button>
          <ActivityBadge activity={activities[member.membership_id] ?? { label: '', tone: 'idle' }}/>
        </div>
        {card && (card.claims.duties
          ? <p className={fleetCss.clamp}>{card.claims.duties}</p>
          : <p className={`${fleetCss.clamp} text-muted-foreground`}>{tx('sidebar:fleet.noDuties')}</p>)}
        {card && <div className={fleetCss.tags}>
          {effective ? <>
            <Badge variant={effective.mode === 'full_access' ? 'warning' : 'outline'}>{permissionLabel(tx, effective.mode)}</Badge>
            {effective.model && <Badge variant="outline" className="max-w-full"><span className="truncate">{effective.model}{effective.reasoning_level && ` · ${effective.reasoning_level}`}</span></Badge>}
            {effective.skills.slice(0, 2).map(skill => <Badge key={skill.name} variant="secondary">{skill.name}</Badge>)}
            {effective.skills.length > 2 && <Badge variant="secondary">+{effective.skills.length - 2}</Badge>}
          </> : card.status === 'not_loaded' && <Badge variant="outline">{tx('sidebar:fleet.capabilitiesUnavailable')}</Badge>}
        </div>}
        <div className={fleetCss.cardFoot}>
          {outgoing + incoming ? <span>{tx('sidebar:fleet.flow', { outgoing, incoming })}</span> : <>
            <span className="flex items-center gap-1 text-warning-foreground"><TriangleAlertIcon className="size-3.5" aria-hidden="true"/>{tx('sidebar:fleet.isolated')}</span>
            <Button size="xs" variant="ghost" className={fleetCss.cardRaised} disabled={disabled || members.length < 2} onClick={() => connect(member)}>{tx('sidebar:fleet.add')}</Button>
          </>}
          {working > 0 && <span>{tx('sidebar:fleet.working', { count: working })}</span>}
          <div className={`${fleetCss.cardRaised} ms-auto flex items-center gap-1`}>
            <Button size="sm" variant="ghost" onClick={() => inspect(member)}><IdCardIcon aria-hidden="true"/>{tx('sidebar:fleet.card')}</Button>
            <Button size="sm" variant="ghost" disabled={disabled} onClick={() => remove(member)}><UserMinusIcon aria-hidden="true"/>{tx('sidebar:fleet.removeShort')}</Button>
          </div>
        </div>
      </li>;
    })}</ul>}
  </div>;
}

export function MemberDrawer({ client, fleet, member, tasks, refresh, disabled, name, changed, openSession, openTask, editConnections, remove }: {
  client: AppServerClient; fleet: Fleet; member: Member; tasks?: readonly FleetTask[]; refresh: number; disabled: boolean;
  name: (membershipId: string) => string; changed: () => void; openSession: () => void; openTask: (task: FleetTask) => void;
  editConnections: () => void; remove: () => void;
}) {
  const tx = useTranslation();
  const { fleet_id, edges } = fleet;
  const { membership_id } = member;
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
  const absent = tx('sidebar:fleet.absent');
  const outgoing = edges.filter(edge => edge.source === membership_id).map(edge => name(edge.target));
  const incoming = edges.filter(edge => edge.target === membership_id).map(edge => name(edge.source));
  const working = inProgress(tasks, membership_id);
  const loaded = card && !('error' in card) ? card : undefined;
  return <>
    <DrawerHeader className="pe-12">
      <div className="flex min-w-0 items-center gap-3">
        <span className={fleetCss.avatar} aria-hidden="true">{initials(name(membership_id))}</span>
        <div className="grid min-w-0 justify-items-start gap-1">
          <DrawerTitle className="max-w-full truncate">{name(membership_id)}</DrawerTitle>
          {loaded && <MemberStatus client={client} member={member} card={loaded}/>}
        </div>
      </div>
    </DrawerHeader>
    <DrawerPanel className="grid content-start gap-6">
      {!card ? <Spinner aria-label={tx('sidebar:fleet.card')}/> : 'error' in card ? <p role="alert">{card.error}</p> : <>
        <section className={fleetCss.section} aria-labelledby="fleet-card-effective">
          <h3 id="fleet-card-effective" className={fleetCss.sectionTitle}>{tx('sidebar:fleet.effective')}</h3>
          {!card.effective ? <p className="m-0 text-[13px] text-muted-foreground">{tx('sidebar:fleet.capabilitiesUnloaded')}</p> : <>
            {card.effective.description && <p className="m-0 whitespace-pre-wrap text-[13px]">{card.effective.description}</p>}
            <dl className={fleetCss.facts}>
              <dt>{tx('sidebar:fleet.model')}</dt><dd>{card.effective.model ?? absent}</dd>
              {card.effective.model && <><dt>{tx('sidebar:fleet.reasoning')}</dt><dd>{card.effective.reasoning_level ?? absent}</dd></>}
              <dt>{tx('sidebar:fleet.mode')}</dt><dd>{permissionLabel(tx, card.effective.mode)}</dd>
              {(['skills', 'workflows'] as const).map(field => {
                const entries = card.effective?.[field];
                return [<dt key={`${field}:term`}>{tx(`sidebar:fleet.${field}`)}</dt>, <dd key={field}>
                  {!entries ? tx('sidebar:fleet.unavailable') : !entries.length ? absent : <ul className={fleetCss.capabilityList}>{entries.map(item => <li key={item.name}>
                    <code>{item.name}</code>{item.description && <span className="text-muted-foreground"> · {item.description}</span>}
                  </li>)}</ul>}
                </dd>];
              })}
            </dl>
          </>}
        </section>
        <section className={fleetCss.section} aria-labelledby="fleet-card-connections">
          <div className="flex items-center gap-2">
            <h3 id="fleet-card-connections" className={`${fleetCss.sectionTitle} me-auto`}>{tx('sidebar:fleet.connections')}</h3>
            <Button size="xs" variant="ghost" onClick={editConnections}><PencilIcon aria-hidden="true"/>{tx('sidebar:fleet.edit')}</Button>
          </div>
          <dl className={fleetCss.facts}>
            <dt>{tx('sidebar:fleet.sendsTo')}</dt><dd>{outgoing.join(', ') || absent}</dd>
            <dt>{tx('sidebar:fleet.receivesFrom')}</dt><dd>{incoming.join(', ') || absent}</dd>
          </dl>
        </section>
        {working.length > 0 && <section className={fleetCss.section} aria-labelledby="fleet-card-tasks">
          <h3 id="fleet-card-tasks" className={fleetCss.sectionTitle}>{tx('sidebar:fleet.tasksInProgress')}</h3>
          <ul className={fleetCss.rows}>{working.map(task => <li key={task.task_id}>
            <button type="button" className={`${fleetCss.row} w-full border-0 bg-transparent text-left cursor-pointer`} onClick={() => openTask(task)}>
              <span className="min-w-0 truncate">{task.title}</span>
            </button>
          </li>)}</ul>
        </section>}
        <form className="grid gap-3" aria-labelledby="fleet-card-claims" onSubmit={event => { event.preventDefault(); void save(); }}>
          <h3 id="fleet-card-claims" className={fleetCss.sectionTitle}>{tx('sidebar:fleet.claims')}</h3>
          <label className="grid gap-1">{tx('sidebar:fleet.cardName')}<Input disabled={disabled || busy} value={draft.name ?? (card.name === card.session_id ? '' : card.name)} placeholder={name(membership_id)} onChange={event => edit({ expected_revision: card.revision, ...draft, name: event.target.value })}/></label>
          {(['duties', 'supplemental'] as const).map(field => <label key={field} className="grid gap-1">{tx(`sidebar:fleet.${field}`)}
            <Textarea disabled={disabled || busy} value={draft[field] ?? card.claims[field] ?? ''} onChange={event => edit({ expected_revision: card.revision, ...draft, [field]: event.target.value })}/>
          </label>)}
          <p className={fleetCss.hint}>{tx('sidebar:fleet.claimsHint')}</p>
          {error && <p role="alert" className="m-0 text-destructive-foreground">{error}</p>}
          {Object.keys(draft).length > 0 && <div className="flex flex-wrap gap-2">
            <Button type="submit" disabled={disabled || busy}>{tx('sidebar:fleet.saveCard')}</Button>
            <Button type="button" variant="ghost" disabled={busy} onClick={() => edit({})}>{tx('sidebar:fleet.cancel')}</Button>
          </div>}
        </form>
      </>}
    </DrawerPanel>
    <DrawerFooter>
      <Button variant="outline" disabled={disabled} onClick={remove}><UserMinusIcon aria-hidden="true"/>{tx('sidebar:fleet.remove')}</Button>
      <Button onClick={openSession}>{tx('sidebar:fleet.openSession')}</Button>
    </DrawerFooter>
  </>;
}
