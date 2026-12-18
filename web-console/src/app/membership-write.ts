import type { SourceTarget } from '../../../protocol/app-server/v100';
import type { AppServerClient } from '../client/app-server';

type Family = 'workflow' | 'plugin';
type Pending = { family: Family; expected: string; result: Promise<{ revision: string }> };
const writes = new WeakMap<AppServerClient, Map<string, Pending>>();

/** Serialize only concurrent writers of the same rustx.toml. Workspace plugins use
 * a stamped revision while Workflows use the file digest. Never pass one as the
 * other, or infer a revision from a rejected or missing acknowledgement. */
export function writeMembership<T extends { revision: string }>(
  client: AppServerClient, target: SourceTarget, family: Family, expected: string,
  readRevision: () => Promise<string>, dispatch: (revision: string) => Promise<T>,
): Promise<T> {
  const { endpoint, authorityId, authorityRevision } = client.getSnapshot();
  const key = JSON.stringify([endpoint, authorityId, authorityRevision, target.kind === 'workspace' ? target.directory : null]);
  const active = writes.get(client) ?? new Map<string, Pending>();
  writes.set(client, active);
  const previous = active.get(key);
  const run = async () => {
    if (!previous) return dispatch(expected);
    const receipt = await previous.result.catch(() => undefined);
    const compatible = target.kind === 'user' || previous.family === family;
    const revision = receipt && compatible && previous.expected === expected ? receipt.revision : await readRevision();
    return dispatch(revision);
  };
  const result = run().finally(() => {
    if (active.get(key)?.result === result) active.delete(key);
  });
  active.set(key, { family, expected, result });
  return result;
}
