import { useRef, useState } from 'react';
import { ArchiveIcon, CheckIcon, CircleAlertIcon, EllipsisIcon, ListTodoIcon, MessagesSquareIcon, NetworkIcon, PlayIcon, PlusIcon, RefreshCwIcon, SearchIcon, Share2Icon, SquareIcon, TriangleAlertIcon, UsersIcon } from 'lucide-react';
import { fleetWrite, pendingCommands, readReceipt } from './fleetWrite';
import type { Fleet, FleetAction, FleetOutcome, FleetTask, SessionSummary } from '../../../protocol/app-server/v104';
import type { SessionSummary as CatalogSession } from '../client/contracts';
import type { AppServerClient } from '../client/app-server';
import { actionError } from '../bindings/action-error';
import { sessionDisplayTitle } from '../bindings/session-title';
import { useTranslation } from '../locale/react';
import { Modal } from '../presentation/primitives/Modal';
import { Menu } from '../presentation/primitives/Menu';
import { StateDot } from '../presentation/primitives/StateDot';
import { Switch } from '../presentation/primitives/Switch';
import { Toast } from '../presentation/primitives/Toast';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Drawer, DrawerPopup } from '@/components/ui/drawer';
import { Empty, EmptyContent, EmptyHeader, EmptyMedia, EmptyTitle } from '@/components/ui/empty';
import { Input } from '@/components/ui/input';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { Spinner } from '@/components/ui/spinner';
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs';
import { FleetTasks, openTask, useFleetTasks, type TaskSelection } from './FleetTasks';
import { ActivityBadge, FleetMembers, inProgress, MemberDrawer, useFleetCards, useMemberActivities, type Activity } from './FleetCard';
import { FleetBoard } from './FleetBoard';
import { deliveryGroups, FleetGraph, type EdgeKey } from './FleetGraph';
import { FleetResources, type FleetWorkspaces } from './FleetResources';
import { fleetCss } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = { currentSession?: string; client: AppServerClient; sessions: readonly CatalogSession[]; openSession: (id: string, conversationId: string) => void; workspaces?: FleetWorkspaces };
type Member = Fleet['members'][number];
type Tab = 'board' | 'members' | 'tasks' | 'connections';
type Dialog =
  | { kind: 'create' | 'limit' | 'join' | 'stop' | 'disband' }
  | { kind: 'remove'; member: Member }
  | { kind: 'split'; edges: readonly EdgeKey[] };
type Notice = { key: number; text: string; undo?: () => void };

/** Returning from a member Session restores the Fleet and tab the user left. */
const remembered = new WeakMap<AppServerClient, { fleet?: string; tab: Tab }>();
const idle: Activity = { label: '', tone: 'idle' };
const placeholder: Fleet = { fleet_id: '', name: '', revision: '', closing: true, max_active_members: 0, members: [], edges: [] };

function Capacity({ used, limit }: { used: number; limit: number }) {
  const tx = useTranslation();
  return <span className="flex items-center gap-2">
    {limit <= 12 && <span className={fleetCss.meter} aria-hidden="true">
      {Array.from({ length: limit }, (_, index) => <span key={index} className={fleetCss.segment} data-used={index < used ? '' : undefined}/>)}
    </span>}
    <span>{tx('sidebar:fleet.capacity', { count: used, limit })}</span>
  </span>;
}

function SessionPicker({ client, fleets, fleet, close, join }: Pick<Props, 'client'> & {
  fleets: Fleet[]; fleet: Fleet; close: () => void; join: (session: SessionSummary) => void;
}) {
  const tx = useTranslation();
  const [query, search] = useState('');
  const [offset, page] = useState(0);
  const result = useReadSnapshot<{ sessions: SessionSummary[]; next_offset?: number | null } | { error: string }>((signal, publish) => {
    void client.request({ method: 'session/list', params: { offset, limit: 32, query } }, 'sessions', undefined, () => !signal.aborted, signal)
      .then(publish, error => publish({ error: actionError(error) }));
  }, [client, query, offset]);
  const owner = new Map(fleets.flatMap(team => team.members.map(member => [member.session_id, team] as const)));
  const left = fleet.max_active_members - fleet.members.length;
  return <Modal open title={tx('sidebar:fleet.join')} description={tx('sidebar:fleet.slotsLeft', { count: left })} closeLabel={tx('sidebar:fleet.cancel')} onClose={close}>
    <div className="grid gap-3">
      <Input aria-label={tx('sidebar:fleet.search')} placeholder={tx('sidebar:fleet.search')} value={query} data-modal-autofocus onChange={event => { page(0); search(event.target.value); }}/>
      {!result ? <Spinner aria-label={tx('sidebar:fleet.search')}/> : 'error' in result ? <p role="alert">{result.error}</p> : <>
        <ul className="m-0 grid max-h-80 list-none gap-0.5 overflow-y-auto p-0">{result.sessions.map(session => {
          const team = owner.get(session.id);
          return <li key={session.id} className={fleetCss.row}>
            <div className="min-w-0 flex-1">
              <div className="truncate">{sessionDisplayTitle(tx, session)}</div>
              {team && <div className="truncate text-xs text-muted-foreground">{team === fleet ? tx('sidebar:fleet.alreadyMember') : tx('sidebar:fleet.inFleet', { name: team.name })}</div>}
            </div>
            <Button size="sm" variant="outline" disabled={!!team || left <= 0} onClick={() => join(session)}>{tx('sidebar:fleet.addShort')}</Button>
          </li>;
        })}</ul>
        {!result.sessions.length && <p className={fleetCss.hint}>{tx('sidebar:fleet.none')}</p>}
        {(offset > 0 || result.next_offset != null) && <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="outline" disabled={!offset} onClick={() => page(Math.max(0, offset - 32))}>{tx('sidebar:fleet.previous')}</Button>
          <Button size="sm" variant="outline" disabled={result.next_offset == null} onClick={() => page(result.next_offset!)}>{tx('sidebar:fleet.next')}</Button>
        </div>}
      </>}
    </div>
  </Modal>;
}

