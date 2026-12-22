import { useRef, useState } from 'react';
import { ArchiveIcon, EllipsisIcon, ListTodoIcon, MessagesSquareIcon, NetworkIcon, PlayIcon, PlusIcon, RefreshCwIcon, SearchIcon, SquareIcon, UsersIcon } from 'lucide-react';
import { fleetWrite, pendingCommands, readReceipt } from './fleetWrite';
import type { Fleet, FleetAction, FleetOutcome, SessionSummary } from '../../../protocol/app-server/v104';
import type { SessionSummary as CatalogSession } from '../client/contracts';
import type { AppServerClient } from '../client/app-server';
import { actionError } from '../bindings/action-error';
import { sessionDisplayTitle } from '../bindings/session-title';
import { useTranslation } from '../locale/react';
import { Modal } from '../presentation/primitives/Modal';
import { Menu } from '../presentation/primitives/Menu';
import { StateDot } from '../presentation/primitives/StateDot';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Drawer, DrawerPopup } from '@/components/ui/drawer';
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from '@/components/ui/empty';
import { Input } from '@/components/ui/input';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { Spinner } from '@/components/ui/spinner';
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs';
import { FleetTasks } from './FleetTasks';
import { FleetMembers, MemberDot, MemberDrawer, useFleetCards } from './FleetCard';
import { FleetBoard } from './FleetBoard';
import { FleetConnections } from './FleetConnections';
import { FleetGraph } from './FleetGraph';
import { FleetResources, type FleetWorkspaces } from './FleetResources';
import { fleetCss } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = { currentSession?: string; client: AppServerClient; sessions: readonly CatalogSession[]; openSession: (id: string, conversationId: string) => void; workspaces?: FleetWorkspaces };
type Member = Fleet['members'][number];
type Confirmation = { title: string; target: string; fleet: Fleet; action: FleetAction };
type Tab = 'board' | 'members' | 'tasks' | 'connections';

/** Returning from a member Session restores the Fleet and tab the user left. */
const remembered = new WeakMap<AppServerClient, { fleet?: string; tab: Tab }>();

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
    <div className="grid gap-3">
      <p className={fleetCss.hint}>{tx('sidebar:fleet.joinHint')}</p>
      <Input aria-label={tx('sidebar:fleet.search')} placeholder={tx('sidebar:fleet.search')} value={query} onChange={event => { page(0); search(event.target.value); }}/>
      {!result ? <Spinner aria-label={tx('sidebar:fleet.search')}/> : 'error' in result ? <p role="alert">{result.error}</p> : <>
        <ul className="m-0 grid max-h-80 list-none gap-0.5 overflow-y-auto p-0">{available && available.map(session =>
          <li key={session.id} className={fleetCss.row}>
            <div className="min-w-0 flex-1">
              <div className="truncate">{sessionDisplayTitle(tx, session)}</div>
              <code className="block truncate text-xs text-muted-foreground">{session.id}</code>
            </div>
            <Button size="sm" variant="outline" onClick={() => join(session)}>{tx('sidebar:fleet.join')}</Button>
          </li>)}</ul>
        {available && !available.length && <p className={fleetCss.hint}>{tx('sidebar:fleet.none')}</p>}
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="outline" disabled={!offset} onClick={() => page(Math.max(0, offset - 32))}>{tx('sidebar:fleet.previous')}</Button>
          <Button size="sm" variant="outline" disabled={result.next_offset == null} onClick={() => page(result.next_offset!)}>{tx('sidebar:fleet.next')}</Button>
        </div>
      </>}
    </div>
  </Modal>;
}

