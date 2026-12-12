import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { PluginInventoryPage, PluginList, PluginListTarget, PluginSection } from '../../../../../protocol/app-server/v90';
import type { AppServerClient } from '../../../client/app-server';
import { isOutcomeUncertain, RpcFailure } from '../../../client/errors';
import { WorkspaceHostError } from '../../../../shared/workspaces/host';

type Query = Omit<PluginList, 'target'>;
type Read = (query: Query, current: () => boolean, signal: AbortSignal) => Promise<PluginInventoryPage>;

export function pluginList(client: AppServerClient, target: PluginListTarget): Read {
  return async (query, current, signal) => (await client.request({ method: 'plugin/list', params: { ...query, target } },
    'plugins', undefined, current, signal)).page;
}

async function readPages(read: Read, query: Query, current: () => boolean, signal: AbortSignal) {
  const page = await read(query, current, signal);
  const data = [...page.data];
  let cursor = page.next_cursor;
  while (cursor && current()) {
    const next = await read({ ...query, cursor }, current, signal);
    if (next.revision !== page.revision) throw new ChangedCut();
    data.push(...next.data);
    cursor = next.next_cursor;
  }
  return { ...page, data };
}

class ChangedCut extends Error {}

function changedCut(error: unknown) {
  return error instanceof ChangedCut || (error instanceof RpcFailure ? error.error.data?.kind :
    error instanceof WorkspaceHostError ? error.native?.kind : undefined) === 'source_conflict';
}

function pluginOutcomeUncertain(error: unknown) {
  return isOutcomeUncertain(error) || error instanceof WorkspaceHostError && error.uncertain;
}

export function usePluginConnection(client: AppServerClient) {
  const state = useSyncExternalStore(client.subscribe, client.getSnapshot);
  return { state, connected: state.connection === 'connected' };
}

/** One complete inventory cut. A conflict discards every page and retries the read once. */
export function usePluginCatalog(client: AppServerClient, read: Read | undefined, binding: string | undefined,
  sections: readonly PluginSection[], observation?: unknown) {
  const { state, connected } = usePluginConnection(client);
  const { endpoint, generation, authorityRevision } = state;
  const [request, setRequest] = useState(0);
  const refresh = useCallback(() => setRequest(value => value + 1), []);
  const [result, setResult] = useState<{ read: Read; binding?: string; request: number; generation: number;
    observation: unknown; page?: PluginInventoryPage; details?: PluginInventoryPage['data']; error?: string }>();
  const [last, setLast] = useState<{ page: PluginInventoryPage; read: Read; binding?: string; details: PluginInventoryPage['data'] }>();
  const [failure, setFailure] = useState<{ message: string; uncertain: boolean }>();
  const [busy, setBusy] = useState(false);
  const writing = useRef(false);
  const lease = useRef<object | undefined>(undefined);
  useLayoutEffect(() => {
    lease.current = {};
    return () => { lease.current = undefined; };
  }, [read, connected, endpoint, generation, authorityRevision]);
  const currentFor = (owner: object | undefined) => {
    const snapshot = client.getSnapshot();
    return !!owner && lease.current === owner && snapshot.connection === 'connected' && snapshot.endpoint === endpoint
      && snapshot.generation === generation && snapshot.authorityRevision === authorityRevision;
  };
  useEffect(() => {
    if (!connected || !read) return;
    const controller = new AbortController();
    const owner = lease.current;
    const current = () => !controller.signal.aborted && currentFor(owner);
    const signal = controller.signal;
    const load = async () => {
      const page = await readPages(read, { limit: 32 }, current, signal);
      const pages = binding && current() ? await Promise.all(sections.map(section => readPages(read, { limit: 32, binding, section }, current, signal))) : [];
      if (pages.some(detail => detail.revision !== page.revision)) throw new ChangedCut();
      return { page, details: pages.flatMap(detail => detail.data) };
    };
    const cut = { read, binding, request, generation, observation };
    void load().catch(cause => {
      if (current() && changedCut(cause)) return load();
      throw cause;
    }).then(value => {
      if (current()) {
        setResult({ ...cut, ...value });
        setLast({ read, binding, ...value });
      }
    }, cause => {
      if (current()) setResult({ ...cut, error: cause instanceof Error ? cause.message : String(cause) });
    });
    return () => controller.abort();
  }, [read, binding, sections, observation, request, connected, endpoint, generation, authorityRevision]);
  const fresh = connected && read && result?.read === read && result.binding === binding && result.request === request
    && result.generation === generation && result.observation === observation ? result : undefined;
  const live = fresh?.page?.authority === 'client' || fresh?.page?.authority === 'server';
  const run = async <T,>(operation: (current: () => boolean) => Promise<T>, onSuccess?: (value: T) => void) => {
    const owner = lease.current;
    const current = () => currentFor(owner);
    if (!live || writing.current || !current()) return false;
    writing.current = true;
    setBusy(true);
    setFailure(undefined);
    try {
      const receipt = await operation(current);
      if (current()) onSuccess?.(receipt);
      return current();
    } catch (cause) {
      if (current()) setFailure({ message: cause instanceof Error ? cause.message : String(cause), uncertain: pluginOutcomeUncertain(cause) });
      return false;
    } finally {
      writing.current = false;
      setBusy(false);
      // Acknowledged, rejected, and lost replies all require fresh revisions.
      if (current()) refresh();
    }
  };
  const held = read && last?.read === read ? last : undefined;
  const page = fresh?.page ?? held?.page;
  return { page, details: fresh?.details ?? (held?.binding === binding ? held?.details : undefined), error: failure?.message ?? fresh?.error, uncertain: failure?.uncertain, readError: fresh?.error,
    connected, busy, editable: live && !busy, loading: connected && !!read && !fresh,
    stale: !!page && (!fresh?.page || page.authority === 'last_observed'), refresh, run };
}