/** Connections and groups a removal or disconnection would change, by member name. */
function Impact({ fleet, removed, leaving, tasks, name }: { fleet: Fleet; removed: readonly EdgeKey[]; leaving?: string; tasks?: readonly FleetTask[]; name: (id: string) => string }) {
  const tx = useTranslation();
  const ids = fleet.members.map(member => member.membership_id).filter(id => id !== leaving);
  const same = (a: EdgeKey) => (b: EdgeKey) => a.source === b.source && a.target === b.target;
  const kept = fleet.edges.filter(edge => !removed.some(same(edge)) && edge.source !== leaving && edge.target !== leaving);
  const whole = deliveryGroups(fleet.members.map(member => member.membership_id), fleet.edges);
  const before = whole.map(group => group.filter(id => id !== leaving)).filter(group => group.length > 0);
  const after = deliveryGroups(ids, kept);
  const lone = after.filter(group => group.length === 1 && !whole.some(old => old.length === 1 && old[0] === group[0])).map(group => group[0]!);
  const released = leaving ? inProgress(tasks, leaving).length : 0;
  return <div className="grid gap-3 text-[13px] wrap-anywhere">
    {removed.length > 0 && <div className="grid gap-1">
      <p className="m-0 font-medium">{tx('sidebar:fleet.removedEdges')}</p>
      <ul className="m-0 grid gap-0.5 ps-5">{removed.map(({ source, target }) => <li key={`${source}>${target}`}>{name(source)} → {name(target)}</li>)}</ul>
    </div>}
    {released > 0 && <p className="m-0">{tx('sidebar:fleet.released', { count: released })}</p>}
    {lone.length > 0 && <p className="m-0 text-warning-foreground">{tx('sidebar:fleet.newlyDisconnected', { names: lone.map(name).join(', ') })}</p>}
    {after.length > before.length && <div className="grid gap-1">
      <p className="m-0 font-medium">{tx('sidebar:fleet.groups', { count: after.length })}</p>
      <ul className="m-0 grid gap-0.5 ps-5">{after.map(group => <li key={group[0]}>{group.map(name).join(', ')}</li>)}</ul>
    </div>}
  </div>;
}

