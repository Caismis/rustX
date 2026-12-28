import { createContext, useContext, useLayoutEffect, useMemo, useRef, useSyncExternalStore, type ReactNode } from 'react';
import type { CatalogScope } from '../../../../client/tool-catalog';
import { useCatalogRead } from '../../../tool-catalog';

const Catalog = createContext<CatalogScope | undefined>(undefined);
const subscribeIdle = () => () => {};
const zero = () => 0;

export function ToolCatalogProvider({ catalog, children }: { catalog?: CatalogScope; children: ReactNode }) {
  return <Catalog.Provider value={catalog}>{children}</Catalog.Provider>;
}

export function useToolCatalog() {
  const catalog = useContext(Catalog);
  const revision = useSyncExternalStore(catalog?.subscribe ?? subscribeIdle, catalog?.getRevision ?? zero);
  const directory = useCatalogRead(catalog?.sources);
  const request = useRef<AbortController | undefined>(undefined);
  useLayoutEffect(() => () => { request.current?.abort(); request.current = undefined; }, [catalog]);
  const signal = () => (request.current ??= new AbortController()).signal;
  const sources = useMemo(() => directory.status === 'ready' ? directory.value.map(source => {
    const state = catalog?.source(source.source_id, source.scope).getSnapshot();
    return { source: state?.status === 'ready' ? state.value : state?.status === 'failed' ? { ...source, state: 'list_failed' as const } : source,
      loading: state?.status === 'loading' };
  }) : [], [catalog, directory, revision]);
  return {
    status: directory.status, sources,
    load: () => catalog?.sources.load(false, signal()),
    loadSource: async (id: string, refresh = false) => {
      if (!catalog) return;
      const owner = signal();
      const current = catalog.sources.getSnapshot();
      if (current.status !== 'ready' || (refresh && !current.value.some(source => source.source_id === id))) {
        await catalog.sources.load(refresh, owner);
      }
      if (owner.aborted) return;
      const directory = catalog.sources.getSnapshot();
      const source = directory.status === 'ready' ? directory.value.find(source => source.source_id === id) : undefined;
      if (source) await catalog.source(id, source.scope).load(refresh, owner);
    },
  };
}
