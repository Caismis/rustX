import { randomUuid } from '../../../protocol/app-server/random';
import type { AppServerClient } from '../client/app-server';
import type { FleetAction, FleetCommand } from '../../../protocol/app-server/v104';
import { RpcFailure, RequestNotDispatched, isOutcomeUncertain } from '../client/errors';

// A lost reply can outlive the page. Reconcile only identical writes on the same authority.
const operations = new WeakMap<AppServerClient, Map<string, { id: string; action?: FleetAction; result?: Promise<unknown> }>>();

export function pendingCommands(client: AppServerClient): FleetCommand[] {
  return Array.from(operations.get(client)?.values() ?? []).flatMap(({id, action, result}) => action && !result ? [{command_id:id, action}] : []);
}

export async function readReceipt(client: AppServerClient, command: FleetCommand) {
  const pending = operations.get(client);
  const key = JSON.stringify(command.action);
  const operation = pending?.get(key);
  if (!pending || operation?.id !== command.command_id || operation.result) return;
  const { outcome } = await client.request({method:'fleet/receipt', params:{command}}, 'fleet_receipt');
  if (outcome && pending.get(key) === operation) pending.delete(key);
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
  const prior = pending.get(key);
  if (prior?.result) return prior.result as Promise<T>;
  const id = prior?.id ?? randomUuid();
  const operation = { id, action, result: send(id) };
  pending.set(key, operation);
  try {
    const result = await operation.result;
    if (pending.get(key) === operation) pending.delete(key);
    return result;
  } catch (cause) {
    const rejected = cause instanceof RpcFailure && cause.error.data?.kind === 'fleet_task_rejected';
    const uncertain = isOutcomeUncertain(cause) || !(cause instanceof RpcFailure || cause instanceof RequestNotDispatched);
    if (pending.get(key) === operation) {
      if (!rejected && (prior || uncertain)) pending.set(key, { id, action });
      else pending.delete(key);
    }
    throw cause;
  }
}