function Capacity({ used, limit }: { used: number; limit: number }) {
  const tx = useTranslation();
  return <span className="flex items-center gap-2" title={tx('sidebar:fleet.capacity', { count: used, limit })}>
    {limit <= 12 && <span className={fleetCss.meter} aria-hidden="true">
      {Array.from({ length: limit }, (_, index) => <span key={index} className={fleetCss.segment} data-used={index < used ? '' : undefined}/>)}
    </span>}
    <span className="sr-only">{tx('sidebar:fleet.capacity', { count: used, limit })}</span>
    <span className="font-mono tabular-nums text-foreground" aria-hidden="true">{used} / {limit}</span>
  </span>;
}

async function readRoster(client: AppServerClient, signal: AbortSignal) {
  const fleets: Fleet[] = [];
  let after: string | null = null;
  do {
    const page: { fleets: Fleet[]; next?: string | null } = await client.request({ method: 'fleet/list', params: { after } }, 'fleets', undefined, () => !signal.aborted, signal);
    for (const team of page.fleets) {
      const last = fleets.at(-1);
      if (last?.fleet_id === team.fleet_id) {
        last.members.push(...team.members);
        last.edges.push(...team.edges);
      } else fleets.push({ ...team, members: [...team.members], edges: [...team.edges] });
    }
    after = page.next ?? null;
  } while (after);
  return fleets;
}

