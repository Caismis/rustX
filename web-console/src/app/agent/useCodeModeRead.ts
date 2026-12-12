import { useCallback, useRef, useSyncExternalStore } from 'react';

/** Observe Code Mode reads for one request revision, retaining the last result for the same occurrence. */
export function useCodeModeRead<T>(identity: string, requestKey: string | undefined,
  read: (current: () => boolean, previous: T | undefined) => Promise<T | undefined>) {
  const latest = useRef(read);
  latest.current = read;
  const snapshot = useRef<{ identity: string; value: T } | undefined>(undefined);
  const getSnapshot = () => snapshot.current?.identity === identity ? snapshot.current.value : undefined;
  const subscribe = useCallback((notify: () => void) => {
    if (requestKey === undefined) return () => {};
    let active = true;
    const previous = snapshot.current?.identity === identity ? snapshot.current.value : undefined;
    void latest.current(() => active, previous).then(value => {
      if (!active || value === undefined) return;
      snapshot.current = { identity, value };
      notify();
    });
    return () => { active = false; };
  }, [identity, requestKey]);
  return useSyncExternalStore(subscribe, getSnapshot);
}
