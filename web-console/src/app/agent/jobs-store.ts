import { useSyncExternalStore } from 'react';
import type { AppServerClient } from '../../client/app-server';

export type PendingStops = ReadonlyMap<string, () => boolean>;

export interface JobsSessionState {
  cleared: ReadonlySet<string>;
  collapsed: boolean;
  unfolded: boolean;
  pendingStops: PendingStops;
}

const initialState = (): JobsSessionState => ({
  cleared: new Set(),
  collapsed: false,
  unfolded: false,
  pendingStops: new Map(),
});

interface StoreEntry {
  state: JobsSessionState;
  listeners: Set<() => void>;
}

const stores = new WeakMap<AppServerClient, Map<string, StoreEntry>>();

function entryFor(client: AppServerClient, key: string): StoreEntry {
  let byKey = stores.get(client);
  if (!byKey) {
    byKey = new Map();
    stores.set(client, byKey);
  }
  let entry = byKey.get(key);
  if (!entry) {
    entry = { state: initialState(), listeners: new Set() };
    byKey.set(key, entry);
  }
  return entry;
}

function updateEntry(client: AppServerClient, key: string, updater: (current: JobsSessionState) => JobsSessionState) {
  const entry = entryFor(client, key);
  const next = updater(entry.state);
  if (next === entry.state) return;
  entry.state = next;
  for (const listener of entry.listeners) listener();
}

const noopSubscribe = () => () => {};
const FALLBACK_STATE = initialState();
const fallbackSnapshot = () => FALLBACK_STATE;

/**
 * Per-Session UI state for background jobs (cleared rows, disclosure,
 * fold, and accepted pending stop), retained while switching
 * subagents, views, or sessions under the same AppServerClient.
 */
export function useJobsSessionStore(client: AppServerClient | undefined, sessionKey: string | undefined) {
  const subscribe = client && sessionKey
    ? (listener: () => void) => {
        const entry = entryFor(client, sessionKey);
        entry.listeners.add(listener);
        return () => { entry.listeners.delete(listener); };
      }
    : noopSubscribe;
  const getSnapshot = client && sessionKey
    ? () => entryFor(client, sessionKey).state
    : fallbackSnapshot;
  const state = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);

  return {
    state,
    clearSettled: (ids: readonly string[]) => {
      if (!client || !sessionKey) return;
      updateEntry(client, sessionKey, current => ({
        ...current,
        cleared: new Set([...current.cleared, ...ids]),
        unfolded: false,
      }));
    },
    setCollapsed: (collapsed: boolean) => {
      if (!client || !sessionKey) return;
      updateEntry(client, sessionKey, current => ({ ...current, collapsed }));
    },
    setUnfolded: (value: boolean) => {
      if (!client || !sessionKey) return;
      updateEntry(client, sessionKey, current => ({
        ...current,
        unfolded: value,
      }));
    },
    setPendingStops: (update: (previous: PendingStops) => PendingStops) => {
      if (!client || !sessionKey) return;
      updateEntry(client, sessionKey, current => ({ ...current, pendingStops: update(current.pendingStops) }));
    },
  };
}
