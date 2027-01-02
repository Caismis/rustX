import { useToastNotice } from '../locale/use-toast-notice';
import type { Translate } from '../locale/translation';
import { useTranslation } from '../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from ui-workspace browser/rows/picker; see PROVENANCE.md. */
import { WorkspaceActions } from './WorkspaceManager';
import { useContext, useEffect, useMemo, useState, useRef, useSyncExternalStore, type ReactNode } from 'react';
import type { AppServerClient } from '../client/app-server';
import type { ClientView, SessionSummary } from '../client/contracts';
import { clientSelectorStore, useClientSelector, sameValue, type ShellView } from '../client/selectors';
import { sessionDisplayTitle } from '../bindings/session-title';
import { deriveSessionActivity, deriveSessionProductState, type SessionTransition } from '../bindings/session-product';
import { actionError } from '../bindings/action-error';
import { Button } from '@/components/ui/button';
import { Input } from '../presentation/primitives/Input';
import { Modal } from '../presentation/primitives/Modal';
import { MessageSearch } from './message-search';
import type { MessageSearchHit } from '../../../protocol/app-server/v109';
import { WorkspaceBrowser, type SearchFocus } from '../presentation/workspace/WorkspaceBrowser';
import type { DraftConversation, SessionNode, GroupNode } from '../presentation/workspace/types';
import { sameEndpoint } from '../../shared/workspaces/endpoint';
import { WorkspaceHostError, type ProductHostWorkspaces } from '../../shared/workspaces/host';
import { SessionPins } from './session-pins';
import { RenameSession } from './RenameSession';
import { WorkspaceFolderDialog, workspaceFolderErrorKey } from './WorkspaceFolderDialog';
import { writeClipboard } from '../presentation/primitives/clipboard';
import { Toast } from '../presentation/primitives/Toast';
import { IconCheckOutline16, IconWarningOutline16 } from '../presentation/primitives/icons';
import { IconClockOutline16 } from '../presentation/primitives/icons';
import { useTaskCatalog, forSession } from '../app/scheduler/model';
import { useTaskCopy } from '../app/scheduler/copy';
import { displayInstant } from '../app/scheduler/timing';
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

