import { SearchDestination, useMessageSearchNavigation } from './agent/MessageSearchNavigation';
import type { SearchFocus } from '../presentation/workspace/WorkspaceBrowser';
import { AppDraft } from './agent/McpApp';
import { Toast } from '../presentation/primitives/Toast';
import { IconWarningOutline16 } from '../presentation/primitives/icons';
import { useToastNotice } from '../locale/use-toast-notice';
import { actionError } from '../bindings/action-error';
import { SubagentScope, SubagentSurface, SubagentAside } from './agent/Subagents';
import { useConversationPreferences } from './conversation-preferences';
import { FileLinks } from '../presentation/markdown/FileLinks';
import { Workbench, type WorkbenchHandle } from './components/Workbench';
import { WorkbenchPreviewRetention, ToolFileLinks } from './workbench-previews';
import { PreviewContentCache } from '../client/preview-content';
import { DetachedFirstSubmissions } from './new-conversation/DetachedFirstSubmissions';
import { useTranslation } from '../locale/react';
import { SettingsNavigationFeedback } from './settings/SettingsNavigationFeedback';
import { PeerNavigation } from './agent/PeerSession';
import { ConversationHeader } from './agent/ConversationHeader';
import { SessionPanelProvider } from './agent/session-panel-state';
import { BtwPanel } from './agent/BtwPanel';
import { DocumentTitle } from './DocumentTitle';
import { useClientSelector, selectShell, sameValue } from '../client/selectors';
import { ConversationWidthControls } from './agent/ConversationWidthControls';
import { ConversationLive } from './agent/ConversationLive';
import { ConversationSeat, ConversationStatus } from './agent/ConversationSeat';
import { ConversationQuestionPanels } from './agent/QuestionPanels';
import { readTheme, applyTheme } from './appearance';
import { Settings } from './settings/Settings';
import { OverlayScope } from '../presentation/primitives/DialogSurface';
import type { ProductHostWorkspaces, TemplatePreview } from '../../shared/workspaces/host';
import type { WorkbenchTarget } from '../../shared/workspaces/workbench';
import { HttpWorkspaceHost } from '../workspaces/http-host';
import { WorkspaceAuthority } from '../workspaces/authority';
import { WorkspaceAssociations } from '../workspaces/associations';
import { preferredWorkspace } from '../workspaces/preferred';
import { WorkspaceSelectionPreference } from '../workspaces/selection';
import { sameEndpoint } from '../../shared/workspaces/endpoint';
import { WorkspaceManager, WorkspaceActions, type WorkspaceRequest } from '../workspaces/WorkspaceManager';
import { WorkspaceNavigation } from '../workspaces/WorkspaceNavigation';
import { WorkspaceSessionAdmission } from '../workspaces/session-admission';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useActorRef, useSelector } from '@xstate/react';
import { shellNavigationMachine, isHomeRoute, committedRouteCurrent, draftSessionCurrent, type ShellNavigationActor } from './navigation/machine';
import { navigationPreferencesKey, readNavigationPreferences, restoreRoute, resumableViews, saveRoute } from './navigation/preferences';
import { RecentInactiveViews, recentViewSnapshot } from './navigation/recent-views';
import { SessionPins } from '../workspaces/session-pins';
import type { AppServerClient } from '../client/app-server';
import type { CompletedResponseView, SourceTarget } from '../../../protocol/app-server/v108';
import { CommandPanel, type CommandRequest } from './commands/CommandPanel';
import { type ResponseAction } from './commands/native';
import { available, commands } from './commands/registry';
import { activeAttempt, lineageSwitchSafe, json } from '../bindings/projection';
import { goalDock } from '../bindings/composer-context';

import { PreviewContext } from './components/ArtifactPreview';
import { ChangesReviewContext } from './changes-review';
import { PreviewWorkspaceOwner } from './preview-workspace';
import { PreviewWorkspace } from './components/PreviewWorkspace';
import { ArtifactResources } from '../client/artifacts';
import { ArtifactContext } from './components/Artifact';
import { AppFrame, type SidebarGeometry } from '../presentation/layout/AppFrame';
import { HomeSidebar } from '../presentation/sidebar/HomeSidebar';
import { PrimaryNavigationRail, type PrimaryNavigationItem } from '../presentation/sidebar/PrimaryNavigationRail';
import { NavigationGuardProvider, useNavigationGuard } from './settings/forms/guard';
import { ConnectionController } from '../connection/controller';
import { ConnectionFeedback } from './ConnectionFeedback';
import { RightPanel } from '../presentation/right-panel/RightPanel';
import { conversationCss } from '../presentation/agent/conversationCss';
import { Button } from '@/components/ui/button';
import { IconPanelLeftOutline16, IconQuestionOutline14 } from '../presentation/primitives/icons';
import { sessionDisplayTitle } from '../bindings/session-title';
import { sessionDeletionNotice } from '../bindings/session-deletion';
import { SessionDeletion } from './SessionDeletion';
import { userSettingsTarget, workspaceSettingsTarget, type SettingsTarget } from './settings/projection';
import { createOwnerLookup, settingsNavigationMachine } from './settings/machines/navigation';
import { RepairNotice } from './RepairNotice';
import { inspectionAcknowledger, RepairAcknowledgements } from './repair-notices';

import { ComposerDraft } from './composer/draft';
import { firstSubmissions } from './new-conversation/first-submit';
import { workflowSurfaceMachine, type WorkflowSurfaceActor } from './workflows/machines/surface';
import { createWorkflowPort } from './workflows/port';
import { WorkflowsSurface } from './workflows/ui/WorkflowsSurface';
import { HooksPage } from './resources/HooksPage';
import { ResourceSurface } from './resources/ResourceSurface';
import { IconPluginPinwheelOutline16 } from '../presentation/primitives/icons';
import {McpIcon} from './resources/mcp/McpIcon';
import { SidebarIcon } from '../presentation/sidebar/SidebarIcon';
import { NetworkIcon } from 'lucide-react';
import { FleetPage } from './FleetPage';
import { TaskManagerPage } from './scheduler/TaskManagerPage';
import { TaskDetail, TaskTabTitle } from './scheduler/TaskDetail';
import { TaskNavigationProvider, SchedulerNotices } from './scheduler/SessionTasks';
import { taskKey, parseTaskKey } from './scheduler/model';
import { schedCss } from './scheduler/schedCss';
import { readShellLayout, saveShellLayout } from './shell-preferences';

const defaultWorkspaceHost = new HttpWorkspaceHost();
type AppProps = { client: AppServerClient; workspaceHost?: ProductHostWorkspaces; connection?: ConnectionController };