async function readRoster(client: AppServerClient, signal?: AbortSignal) {
  const fleets: Fleet[] = [];
  let after: string | null = null;
  do {
    const page: { fleets: Fleet[]; next?: string | null } = await client.request({ method: 'fleet/list', params: { after } }, 'fleets', undefined, () => !signal?.aborted, signal);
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
  const [dialog, show] = useState<Dialog>();
  const [interrupt, setInterrupt] = useState(false);
  const [outcomes, report] = useState<Record<string, FleetOutcome['interruptions']>>({});
  const [menu, setMenu] = useState(false);
  const [picked, select] = useState(memory?.fleet);
  const [retained, showRetained] = useState(false);
  const [tab, setTab] = useState<Tab>(memory?.tab ?? 'board');
  // React Flow needs a visible viewport for the initial fit. Keep its viewport after that.
  const [canvasFleet, showCanvas] = useState<string>();
  const [node, setNode] = useState<string>();
  const [inspecting, inspect] = useState<string>();
  const [task, chooseTask] = useState<TaskSelection>();
  const [taskVersion, reloadTasks] = useState(0);
  const [prefill, setPrefill] = useState<{ key: number; fleet: string; run?: string | null; body: string; recipient?: string }>();
  const [notice, setNotice] = useState<Notice>();
  const invoker = useRef<HTMLElement | null>(null);
  const result = useReadSnapshot<{ fleets: Fleet[]; revision: number } | { error: string }>((signal, publish) => {
    void readRoster(client, signal)
      .then(fleets => publish({ fleets, revision: refresh }), cause => publish({ error: actionError(cause) }));
  }, [client], true, String(refresh));
  const fleets = result && 'fleets' in result ? result.fleets : undefined;
  const visible = fleets?.filter(team => team.name.toLowerCase().includes(query.trim().toLowerCase()));
  const current = fleets?.find(team => team.members.some(member => member.session_id === currentSession));
  const fleet = fleets?.find(team => team.fleet_id === picked) ?? current ?? visible?.[0];
  const loading = !result || ('revision' in result && result.revision !== refresh);
  const unavailable = busy || !fleets || loading;
  const cards = useFleetCards(client, fleet ?? placeholder, refresh);
  const tasks = useFleetTasks(client, fleet ?? placeholder, `${refresh}:${taskVersion}`);
  const everyone = fleets?.flatMap(team => team.members) ?? [];
  const activities = useMemberActivities(client, everyone, cards.cards);
  const activity = (id: string) => activities[id] ?? idle;
  const needs = (team: Fleet) => team.members.filter(member => activity(member.membership_id).need);
  const remember = (next: { fleet?: string; tab?: Tab }) => remembered.set(client, { fleet: fleet?.fleet_id, tab, ...next });
  const label = (id: string) => sessionDisplayTitle(tx, sessions.find(row => row.id === id) ?? { id });
  const name = (membershipId: string) => {
    const member = fleet?.members.find(row => row.membership_id === membershipId);
    const card = cards.cards?.get(membershipId);
    if (card && card.name !== card.session_id) return card.name;
    return member ? label(member.session_id) : tx('sidebar:fleet.formerMember');
  };
  const enter = (member: Member) => { remember({}); openSession(member.session_id, member.conversation_id); };
  const changeTab = (value: Tab) => {
    if (value === 'connections' && fleet) showCanvas(fleet.fleet_id);
    if (value === 'tasks' && value !== tab) reloadTasks(version => version + 1);
    setTab(value);
    remember({ tab: value });
  };
  async function command(action: FleetAction) {
    return (await fleetWrite(client, action, command_id =>
      client.request({ method: 'fleet/command', params: { command: { command_id, action } } }, 'fleet_command'), action)).outcome;
  }
  async function send(action: FleetAction) {
    if (unavailable) return false;
    show(undefined);
    saving(true);
    fail('');
    try {
      const outcome = await command(action);
      if (action.kind === 'create') { showRetained(false); search(''); select(outcome.fleet_id); }
      if (action.kind === 'post') setPrefill(undefined);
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
  /** Each connection is its own command against the latest revision; a failure stops the rest. */
  async function applyEdges(team: Fleet, edges: readonly EdgeKey[], enabled: boolean, undoable = true) {
    if (unavailable || !edges.length) return;
    show(undefined);
    saving(true);
    fail('');
    let done = 0;
    try {
      for (const { source, target } of edges) {
        const latest = done ? (await readRoster(client)).find(row => row.fleet_id === team.fleet_id) : team;
        if (!latest) break;
        await command({ kind: 'set_edge', fleet_id: team.fleet_id, source, target, enabled, expected_revision: latest.revision });
        done++;
      }
    } catch (cause) {
      fail(actionError(cause));
    } finally {
      saving(false);
      reload(value => value + 1);
    }
    if (!done) return;
    const applied = edges.slice(0, done);
    const text = applied.length > 1 ? tx(enabled ? 'sidebar:fleet.connectedMany' : 'sidebar:fleet.disconnectedMany', { count: applied.length })
      : tx(enabled ? 'sidebar:fleet.connectedPair' : 'sidebar:fleet.disconnectedPair', { source: name(applied[0]!.source), target: name(applied[0]!.target) });
    setNotice({ key: Date.now(), text, undo: undoable ? () => {
      setNotice(undefined);
      void readRoster(client).then(roster => {
        const latest = roster.find(row => row.fleet_id === team.fleet_id);
        if (latest) void applyEdges(latest, applied, !enabled, false);
      }, cause => fail(actionError(cause)));
    } : undefined });
  }
  function setEdges(edges: readonly EdgeKey[], enabled: boolean) {
    if (!fleet) return;
    if (!enabled) {
      const ids = fleet.members.map(member => member.membership_id);
      const kept = fleet.edges.filter(edge => !edges.some(row => row.source === edge.source && row.target === edge.target));
      if (deliveryGroups(ids, kept).length > deliveryGroups(ids, fleet.edges).length) { show({ kind: 'split', edges }); return; }
    }
    void applyEdges(fleet, edges, enabled);
  }
  async function checkReceipt(item: ReturnType<typeof pendingCommands>[number]) {
    saving(true);
    try {
      const outcome = await readReceipt(client, item);
      if (!outcome) { fail(tx('sidebar:fleet.noReceipt')); return; }
      fail('');
      select(outcome.fleet_id);
      if (item.action.kind === 'stop' && item.action.interrupt) report(previous => ({ ...previous, [outcome.fleet_id]: outcome.interruptions }));
      reload(value => value + 1);
    } catch (cause) { fail(actionError(cause)); }
    finally { saving(false); }
  }
  const openTaskDrawer = (selection: TaskSelection) => {
    invoker.current = document.activeElement as HTMLElement | null;
    inspect(undefined);
    changeTab('tasks');
    chooseTask(selection);
  };
  const editConnections = (member: Member) => { inspect(undefined); setNode(member.membership_id); changeTab('connections'); };
  const disabled = unavailable || !fleet || fleet.closing;
  const interruptions = fleet && outcomes[fleet.fleet_id];
  const showMember = (member: Member) => {
    invoker.current = document.activeElement as HTMLElement | null;
    inspect(member.membership_id);
  };
  const panel = (value: Tab) => tab === value ? fleetCss.panel : 'hidden!';
  const inspected = fleet?.members.find(member => member.membership_id === inspecting);
  const status = (team: Fleet) => team.closing ? tx('sidebar:fleet.closing') : team.run_id ? tx('sidebar:fleet.running') : tx('sidebar:fleet.stopped');
  const waiting = fleet ? needs(fleet) : [];
  const openTasks = tasks.tasks?.filter(openTask).length;
  const receipts = busy ? [] : pendingCommands(client);
  const setup = fleet && !fleet.run_id && !fleet.closing && (fleet.members.length < 2 || !fleet.edges.length);
  const groups = (running: boolean) => visible?.filter(team => !!(team.run_id || team.closing) === running) ?? [];
  return <section className={`flex-1 ${fleetCss.page}`} aria-label={tx('sidebar:navigation.fleets')}>
    <nav className={fleetCss.pane} aria-label={tx('sidebar:fleet.navigation')}>
      <div className={fleetCss.paneHead}>
        <h1 className={fleetCss.paneTitle}>{tx('sidebar:navigation.fleets')}</h1>
        <Button size="icon-sm" variant="ghost" aria-label={tx('resources:refresh')} title={tx('resources:refresh')} disabled={busy}
          onClick={() => { fail(''); reload(value => value + 1); }}><RefreshCwIcon aria-hidden="true"/></Button>
        <Button size="sm" variant="outline" disabled={unavailable} onClick={() => show({ kind: 'create' })}><PlusIcon aria-hidden="true"/>{tx('sidebar:fleet.newFleet')}</Button>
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
        {fleets && !visible?.length && <p className={`${fleetCss.hint} px-2 py-3`}>{tx(fleets.length ? 'sidebar:fleet.empty' : 'sidebar:fleet.noFleets')}</p>}
        {([true, false] as const).map(running => groups(running).length > 0 && <div key={String(running)} className="mt-2 first:mt-0">
          <h2 className={fleetCss.paneGroup}>{running ? tx('sidebar:fleet.running') : tx('sidebar:fleet.stopped')}</h2>
          <ul className={fleetCss.paneList}>{groups(running).map(team => {
            const selected = team === fleet;
            const waitingCount = needs(team).length;
            const description = [team.name, status(team), tx('sidebar:fleet.capacity', { count: team.members.length, limit: team.max_active_members }),
              ...(waitingCount ? [tx('sidebar:fleet.needYou', { count: waitingCount })] : [])].join(' · ');
            return <li key={team.fleet_id}>
              <button type="button" className={fleetCss.paneRow} aria-current={selected && !retained} aria-label={description}
                onClick={() => { showRetained(false); select(team.fleet_id); setNode(undefined); remembered.set(client, { fleet: team.fleet_id, tab }); }}>
                <StateDot state={team.closing ? 'warning' : team.run_id ? 'done' : 'idle'} size={8}/>
                <span className="min-w-0 truncate">{team.name}</span>
                {waitingCount > 0 && <span className="ms-auto flex flex-none items-center gap-0.5 text-xs text-warning-foreground" aria-hidden="true"><TriangleAlertIcon className="size-3.5"/>{waitingCount}</span>}
                <span className={`${fleetCss.count} ${waitingCount ? 'ms-1.5' : ''}`} aria-hidden="true">{team.members.length}/{team.max_active_members}</span>
              </button>
              {selected && !retained && team.members.length > 0 && <ul className={fleetCss.paneList} aria-label={tx('sidebar:fleet.membersOf', { name: team.name })}>
                {team.members.map(member => <li key={member.membership_id}>
                  <button type="button" className={fleetCss.paneMember} title={activity(member.membership_id).label} onClick={() => enter(member)}>
                    <StateDot state={activity(member.membership_id).tone} size={8}/>
                    <span className="min-w-0 truncate">{name(member.membership_id)}</span>
                  </button>
                </li>)}
              </ul>}
            </li>;
          })}</ul>
        </div>)}
      </div>
      <div className="flex-none border-t border-border p-2">
        <button type="button" className={fleetCss.paneRow} aria-current={retained} onClick={() => showRetained(true)}>
          <ArchiveIcon className="size-4 text-muted-foreground" aria-hidden="true"/>
          <span className="min-w-0 truncate">{tx('sidebar:fleet.resources.open')}</span>
        </button>
      </div>
    </nav>
    {retained ? <div className={fleetCss.main}><FleetResources client={client} fleets={fleets} workspaces={workspaces} openFleet={id => { select(id); showRetained(false); }}/></div> : <div className={fleetCss.main}>
      {fleet ? <header className={fleetCss.header}>
        <div className={fleetCss.heading}>
          <div className={fleetCss.titleRow}>
            <h2 className={fleetCss.title}>{fleet.name}</h2>
            <Badge variant={fleet.closing ? 'warning' : fleet.run_id ? 'success' : 'secondary'}>{status(fleet)}</Badge>
          </div>
          <div className={fleetCss.meta}>
            <Capacity used={fleet.members.length} limit={fleet.max_active_members}/>
            {busy && <Spinner className="size-3.5" aria-label={tx('sidebar:fleet.saving')}/>}
          </div>
        </div>
        <div className={fleetCss.actions}>
          {fleet.run_id ? <Button variant="outline" disabled={disabled} onClick={() => { setInterrupt(false); show({ kind: 'stop' }); }}><SquareIcon aria-hidden="true"/>{tx('sidebar:fleet.stopEllipsis')}</Button>
            : <Button disabled={disabled} onClick={() => void send({ kind: 'start', fleet_id: fleet.fleet_id, expected_revision: fleet.revision })}><PlayIcon aria-hidden="true"/>{tx('sidebar:fleet.start')}</Button>}
          <Menu open={menu} onClose={() => setMenu(false)} align="end" dense autoFocus
            anchor={<Button variant="ghost" size="icon" aria-label={tx('sidebar:fleet.actions')} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(value => !value)}><EllipsisIcon aria-hidden="true"/></Button>}
            items={[{ id: 'limit', label: tx('sidebar:fleet.limitEllipsis'), disabled }, { type: 'separator', id: 'separator' }, { id: 'disband', label: tx('sidebar:fleet.disbandEllipsis'), danger: true, disabled }]}
            onSelect={id => { setMenu(false); show({ kind: id === 'limit' ? 'limit' : 'disband' }); }}/>
        </div>
      </header> : <div className="flex flex-1 items-center justify-center p-6">
        {loading ? <Spinner aria-label={tx('sidebar:fleet.loading')}/> : <Empty className="max-w-lg">
          <EmptyHeader>
            <EmptyMedia variant="icon"><NetworkIcon aria-hidden="true"/></EmptyMedia>
            <EmptyTitle>{tx(fleets?.length ? 'sidebar:fleet.empty' : 'sidebar:fleet.noFleets')}</EmptyTitle>
          </EmptyHeader>
          {!fleets?.length && <EmptyContent className="flex-row justify-center">
            <Button disabled={unavailable} onClick={() => show({ kind: 'create' })}><PlusIcon aria-hidden="true"/>{tx('sidebar:fleet.newFleet')}</Button>
            <Button variant="outline" onClick={() => showRetained(true)}><ArchiveIcon aria-hidden="true"/>{tx('sidebar:fleet.resources.open')}</Button>
          </EmptyContent>}
        </Empty>}
      </div>}
      <div className={fleetCss.notices}>
        {result && 'error' in result && <Alert variant="error"><CircleAlertIcon aria-hidden="true"/><AlertDescription>{result.error}</AlertDescription></Alert>}
        {error && <Alert variant="error">
          <CircleAlertIcon aria-hidden="true"/>
          <AlertDescription className="flex flex-wrap items-center gap-2"><span className="me-auto">{error}</span>
            <Button size="xs" variant="outline" onClick={() => { fail(''); reload(value => value + 1); }}><RefreshCwIcon aria-hidden="true"/>{tx('resources:refresh')}</Button>
          </AlertDescription>
        </Alert>}
        {fleet?.closing && <Alert variant="warning" role="status">
          <TriangleAlertIcon aria-hidden="true"/>
          <AlertDescription className="flex flex-wrap items-center gap-2"><span className="me-auto">{tx('sidebar:fleet.closingHint')}</span>
            <Button size="xs" variant="outline" disabled={busy} onClick={() => reload(value => value + 1)}><RefreshCwIcon aria-hidden="true"/>{tx('resources:refresh')}</Button>
          </AlertDescription>
        </Alert>}
        {receipts.map(item => <Alert key={item.command_id} variant="warning">
          <TriangleAlertIcon aria-hidden="true"/>
          <AlertDescription className="flex flex-wrap items-center gap-2"><span className="me-auto">{tx('sidebar:fleet.lostReply', { action: tx(`sidebar:fleet.command.${item.action.kind}`) })}</span>
            <Button size="xs" variant="outline" onClick={() => void checkReceipt(item)}>{tx('sidebar:fleet.receipt')}</Button>
          </AlertDescription>
        </Alert>)}
        {fleet && interruptions && <Alert variant={interruptions.some(row => row.status !== 'idle' && row.status !== 'finished') ? 'warning' : 'info'} role="status">
          <AlertTitle className="flex items-center gap-2"><span className="me-auto">{tx('sidebar:fleet.results')}</span>
            <Button size="xs" variant="ghost" onClick={() => report(previous => { const next = { ...previous }; delete next[fleet.fleet_id]; return next; })}>{tx('sidebar:fleet.dismiss')}</Button>
          </AlertTitle>
          <AlertDescription>
            <ul className="m-0 grid w-full list-none gap-1 p-0">{interruptions.map(({ membership_id, status: outcome }) => {
              const member = fleet.members.find(row => row.membership_id === membership_id);
              return <li key={membership_id} className="flex flex-wrap items-center gap-2">
                <span className="min-w-0 truncate">{name(membership_id)}</span>
                <Badge variant={outcome === 'failed' || outcome === 'unknown' ? 'warning' : 'secondary'}>{tx(`sidebar:fleet.${outcome}`)}</Badge>
                {member && (outcome === 'failed' || outcome === 'unknown' || outcome === 'pending') && <Button size="xs" variant="outline" className="ms-auto" onClick={() => enter(member)}>{tx('sidebar:fleet.openSession')}</Button>}
              </li>;
            })}</ul>
          </AlertDescription>
        </Alert>}
        {waiting.length > 0 && <Alert variant="warning">
          <TriangleAlertIcon aria-hidden="true"/>
          <AlertTitle>{tx('sidebar:fleet.needYou', { count: waiting.length })}</AlertTitle>
          <AlertDescription>
            <ul className="m-0 grid w-full list-none gap-1.5 p-0">{waiting.map(member => {
              const state = activity(member.membership_id);
              return <li key={member.membership_id} className="flex flex-wrap items-center gap-2">
                <span className="font-medium text-foreground">{name(member.membership_id)}</span>
                <ActivityBadge activity={state}/>
                <Button size="xs" variant="outline" onClick={() => enter(member)}>{state.need === 'error' ? tx('sidebar:fleet.openSession') : tx('sidebar:fleet.reviewInSession')}</Button>
              </li>;
            })}</ul>
          </AlertDescription>
        </Alert>}
        {setup && <section className={fleetCss.setup} aria-labelledby="fleet-setup">
          <h3 id="fleet-setup" className="m-0 text-sm font-semibold">{tx('sidebar:fleet.setUp', { name: fleet.name })}</h3>
          <ol className="m-0 grid list-none gap-2 p-0">{([
            ['members', fleet.members.length >= 2, () => show({ kind: 'join' }), tx('sidebar:fleet.join'), fleet.members.length >= fleet.max_active_members],
            ['connect', fleet.edges.length > 0, () => { setNode(undefined); changeTab('connections'); }, tx('sidebar:fleet.add'), fleet.members.length < 2],
            ['start', false, () => {}, '', false],
          ] as const).map(([step, done, run, action, blocked], index) => <li key={step} className="flex flex-wrap items-center gap-3">
            <span className={fleetCss.step} data-done={done ? '' : undefined} aria-hidden="true">{done ? <CheckIcon className="size-3.5"/> : index + 1}</span>
            <div className="grid min-w-0 flex-1">
              <span className={done ? 'text-muted-foreground line-through' : 'font-medium'}>{tx(`sidebar:fleet.setup.${step}`)}</span>
              {step === 'connect' && !done && <span className={fleetCss.hint}>{tx('sidebar:fleet.setup.connectHint')}</span>}
            </div>
            {!done && step !== 'start' && <Button size="sm" variant="outline" disabled={disabled || blocked} onClick={run}>{action}</Button>}
          </li>)}</ol>
        </section>}
      </div>
      {fleet && <Tabs key={fleet.fleet_id} value={tab} onValueChange={value => changeTab(value as Tab)} className="flex min-h-0 flex-1 flex-col gap-0">
        <div className={fleetCss.tabsBar}>
          <TabsList variant="underline" aria-label={fleet.name}>
            <TabsTab value="board"><MessagesSquareIcon aria-hidden="true"/>{tx('sidebar:fleet.board')}</TabsTab>
            <TabsTab value="members"><UsersIcon aria-hidden="true"/>{tx('sidebar:fleet.members')}<Badge variant={waiting.length ? 'warning' : 'secondary'} size="sm">{fleet.members.length}</Badge></TabsTab>
            <TabsTab value="tasks"><ListTodoIcon aria-hidden="true"/>{tx('sidebar:fleet.tasks')}{!!openTasks && <Badge variant="secondary" size="sm">{openTasks}</Badge>}</TabsTab>
            <TabsTab value="connections"><Share2Icon aria-hidden="true"/>{tx('sidebar:fleet.connections')}</TabsTab>
          </TabsList>
        </div>
        <TabsPanel keepMounted value="board" className={panel('board')}>
          <FleetBoard client={client} fleet={fleet} refresh={refresh} disabled={disabled} active={tab === 'board'} activities={activities} tasks={tasks.tasks}
            prefill={prefill?.fleet === fleet.fleet_id && prefill.run === fleet.run_id ? prefill : undefined} name={name} send={send} start={() => void send({ kind: 'start', fleet_id: fleet.fleet_id, expected_revision: fleet.revision })}
            addMembers={() => show({ kind: 'join' })} openTask={task => openTaskDrawer({ task })}/>
        </TabsPanel>
        <TabsPanel keepMounted value="members" className={panel('members')}>
          <FleetMembers client={client} fleet={fleet} cards={cards} tasks={tasks.tasks} disabled={disabled} name={name} join={() => show({ kind: 'join' })}
            changeLimit={() => show({ kind: 'limit' })} connect={editConnections} remove={member => show({ kind: 'remove', member })} openSession={enter}
            inspect={showMember}/>
        </TabsPanel>
        <TabsPanel keepMounted value="tasks" className={panel('tasks')}>
          <FleetTasks client={client} fleet={fleet} read={tasks} disabled={disabled} name={name} selected={task}
            choose={(selection, from) => { if (from) invoker.current = from; chooseTask(selection); }} invoker={() => invoker.current ?? false}
            changed={() => reloadTasks(value => value + 1)}
            ask={item => {
              chooseTask(undefined);
              setPrefill({ key: Date.now(), fleet: fleet.fleet_id, run: fleet.run_id, body: tx('sidebar:fleet.askBody', { title: item.title, id: item.task_id }), recipient: item.assignee ?? undefined });
              changeTab('board');
            }}/>
        </TabsPanel>
        <TabsPanel keepMounted={canvasFleet === fleet.fleet_id} value="connections" className={panel('connections')}>
          {fleet.members.length ? <FleetGraph fleet={fleet} cards={cards} activities={activities} disabled={disabled} name={name}
            selected={node} select={setNode} setEdge={setEdges} inspect={showMember} openSession={enter}/>
            : <p className="m-auto text-muted-foreground">{tx('sidebar:fleet.noMembers')}</p>}
        </TabsPanel>
      </Tabs>}
    </div>}
    {fleet && <Drawer open={!!inspected} onOpenChange={open => { if (!open) inspect(undefined); }}>
      <DrawerPopup className="p-0" showCloseButton closeLabel={tx('sidebar:fleet.close')} finalFocus={() => invoker.current ?? false}>
        {inspected && <MemberDrawer key={inspected.membership_id} client={client} fleet={fleet} member={inspected} tasks={tasks.tasks} refresh={refresh} disabled={disabled} name={name}
          changed={() => reload(value => value + 1)} openSession={() => enter(inspected)} openTask={item => openTaskDrawer({ task: item })}
          editConnections={() => editConnections(inspected)}
          remove={() => { inspect(undefined); show({ kind: 'remove', member: inspected }); }}/>}
      </DrawerPopup>
    </Drawer>}
    {notice && <Toast key={notice.key} text={notice.text} tone="success" holdMs={5000} onDone={() => setNotice(undefined)}
      actions={notice.undo ? [{ label: tx('sidebar:fleet.undo'), onClick: notice.undo }] : undefined}/>}
    {dialog?.kind === 'create' && <Modal open title={tx('sidebar:fleet.newFleet')} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => show(undefined)}>
      <form className="grid gap-3" onSubmit={event => {
        event.preventDefault();
        const data = new FormData(event.currentTarget);
        void send({ kind: 'create', name: String(data.get('name')).trim(), max_active_members: Number(data.get('limit')) });
      }}>
        <label className="grid gap-1">{tx('sidebar:fleet.name')}<Input name="name" required data-modal-autofocus disabled={busy}/></label>
        <label className="grid gap-1">{tx('sidebar:fleet.limit')}<Input type="number" max={4294967295} required name="limit" min={1} defaultValue={4} disabled={busy}/></label>
        <p className={fleetCss.hint}>{tx('sidebar:fleet.createHint')}</p>
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" onClick={() => show(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
          <Button type="submit" disabled={unavailable}>{tx('sidebar:fleet.create')}</Button>
        </div>
      </form>
    </Modal>}
    {fleet && dialog?.kind === 'limit' && <Modal open title={tx('sidebar:fleet.limit')} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => show(undefined)}>
      <form className="grid gap-3" onSubmit={event => {
        event.preventDefault();
        void send({ kind: 'set_limit', expected_revision: fleet.revision, fleet_id: fleet.fleet_id, max_active_members: Number(new FormData(event.currentTarget).get('limit')) });
      }}>
        <label className="grid gap-1">{tx('sidebar:fleet.limit')}<Input key={fleet.max_active_members} data-modal-autofocus disabled={disabled} type="number" max={4294967295} min={Math.max(1, fleet.members.length)} name="limit" required defaultValue={fleet.max_active_members}/></label>
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" onClick={() => show(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
          <Button type="submit" disabled={disabled}>{tx('sidebar:fleet.save')}</Button>
        </div>
      </form>
    </Modal>}
    {fleet && fleets && dialog?.kind === 'join' && <SessionPicker client={client} fleets={fleets} fleet={fleet} close={() => show(undefined)}
      join={session => void send({ kind: 'join', fleet_id: fleet.fleet_id, session_id: session.id, conversation_id: session.thread_id })}/>}
    {fleet && dialog?.kind === 'stop' && <Modal open title={tx('sidebar:fleet.stopTitle', { name: fleet.name })} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => show(undefined)}
      footer={<><Button variant="outline" onClick={() => show(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
        <Button variant={interrupt ? 'destructive' : 'default'} disabled={disabled} onClick={() => void send({ kind: 'stop', fleet_id: fleet.fleet_id, expected_revision: fleet.revision, interrupt })}>
          {interrupt ? tx('sidebar:fleet.stopAll') : tx('sidebar:fleet.stop')}</Button></>}>
      <div className="grid gap-4 text-[13px]">
        <p className="m-0">{tx('sidebar:fleet.stopImpact')}</p>
        <div className="grid gap-1.5 rounded-lg border border-border p-3">
          <label className="flex items-center justify-between gap-3 font-medium">{tx('sidebar:fleet.interruptLabel')}
            <Switch checked={interrupt} onChange={setInterrupt} label={tx('sidebar:fleet.interruptLabel')}/></label>
          <p className={fleetCss.hint}>{tx('sidebar:fleet.interrupt')}</p>
          {interrupt && <ul className="m-0 grid gap-0.5 ps-5">{fleet.members.map(member => <li key={member.membership_id}>{name(member.membership_id)}</li>)}</ul>}
        </div>
      </div>
    </Modal>}
    {fleet && dialog?.kind === 'disband' && <Modal open title={tx('sidebar:fleet.disbandTitle', { name: fleet.name })} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => show(undefined)}
      footer={<><Button variant="outline" onClick={() => show(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
        <Button variant="destructive" disabled={disabled} onClick={() => void send({ kind: 'disband', fleet_id: fleet.fleet_id, expected_revision: fleet.revision })}>{tx('sidebar:fleet.disband')}</Button></>}>
      <p className="m-0 text-[13px]">{tx('sidebar:fleet.disbandImpact')}</p>
    </Modal>}
    {fleet && dialog?.kind === 'remove' && <Modal open title={tx('sidebar:fleet.removeTitle', { name: name(dialog.member.membership_id) })} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => show(undefined)}
      footer={<><Button variant="outline" onClick={() => show(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
        <Button variant="destructive" disabled={disabled} onClick={() => void send({ kind: 'remove', fleet_id: fleet.fleet_id, expected_revision: fleet.revision, membership_id: dialog.member.membership_id })}>{tx('sidebar:fleet.remove')}</Button></>}>
      <div className="grid gap-3">
        <p className="m-0 text-[13px]">{tx('sidebar:fleet.impact')}</p>
        <Impact fleet={fleet} name={name} tasks={tasks.tasks} leaving={dialog.member.membership_id}
          removed={fleet.edges.filter(edge => edge.source === dialog.member.membership_id || edge.target === dialog.member.membership_id)}/>
      </div>
    </Modal>}
    {fleet && dialog?.kind === 'split' && <Modal open title={tx('sidebar:fleet.splitTitle')} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => show(undefined)}
      footer={<><Button variant="outline" onClick={() => show(undefined)}>{tx('sidebar:fleet.cancel')}</Button>
        <Button variant="destructive" disabled={disabled} onClick={() => void applyEdges(fleet, dialog.edges, false)}>{tx('sidebar:fleet.drop')}</Button></>}>
      <Impact fleet={fleet} name={name} removed={dialog.edges}/>
    </Modal>}
  </section>;
}
