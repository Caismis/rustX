import { useMemo, useSyncExternalStore, type DependencyList } from 'react';

const inactive = () => () => {};

/** One read per subscribed view. Changing the owner creates an empty snapshot.
 * Pausing the subscription cancels pending work but keeps the last published value. */
export function useReadSnapshot<T>(
  read: (signal: AbortSignal, publish: (value: T) => void, previous: T | undefined) => void,
  owner: DependencyList,
  enabled = true,
) {
  const store = useMemo(() => {
    let snapshot: T | undefined;
    const subscribe = (notify: () => void) => {
      const controller = new AbortController();
      read(controller.signal, value => {
        if (controller.signal.aborted) return;
        snapshot = value;
        notify();
      }, snapshot);
      return () => controller.abort();
    };
    return { subscribe, getSnapshot: () => snapshot };
  }, owner);
  return useSyncExternalStore(enabled ? store.subscribe : inactive, store.getSnapshot, store.getSnapshot);
}
