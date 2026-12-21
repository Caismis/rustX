import { randomUuid } from '../../../protocol/app-server/random';
import type { AppServerClient } from '../client/app-server';
import { RpcFailure } from '../client/errors';

// A lost reply can outlive the page. Reconcile only identical writes on the same authority.
const operations = new WeakMap<AppServerClient, Map<string, string>>();

export async function fleetWrite<T>(client: AppServerClient, payload: unknown, send: (id: string) => Promise<T>) {
  let pending = operations.get(client);
  if (!pending) {
    pending = new Map();
    operations.set(client, pending);
    client.onAuthorityRetired(pending.clear.bind(pending));
  }
  const key = JSON.stringify(payload);
  const id = pending.get(key) ?? randomUuid();
  pending.set(key, id);
  try {
    const result = await send(id);
    if (pending.get(key) === id) pending.delete(key);
    return result;
  } catch (cause) {
    if (cause instanceof RpcFailure && pending.get(key) === id) pending.delete(key);
    throw cause;
  }
}