function GuardedRail({ items, settings, searchFocus, expandSidebar, sidebarExpanded, ...rest }: {
  searchFocus: React.RefObject<SearchFocus | null>; expandSidebar: () => void; sidebarExpanded: boolean;
  label: string; activeId: string; items: readonly PrimaryNavigationItem[];
  settings: PrimaryNavigationItem; feedback?: React.ReactNode;
}) {
  const guard = useNavigationGuard();
  const [request, setRequest] = useState<{ from: HTMLElement | null }>();
  useLayoutEffect(() => {
    const shortcut = (event: KeyboardEvent) => {
      const mac = /Mac|iPhone|iPad/.test(navigator.platform);
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey || event.shiftKey ||
        event.metaKey !== mac || event.ctrlKey === mac || event.key.toLowerCase() !== 'k' ||
        document.querySelector('dialog[open], [aria-modal="true"], [role="dialog"]:not([hidden])')) return;
      event.preventDefault();
      const from = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      guard.guard(() => {
        if (rest.activeId !== 'home') items.find(item => item.id === 'home')?.select();
        setRequest({ from });
      });
    };
    window.addEventListener('keydown', shortcut);
    return () => window.removeEventListener('keydown', shortcut);
  }, [guard, items, rest.activeId]);
  useLayoutEffect(() => {
    if (!request || rest.activeId !== 'home') return;
    if (!sidebarExpanded) { expandSidebar(); return; }
    const frame = requestAnimationFrame(() => {
      searchFocus.current?.reveal(request.from);
      setRequest(undefined);
    });
    return () => cancelAnimationFrame(frame);
  }, [request, rest.activeId, sidebarExpanded, expandSidebar, searchFocus]);
  const wrap = (item: PrimaryNavigationItem) => ({ ...item, select: () => guard.guard(item.select) });
  return <PrimaryNavigationRail {...rest} items={items.map(wrap)} settings={wrap(settings)} />;
}
/** Browser-session owners outlive the disposable rendered projection. */
export function App({ client, workspaceHost = defaultWorkspaceHost, connection: providedConnection }: AppProps) {
  const workspaceAuthority = useMemo(() => new WorkspaceAuthority(workspaceHost), [workspaceHost]);
  const admission = useMemo(() => new WorkspaceSessionAdmission(workspaceAuthority, client), [workspaceAuthority, client]);
  useEffect(() => client.setSessionAdmission(admission.admit), [client, admission]);
  const connection = useMemo(() => providedConnection ?? new ConnectionController(client), [providedConnection, client]);
  const repairAcknowledgements = useMemo(() => new RepairAcknowledgements(), []);
  const settings = useActorRef(settingsNavigationMachine, { input: {
    lookup: createOwnerLookup(workspaceHost, client),
    inspected: inspectionAcknowledger(client, repairAcknowledgements),
  } });
  const [preferences] = useState(readNavigationPreferences);
  const savedRoute = restoreRoute(preferences, client.getSnapshot());
  const [composerDraft] = useState(() => new ComposerDraft());
  const shellForCatalogs = useRef<ShellNavigationActor | undefined>(undefined);
  const workflows = useActorRef(workflowSurfaceMachine, { input: { ports: scope => {
    const shell = shellForCatalogs.current;
    const sessionId = shell && navigationSession(shell);
    const snapshot = client.getSnapshot();
    const executionSession = sessionId ? (snapshot.views[sessionId]?.summary ?? snapshot.sessions.find(session => session.id === sessionId)) : undefined;
    return createWorkflowPort({ client, host: () => workspaceHost, hostAuthority: workspaceAuthority.capture(), scope, executionSession });
  } } });
  const initialRoute = savedRoute?.kind === 'new-conversation' ? { kind: 'new-conversation' as const }
    : savedRoute?.kind === 'session' && !client.isAttachmentControlCurrent(savedRoute.sessionId, client.getSnapshot().views[savedRoute.sessionId]?.attachmentObservation) ? undefined : savedRoute;
  const navigation = useActorRef(shellNavigationMachine, { input: { client, settings, host: workspaceHost, workspaces: workspaceAuthority, workflows, route: initialRoute } });
  shellForCatalogs.current = navigation;
  return <AppSurface composerDraft={composerDraft} client={client} workspaceHost={workspaceHost} workspaceAuthority={workspaceAuthority} connection={connection} navigation={navigation} repairAcknowledgements={repairAcknowledgements} workflows={workflows}/>;
}
function navigationSession(shell: ShellNavigationActor): string | undefined {
  const pending = shell.getSnapshot().context.pending?.destination;
  if (pending && 'sessionId' in pending) return pending.sessionId;
  const home = shell.getSnapshot().context.home;
  return home.kind === 'session' || home.kind === 'session-draft' ? home.sessionId : undefined;
}
/** Route rendering and gestures; it owns no native admission or actor lifetime. */
export function AppSurface({ client, workspaceHost, workspaceAuthority, connection, navigation: shell, composerDraft, repairAcknowledgements, workflows }: { composerDraft: ComposerDraft; client: AppServerClient; workspaceHost: ProductHostWorkspaces; workspaceAuthority: WorkspaceAuthority; connection: ConnectionController; navigation: ShellNavigationActor; repairAcknowledgements: RepairAcknowledgements; workflows: WorkflowSurfaceActor }) {
  const fileWorkbench = useRef<WorkbenchHandle>(null);
  const [initialSidebarPreference] = useState(readShellLayout);
  const tx = useTranslation();
  const state = useClientSelector(client, selectShell, sameValue);
  const fileAuthority = useSyncExternalStore(workspaceAuthority.subscribe, workspaceAuthority.getRevision);
  const associations = useMemo(() => new WorkspaceAssociations(client, workspaceAuthority), [client, workspaceAuthority]);
  useEffect(() => associations.start(), [associations]);
  const navigationActor = shell.getSnapshot().context.settings;
  const previewCache = useMemo(() => new PreviewContentCache(), [client, workspaceHost, workspaceAuthority]);
  const previewOwner = useMemo(() => new PreviewWorkspaceOwner(client, workspaceHost, workspaceAuthority, previewCache), [client, workspaceHost, workspaceAuthority, previewCache]);
  const workbenchPreviews = useMemo(() => new WorkbenchPreviewRetention(client, workspaceAuthority, previewCache), [client, workspaceAuthority, previewCache]);
  useEffect(() => workbenchPreviews.start(), [workbenchPreviews]);
  const previews = useSyncExternalStore(previewOwner.subscribe, previewOwner.getSnapshot);
  useEffect(() => previewOwner.start(), [previewOwner]);
  const [previewFocus, setPreviewFocus] = useState(0);
  const [previewReturnFocus, setPreviewReturnFocus] = useState(0);
  const previewOpener = useRef<HTMLElement | null>(null);
  const [workbenchFullscreen, setWorkbenchFullscreen] = useState(false);
  const returnPreviewFocus = () => setPreviewReturnFocus(value => value + 1);
  useLayoutEffect(() => {
    if (!previewReturnFocus) return;
    const opener = previewOpener.current;
    const target = opener?.isConnected && !opener.closest('[inert]') && opener.checkVisibility() ? opener : (opener?.hasAttribute('data-side-question-toggle') ? document.querySelector<HTMLElement>('[data-side-question-toggle]') : null) ?? document.querySelector<HTMLElement>('[data-preview-toggle]') ?? document.querySelector<HTMLElement>('#conversation-view');
    target?.focus({ preventScroll: true });
  }, [previewReturnFocus]);
  const collapsePanel = () => { previewOwner.collapse(); returnPreviewFocus(); };
  const [theme, setTheme] = useState(readTheme);
  useLayoutEffect(() => applyTheme(theme), [theme]);
  const [displayPreferences] = useConversationPreferences();
  useLayoutEffect(() => { document.body.style.setProperty('--dsh-content-font-size', `${displayPreferences.fontSize}px`); }, [displayPreferences.fontSize]);
  const [requestedConversationMode, setConversationMode] = useState<'chat' | 'trajectory'>('chat');
  const conversationMode = displayPreferences.codingView ? requestedConversationMode : 'chat';
  const [preferences] = useState(readNavigationPreferences);
  const [workspaceSelection] = useState(() => {
    let storage: Storage | undefined;
    try { storage = globalThis.localStorage; } catch {  }
    return new WorkspaceSelectionPreference(storage);
  });
  const endpoint = state.endpoint ?? '';
  const initialViews = sameEndpoint(preferences.endpoint, state.endpoint) ? resumableViews(preferences.openViews, state) : [];
  const [openViews, setOpenViews] = useState<string[]>(initialViews);
  const routeState = useSelector(shell, snapshot => snapshot);
  useEffect(() => { const subscription = shell.subscribe(() => client.recheckAdmissions()); return () => subscription.unsubscribe(); }, [shell, client]);
  const previewCurrent = useMemo(() => { const context = routeState.context; return () => shell.getSnapshot().context === context; }, [shell, routeState.context]);
  const primaryRoute = routeState.context.route;
  const home = isHomeRoute(primaryRoute);
  const center = routeState.context.home;
  const settingsOpen = primaryRoute.kind === 'settings';
  const draftBinding = routeState.context.binding;
  const selected = center.kind === 'session' || center.kind === 'session-draft' ? center.sessionId : undefined;
  const searchFocus = useRef<SearchFocus>(null);
  const command = routeState.context.command;
  const restored = routeState.context.restored;
  const commandCurrent = () => !!command && shell.getSnapshot().context.command === command && shell.getSnapshot().context.route === command.route && client.getSnapshot().generation === command.generation;
  const draftWorkspaceSession = center.kind === 'new-conversation' ? routeState.context.draftWorkspaceSession : undefined;
  useEffect(() => associations.select(selected ?? draftWorkspaceSession), [associations, selected, draftWorkspaceSession]);
  const workspaceAssociations = useSyncExternalStore(associations.subscribe, associations.getSnapshot);
  const selectedCwd = state.sessions.find(row => row.id === selected)?.cwd ?? (selected ? state.views[selected]?.summary?.cwd ?? state.views[selected]?.settings?.cwd : undefined);
  const associatedWorkspace = useSyncExternalStore(associations.subscribe, () => {
    const association = selected ? associations.getSnapshot().entries.get(selected) : undefined;
    return association?.cwd === selectedCwd ? association?.confirmed?.workspaceId : undefined;
  });
  const workspace = selected ? associatedWorkspace : center.kind === 'new-conversation' ? center.workspaceId : undefined;
  function openWorkflows() {
    const catalog = workspaceAuthority.getCatalog();
    if (workspace && sameEndpoint(catalog?.endpoint, client.getSnapshot().endpoint) && catalog?.workspaces.some(row => row.id === workspace)) {
      workflows.getSnapshot().context.library.send({ type: 'PREFER', workspaceId: workspace });
    }
    shell.send({ type: 'WORKFLOWS' });
  }
  const retirePendingSidebarNavigation = useCallback(() => shell.send({ type: 'SIDEBAR.DISMISS' }), [shell]);
  const openSettings = (target: SettingsTarget) => shell.send({ type: 'SETTINGS', destination: { type: 'OPEN', target } });
  const openConnectionSettings = () => shell.send({ type: 'SETTINGS', destination: { type: 'OPEN.CONNECTION' } });
  const [consumed, setConsumed] = useState<{ id: string; sequence: number }>();
  const resumeViews = JSON.stringify(resumableViews(openViews, state));
  const [error, setError] = useToastNotice();
  const [deletingSession, setDeletingSession] = useState<string>();
  const [presentationAuthority, setPresentationAuthority] = useState(state.authorityRevision);
  const pinScope = JSON.stringify([state.endpoint, state.authorityId]);
  const pins = useMemo(() => {
    let storage: Storage | undefined;
    try { storage = globalThis.localStorage; } catch {  }
    return new SessionPins(pinScope, storage);
  }, [pinScope]);
  const recent = useMemo(() => new RecentInactiveViews(
    () => recentViewSnapshot(client.getSnapshot(), new Set(pins.getSnapshot()), navigationSession(shell)),
    (id, claim) => client.releaseHeldView(id, claim),
  ), [client, pins, shell]);
  if (presentationAuthority !== state.authorityRevision) {
    setPresentationAuthority(state.authorityRevision);
    setOpenViews([]);
    setDeletingSession(undefined); setError(''); setConsumed(undefined);
    recent.reset();
  }

  useEffect(() => { if (center.kind === 'session' || center.kind === 'session-draft') { client.restoreViews([center.sessionId]); setOpenViews(open => open.includes(center.sessionId) ? open : [...open, center.sessionId]); } }, [client, center]);
  useEffect(() => {
    recent.setListener(evicted => setOpenViews(open => {
      const keep = navigationSession(shell);
      const next = open.filter(id => id === keep || !evicted.includes(id));
      return next.length === open.length ? open : next;
    }));
    const stopClient = client.subscribe(() => recent.sync());
    const stopPins = pins.subscribe(() => recent.sync());
    recent.sync();
    return () => { recent.setListener(undefined); stopClient(); stopPins(); };
  }, [client, pins, recent, shell]);
  useEffect(() => { recent.show(selected); }, [recent, selected]);

  const selectedView = selected ? state.views[selected] : center.kind === 'new-conversation' && routeState.context.draftSession ? state.views[routeState.context.draftSession.sessionId] : undefined;
  const view = selectedView?.deleting && !selectedView.target ? undefined : selectedView;
  const activeSessionId = view?.id ?? (!selectedView?.deleting ? selected : undefined);
  const activeSummary = activeSessionId ? (state.sessions.find(session => session.id === activeSessionId) ?? view?.summary) : undefined;
  const sideQuestionAvailable = !!view && (!!client.getSnapshot().capabilities?.delivery_access || !!client.auxiliary.snapshot(view.id));
  const openSideQuestion = () => { previewOpener.current = document.activeElement as HTMLElement; previewOwner.showWorkbench(); fileWorkbench.current?.openSideQuestion(); };
  const workbenchTarget: WorkbenchTarget | undefined = view?.summary
    ? { session_id: view.id, active_node: view.summary.active_node }
    : center.kind === 'new-conversation' && workspace ? { workspace_id: workspace } : undefined;
  useLayoutEffect(() => previewOwner.selectSession(selected), [previewOwner, selected]);
  const artifacts = useMemo(() => selected && view?.target ? new ArtifactResources(client, selected) : undefined, [client, selected, view?.target, state.generation, state.authorityRevision, fileAuthority]);
  useEffect(() => () => artifacts?.dispose(), [artifacts]);
  const connected = state.connection === 'connected';
  const attached = home && center.kind === 'session' && !view?.deleting && connected && view?.attachmentIntent === 'wanted' && view.attachment === 'attached';
  const commandOpen = !!command && command.route.kind === 'session' && command.route.sessionId === selected && commandCurrent();
  const commandable = () => {
    if (!home || center.kind !== 'session') return;
    const currentState = client.getSnapshot();
    const view = selected ? currentState.views[selected] : undefined;
    if (view && firstSubmissions(client).session(view.id) && !['admitted', 'discarded'].includes(firstSubmissions(client).session(view.id)!.phase)) return;
    if (!view || currentState.connection !== 'connected' || view.attachment !== 'attached' || view.attachmentIntent !== 'wanted' || view.modelMutation || view.snapshot?.shutting_down || view.snapshot?.durability_failure) return;
    return view;
  };
  const invokeCommand = (request: CommandRequest | { id: 'new' } | { id: 'compact' }) => {
    const view = commandable();
    if (!view) return;
    const definition = commands.find(item => item.id === request.id);
    if (definition && !available(definition, activeAttempt(view.snapshot), !!view.snapshot?.goal, lineageSwitchSafe(view))) return;
    if (request.id === 'new') { createInWorkspace(workspace); return; }
    if (request.id === 'compact') {
      client.compact(view.id, () => setConsumed(previous => ({ id: 'compact', sequence: (previous?.sequence ?? 0) + 1 })));
      if (command && commandCurrent()) shell.send({ type: 'COMMAND.CLOSE', command });
      return;
    }
    if (request.id === 'goal' && goalDock(view.snapshot)) {
      document.querySelector<HTMLElement>('[data-goal-dock] button')?.focus();
      setConsumed(previous => ({ id: 'goal', sequence: (previous?.sequence ?? 0) + 1 }));
      return;
    }
    shell.send({ type: 'COMMAND', request });
  };
  const transitionResponse = (action: ResponseAction, response: CompletedResponseView) => {
    const view = commandable();
    if (view) shell.send({ type: 'OPEN', destination: { kind: 'transition', sessionId: view.id, action, response } });
  };
  const publishedVersion = routeState.context.publication?.intent?.destination;
  const messageVersionFocus = publishedVersion?.kind === 'node' && publishedVersion.sessionId === activeSessionId
    ? publishedVersion : undefined;
  const destination = routeState.context.pending?.destination;
  const searchNavigation = useMessageSearchNavigation(client, selected, routeState.context.intentRevision,
    destination?.kind === "session" ? destination.sessionId : undefined);
  const sessionTransition = routeState.context.retry
    ? { sessionId: routeState.context.retry.view.id, action: routeState.context.retry.edited ? 'edit' as const : 'retry' as const }
    : destination?.kind === 'fork-session' ? { sessionId: destination.sessionId, action: 'fork' as const }
    : destination?.kind === 'retry-message' ? { sessionId: destination.sessionId, action: destination.replacementText !== undefined ? 'edit' as const : 'retry' as const }
    : destination?.kind === 'transition' && (destination.action === 'fork' || destination.action === 'retry') ? { sessionId: destination.sessionId, action: destination.action } : undefined;
  const forkingResponse = destination?.kind === 'transition' && destination.action === 'fork' ? destination.response : undefined;
  const runGlobal = (action: () => Promise<unknown>, current: () => boolean = () => true) => {
    const generation = client.getSnapshot().generation; setError('');
    void action().catch(cause => { if (generation === client.getSnapshot().generation && current()) setError(actionError(cause)); });
  };
  const [preferencesApplied, setPreferencesApplied] = useState(false);
  useEffect(() => {
    if (!endpoint || state.connection !== 'connected' || settingsOpen || preferencesApplied) return;
    setPreferencesApplied(true);
    const owner = shell.getSnapshot().context, native = client.getSnapshot();
    const route = restoreRoute(preferences, native);
    if (!route || owner.intentRevision !== 0 || owner.pending) return;
    const views = resumableViews(preferences.openViews, native);
    setOpenViews(views);
    recent.restore(views);
    if (route.kind === 'session') shell.send({ type: 'OPEN', destination: { kind: 'restore-session', sessionId: route.sessionId, sidebar: false } });
    else if (!sameValue(owner.route, route)) {
      if (route.kind === 'workflows') shell.send({ type: 'WORKFLOWS' });
      else if (route.kind === 'schedules') shell.send({ type: 'SCHEDULES' });
      else if (route.kind === 'fleets') shell.send({ type: 'FLEETS' });
      else if (route.kind === 'new-conversation') shell.send({ type: 'DRAFT' });
      else shell.send({ type: 'RESOURCES', module: route.kind });
    }
  }, [client, shell, endpoint, preferences, state.connection, settingsOpen, preferencesApplied]);
  const resumeRoute = JSON.stringify(saveRoute(routeState.context, JSON.parse(resumeViews)));
  useEffect(() => {
    if (!endpoint || state.connection !== 'connected' || settingsOpen || !preferencesApplied) return;
    const context = shell.getSnapshot().context;
    if (context.control !== routeState.context.control || context.route.kind !== 'new-conversation' || context.route.workspaceId || context.pending) return;
    const saved = restoreRoute(preferences, client.getSnapshot());
    const remembered = workspaceSelection.read(endpoint) ?? (saved?.kind === 'new-conversation' ? saved.workspaceId : undefined);
    const workspaceId = preferredWorkspace(associations.getSnapshot(), client.getSnapshot(), context.draftWorkspaceSession, remembered);
    if (workspaceId) shell.send({ type: 'DRAFT.WORKSPACE', workspaceId });
  }, [associations, workspaceAssociations, workspaceSelection, client, shell, routeState.context.control, center, endpoint, state.connection, settingsOpen, preferences, preferencesApplied]);
  useEffect(() => {
    try {
      const current = shell.getSnapshot().context;
      if (current !== routeState.context || current.pending?.destination.kind === 'restore-session') return;
      if (endpoint && preferencesApplied) localStorage.setItem(navigationPreferencesKey, json({ endpoint, openViews: JSON.parse(resumeViews), route: JSON.parse(resumeRoute) }));
    } catch {  }
  }, [shell, routeState.context, endpoint, resumeViews, resumeRoute, preferencesApplied]);
  const focusSession = (id?: string) => {
    if (id) shell.send({ type: 'OPEN', destination: { kind: 'session', sessionId: id, sidebar: false } });
    else shell.send({ type: 'DRAFT' });
  };
  const open = (id: string, command?: CommandRequest, sidebar?: SidebarGeometry, node?: { nodeId?: string; conversationId: string }) => {
    shell.send({ type: 'OPEN', destination: { kind: 'session', sessionId: id, sidebar: !!sidebar?.overlay, command, ...node } });
    if (navigationSession(shell) === id) recent.show(id);
  };
  const closeView = (id: string) => {
    recent.forget(id);
    const remaining = openViews.filter(item => item !== id);
    setOpenViews(remaining);
    if (selected === id) focusSession(remaining[0]);
    runGlobal(() => client.release(id));
  };
  const closeAllViews = () => {
    const closing = [...openViews];
    recent.reset();
    setOpenViews([]); shell.send({ type: 'DRAFT' });
    runGlobal(() => Promise.all(closing.map(id => client.release(id))));
  };
  const focusDraft = () => document.querySelector<HTMLTextAreaElement>('[data-resident-composer] textarea')?.focus();
  const rememberWorkspace = (id: string) => {
    const native = client.getSnapshot(), catalog = workspaceAuthority.getCatalog(), route = shell.getSnapshot().context.route;
    if (!native.endpoint || !sameEndpoint(catalog?.endpoint, native.endpoint) || !catalog?.workspaces.some(row => row.id === id)
      || route.kind !== 'new-conversation' || route.workspaceId !== id) return;
    const intent = workspaceSelection.select(native.endpoint, id);
    if (intent) runGlobal(() => workspaceHost.selectWorkspace({ authorityId: catalog.authorityId, endpoint: catalog.endpoint }, id, intent), () => workspaceSelection.current(intent));
    try { localStorage.setItem(navigationPreferencesKey, json({ endpoint: native.endpoint, openViews: resumableViews(openViews, native), route: saveRoute(shell.getSnapshot().context, openViews) })); } catch {  }
  };
  const createInWorkspace = (id = workspace, remember = false) => {
    shell.send({ type: 'DRAFT', workspaceId: id });
    if (remember && id) rememberWorkspace(id);
    focusDraft();
  };
  const newConversationCurrent = useMemo(() => committedRouteCurrent(shell), [shell, routeState.context.control, state.generation, state.authorityRevision]);
  const startupCurrent = useMemo(() => routeState.context.draftSession ? draftSessionCurrent(shell, routeState.context.draftSession.intent) : newConversationCurrent, [shell, routeState.context.draftSession, newConversationCurrent]);
  const openOwningSettings = (owner: SourceTarget) => {
    if (owner.kind === 'user') openSettings(userSettingsTarget);
    else shell.send({ type: 'SETTINGS', destination: { type: 'OPEN.OWNER', directory: owner.directory } });
  };
  const openTaskSession = (id: string) => open(id);
  const [setup, setSetup] = useState<{ id: string; authorityId: string; preview: TemplatePreview }>();
  const [manager, setManager] = useState<{request:WorkspaceRequest; current:()=>boolean; panel:boolean; key:number}>();
  const catalog = workspaceAssociations.catalog;
  const mutation = home && connected && catalog?.workspaceManagement && workspaceHost.createManagedWorkspace ? associations.captureMutation(catalog) : undefined;
  const manage = mutation ? (request: WorkspaceRequest) => {
    const routeCurrent = committedRouteCurrent(shell);
    setManager(previous => ({request, current: () => routeCurrent() && mutation.current(), panel:request.page === 'manage', key:(previous?.key ?? 0)+1}));
  } : undefined;
  const managerOpen = manager && manage && manager.current();
  const conversationVisible = home && !(managerOpen && manager.panel);
  return <WorkspaceActions value={manage}><ToolFileLinks.Provider value={(file, source) => { previewOwner.showWorkbench(); void fileWorkbench.current?.openFile(file.path, file.line, source); }}><TaskNavigationProvider value={{ openTask: (task, title) => { previewOwner.showWorkbench(); fileWorkbench.current?.openTask(taskKey(task), title); }, openTasks: () => shell.send({ type: 'SCHEDULES' }) }}><SubagentScope onMode={setConversationMode} client={client} sessionId={activeSessionId} openAside={(id, title) => { previewOwner.showWorkbench(); fileWorkbench.current?.openAgent(id, title); }}><PreviewContext value={{ openPreview: artifact => { previewOpener.current = document.activeElement as HTMLElement; previewOwner.openPreview(artifact); setPreviewFocus(value => value + 1); }, download: artifact => { void previewOwner.download(artifact); } }}><ChangesReviewContext value={request => { previewOpener.current=document.activeElement as HTMLElement; previewOwner.showWorkbench(); fileWorkbench.current?.openChanges(request); }}><NavigationGuardProvider><AppFrame home={home} initialSidebarPreference={initialSidebarPreference} onSidebarPreferenceChange={saveShellLayout} sidebarPublication={routeState.context.publication} dismissSidebarLabel={tx('sidebar:toggle.dismiss')} onSidebarDismiss={retirePendingSidebarNavigation}
    primary={geometry => <GuardedRail {...geometry} searchFocus={searchFocus} label={tx('sidebar:navigation.label')} activeId={home ? 'home' : primaryRoute.kind}
      items={[
        { id: 'home', label: tx('sidebar:navigation.home'), icon: <SidebarIcon name="house"/>, controls: 'home-sidebar', expanded: geometry.sidebarExpanded, select: () => { if (home) geometry.expandSidebar(); else shell.send({ type: 'HOME' }); } },
        { id: 'workflows', label: tx('workflows:nav.label'), icon: <SidebarIcon name="workflow"/>, select: openWorkflows },
        { id: 'subagents', label: tx('resources:subagents.nav'), icon: <SidebarIcon name="bot"/>, select: () => shell.send({type:'RESOURCES',module:'subagents'}) },
        { id: 'mcp', label: tx('resources:mcp.title'), icon: <McpIcon size={18}/>, select: () => shell.send({type:'RESOURCES',module:'mcp'}) },
        { id: 'python', label: tx('resources:python.title'), icon: <SidebarIcon name="braces"/>, select: () => shell.send({type:'RESOURCES',module:'python'}) },
        { id: 'hooks', label: tx('resources:hooks.title'), icon: <SidebarIcon name="webhook"/>, select: () => shell.send({type:'RESOURCES',module:'hooks'}) },
        { id: 'skills', label: tx('resources:skills.title'), icon: <SidebarIcon name="sparkles"/>, select: () => shell.send({type:'RESOURCES',module:'skills'}) },
        { id: 'plugins', label: tx('resources:plugins.title'), icon: <IconPluginPinwheelOutline16 size={18}/>, select: () => shell.send({type:'RESOURCES',module:'plugins'}) },
        { id: 'fleets', label: tx('sidebar:navigation.fleets'), icon: <NetworkIcon size={18}/>, select: () => shell.send({ type: 'FLEETS' }) },
        { id: 'schedules', label: tx('sidebar:navigation.schedules'), icon: <SidebarIcon name="clock"/>, select: () => shell.send({ type: 'SCHEDULES' }) },
      ]}
      settings={{ id: 'settings', label: tx('settings:settings.settings'), icon: <SidebarIcon name="settings"/>, select: () => shell.send({ type: 'SETTINGS' }) }}
      feedback={<ConnectionFeedback client={client} connection={connection} wide={false} settings={openConnectionSettings}/>}/>}
    sidebar={geometry => <HomeSidebar width={geometry.width} toggleSidebar={geometry.toggleSidebar} startSession={() => { createInWorkspace(workspace); geometry.dismissSidebar(); }}
      browser={<WorkspaceNavigation searchFocus={searchFocus} cancelPendingMessage={searchNavigation.cancelPending} openMessage={hit => {
        searchNavigation.navigate(hit, id => { setConversationMode('chat'); open(id, undefined, geometry); });
      }} dismissSidebar={geometry.dismissSidebar} pins={pins} transition={sessionTransition} associations={associations} key={JSON.stringify([state.authorityRevision, state.endpoint ?? endpoint, state.generation])} host={workspaceHost} client={client} state={state} endpoint={endpoint}
        metadataChanged={removed => { if (removed && center.kind === 'new-conversation' && center.workspaceId === removed) shell.send({ type: 'DRAFT' }); }}
        workspaceSettings={(id, label) => { openSettings(workspaceSettingsTarget(id, label)); geometry.dismissSidebar(); }} workspace={workspace} selected={selected}
        draft={center.kind === 'new-conversation' && workspace ? { workspaceId: workspace, binding: String(draftBinding), focus: focusDraft } : undefined} selectWorkspace={id => { createInWorkspace(id, true); geometry.dismissSidebar(); }}
        openSession={id => open(id, undefined, geometry)} openViews={openViews} closeView={closeView} closeAllViews={closeAllViews} createSession={id => { createInWorkspace(id, true); geometry.dismissSidebar(); }} deleteSession={setDeletingSession}
        forkSession={id => shell.send({ type: 'OPEN', destination: { kind: 'fork-session', sessionId: id, sidebar: !!geometry.overlay } })} />}/>}
    rightOpen={conversationVisible && previews.mode !== 'collapsed'} rightPanel={geometry => <RightPanel docked={previews.mode !== 'preview'} {...geometry} fullscreen={previews.mode === 'workbench' ? workbenchFullscreen : previews.mode === 'preview' && previews.workspace?.fullscreen} open={home && previews.mode !== 'collapsed'} title={previews.mode === 'preview' ? tx('artifacts:workspace.title') : tx('artifacts:workbench.start')}>
      <Workbench renderSideQuestion={sideQuestionAvailable ? visible => <BtwPanel client={client} sessionId={view!.id} visible={visible} close={collapsePanel}/> : undefined} renderTaskTitle={(id, fallback) => <TaskTabTitle client={client} identity={id} fallback={fallback}/>} renderTask={id => { const task = parseTaskKey(id); return task && <div className={schedCss.taskTab}><TaskDetail client={client} sessionId={activeSessionId} task={task} openSession={openTaskSession}/></div>; }} renderAgent={(id, visible) => <SubagentAside id={id} visible={visible}/>} fileRef={fileWorkbench} key={JSON.stringify([state.generation, state.authorityRevision, selected, view?.target, workbenchTarget, fileAuthority])} closePanel={resetPresentation=>{if(resetPresentation)setWorkbenchFullscreen(false);collapsePanel();}} host={workspaceHost} previews={workbenchPreviews} scope={workspaceAuthority.getCatalog()} target={workbenchTarget} active={home} visible={previews.mode === 'workbench'} floatingVisible={previews.mode === 'workbench' || previews.mode === 'collapsed'} fullscreen={workbenchFullscreen || !geometry.canShow} toggleFullscreen={() => { if (!geometry.canShow) {setWorkbenchFullscreen(false);collapsePanel();} else setWorkbenchFullscreen(value => !value); }}/>
      <PreviewWorkspace active={home} openSideQuestion={sideQuestionAvailable ? openSideQuestion : undefined} openWorkbench={() => previewOwner.showWorkbench()} owner={previewOwner} snapshot={previews} focusRequest={previewFocus} returnFocus={returnPreviewFocus}/>
    </RightPanel>}
    overlay={<><SchedulerNotices client={client}/><SettingsNavigationFeedback navigation={navigationActor}/></>}>
    {Object.values(state.views).filter(item => item.deletionRecovery).map(item => <section key={item.id} className="notice" aria-label={tx('common:app.deletion-recovery-for-value', { p0: sessionDisplayTitle(tx, item.summary) })}>
      <p>{sessionDisplayTitle(tx, item.summary)}: {item.deletionRecovery === 'committed_cleanup_pending' ? tx('common:app.session-removed-cleanup-is-still-pending') : tx('common:app.deletion-durability-needs-verification')}</p>
      <Button variant="ghost" disabled={!connected || item.recoveringDeletion} onClick={() => runGlobal(async () => {
        const result = await client.recoverSessionDeletion(item.id);
        if (result && result.status !== 'deleted' && result.status !== 'not_found') setError(sessionDeletionNotice(result));
      })}>{item.recoveringDeletion ? tx('common:app.recovering-deletion') : tx('common:app.retry-deletion-recovery')}</Button>
    </section>)}
    {searchNavigation.preview}
    <DetachedFirstSubmissions client={client} binding={String(draftBinding)} active={!!selected}/>
    {(previews.problem || previews.downloadError) && <Toast key={previews.problem ?? previews.downloadError} text={previews.problem ? tx(`artifacts:workspace.limit-${previews.problem}`) : tx(previews.downloadError === 'capacity' ? 'artifacts:workspace.download-capacity' : 'artifacts:workspace.download-failed')} holdMs={6000} icon={<IconWarningOutline16/>} actions={[{ label: tx('common:app.dismiss-notice'), onClick: () => previewOwner.dismissProblem() }]} onDone={() => previewOwner.dismissProblem()}/> }
    {(error || routeState.context.error) && <Toast key={error ? `action:${error.sequence}` : routeState.context.error} text={error?.text ?? routeState.context.error!} holdMs={6000} icon={<IconWarningOutline16/>} actions={[{ label: tx('common:app.dismiss-notice'), onClick: () => { setError(''); shell.send({ type: 'DISMISS.ERROR' }); } }]} onDone={() => { setError(''); shell.send({ type: 'DISMISS.ERROR' }); }}/> }
    {/* Native automatic configuration repairs: nonblocking, never a modal,
        and silent for a healthy source. View details opens the exact owner,
        which acknowledges the receipt once it has presented its details. */}
    <RepairNotice client={client} acknowledgements={repairAcknowledgements}
      viewDetails={({ source, authorityId, receiptId }) => shell.send({ type: 'SETTINGS', destination: { type: 'OPEN.REPAIRS', source, inspection: { authorityId, receiptId } } })} />
    {state.uncertain.some(item => !item.sessionId) && <div className="notice" role="status">{tx('common:app.a-global-operation-needs-verification-review-connection-settings')}</div>}
    {deletingSession && <SessionDeletion key={JSON.stringify([state.authorityRevision, deletingSession])} client={client} sessionId={deletingSession} title={sessionDisplayTitle(tx, state.sessions.find(session => session.id === deletingSession) ?? state.views[deletingSession]?.summary)} close={() => setDeletingSession(undefined)} deleted={() => {
      const remaining = openViews.filter(id => id !== deletingSession);
      setOpenViews(remaining);
      if (selected === deletingSession) {
        const next = remaining[0] ?? client.getSnapshot().sessions.find(session => session.id !== deletingSession)?.id;
        if (next) open(next); else focusSession();
      }
    }}/>}
    <DocumentTitle client={client} sessionId={home || settingsOpen ? activeSessionId : undefined}/>
    <OverlayScope className="primary-page" active={settingsOpen}>
      <Settings visible={settingsOpen} associations={associations} navigation={navigationActor} connection={connection} client={client} host={workspaceHost} theme={theme} setTheme={setTheme} />
    </OverlayScope>
    {primaryRoute.kind === 'fleets' && <FleetPage key={JSON.stringify([state.generation, state.authorityRevision, state.connection])} client={client} sessions={state.sessions} currentSession={activeSessionId} workspaces={{ host: workspaceHost, associations }} openSession={(id, conversationId) => open(id, undefined, undefined, {conversationId})}/>}
    {primaryRoute.kind === 'schedules' && <TaskManagerPage client={client} sessionId={activeSessionId} openSession={openTaskSession}/>}
    {primaryRoute.kind === 'workflows' && <WorkflowsSurface surface={workflows} authority={workspaceAuthority} />}
    {primaryRoute.kind === 'hooks' && <OverlayScope key={`hooks:${state.authorityRevision}`} className="primary-page" active><HooksPage client={client} session={activeSummary}/></OverlayScope>}
    {(['subagents','mcp','python','skills','plugins'] as const).map(module=><OverlayScope key={`${module}:${state.authorityRevision}`} className="primary-page" active={primaryRoute.kind===module}><ResourceSurface module={module} visible={primaryRoute.kind===module} client={client} host={workspaceHost} authority={workspaceAuthority} associations={associations} initialWorkspace={workspace} executionSession={activeSummary}
      pluginFocus={primaryRoute.kind === 'plugins' ? primaryRoute.pluginFocus : undefined}
      openPlugin={pluginFocus => shell.send({ type: 'RESOURCES', module: 'plugins', pluginFocus })} /></OverlayScope>)}
    {managerOpen && manager && catalog && <WorkspaceManager key={manager.key} current={manager.current} panel={manager.panel} showPanel={() => setManager({...manager,panel:true})} request={manager.request} host={workspaceHost} associations={associations} rows={catalog.workspaces} active={selected ? associatedWorkspace : undefined}
      setup={(id, preview) => setSetup({ id, preview, authorityId: catalog.authorityId })}
      close={() => setManager(undefined)} removed={id => { if (center.kind === 'new-conversation' && center.workspaceId === id) shell.send({ type: 'DRAFT' }); }} />}
    <div className="primary-page" hidden={!conversationVisible} inert={!conversationVisible}><FileLinks.Provider value={file => { previewOwner.showWorkbench(); void fileWorkbench.current?.openFile(file.path, file.line); }}><PeerNavigation value={(id, conversationId) => open(id, undefined, undefined, { conversationId })}><SessionPanelProvider><section className={`session-panel ${conversationCss.root}`} data-phase={activeSessionId ? 'active' : 'hero'} data-shell-route={center.kind} id="session-view" role="region" aria-labelledby={activeSessionId ? 'session-title' : undefined} aria-label={activeSessionId ? undefined : tx('agent:conversation-header.product-title')}>
      <ConversationHeader openFleets={() => shell.send({ type: 'FLEETS' })} host={workspaceHost} authority={workspaceAuthority} client={client} sessionId={activeSessionId} summary={activeSummary} view={view} authorityRevision={state.authorityRevision}
        connected={connected} attached={attached} commandOpen={commandOpen}
        previewToggle={previews.mode === 'collapsed' && <>{sideQuestionAvailable && <Button variant="ghost" size="sm" className={conversationCss.iconButton} data-side-question-toggle aria-label={tx('agent:btw.title')} title={tx('agent:btw.title')} onClick={openSideQuestion}><IconQuestionOutline14/></Button>}<Button variant="ghost" size="sm" className={conversationCss.iconButton} data-preview-toggle aria-label={tx(previews.workspace ? 'artifacts:workspace.reopen' : 'artifacts:workbench.toggle')} title={tx('artifacts:workbench.toggle')} aria-expanded={false} onClick={event => { previewOpener.current = event.currentTarget; if (previews.workspace) previewOwner.reveal(); else previewOwner.showWorkbench(); setPreviewFocus(value => value + 1); }}><IconPanelLeftOutline16 className={conversationCss.mirrored} /></Button></>} invokeCommand={invokeCommand}
        openOwningSettings={openOwningSettings} conversationMode={conversationMode} setConversationMode={setConversationMode}/>

      {setup && setup.id === workspace && setup.authorityId === catalog?.authorityId && center.kind === 'new-conversation' &&
        (setup.preview.missingSetup.length > 0 || setup.preview.pythonOmitted || setup.preview.pluginManifests.length > 0 || setup.preview.reviewMcp || setup.preview.reviewHooks) &&
        <div role="status" className="notice flex flex-wrap items-center gap-2">
          {tx('workspace:managed.setup')}
          {!!setup.preview.missingSetup.length && <Button size="sm" variant="outline" onClick={() => shell.send({ type: 'WORKFLOWS' })}>{tx('workspace:managed.reviewWorkflows')}</Button>}
          {setup.preview.pythonOmitted && <Button size="sm" variant="outline" onClick={() => shell.send({ type: 'RESOURCES', module: 'python' })}>{tx('workspace:managed.setupPython')}</Button>}
          {setup.preview.pluginManifests.length > 0 && <Button size="sm" variant="outline" onClick={() => shell.send({ type: 'RESOURCES', module: 'plugins' })}>{tx('workspace:managed.setupPlugins')}</Button>}
          {setup.preview.reviewMcp && <Button size="sm" variant="outline" onClick={() => shell.send({ type: 'RESOURCES', module: 'mcp' })}>{tx('workspace:managed.setupMcp')}</Button>}
          {setup.preview.reviewHooks && <Button size="sm" variant="outline" onClick={() => shell.send({ type: 'RESOURCES', module: 'hooks' })}>{tx('workspace:managed.setupHooks')}</Button>}
          <Button size="sm" variant="ghost" onClick={() => setSetup(undefined)}>{tx('common:app.dismiss-notice')}</Button>
        </div>}
      {view && <ConversationStatus client={client} sessionId={view.id} transition={sessionTransition?.sessionId === view.id ? sessionTransition.action : undefined} recover={action => {
        if (action === 'connection-settings') openConnectionSettings();
        else if (action === 'connect') void connection.reconnect();
        else if (action === 'refresh') runGlobal(() => client.refresh(view.id));
        else if (client.getSnapshot().views[view.id]?.passiveHistory) focusSession(view.id);
        else {
          const current = committedRouteCurrent(shell);
          const route = shell.getSnapshot().context.route;
          const presentationCurrent = () => current() && shell.getSnapshot().context.route === route;
          runGlobal(async () => { await client.retryInitialization(view.id, current); if (presentationCurrent()) focusSession(view.id); }, presentationCurrent);
        }
      }} />}

      <section className={`conversation-panel ${conversationCss.body}`} id="conversation-view" role={activeSessionId && displayPreferences.codingView ? 'tabpanel' : undefined} aria-labelledby={activeSessionId && displayPreferences.codingView ? `view-tab-${conversationMode}` : undefined} tabIndex={0}>
      <ConversationWidthControls active={!!view && conversationMode === 'chat'}/>
      <ConversationQuestionPanels client={client} sessionId={view?.id}>
      <ArtifactContext.Provider value={artifacts}><SubagentSurface mode={conversationMode}><div className={conversationCss.scrollBody} data-conversation-scroll>
      <AppDraft value={text => {
        const current = commandable();
        const draft = composerDraft.snapshot();
        if (!current?.target || !draft?.supported || composerDraft.blocked(draft) ||
            draft.conversation?.session_id !== current.id || draft.conversation.conversation_id !== current.target.conversation_id) return false;
        composerDraft.edit(draft.incarnation, draft.text ? `${draft.text}\n${text}` : text);
        return true;
      }}>
      <SearchDestination value={searchNavigation.live}><ConversationLive previewCurrent={previewCurrent} onMode={setConversationMode} client={client} sessionId={activeSessionId} mode={conversationMode} retry={routeState.context.retry} forking={forkingResponse} historicalPending={routeState.matches('preparing')} disabled={commandOpen} onHistorical={transitionResponse}
        versionDestination={destination?.kind === 'node' && destination.sessionId === activeSessionId
          ? destination.conversationId : undefined}
        messageVersionFocus={messageVersionFocus}
        onRetryMessage={(locator, replacementText) => {
          const view = commandable();
          if (view && lineageSwitchSafe(view)) shell.send({ type: 'OPEN', destination: { kind: 'retry-message', sessionId: view.id, locator, replacementText } });
        }}
        onSwitchMessageVersion={version => {
          const view = commandable();
          if (view && lineageSwitchSafe(view)) shell.send({ type: 'OPEN', destination: { kind: 'node', sessionId: view.id,
            nodeId: version.node_id, conversationId: version.conversation_id, messageId: version.message_id ?? undefined } });
        }}/></SearchDestination>
      </AppDraft>
      <ConversationSeat visible={conversationVisible} intakeCommitted={center.kind !== 'session-draft'} draftOwner={composerDraft} client={client} host={workspaceHost} authority={workspaceAuthority} sessionId={activeSessionId}
        initialWorkspace={workspace ?? (center.kind === 'new-conversation' ? center.workspaceId : undefined)}
        workspacePicked={id => { if (newConversationCurrent()) { shell.send({ type: 'DRAFT.WORKSPACE', workspaceId: id }); rememberWorkspace(id); } }}
        transitioning={!!routeState.context.retry} binding={String(draftBinding)} current={center.kind !== 'session' && routeState.context.draftSession ? startupCurrent : newConversationCurrent} executable={home && center.kind === 'session'} consumed={consumed} restored={restored}
        onCommand={id => { if (id !== 'model') invokeCommand({ id }); }}
        preparePublication={() => {
          shell.send({ type: 'CREATE', binding: String(draftBinding), control: routeState.context.control });
          const pending = shell.getSnapshot().context.pending;
          return id => {
            shell.send({ type: 'CREATED', sessionId: id, control: routeState.context.control, generation: state.generation, pending });
            return committedRouteCurrent(shell);
          };
        }}/>

      </div></SubagentSurface></ArtifactContext.Provider>
      </ConversationQuestionPanels>
      </section>
      {commandOpen && command?.route.kind === 'session' && <CommandPanel key={`${command.generation}:${command.route.sessionId}:${command.request.id}:${command.request.messageId ?? ''}`} request={command.request} client={client} sessionId={command.route.sessionId} current={commandCurrent}
        succeeded={() => setConsumed(previous => ({ id: command.request.id, sequence: (previous?.sequence ?? 0) + 1 }))}
        close={() => shell.send({ type: 'COMMAND.CLOSE', command })}
        navigate={choice => { if (!commandCurrent() || command.route.kind !== 'session') return; shell.send({ type: 'OPEN', destination: choice.kind === 'node' ? { ...choice, sessionId: command.route.sessionId } : { kind: 'transition', sessionId: command.route.sessionId, action: choice.action, selection: choice.selection } }); }} />}

    </section></SessionPanelProvider></PeerNavigation></FileLinks.Provider></div>
  </AppFrame></NavigationGuardProvider></ChangesReviewContext></PreviewContext></SubagentScope></TaskNavigationProvider></ToolFileLinks.Provider>
  </WorkspaceActions>;
}