export function FleetPage({ client, sessions, openSession, currentSession, workspaces }: Props) {
  const tx = useTranslation();
  const memory = remembered.get(client);
  const [query, search] = useState('');
  const [refresh, reload] = useState(0);
  const [busy, saving] = useState(false);
  const [error, fail] = useState('');
  const [confirmation, confirm] = useState<Confirmation>();
  const [outcomes, report] = useState<Record<string, FleetOutcome['interruptions']>>({});
  const [adding, pick] = useState<string>();
  const [creating, create] = useState(false);
  const [limiting, limit] = useState(false);
  const [menu, setMenu] = useState(false);
  const [picked, select] = useState(memory?.fleet);
  const [retained, showRetained] = useState(false);
  const [tab, setTab] = useState<Tab>(memory?.tab ?? 'board');
  // React Flow needs a visible viewport for the initial fit. Keep its viewport after that.
  const [canvasFleet, showCanvas] = useState<string>();
  const [inspecting, inspect] = useState<string>();
  const invoker = useRef<HTMLElement | null>(null);
  const result = useReadSnapshot<{ fleets: Fleet[]; revision: number } | { error: string }>((signal, publish) => {
    void readRoster(client, signal)
      .then(fleets => publish({ fleets, revision: refresh }), cause => publish({ error: actionError(cause) }));
  }, [client], true, String(refresh));
  const fleets = result && 'fleets' in result ? result.fleets : undefined;
  const visible = fleets?.filter(team => team.name.toLowerCase().includes(query.trim().toLowerCase()));
  const current = fleets?.find(team => team.members.some(member => member.session_id === currentSession));
  if (current) visible?.sort((a, b) => Number(b === current) - Number(a === current));
  const fleet = fleets?.find(team => team.fleet_id === picked) ?? current ?? visible?.[0];
  const loading = !result || ('revision' in result && result.revision !== refresh);
  const unavailable = busy || !!error || !fleets || loading;
  const cards = useFleetCards(client, fleet ?? { fleet_id: '', name: '', revision: '', closing: true, max_active_members: 0, members: [], edges: [] }, refresh);
  const remember = (next: { fleet?: string; tab?: Tab }) => remembered.set(client, { fleet: fleet?.fleet_id, tab, ...next });
  const label = (id: string) => sessionDisplayTitle(tx, sessions.find(row => row.id === id) ?? { id });
  const name = (membershipId: string) => {
    const member = fleet?.members.find(row => row.membership_id === membershipId);
    const card = cards.cards?.get(membershipId);
    if (card && card.name !== card.session_id) return card.name;
    return member ? label(member.session_id) : membershipId;
  };
  const enter = (member: Member) => { remember({}); openSession(member.session_id, member.conversation_id); };
  async function send(action: FleetAction) {
    if (unavailable) return false;
    confirm(undefined);
    pick(undefined);
    saving(true);
    try {
      const { outcome } = await fleetWrite(client, action, command_id =>
        client.request({ method: 'fleet/command', params: { command: { command_id, action } } }, 'fleet_command'), action);
      if (action.kind === 'create') { showRetained(false); create(false); search(''); select(outcome.fleet_id); }
      if (action.kind === 'set_limit') limit(false);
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
  const removal = (team: Fleet, member: Member) => confirm({ fleet: team, title: tx('sidebar:fleet.remove'), target: [team.name, name(member.membership_id), member.session_id].join(' · '),
    action: { kind: 'remove', fleet_id: team.fleet_id, expected_revision: team.revision, membership_id: member.membership_id } });
  const disabled = unavailable || !fleet || fleet.closing;
  const interruptions = fleet && outcomes[fleet.fleet_id];
  const showMember = (member: Member) => {
    invoker.current = document.activeElement as HTMLElement | null;
    inspect(member.membership_id);
  };
  const panel = (value: Tab) => tab === value ? fleetCss.panel : 'hidden!';
  const inspected = fleet?.members.find(member => member.membership_id === inspecting);
  const status = (team: Fleet) => team.closing ? tx('sidebar:fleet.closing') : team.run_id ? tx('sidebar:fleet.running') : tx('sidebar:fleet.stopped');
  return <section className={`flex-1 ${fleetCss.page}`} aria-label={tx('sidebar:navigation.fleets')}>
    <nav className={fleetCss.pane} aria-label={tx('sidebar:fleet.navigation')}>
      <div className={fleetCss.paneHead}>
        <h1 className={fleetCss.paneTitle}>{tx('sidebar:navigation.fleets')}</h1>
        <Button size="icon-sm" variant="ghost" aria-label={tx('resources:refresh')} title={tx('resources:refresh')} disabled={busy}
          onClick={() => { fail(''); reload(value => value + 1); }}><RefreshCwIcon aria-hidden="true"/></Button>
        <Button size="sm" variant="outline" disabled={unavailable} onClick={() => create(true)}><PlusIcon aria-hidden="true"/>{tx('sidebar:fleet.newFleet')}</Button>
      </div>
      <div className="flex-none px-3 pb-2">
        <InputGroup className="w-full">
          <InputGroupAddon align="inline-start"><SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true"/></InputGroupAddon>
          <InputGroupInput type="search" size="sm" aria-label={tx('resources:search', { p0: tx('sidebar:navigation.fleets') })}
            placeholder={tx('resources:search', { p0: tx('sidebar:navigation.fleets') })} value={query} onChange={event => search(event.target.value)}/>
        </InputGroup>
      </div>
      <div className={fleetCss.paneScroll}>
        {loading && !fleets && <Spinner className="mx-auto my-4" aria-label={tx('sidebar:fleet.loading')}/>}
        <ul className={fleetCss.paneList}>{visible?.map(team => {
          const selected = team === fleet;
          return <li key={team.fleet_id}>
            <button type="button" className={fleetCss.paneRow} aria-current={selected && !retained} aria-label={`${team.name} · ${status(team)}`}
              onClick={() => { showRetained(false); select(team.fleet_id); remembered.set(client, { fleet: team.fleet_id, tab }); }}>
              <StateDot state={team.closing ? 'warning' : team.run_id ? 'done' : 'idle'} size={8}/>
              <span className="min-w-0 truncate">{team.name}</span>
              <span className={fleetCss.count} aria-hidden="true">{team.members.length}/{team.max_active_members}</span>
            </button>
            {selected && team.members.length > 0 && <ul className={fleetCss.paneList} aria-label={tx('sidebar:fleet.membersOf', { name: team.name })}>
              {team.members.map(member => <li key={member.membership_id}>
                <button type="button" className={fleetCss.paneMember} onClick={() => enter(member)}>
                  <MemberDot client={client} member={member} card={cards.cards?.get(member.membership_id)}/>
                  <span className="min-w-0 truncate">{name(member.membership_id)}</span>
                </button>
              </li>)}
            </ul>}
          </li>;
        })}</ul>
      </div>
      <div className="flex-none border-t border-border p-2">
        <button type="button" className={fleetCss.paneRow} aria-current={retained} onClick={() => showRetained(true)}>
          <ArchiveIcon className="size-4 text-muted-foreground" aria-hidden="true"/>
          <span className="min-w-0 truncate">{tx('sidebar:fleet.resources.open')}</span>
        </button>
      </div>
    </nav>
    {retained ? <div className={fleetCss.main}><FleetResources client={client} fleets={fleets} workspaces={workspaces}/></div> : <div className={fleetCss.main}>
      {fleet ? <header className={fleetCss.header}>
        <div className={fleetCss.heading}>
          <div className={fleetCss.titleRow}>
            <h2 className={fleetCss.title}>{fleet.name}</h2>
            <Badge variant={fleet.closing ? 'warning' : fleet.run_id ? 'success' : 'secondary'}>{status(fleet)}</Badge>
          </div>
          <div className={fleetCss.meta}>
            {fleet.run_id && <span>{tx('sidebar:fleet.run')} <code>{fleet.run_id}</code></span>}
            <Capacity used={fleet.members.length} limit={fleet.max_active_members}/>
          </div>
        </div>
        <div className={fleetCss.actions}>
          {fleet.run_id ? [false, true].map(interrupt => {
            const title = interrupt ? tx('sidebar:fleet.stopAll') : tx('sidebar:fleet.stop');
            return <Button key={title} variant="outline" disabled={disabled} onClick={() => confirm({ fleet, title, target: [fleet.name, fleet.run_id].join(' · '),
              action: { kind: 'stop', fleet_id: fleet.fleet_id, expected_revision: fleet.revision, interrupt } })}>{!interrupt && <SquareIcon aria-hidden="true"/>}{title}</Button>;
          }) : <Button disabled={disabled} onClick={() => void send({ kind: 'start', fleet_id: fleet.fleet_id, expected_revision: fleet.revision })}><PlayIcon aria-hidden="true"/>{tx('sidebar:fleet.start')}</Button>}
          <Menu open={menu} onClose={() => setMenu(false)} align="end" dense autoFocus
            anchor={<Button variant="ghost" size="icon" aria-label={tx('sidebar:fleet.actions')} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(value => !value)}><EllipsisIcon aria-hidden="true"/></Button>}
            items={[{ id: 'limit', label: tx('sidebar:fleet.limit'), disabled }, { type: 'separator', id: 'separator' }, { id: 'disband', label: tx('sidebar:fleet.disband'), danger: true, disabled }]}
            onSelect={id => {
              setMenu(false);
              if (id === 'limit') limit(true);
              else confirm({ fleet, title: tx('sidebar:fleet.disband'), target: [fleet.name, fleet.fleet_id].join(' · '), action: { kind: 'disband', fleet_id: fleet.fleet_id, expected_revision: fleet.revision } });
            }}/>
        </div>
      </header> : <div className="flex flex-1 items-center justify-center p-6">
        {loading ? <Spinner aria-label={tx('sidebar:fleet.loading')}/> : <Empty className="max-w-lg">
          <EmptyHeader>
            <EmptyMedia variant="icon"><NetworkIcon aria-hidden="true"/></EmptyMedia>
            <EmptyTitle>{tx('sidebar:fleet.empty')}</EmptyTitle>
            <EmptyDescription>{tx('sidebar:fleet.emptyHint')}</EmptyDescription>
          </EmptyHeader>
        </Empty>}
      </div>}
      <div className={fleetCss.notices}>
        {result && 'error' in result && <Alert variant="error"><AlertDescription>{result.error}</AlertDescription></Alert>}
        {busy && <p role="status" className={fleetCss.hint}>{tx('sidebar:fleet.saving')}</p>}
        {error && <Alert variant="error"><AlertDescription>{error} {tx('sidebar:fleet.review')}</AlertDescription></Alert>}
        {!busy && pendingCommands(client).map(command => <Button key={command.command_id} size="sm" variant="outline" onClick={async () => {
          saving(true);
          try {
            const outcome = await readReceipt(client, command);
            if (!outcome) { fail(tx('sidebar:fleet.noReceipt')); return; }
            fail('');
            select(outcome.fleet_id);
            if (command.action.kind === 'stop' && command.action.interrupt) {
              report(previous => ({ ...previous, [outcome.fleet_id]: outcome.interruptions }));
            }
            reload(value => value + 1);
          } catch (cause) { fail(actionError(cause)); }
          finally { saving(false); }
        }}>{tx('sidebar:fleet.receipt')} · {command.action.kind} · {command.command_id}</Button>)}
        {fleet && !fleet.run_id && interruptions && <Alert variant="info" role="status">
          <AlertTitle>{tx('sidebar:fleet.results')} ({interruptions.length})</AlertTitle>
          <AlertDescription>
            <ul className="m-0 grid list-none gap-1 p-0">{interruptions.map(({ membership_id, attempt_id, status }) => <li key={membership_id} className="flex flex-wrap items-center gap-2">
              <span>{name(membership_id)}</span>
              {attempt_id && <code className="text-xs">{attempt_id}</code>}
              <Badge variant={status === 'failed' || status === 'unknown' ? 'warning' : 'secondary'}>{tx(`sidebar:fleet.${status}`)}</Badge>
            </li>)}</ul>
          </AlertDescription>
        </Alert>}
      </div>
      {fleet && <Tabs key={fleet.fleet_id} value={tab} onValueChange={value => { if (value === 'connections') showCanvas(fleet.fleet_id); setTab(value as Tab); remember({ tab: value as Tab }); }} className="flex min-h-0 flex-1 flex-col gap-0">
        <div className={fleetCss.tabsBar}>
          <TabsList variant="underline" aria-label={fleet.name}>
            <TabsTab value="board"><MessagesSquareIcon aria-hidden="true"/>{tx('sidebar:fleet.board')}</TabsTab>
            <TabsTab value="members"><UsersIcon aria-hidden="true"/>{tx('sidebar:fleet.members')}<Badge variant="secondary" size="sm" aria-hidden="true">{fleet.members.length}</Badge></TabsTab>
            <TabsTab value="tasks"><ListTodoIcon aria-hidden="true"/>{tx('sidebar:fleet.tasks')}</TabsTab>
            <TabsTab value="connections"><NetworkIcon aria-hidden="true"/>{tx('sidebar:fleet.connections')}</TabsTab>
          </TabsList>
        </div>
        <TabsPanel keepMounted value="board" className={panel('board')}>
          <FleetBoard client={client} fleet={fleet} refresh={refresh} disabled={disabled} active={tab === 'board'} name={name} send={send}/>
        </TabsPanel>
        <TabsPanel keepMounted value="members" className={panel('members')}>
          <FleetMembers client={client} fleet={fleet} cards={cards} disabled={disabled} name={name} join={() => pick(fleet.fleet_id)}
            remove={member => removal(fleet, member)} openSession={enter}
            inspect={showMember}/>
        </TabsPanel>
        <TabsPanel keepMounted value="tasks" className={panel('tasks')}>
          <FleetTasks client={client} fleet={fleet} refresh={refresh} disabled={disabled} active={tab === 'tasks'} name={name}/>
        </TabsPanel>
        <TabsPanel keepMounted={canvasFleet === fleet.fleet_id} value="connections" className={panel('connections')}>
          {fleet.members.length ? <FleetGraph client={client} cards={cards} fleet={fleet} name={name}
            selected={inspected?.membership_id} inspect={showMember} openSession={enter}/>
            : <p className="m-auto text-muted-foreground">{tx('sidebar:fleet.noMembers')}</p>}
        </TabsPanel>
      </Tabs>}
    </div>}
    {fleet && <Drawer open={!!inspected} onOpenChange={open => { if (!open) inspect(undefined); }}>
      <DrawerPopup className="p-0" showCloseButton closeLabel={tx('sidebar:fleet.close')} finalFocus={() => invoker.current ?? false}>
        {inspected && <MemberDrawer key={inspected.membership_id} client={client} fleet={fleet} member={inspected} refresh={refresh} disabled={disabled} name={name}
          connections={tab === 'connections' ? <FleetConnections source={inspected.membership_id} fleet={fleet} disabled={disabled} name={name} change={action => {
            if (action.enabled) void send(action);
            else {
              inspect(undefined);
              confirm({ fleet, title: tx('sidebar:fleet.drop'), target: [fleet.name, name(action.source), name(action.target)].join(' · '), action });
            }
          }}/> : undefined}
          changed={() => reload(value => value + 1)} openSession={() => enter(inspected)}
          remove={() => { inspect(undefined); removal(fleet, inspected); }}/>}
      </DrawerPopup>
    </Drawer>}
    {creating && <Modal open title={tx('sidebar:fleet.newFleet')} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => create(false)}>
      <form className="grid gap-3" onSubmit={event => {
        event.preventDefault();
        const data = new FormData(event.currentTarget);
        void send({ kind: 'create', name: String(data.get('name')).trim(), max_active_members: Number(data.get('limit')) });
      }}>
        <label className="grid gap-1">{tx('sidebar:fleet.name')}<Input name="name" required data-modal-autofocus disabled={busy}/></label>
        <label className="grid gap-1">{tx('sidebar:fleet.limit')}<Input type="number" max={4294967295} required name="limit" min={1} defaultValue={4} disabled={busy}/></label>
        <p className={fleetCss.hint}>{tx('sidebar:fleet.createHint')}</p>
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" onClick={() => create(false)}>{tx('sidebar:fleet.cancel')}</Button>
          <Button type="submit" disabled={unavailable}>{tx('sidebar:fleet.create')}</Button>
        </div>
      </form>
    </Modal>}
    {limiting && fleet && <Modal open title={tx('sidebar:fleet.limit')} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => limit(false)}>
      <form className="grid gap-3" onSubmit={event => {
        event.preventDefault();
        void send({ kind: 'set_limit', expected_revision: fleet.revision, fleet_id: fleet.fleet_id, max_active_members: Number(new FormData(event.currentTarget).get('limit')) });
      }}>
        <label className="grid gap-1">{tx('sidebar:fleet.limit')}<Input key={fleet.max_active_members} data-modal-autofocus disabled={disabled} type="number" max={4294967295} min={Math.max(1, fleet.members.length)} name="limit" required defaultValue={fleet.max_active_members}/></label>
        <p className={fleetCss.hint}>{tx('sidebar:fleet.limitHint')}</p>
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" onClick={() => limit(false)}>{tx('sidebar:fleet.cancel')}</Button>
          <Button type="submit" disabled={disabled}>{tx('sidebar:fleet.save')}</Button>
        </div>
      </form>
    </Modal>}
    {adding && fleets && <SessionPicker client={client} fleets={fleets} close={() => pick(undefined)} join={session => void send({ kind: 'join', fleet_id: adding, session_id: session.id, conversation_id: session.thread_id })}/>}
    {confirmation && <Modal open title={confirmation.title} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => confirm(undefined)}
      footer={<><Button variant="outline" onClick={() => confirm(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
        <Button variant="destructive" onClick={() => void send(confirmation.action)}>{confirmation.title}</Button></>}>
      <p className="wrap-anywhere">{confirmation.target}</p><ConnectivityPreview {...confirmation}/>
    </Modal>}
  </section>;
}
