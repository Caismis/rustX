import { useCallback, useMemo, useSyncExternalStore, type DependencyList } from 'react';

const inactive = () => () => {};

/** One read per subscribed view. Changing the owner creates an empty snapshot.
 * A refresh key restarts the read within that owner, retaining the previous snapshot.
 * Pausing the subscription cancels pending work but keeps the last published value. */
export function useReadSnapshot<T>(
  read: (signal: AbortSignal, publish: (value: T) => void, previous: T | undefined) => void,
  owner: DependencyList,
  enabled = true,
  refreshKey?: unknown,
) {
  const store = useMemo<{ snapshot?: T }>(() => ({}), owner);
  const subscribe = useCallback((notify: () => void) => {
    const controller = new AbortController();
    read(controller.signal, value => {
      if (controller.signal.aborted) return;
      store.snapshot = value;
      notify();
    }, store.snapshot);
    return () => controller.abort();
  }, [store, refreshKey]);
  const getSnapshot = () => store.snapshot;
  return useSyncExternalStore(enabled ? subscribe : inactive, getSnapshot, getSnapshot);
}
