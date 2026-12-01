import { useToastNotice } from '../locale/use-toast-notice';
import type { Translate } from '../locale/translation';
import { useTranslation } from '../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from ui-workspace browser/rows/picker; see PROVENANCE.md. */
import { useEffect, useMemo, useState, useRef, useSyncExternalStore, type ReactNode } from 'react';
import type { AppServerClient } from '../client/app-server';
import type { ClientView, SessionSummary } from '../client/contracts';
import { clientSelectorStore, useClientSelector, sameValue, type ShellView } from '../client/selectors';
import { sessionDisplayTitle } from '../bindings/session-title';
import { deriveSessionProductState, type SessionTransition } from '../bindings/session-product';
import { actionError } from '../bindings/action-error';
import { Button } from '../presentation/primitives/Button';
import { Input } from '../presentation/primitives/Input';
import { Modal } from '../presentation/primitives/Modal';
import { WorkspaceBrowser } from '../presentation/workspace/WorkspaceBrowser';
import type { DraftConversation, SessionNode, GroupNode } from '../presentation/workspace/types';
import { sameEndpoint } from './endpoint';
import { WorkspaceHostError, type ProductHostWorkspaces, type WorkspaceCatalog } from './host';
import { SessionPins } from './session-pins';
import { RenameSession } from './RenameSession';
import { WorkspaceFolderDialog } from './WorkspaceFolderDialog';
import { writeClipboard } from '../presentation/primitives/clipboard';
import { Toast } from '../presentation/primitives/Toast';
import { IconCheckOutline16, IconWarningOutline16 } from '../presentation/primitives/icons';
import { IconClockOutline16 } from '../presentation/primitives/icons';
import { useTaskCatalog } from '../app/scheduler/model';
import { useTaskCopy } from '../app/scheduler/copy';
import { frequency, displayInstant } from '../app/scheduler/timing';
import { useLocale } from '../locale/react';
import { schedCss } from '../app/scheduler/schedCss';
import type { WorkspaceAssociations, WorkspaceMutation } from './associations';


/** Activity requires a current attachment; cached snapshots cannot claim execution. */
export function sessionObservation(tx: Translate, state: ClientView, id: string, transition?: SessionTransition) {
  const view = state.views[id];
  const product = deriveSessionProductState(tx, state, view, id, transition);
  if (product.status === 'uncertain') return product.label;
  if (state.connection !== 'connected') return '';
  if (!transition && state.connection === 'connected' && (!view || view.attachmentIntent === 'released')) return '';
  return product.label ?? '';
}

function sidebarThreadStatus(view?: ClientView['views'][string], row = view?.summary) {
  const target = view?.target?.conversation_id ?? view?.nodeConversationId ?? row?.thread_id;
  return (view?.threadStatus && view.threadStatus.threadId === target ? view.threadStatus : undefined)
    ?? (row?.thread_status && (!target || row.thread_status.threadId === target) ? row.thread_status : undefined);
}

function selectRunningSessions(state: ClientView) {
  if (state.connection !== 'connected') return [];
  return state.sessions.filter(row => sidebarThreadStatus(state.views[row.id], row)?.status.type === 'active').map(row => row.id);
}

