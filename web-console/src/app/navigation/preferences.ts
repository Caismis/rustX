import type { AppServerClient } from '../../client/app-server';
import type { ClientView } from '../../client/contracts';
import { sameEndpoint } from '../../../shared/workspaces/endpoint';
import type { PreviewWorkspaceOwner } from '../preview-workspace';
import { firstSubmissions } from '../new-conversation/first-submit';
import type { ShellNavigationActor, ShellNavigationContext, ShellRoute } from './machine';

export type SavedRoute = Exclude<ShellRoute, { kind: 'session-draft' | 'settings' }>;
export const navigationPreferencesKey = 'rustx-console-view-v3';
export interface NavigationPreferences { endpoint?: string; openViews: string[]; route: SavedRoute }

function readRoute(value: unknown): SavedRoute | undefined {
  if (!value || typeof value !== 'object' || !('kind' in value)) return;
  if (value.kind === 'workflows' || value.kind === 'fleets' || value.kind === 'schedules' || value.kind === 'subagents' || value.kind === 'mcp' || value.kind === 'python' || value.kind === 'skills' || value.kind === 'hooks' || value.kind === 'plugins') return { kind: value.kind };
  if (value.kind === 'session' && 'sessionId' in value && typeof value.sessionId === 'string') return { kind: 'session', sessionId: value.sessionId };
  if (value.kind === 'new-conversation') {
    if (!('workspaceId' in value)) return { kind: 'new-conversation' };
    if (typeof value.workspaceId === 'string') return { kind: 'new-conversation', workspaceId: value.workspaceId };
  }
}

export function readNavigationPreferences(): NavigationPreferences {
  try {
    const value = JSON.parse(localStorage.getItem(navigationPreferencesKey) ?? 'null');
    const route = readRoute(value?.route);
    if (typeof value?.endpoint === 'string' && Array.isArray(value.openViews) && route) return {
      endpoint: value.endpoint,
      openViews: [...new Set<string>(value.openViews.filter((id: unknown) => typeof id === 'string'))],
      route,
    };
  } catch {  }
  return { openViews: [], route: { kind: 'new-conversation' } };
}

export function resumableViews(ids: readonly string[], state: Pick<ClientView, 'views'>) {
  return ids.filter(id => !state.views[id]?.closed && !state.views[id]?.deleting);
}

export function restoreRoute(preferences: NavigationPreferences, state: Pick<ClientView, 'endpoint' | 'views'>): SavedRoute | undefined {
  if (!sameEndpoint(preferences.endpoint, state.endpoint)) return;
  const route = preferences.route;
  return route.kind !== 'session' || resumableViews(preferences.openViews, state).includes(route.sessionId)
    ? route : { kind: 'new-conversation' };
}

/** A startup selection remains a presentation hint through transient admission
 * failure. Other cold selections never persist an uncommitted Session or draft. */
export function saveRoute(context: Pick<ShellNavigationContext, 'route' | 'home' | 'draftSession' | 'pending' | 'intentRevision'>, openViews: readonly string[]): SavedRoute {
  const { draftSession, pending, intentRevision } = context;
  const route = context.route.kind === 'settings' ? context.home : context.route;
  if (route.kind === 'session-draft' && draftSession?.sessionId === route.sessionId
    && draftSession.intent.destination.kind === 'restore-session'
    && draftSession.intent.destination.sessionId === route.sessionId
    && draftSession.intentRevision === intentRevision
    && (!pending || pending === draftSession.intent || pending.destination.kind === 'home' && pending.destination.route === route)
    && openViews.includes(route.sessionId)) {
    return { kind: 'session', sessionId: route.sessionId };
  }
  return route.kind === 'session-draft' || route.kind === 'session' && !openViews.includes(route.sessionId)
    ? { kind: 'new-conversation' } : route;
}

export class SessionTabs {
  private state: { openViews: string[]; preferencesApplied: boolean };
  private authority?: number;
  private notify?: () => void;
  private visible?: string;
  private preparing?: string;
  private awaitingAdmission = false;

