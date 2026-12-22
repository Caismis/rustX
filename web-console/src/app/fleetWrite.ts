import { randomUuid } from '../../../protocol/app-server/random';
import type { AppServerClient } from '../client/app-server';
import type { FleetAction, FleetCommand } from '../../../protocol/app-server/v103';
import { RpcFailure, RequestNotDispatched, isOutcomeUncertain } from '../client/errors';

// A lost reply can outlive the page. Reconcile only identical writes on the same authority.
const operations = new WeakMap<AppServerClient, Map<string, { id: string; action?: FleetAction; active: number; uncertain: boolean }>>();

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
  const operation = pending.get(key) ?? { id: randomUuid(), action, active: 0, uncertain: false };
  pending.set(key, operation);
  operation.active++;
  try {
    const result = await send(operation.id);
    if (pending.get(key) === operation) pending.delete(key);
    return result;
  } catch (cause) {
    if (cause instanceof RpcFailure && cause.error.data?.kind === 'fleet_task_rejected') {
      if (pending.get(key) === operation) pending.delete(key);
    } else if (isOutcomeUncertain(cause) || !(cause instanceof RpcFailure || cause instanceof RequestNotDispatched)) {
      operation.uncertain = true;
    }
    throw cause;
  } finally {
    operation.active--;
    if (!operation.active && !operation.uncertain && pending.get(key) === operation) pending.delete(key);
  }
}
