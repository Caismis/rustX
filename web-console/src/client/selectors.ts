import { useMemo, useSyncExternalStore } from 'react';
import type { AppServerClient } from './app-server';
import type { ClientView, SessionView, SessionSummary } from './contracts';

/** Selected snapshots are cached across publications, not debounced. */
export function clientSelectorStore<T>(client: AppServerClient, select: (state: ClientView) => T, equal: (a: T, b: T) => boolean = Object.is) {
  let previous: ClientView | undefined;
  let selected: T;
  const getSnapshot = () => {
    const state = client.getSnapshot();
    if (state !== previous) {
      const next = select(state);
      if (!previous || !equal(selected, next)) selected = next;
      previous = state;
    }
    return selected;
  };
  return { subscribe: client.subscribe, getSnapshot };
}

export function useClientSelector<T>(client: AppServerClient, select: (state: ClientView) => T, equal: (a: T, b: T) => boolean = Object.is): T {
  const store = useMemo(() => clientSelectorStore(client, select, equal), [client, select, equal]);
  return useSyncExternalStore(store.subscribe, store.getSnapshot);
}

export const sameValue = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
export const transportSelection = ({ connection, endpoint, generation, authorityRevision, authorityId }: ClientView) => ({ connection, endpoint, generation, authorityRevision, authorityId });

export type ShellView = Pick<ClientView, 'connection' | 'endpoint' | 'generation' | 'authorityRevision' | 'authorityId' | 'sessions' | 'nextOffset' | 'uncertain'> & {
  views: Readonly<Record<string, Pick<SessionView, 'id' | 'target' | 'summary' | 'settings' | 'attachment' | 'attachmentIntent' | 'closed' | 'deleting' | 'deletionRecovery' | 'recoveringDeletion'>>>;
};

function catalogMetadata(summary: SessionSummary): SessionSummary {
  const {thread_status: _status, ...metadata} = summary;
  return metadata;
}
/** Shell data contains no execution snapshot. Execution consumers subscribe locally. */
export const selectShell = (state: ClientView): ShellView => ({
  ...transportSelection(state), sessions: state.sessions.map(catalogMetadata), nextOffset: state.nextOffset,
  uncertain: state.uncertain.filter(item => !item.sessionId),
  views: Object.fromEntries(Object.values(state.views).map(view => [view.id, {
    id: view.id, target: view.target, summary: view.summary && catalogMetadata(view.summary), settings: view.settings,
    attachment: view.attachment, attachmentIntent: view.attachmentIntent, closed: view.closed,
    deleting: view.deleting, deletionRecovery: view.deletionRecovery, recoveringDeletion: view.recoveringDeletion,
  }])),
});

/** Fixed responsibility slices compare their immediate immutable fields only. */
export function shallowEqual<T extends object | undefined>(a: T, b: T): boolean {
  return a === b || !!a && !!b && Object.keys(a).length === Object.keys(b).length
    && Object.keys(a).every(key => Object.is((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]));
}