  constructor(
    private readonly shell: ShellNavigationActor,
    private readonly client: AppServerClient,
    private readonly preferences: NavigationPreferences,
    private readonly previews: PreviewWorkspaceOwner,
  ) {
    const native = client.getSnapshot();
    this.authority = native.authorityRevision;
    this.state = {
      openViews: sameEndpoint(preferences.endpoint, native.endpoint) ? resumableViews(preferences.openViews, native) : [],
      preferencesApplied: false,
    };
  }

  snapshot = () => this.state;
  subscribe = (notify: () => void) => {
    this.notify = notify;
    const stop = this.client.subscribe(() => {
      if (this.awaitingAdmission) this.follow();
      this.restore();
    });
    const preview = this.previews.subscribe(() => this.follow());
    const submissions = firstSubmissions(this.client).subscribe(() => this.follow());
    const deleted = this.client.subscribeSessionDeletion(id => this.close(id));
    const navigation = this.shell.subscribe(() => {
      this.client.recheckAdmissions();
      this.follow();
      this.restore();
    });
    this.follow();
    this.restore();
    return () => { this.notify = undefined; stop(); deleted(); preview(); submissions(); navigation.unsubscribe(); };
  };

  private update(openViews: string[], preferencesApplied = this.state.preferencesApplied) {
    this.state = { openViews, preferencesApplied };
    this.notify?.();
  }
  close(id: string) {
    if (this.state.openViews.includes(id)) this.update(this.state.openViews.filter(tab => tab !== id));
  }
  clear() { this.update([]); }

  private follow() {
    const { route, home, pending } = this.shell.getSnapshot().context;
    const retained = 'sessionId' in home ? home.sessionId : undefined;
    const { workspace, leases } = this.previews.getSnapshot();
    const readingArtifact = leases.size > 0 && workspace?.scope.sessionId === retained;
    const submission = retained && firstSubmissions(this.client).session(retained);
    const sending = submission && ['attaching', 'uploading', 'admitting'].includes(submission.phase);
    const native = this.client.getSnapshot();
    this.awaitingAdmission = home.kind === 'session-draft' && !('sessionId' in route) && native.connection === 'connected'
      && (this.client.isAttachmentPreparing(home.sessionId) || native.views[home.sessionId]?.attachment === 'resynchronizing');
    const selected = 'sessionId' in route ? route.sessionId
      : route.kind === 'settings' || this.awaitingAdmission || sending || readingArtifact ? retained : undefined;
    const next = pending?.destination.kind === 'home' ? retained
      : pending && 'sessionId' in pending.destination ? pending.destination.sessionId : undefined;
    const other = next !== selected ? next : pending?.route.kind === 'session' ? pending.route.sessionId : undefined;
    if (this.visible === selected && this.preparing === other) return;
    this.visible = selected;
    this.preparing = other;
    if (selected) {
      this.client.rememberSession(selected);
      if (!this.state.openViews.includes(selected)) this.update([...this.state.openViews, selected]);
    }
    void this.client.focusSession(selected, other);
  }

  private restore = () => {
    const native = this.client.getSnapshot();
    if (native.authorityRevision !== this.authority) {
      this.authority = native.authorityRevision;
      this.update([], true);
    }
    if (this.state.preferencesApplied || native.connection !== 'connected' || !native.endpoint) return;
    const owner = this.shell.getSnapshot().context;
    if (owner.route.kind === 'settings') return;
    const route = restoreRoute(this.preferences, native);
    if (!route || owner.intentRevision !== 0 || owner.pending) {
      this.update(this.state.openViews, true);
      return;
    }
    this.update(resumableViews(this.preferences.openViews, native), true);
    if (route.kind === 'session') this.shell.send({ type: 'OPEN', destination: { kind: 'restore-session', sessionId: route.sessionId, sidebar: false } });
    else if (JSON.stringify(owner.route) !== JSON.stringify(route)) {
      if (route.kind === 'workflows') this.shell.send({ type: 'WORKFLOWS' });
      else if (route.kind === 'schedules') this.shell.send({ type: 'SCHEDULES' });
      else if (route.kind === 'fleets') this.shell.send({ type: 'FLEETS' });
      else if (route.kind === 'new-conversation') this.shell.send({ type: 'DRAFT' });
      else this.shell.send({ type: 'RESOURCES', module: route.kind });
    }
  };
}
