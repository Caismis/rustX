import { randomUuid } from '../../../protocol/app-server/random';
import type { AppServerClient } from '../client/app-server';
import type { FleetAction, FleetCommand } from '../../../protocol/app-server/v103';
import { RpcFailure, RequestNotDispatched, isOutcomeUncertain } from '../client/errors';

// A lost reply can outlive the page. Reconcile only identical writes on the same authority.
const operations = new WeakMap<AppServerClient, Map<string, { id: string; action?: FleetAction }>>();

export function pendingCommands(client: AppServerClient): FleetCommand[] {
  return Array.from(operations.get(client)?.values() ?? []).flatMap(({id, action}) => action ? [{command_id:id, action}] : []);
}

export async function readReceipt(client: AppServerClient, command: FleetCommand) {
  const pending = operations.get(client);
  const key = JSON.stringify(command.action);
  if (pending?.get(key)?.id !== command.command_id) return;
  const { outcome } = await client.request({method:'fleet/receipt', params:{command}}, 'fleet_receipt');
  if (outcome && pending.get(key)?.id === command.command_id) pending.delete(key);
  return outcome;
}

export async function fleetWrite<T>(client: AppServerClient, payload: unknown, send: (id: string) => Promise<T>, action?: FleetAction) {
  let pending = operations.get(client);
  if (!pending) {
    pending = new Map();
    operations.set(client, pending);
    client.onAuthorityRetired(pending.clear.bind(pending));
  }
  const key = JSON.stringify(payload);
  const previous = pending.get(key);
  const id = previous?.id ?? randomUuid();
  const operation = { id, action };
  pending.set(key, operation);
  try {
    const result = await send(id);
    if (pending.get(key)?.id === id) pending.delete(key);
    return result;
  } catch (cause) {
    const rejected = cause instanceof RpcFailure && cause.error.data?.kind === 'fleet_task_rejected';
    if (pending.get(key) === operation && !rejected && (previous || cause instanceof RequestNotDispatched)) {
      if (previous) pending.set(key, previous);
      else pending.delete(key);
    } else if (cause instanceof RpcFailure && !isOutcomeUncertain(cause) && pending.get(key)?.id === id) {
      pending.delete(key);
    }
    throw cause;
  }
}
