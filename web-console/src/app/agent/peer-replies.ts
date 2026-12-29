import { useSyncExternalStore } from 'react';
import type { PeerReceipt } from '../../../../protocol/app-server/v107';
import type { AppServerClient } from '../../client/app-server';

type Reply =
  | { state: 'sending' | 'uncertain'; requestId: string; address: string; message: string }
  | { state: 'failed'; address: string; message: string; error: string }
  | { state: 'sent'; receipt: PeerReceipt };

const replies = new WeakMap<AppServerClient, Map<string, Reply>>();
const listeners = new WeakMap<AppServerClient, Set<() => void>>();

export function usePeerReply(client: AppServerClient, key: string) {
  function subscribe(listener: () => void) {
    const active = listeners.get(client) ?? new Set();
    listeners.set(client, active);
    active.add(listener);
    return () => { active.delete(listener); };
  }
  const get = () => replies.get(client)?.get(key);
  const value = useSyncExternalStore(subscribe, get);
  function publish(next: Reply) {
    const records = replies.get(client) ?? new Map();
    replies.set(client, records);
    records.set(key, next);
    for (const notify of listeners.get(client) ?? []) notify();
  }
  return { value, publish, get };
}
