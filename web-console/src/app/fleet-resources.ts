import type { MethodResult } from '../../../protocol/app-server/v104';
import type { AppServerClient } from '../client/app-server';
import { isOutcomeUncertain, RequestNotDispatched, RpcFailure } from '../client/errors';
import { actionError } from '../bindings/action-error';
import { sessionDeletionNotice } from '../bindings/session-deletion';
import { message, type DisplayText } from '../locale/translation';
import { WorkspaceHostError, type ProductHostWorkspaces } from '../../shared/workspaces/host';
import type { WorkspaceMutation } from '../workspaces/associations';

export type ResourceRow = Extract<MethodResult, { type: 'fleet_resources' }>['page']['items'][number];
export type ResourceKey = `${ResourceRow['kind']}:${string}`;
export const resourceKey = (row: Pick<ResourceRow, 'kind' | 'id'>): ResourceKey => `${row.kind}:${row.id}`;

export type Settlement = 'removed' | 'cleanup_pending' | 'unverified' | 'rejected' | 'uncertain';
export type Attempt = { row: ResourceRow; settlement: Settlement; message?: DisplayText; readAfterSettlement: number };
export type Outcome = 'removed' | 'cleanup_pending' | 'unverified' | 'failed' | 'uncertain' | 'retryable' | 'review';

export async function readResources(client: AppServerClient, signal: AbortSignal) {
  const rows: ResourceRow[] = [];
  const cursors = new Set<string>();
  let after: string | null = null;
  do {
    const { page }: Extract<MethodResult, { type: 'fleet_resources' }> = await client.request(
      { method: 'fleet/resources', params: { after } }, 'fleet_resources', undefined, () => !signal.aborted, signal);
    rows.push(...page.items);
    after = page.next ?? null;
    if (after !== null && cursors.has(after)) throw new Error(`Resource cursor repeated: ${after}`);
    if (after !== null) cursors.add(after);
  } while (after !== null);
  return new Map(rows.map(row => [resourceKey(row), row]));
}

export function outcome(attempt: Attempt, refreshedRows: ReadonlyMap<ResourceKey, ResourceRow> | undefined): Outcome {
  const { settlement, row } = attempt;
  if (settlement === 'removed' || settlement === 'cleanup_pending') return settlement;
  if (!refreshedRows) return settlement === 'rejected' ? 'failed' : settlement;
  const current = refreshedRows.get(resourceKey(row));
  if (!current) return 'removed';
  if (settlement === 'unverified') return 'unverified';
  return current.revision === row.revision && !current.blocked ? 'retryable' : 'review';
}

export type Cleanup = {
  current: () => boolean;
  client: AppServerClient;
  workspaces?: { host: ProductHostWorkspaces; mutation?: WorkspaceMutation; managed: (id: string) => boolean };
};

export async function cleanup({ client, current, workspaces }: Cleanup, row: ResourceRow): Promise<Omit<Attempt, 'readAfterSettlement'>> {
  if (!current()) return { row, settlement: 'rejected' };
  if (row.kind === 'session') {
    if (!row.revision) return { row, settlement: 'rejected', message: row.blocked ?? undefined };
    try {
      const { result } = await client.request({ method: 'fleet/cleanupSession', params: { session_id: row.id, expected_target_revision: row.revision } }, 'deletion', undefined, current);
      switch (result.status) {
        case 'deleted': case 'not_found': return { row, settlement: 'removed' };
        case 'committed_cleanup_pending': return { row, settlement: 'cleanup_pending', message: sessionDeletionNotice(result) };
        case 'committed_durability_uncertain': return { row, settlement: 'unverified', message: sessionDeletionNotice(result) };
        default: return { row, settlement: 'rejected', message: sessionDeletionNotice(result) };
      }
    } catch (cause) {
      const definite = cause instanceof RequestNotDispatched || (cause instanceof RpcFailure && !isOutcomeUncertain(cause));
      return { row, settlement: definite ? 'rejected' : 'uncertain', message: actionError(cause) };
    }
  }
  const { host, mutation, managed } = workspaces ?? {};
  if (!host?.deleteManagedWorkspace || !mutation?.current() || !managed?.(row.id)) return { row, settlement: 'rejected', message: message('sidebar:fleet.resources.workspaceUnavailable') };
  try {
    await host.deleteManagedWorkspace(mutation.scope, row.id);
    mutation.commit(row.id);
    return { row, settlement: 'removed' };
  } catch (cause) {
    const uncertain = !(cause instanceof WorkspaceHostError) || cause.uncertain;
    return { row, settlement: uncertain ? 'uncertain' : 'rejected', message: actionError(cause) };
  }
}