export function WorkspaceNavigation({ pins, associations, host, client, state, transition, endpoint, workspace, selected, draft, selectWorkspace, openSession, openViews, closeView, closeAllViews, createSession, forkSession, deleteSession, metadataChanged, workspaceSettings }: {
  pins: SessionPins; associations: WorkspaceAssociations; transition?: { sessionId: string; action: SessionTransition };
  workspaceSettings?: (id: string, label: string) => void;
  host: ProductHostWorkspaces; client: AppServerClient; state: ShellView; endpoint: string;
  metadataChanged: (removed?: string) => void;
  draft?: DraftConversation;
  workspace?: string; selected?: string; selectWorkspace: (id?: string) => void;
  openViews: readonly string[]; closeView: (id: string) => void; closeAllViews: () => void;
  openSession: (id: string) => void; createSession: (id: string) => void; forkSession: (id: string) => void; deleteSession: (id: string) => void;
}) {
  const tx = useTranslation();
  const associationState = useSyncExternalStore(associations.subscribe, associations.getSnapshot);
  const catalog = associationState.catalog;
  const [query, setQuery] = useState(''), [offset, setOffset] = useState(0);
  const [notice, setError] = useToastNotice();
  const error = notice?.text ?? '';
  const [busy, setBusy] = useState(false);
  const [pickingFolder, setPickingFolder] = useState(false);
  const folderPick = useRef<AbortController | undefined>(undefined);
  const [renaming, setRenaming] = useState<{ id: string; title: string; returnFocus?: HTMLElement | null }>();
  const [toast, setToast] = useState<{ sequence: number; copied: boolean }>();
  const pinned = useSyncExternalStore(pins.subscribe, pins.getSnapshot);
  const runningSessions = useMemo(() => clientSelectorStore(client, selectRunningSessions, sameValue), [client]);
  useEffect(() => client.subscribeSessionDeletion(id => pins.remove(id)), [client, pins]);
  const [dialog, setDialog] = useState<{ kind: 'workspace' | 'remove' | 'add'; id: string; name: string; mutation: WorkspaceMutation; catalog: WorkspaceCatalog }>();
  const [name, setName] = useState('');
  const connected = state.connection === 'connected';
  const route = state.endpoint ?? endpoint;
  const bound = sameEndpoint(catalog?.endpoint, route);
  useEffect(() => () => folderPick.current?.abort(), [route, catalog?.authorityId]);
  const searchRequest = useRef<object | undefined>(undefined);
  const directory = useRef({ workspace, selected }); directory.current = { workspace, selected };
  const capture = () => {
    const generation = client.getSnapshot().generation, request = searchRequest.current, scope = directory.current;
    return () => generation === client.getSnapshot().generation && request === searchRequest.current && scope.workspace === directory.current.workspace && scope.selected === directory.current.selected;
  };
  const search = (text: string, page = 0) => {
    const request = {}; searchRequest.current = request; const authorityCurrent = capture(); const current = () => searchRequest.current === request && authorityCurrent();
    setQuery(text); setOffset(page); setError('');
    void client.listSessions(page, text, current).catch(cause => { if (current()) setError(actionError(cause)); });
  };
  const edit = (kind: 'workspace' | 'session' | 'remove' | 'add', id: string, title: string, returnFocus?: HTMLElement | null) => {
    setError(''); setName(title);
    if (kind === 'session') { setRenaming({ id, title, returnFocus }); return; }
    const mutation = catalog ? associations.captureMutation(catalog) : undefined;
    if (!mutation || !catalog) { setError(String(new WorkspaceHostError('Workspace Host authority replaced', 'authority_replaced'))); return; }
    setDialog({ kind, id, name: title, mutation, catalog });
  };
  const mutate = async (action: () => Promise<unknown>, mutation?: WorkspaceMutation, removed?: string) => {
    const current = capture();
    if (busy) return;
    setBusy(true); setError('');
    try {
      await action();
      const committed = mutation?.commit(removed);
      setDialog(undefined);
      if (committed && current()) metadataChanged(removed);
    }
    catch (cause) { setError(actionError(cause)); }
    finally { setBusy(false); }
  };
  const addWorkspace = async () => {
    if (catalog?.picker.kind === 'configured' || catalog?.picker.kind === 'browser') { edit('add', '', ''); return; }
    if (!host.pickWorkspace || folderPick.current) return;
    const mutation = associations.captureMutation(catalog);
    if (!mutation) { setError(String(new WorkspaceHostError('Workspace Host authority replaced', 'authority_replaced'))); return; }
    const controller = new AbortController();
    folderPick.current = controller;
    setPickingFolder(true); setError('');
    try {
      const id = await host.pickWorkspace(mutation.scope, controller.signal);
      if (id && !controller.signal.aborted && mutation.commit()) metadataChanged();
    } catch (cause) {
      if (!controller.signal.aborted && mutation.current()) { associations.refresh(); setError(actionError(cause)); }
    } finally {
      folderPick.current = undefined;
      setPickingFolder(false);
    }
  };
  const rank = new Map(pinned.map((id, index) => [id, index]));
  const sessions = [...state.sessions].sort((a, b) => (rank.get(a.id) ?? pinned.length) - (rank.get(b.id) ?? pinned.length));
  const rows = sessions.map(session => {
    const entry = associationState.entries.get(session.id);
    return { session, group: entry?.cwd === session.cwd ? entry.confirmed?.workspaceId : undefined };
  });
  const status = associationState.status;

  const toNode = (session: SessionSummary): SessionNode => {
    return { id: session.id, title: sessionDisplayTitle(tx, session), viewOpen: openViews.includes(session.id), pinned: pinned.includes(session.id),
      running: false, runningSubagentCount: 0, forking: transition?.sessionId === session.id && transition.action === 'fork', updatedAt: Date.parse(session.updated_at) || 0 };

  };
  const groupNodes: GroupNode[] = (bound ? catalog?.workspaces ?? [] : []).map(row => ({ key: row.id, workspaceId: row.id,
    cwd: row.displayPath, createdAt: undefined, label: row.displayName, expanded: true,
    containsCurrent: row.id === workspace,
    sessionCount: rows.filter(item => item.group === row.id).length, sessions: rows.filter(item => item.group === row.id).map(item => toNode(item.session)) }));
  return <>
    <WorkspaceBrowser draft={bound && !selected && catalog?.workspaces.some(row => row.id === draft?.workspaceId) ? draft : undefined} runningSessions={runningSessions} renderSession={(node, render) => <LiveSessionNode key={node.id} client={client} node={node} transition={transition?.sessionId === node.id ? transition.action : undefined}>{render}</LiveSessionNode>} groups={groupNodes} sessions={sessions.map(toNode)} selected={selected} closeView={closeView} closeAllViews={openViews.length ? closeAllViews : undefined}
      unclassified={state.sessions.filter(session => { const entry = associationState.entries.get(session.id); return !entry || entry.cwd !== session.cwd || (!entry.confirmed && entry.status !== 'revoked'); }).map(session => session.id)} query={query} search={text => connected && search(text)} open={id => connected && openSession(id)} rename={(id, returnFocus) => edit('session', id, state.sessions.find(session => session.id === id)?.name ?? state.sessions.find(session => session.id === id)?.generated_title?.text ?? state.sessions.find(session => session.id === id)?.preview ?? '', returnFocus)} pin={id => pins.toggle(id)} copyId={id => { const generation = client.getSnapshot().generation; void writeClipboard(id).then(copied => { if (generation === client.getSnapshot().generation) setToast(previous => ({ sequence: (previous?.sequence ?? 0) + 1, copied })); }); }} fork={forkSession} remove={deleteSession}
      workspaceSettings={workspaceSettings} selectWorkspace={selectWorkspace} create={id => connected && createSession(id)} renameWorkspace={(id, title) => edit('workspace', id, title)} removeWorkspace={(id, title) => edit('remove', id, title)}
      addWorkspace={bound && (catalog?.picker.kind === 'configured' || catalog?.picker.kind === 'browser' && host.browseWorkspace && host.registerWorkspaceFolder
        || catalog?.picker.kind === 'native' && host.pickWorkspace) ? () => void addWorkspace() : undefined}
      addingWorkspace={pickingFolder}
      refresh={() => { associations.refresh(); search(query, offset); }} previous={connected && offset > 0 ? () => search(query, Math.max(0, offset - 32)) : undefined}
      next={connected && state.nextOffset != null ? () => search(query, state.nextOffset!) : undefined}
      notices={<>{status === 'unavailable' && <p role="status">{tx('workspace:association.unavailable')}</p>}{catalog && !bound && <p role="status">{tx('workspace:workspace-navigation.this-workspace-host-belongs-to')}{' '}{catalog.endpoint}.</p>}</>} />
    {!dialog && error && <Toast key={notice?.sequence} text={error} holdMs={6000} icon={<IconWarningOutline16/>} onDone={() => setError('')}/>}
    {renaming && <RenameSession key={renaming.id} client={client} id={renaming.id} title={renaming.title} finalFocus={() => renaming.returnFocus ?? false} close={() => setRenaming(undefined)}/>}
    {toast && <Toast key={toast.sequence} anchor={null} tone={toast.copied ? 'success' : undefined} text={tx(toast.copied ? 'workspace:toast.sessionIdCopied' : 'workspace:toast.sessionIdCopyFailed')} icon={toast.copied ? <IconCheckOutline16/> : <IconWarningOutline16/>} onDone={() => setToast(undefined)}/>}
    {dialog?.kind === 'add' && dialog.catalog.picker.kind === 'browser' ? <WorkspaceFolderDialog host={host} scope={dialog.mutation.scope}
      locations={dialog.catalog.picker.locations} busy={busy} error={error} close={() => setDialog(undefined)}
      add={(location, selection) => void mutate(() => host.registerWorkspaceFolder!(dialog.mutation.scope, location, selection), dialog.mutation)} />
      : dialog && <Modal closeLabel={tx('workspace:workspace-navigation.close-dialog')} open title={dialog.kind === 'add' ? tx('workspace:workspace-navigation.add-workspace') : dialog.kind === 'remove' ? tx('workspace:workspace-navigation.unregister-value', { p0: dialog.name }) : tx('workspace:rename.workspace')} onClose={() => { if (!busy) setDialog(undefined); }}>
      {error && <p role="alert">{error}</p>}
      {dialog.kind === 'add' ? <><p>{tx('workspace:workspace-navigation.choose-a-location-authorized-by-this-product-host')}</p>{dialog.catalog.picker.kind === 'configured' && dialog.catalog.picker.locations.map(location => <Button key={location.id} disabled={busy} onClick={() => void mutate(() => host.adoptWorkspace(dialog.mutation.scope, location.id), dialog.mutation)}>{location.displayName}</Button>)}</>
          : dialog.kind === 'remove' ? <><p>{tx('workspace:workspace-navigation.only-the-navigation-registration-is-removed-sessions-cwd-history')}</p><Button disabled={busy} onClick={() => void mutate(() => host.removeWorkspace(dialog.mutation.scope, dialog.id), dialog.mutation, dialog.id)}>{tx('workspace:workspace-navigation.unregister')}</Button></>
            : <form onSubmit={event => { event.preventDefault(); void mutate(async () => {
              await host.renameWorkspace(dialog.mutation.scope, dialog.id, name);
            }, dialog.mutation); }}><Input autoFocus disabled={busy} onKeyDown={event => { if (event.key === 'Enter' && (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault(); }} aria-label={tx('workspace:workspace-navigation.name')} value={name} onChange={event => setName(event.target.value)} /><Button type="submit" disabled={busy || !name.trim()}>{tx('workspace:workspace-navigation.save-name')}</Button></form>}
    </Modal>}
  </>;
}

const UNAVAILABLE_GRACE_MS = 750;

/** Only the individual activity row observes execution; the browser stays catalog-owned. */
function LiveSessionNode({ client, node, children, transition }: { client: AppServerClient; node: SessionNode; transition?: SessionTransition; children: (node: SessionNode) => ReactNode }) {
  const tx = useTranslation();
  const taskCopy = useTaskCopy(), locale = useLocale().active;
  const { model, records } = useTaskCatalog(client);
  useEffect(() => model.watchSession(node.id), [model, node.id]);
  const tasks = records.filter(row => row.binding.session_id === node.id && row.state === 'enabled').sort((a, b) => (a.next_due_utc ?? '').localeCompare(b.next_due_utc ?? ''));
  const activity = useClientSelector(client, state => {
    const view = state.views[node.id];
    const entry = sidebarThreadStatus(view, state.sessions.find(row => row.id === node.id));
    const connected = state.connection === 'connected';
    let runtimeStatus: SessionNode['runtimeStatus'];
    if (connected && entry != null) switch (entry.status.type) {
      case 'idle': runtimeStatus = { state: 'done', labels: [tx('workspace:status.idle')] }; break;
      case 'notLoaded': runtimeStatus = { state: 'done', labels: [tx('workspace:status.notLoaded')] }; break;
      case 'systemError': runtimeStatus = { state: 'error', labels: [tx('workspace:status.systemError')] }; break;
      case 'active': runtimeStatus = { state: entry.status.activeFlags.length ? 'warning' : 'ongoing', labels: entry.status.activeFlags.length ? entry.status.activeFlags.map(flag => tx(flag === 'waitingOnApproval' ? 'workspace:status.waitingApproval' : 'workspace:status.waitingAnswer')) : [tx('workspace:status.running')] }; break;
    }
    return { connected, generation: state.generation, synchronized: state.threadStatusSynchronized !== false,
      running: connected && entry?.status.type === 'active',
      runtimeStatus,
      observation: sessionObservation(tx, state, node.id, transition) };
  }, sameValue);
  const retained = useRef<{ client: AppServerClient; id: string; generation: number; running: boolean; runtimeStatus: NonNullable<SessionNode['runtimeStatus']> }>(undefined);
  const [, refreshExpiredStatus] = useState(0);
  useEffect(() => {
    if (activity.connected && activity.runtimeStatus) {
      retained.current = { client, id: node.id, generation: activity.generation, running: activity.running, runtimeStatus: activity.runtimeStatus };
    }
  }, [client, node.id, activity]);
  const previous = retained.current;
  const lastKnown = activity.connected && previous?.client === client && previous.id === node.id && previous.generation === activity.generation ? previous : undefined;
  // A busy native metadata lock briefly withholds status even after a resync.
  // Allow its recovery notification to arrive before showing a row warning.
  const missing = activity.synchronized && !activity.runtimeStatus;
  useEffect(() => {
    if (!lastKnown || !missing) return;
    const timer = window.setTimeout(() => {
      if (retained.current !== lastKnown) return;
      retained.current = undefined;
      refreshExpiredStatus(n => n + 1);
    }, UNAVAILABLE_GRACE_MS);
    return () => window.clearTimeout(timer);
  }, [lastKnown, missing]);
  const runtimeStatus = activity.runtimeStatus ?? lastKnown?.runtimeStatus;
  const running = activity.runtimeStatus ? activity.running : lastKnown?.running ?? false;
  const statusUnavailable = !activity.connected || (activity.synchronized && !runtimeStatus);
  return children({ ...node, running, runtimeStatus, statusUnavailable, pendingInteraction: undefined, observation: activity.observation,
    taskMark: tasks.length ? <span className={schedCss.clockMark} role="img" aria-label={taskCopy('header.count', { count: tasks.length })}><IconClockOutline16 size={14}/></span> : undefined,
    taskHover: tasks.length ? <section className={schedCss.hoverTasks}><strong>{taskCopy('title')}</strong>{tasks.slice(0, 2).map(task => <p key={task.id.conversation_id + ':' + task.id.ordinal}>{task.title}<small>{frequency(task.spec, taskCopy, locale)}</small>{task.next_due_utc && <small>{displayInstant(task.next_due_utc, locale).absolute}</small>}</p>)}{tasks.length > 2 && <p>{taskCopy('sidebar.more', { count: tasks.length - 2 })}</p>}</section> : undefined,
  });
}