export function WorkspaceNavigation({ searchFocus, openMessage, cancelPendingMessage, dismissSidebar, pins, associations, host, client, state, transition, endpoint, workspace, selected, draft, selectWorkspace, openSession, openViews, closeView, closeAllViews, createSession, forkSession, deleteSession, metadataChanged, workspaceSettings }: {
  searchFocus?: React.Ref<SearchFocus>; openMessage?: (hit: MessageSearchHit) => void;
  cancelPendingMessage?: () => void;
  dismissSidebar?:()=>void; pins: SessionPins; associations: WorkspaceAssociations; transition?: { sessionId: string; action: SessionTransition };
  workspaceSettings?: (id: string, label: string) => void;
  host: ProductHostWorkspaces; client: AppServerClient; state: ShellView; endpoint: string;
  metadataChanged: (removed?: string) => void;
  draft?: DraftConversation;
  workspace?: string; selected?: string; selectWorkspace: (id?: string) => void;
  openViews: readonly string[]; closeView: (id: string) => void; closeAllViews: () => void;
  openSession: (id: string) => void; createSession: (id: string) => void; forkSession: (id: string) => void; deleteSession: (id: string) => void;
}) {
  const tx = useTranslation();
  const manage = useContext(WorkspaceActions);
  const associationState = useSyncExternalStore(associations.subscribe, associations.getSnapshot);
  const catalog = associationState.catalog;
  const [query, setQuery] = useState(''), [offset, setOffset] = useState(0);
  const [tools, setTools] = useState(false);
  const [sessionStatus, setSessionStatus] = useState<'loading' | 'ready' | 'failed'>('ready');
  const messages = useMemo(() => new MessageSearch(client), [client]);
  const page = useSyncExternalStore(messages.subscribe, messages.snapshot);
  const [notice, setError] = useToastNotice();
  const error = notice?.text ?? '';
  const [busy, setBusy] = useState(false);
  const [renaming, setRenaming] = useState<{ id: string; title: string; returnFocus?: HTMLElement | null }>();
  const [toast, setToast] = useState<{ sequence: number; copied: boolean }>();
  const pinned = useSyncExternalStore(pins.subscribe, pins.getSnapshot);
  const runningSessions = useMemo(() => clientSelectorStore(client, selectRunningSessions, sameValue), [client]);
  useEffect(() => client.subscribeSessionDeletion(id => pins.remove(id)), [client, pins]);
  const [dialog, setDialog] = useState<{ kind: 'workspace' | 'remove' | 'add'; id: string; name: string; mutation: WorkspaceMutation }>();
  const [name, setName] = useState('');
  const connected = state.connection === 'connected';
  const route = state.endpoint ?? endpoint;
  const bound = sameEndpoint(catalog?.endpoint, route);
  const searchRequest = useRef<object | undefined>(undefined);
  const directory = useRef({ workspace, selected }); directory.current = { workspace, selected };
  const capture = () => {
    const generation = client.getSnapshot().generation, request = searchRequest.current, scope = directory.current;
    return () => generation === client.getSnapshot().generation && request === searchRequest.current && scope.workspace === directory.current.workspace && scope.selected === directory.current.selected;
  };
  const search = (text: string, page = 0) => {
    const request = {}; searchRequest.current = request; const authorityCurrent = capture(); const current = () => searchRequest.current === request && authorityCurrent();
    setQuery(text); setOffset(page); setError('');
    setSessionStatus('loading');
    void client.listSessions(page, text, current).then(() => {
      if (searchRequest.current === request) setSessionStatus('ready');
    }).catch(cause => {
      if (searchRequest.current === request) setSessionStatus(current() ? 'failed' : 'ready');
      if (current()) setError(actionError(cause));
    });
  };
  const edit = (kind: 'workspace' | 'session' | 'remove' | 'add', id: string, title: string, returnFocus?: HTMLElement | null) => {
    setError(''); setName(title);
    if (kind === 'session') { setRenaming({ id, title, returnFocus }); return; }
    const mutation = catalog ? associations.captureMutation(catalog) : undefined;
    if (!mutation || !catalog) { setError(String(new WorkspaceHostError('Workspace Host authority replaced', 'authority_replaced'))); return; }
    setDialog({ kind, id, name: title, mutation });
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
    catch (cause) {
      if (removed && mutation?.current()) associations.refresh();
      setError(actionError(cause));
    }
    finally { setBusy(false); }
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
    templateEligible: row.templateEligible, cwd: row.displayPath, createdAt: undefined, label: row.displayName, removing: row.removing, expanded: true,
    containsCurrent: row.id === workspace,
    sessionCount: rows.filter(item => item.group === row.id).length, sessions: rows.filter(item => item.group === row.id).map(item => toNode(item.session)) }));
  return <>
    <WorkspaceBrowser searchFocus={searchFocus} dismissSidebar={dismissSidebar} sessionStatus={sessionStatus}
      messages={{ tools, status: page.status, indexing: page.indexing, hasMore: !!page.next_cursor,
        hits: page.hits.map(hit => ({ ...hit,
          workspace: groupNodes.find(group => group.cwd === hit.workspace)?.label ?? hit.workspace,
          key: JSON.stringify([hit.session_id, hit.source_conversation_id, hit.message_id]),
          open: () => connected && openMessage?.(hit) })),
        toggle: value => { cancelPendingMessage?.(); setTools(value); messages.search(query, value); },
        load: page.next_cursor || page.status === 'failed' || page.indexing ? () => messages.search(query, tools, !!page.next_cursor) : undefined }}
      draft={bound && !selected && catalog?.workspaces.some(row => row.id === draft?.workspaceId) ? draft : undefined} runningSessions={runningSessions} renderSession={(node, render) => <LiveSessionNode key={node.id} client={client} node={node} transition={transition?.sessionId === node.id ? transition.action : undefined}>{render}</LiveSessionNode>} groups={groupNodes} sessions={sessions.map(toNode)} selected={selected} closeView={closeView} closeAllViews={openViews.length ? closeAllViews : undefined}
      unclassified={state.sessions.filter(session => { const entry = associationState.entries.get(session.id); return !entry || entry.cwd !== session.cwd || (!entry.confirmed && entry.status !== 'revoked'); }).map(session => session.id)} query={query} search={text => {
        if (!connected && text) return;
        cancelPendingMessage?.();
        messages.search(text, tools);
        search(text);
      }} open={id => connected && openSession(id)} rename={(id, returnFocus) => edit('session', id, state.sessions.find(session => session.id === id)?.name ?? state.sessions.find(session => session.id === id)?.generated_title?.text ?? state.sessions.find(session => session.id === id)?.preview ?? '', returnFocus)} pin={id => pins.toggle(id)} copyId={id => { const generation = client.getSnapshot().generation; void writeClipboard(id).then(copied => { if (generation === client.getSnapshot().generation) setToast(previous => ({ sequence: (previous?.sequence ?? 0) + 1, copied })); }); }} fork={forkSession} remove={deleteSession}
      workspaceSettings={workspaceSettings} selectWorkspace={selectWorkspace} create={id => connected && createSession(id)} renameWorkspace={(id, title) => edit('workspace', id, title)} removeWorkspace={(id, title) => edit('remove', id, title)}
      addWorkspace={manage ? () => manage({ page: 'add', select: createSession })
        : bound && catalog?.workspaceManagement && !host.createManagedWorkspace && host.registerClientWorkspace && host.workspaceBrowseInfo && host.listClientDirectory
          ? () => edit('add', '', '') : undefined}
      manageWorkspace={manage ? (page,id) => { if (page === 'manage') dismissSidebar?.(); manage({page,id,select:createSession}); } : undefined}
      refresh={() => { associations.refresh(); search(query, offset); }} previous={connected && offset > 0 ? () => search(query, Math.max(0, offset - 32)) : undefined}
      next={connected && state.nextOffset != null ? () => search(query, state.nextOffset!) : undefined}
      notices={<>{bound && catalog?.launchFailures?.map(failure => <p key={failure.path} role="status">
        {tx('workspace:workspace-navigation.launch-failure', { p0: failure.path })}{' '}
        {failure.registeredPath ? tx('workspace:folder-browser.registered-elsewhere', { p0: failure.registeredPath }) : tx(workspaceFolderErrorKey(failure.kind))}
      </p>)}{status === 'unavailable' && <p role="status">{tx('workspace:association.unavailable')}</p>}{catalog && !bound && <p role="status">{tx('workspace:workspace-navigation.this-workspace-host-belongs-to')}{' '}{catalog.endpoint}.</p>}</>} />
    {!dialog && error && <Toast key={notice?.sequence} text={error} holdMs={6000} icon={<IconWarningOutline16/>} onDone={() => setError('')}/>}
    {renaming && <RenameSession key={renaming.id} client={client} id={renaming.id} title={renaming.title} finalFocus={() => renaming.returnFocus ?? false} close={() => setRenaming(undefined)}/>}
    {toast && <Toast key={toast.sequence} anchor={null} tone={toast.copied ? 'success' : undefined} text={tx(toast.copied ? 'workspace:toast.sessionIdCopied' : 'workspace:toast.sessionIdCopyFailed')} icon={toast.copied ? <IconCheckOutline16/> : <IconWarningOutline16/>} onDone={() => setToast(undefined)}/>}
    {dialog?.kind === 'add' ? <WorkspaceFolderDialog host={host} scope={dialog.mutation.scope} close={() => setDialog(undefined)}
      added={async (id, signal) => {
        if (!await associations.commitRegistration(dialog.mutation, id, signal)) return false;
        selectWorkspace(id);
        return true;
      }} />
      : dialog && <Modal closeLabel={tx('workspace:workspace-navigation.close-dialog')} open title={dialog.kind === 'remove' ? tx('workspace:workspace-navigation.unregister-value', { p0: dialog.name }) : tx('workspace:rename.workspace')} onClose={() => { if (!busy) setDialog(undefined); }}>
      {error && <p role="alert">{error}</p>}
      {dialog.kind === 'remove' ? <><p>{tx('workspace:workspace-navigation.only-the-navigation-registration-is-removed-sessions-cwd-history')}</p><Button variant="ghost" disabled={busy} onClick={() => void mutate(() => host.removeWorkspace(dialog.mutation.scope, dialog.id), dialog.mutation, dialog.id)}>{tx(catalog?.workspaces.find(row => row.id === dialog.id)?.removing ? 'workspace:workspace-navigation.retry-unregister' : 'workspace:workspace-navigation.unregister')}</Button></>
            : <form onSubmit={event => { event.preventDefault(); void mutate(async () => {
              await host.renameWorkspace(dialog.mutation.scope, dialog.id, name);
            }, dialog.mutation); }}><Input autoFocus disabled={busy} onKeyDown={event => { if (event.key === 'Enter' && (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault(); }} aria-label={tx('workspace:workspace-navigation.name')} value={name} onChange={event => setName(event.target.value)} /><Button variant="ghost" type="submit" disabled={busy || !name.trim()}>{tx('workspace:workspace-navigation.save-name')}</Button></form>}
    </Modal>}
  </>;
}

const UNAVAILABLE_GRACE_MS = 750;

function LiveSessionNode({ client, node, children, transition }: { client: AppServerClient; node: SessionNode; transition?: SessionTransition; children: (node: SessionNode) => ReactNode }) {
  const tx = useTranslation();
  const taskCopy = useTaskCopy(), locale = useLocale().active;
  const { records } = useTaskCatalog(client, true);
  const tasks = records.filter(row => forSession(row, node.id)).sort((a, b) => (a.scheduledAt ?? '').localeCompare(b.scheduledAt ?? ''));
  const activity = useClientSelector(client, state => {
    const view = state.views[node.id];
    const entry = sidebarThreadStatus(view, state.sessions.find(row => row.id === node.id));
    const connected = state.connection === 'connected';
    let runtimeStatus: SessionNode['runtimeStatus'];
    if (connected && entry != null) switch (entry.status.type) {
      case 'idle': runtimeStatus = { state: 'done', labels: [tx('workspace:status.idle')] }; break;
      case 'notLoaded': runtimeStatus = { state: 'done', labels: [tx('workspace:status.notLoaded')] }; break;
      case 'systemError': runtimeStatus = { state: 'error', labels: [tx('workspace:status.systemError')] }; break;
      case 'active': {
        const work = deriveSessionActivity(tx, entry.status.activeFlags, view);
        runtimeStatus = work.status === 'working'
          ? { state: 'ongoing', labels: [tx('workspace:status.running')] }
          : { state: 'warning', labels: work.labels };
        break;
      }
    }
    if (runtimeStatus?.state === 'done' && node.viewOpen && view?.background === 'unread') {
      runtimeStatus = { state: 'warning', labels: [tx('workspace:status.unread')] };
    }
    return { connected, generation: state.generation, synchronized: state.threadStatusSynchronized !== false,
      running: connected && entry?.status.type === 'active',
      runtimeStatus,
      observation: sessionObservation(tx, state, node.id, transition)
        || (runtimeStatus?.state === 'warning' ? runtimeStatus.labels.join(' · ') : '') };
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
    taskHover: tasks.length ? <section className={schedCss.hoverTasks}><strong>{taskCopy('title')}</strong>{tasks.slice(0, 2).map(task => <p key={task.id}>{task.title}<small>{task.rrule}</small>{task.scheduledAt && <small>{displayInstant(task.scheduledAt, locale).absolute}</small>}</p>)}{tasks.length > 2 && <p>{taskCopy('sidebar.more', { count: tasks.length - 2 })}</p>}</section> : undefined,
  });
}
