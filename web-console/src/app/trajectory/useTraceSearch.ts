import { useEffect, useRef, useState } from 'react';
import { isComposedTraceId } from '../../client/trace';
import type { TracePage, TraceRecord } from '../../../../protocol/app-server/v90';

export type TraceSearch = (query: string, before: string | null, current: () => boolean) => Promise<TracePage | undefined>;

interface SearchResult {
  records: TraceRecord[];
  before: string | null;
  loading: boolean;
  error?: string;
}

export function useTraceSearch(search: TraceSearch | undefined, query: string, epoch: number, head: string | undefined) {
  const [result, setResult] = useState<(SearchResult & { query: string; epoch: number; head?: string })>();
  const reader = useRef<(before: string | null) => void>(undefined);
  useEffect(() => {
    if (!search || !query) return;
    let active = true;
    let loading = false;
    const current = () => active;
    const publish = (update: (previous: SearchResult) => SearchResult) => {
      setResult(previous => ({ ...update(previous?.query === query && previous.epoch === epoch && previous.head === head
        ? previous : { records: [], before: null, loading: false }), query, epoch, head }));
    };
    const load = (before: string | null) => {
      if (!current() || loading) return;
      loading = true;
      publish(previous => ({ ...previous, loading: true, error: undefined }));
      void search(query, before, current).then(page => {
        if (!current()) return;
        publish(previous => page ? {
          records: before ? [...page.records, ...previous.records] : page.records,
          before: page.next_cursor ?? null,
          loading: false,
        } : { ...previous, loading: false });
      }).catch(error => {
        if (current()) publish(previous => ({ ...previous, loading: false, error: String(error) }));
      }).finally(() => { loading = false; });
    };
    reader.current = load;
    const timer = window.setTimeout(() => load(null), 180);
    return () => { active = false; reader.current = undefined; window.clearTimeout(timer); };
  }, [search, query, epoch, head]);
  const visible = search && result?.query === query && result.epoch === epoch && result.head === head ? result : undefined;
  return { result: visible, earlier: () => { if (visible?.before) reader.current?.(visible.before); } };
}

/** Merge matched older rows into the local projection in journal order. */
export function searchRecords(loaded: TraceRecord[], remote: TraceRecord[]) {
  const records = new Map([...remote, ...loaded].map(record => [record.id, record]));
  return [...records.values()].sort((left, right) => {
    const leftInherited = isComposedTraceId(left.id), rightInherited = isComposedTraceId(right.id);
    if (leftInherited !== rightInherited) return leftInherited ? -1 : 1;
    const a = /^trace:(\d+)$/.exec(left.id)?.[1], b = /^trace:(\d+)$/.exec(right.id)?.[1];
    return a && b ? (BigInt(a) < BigInt(b) ? -1 : a === b ? 0 : 1) : 0;
  });
}
