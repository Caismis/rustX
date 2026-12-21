import { useRef } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import { isComposedTraceId } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import type { TracePage, TraceRecord } from '../../../../protocol/app-server/v102';

export type TraceSearch = (query: string, before: string | null, current: () => boolean) => Promise<TracePage | undefined>;

interface SearchResult {
  records: TraceRecord[];
  before: string | null;
  loading: boolean;
  error?: string;
  errorKind?: TraceReadErrorKind;
}

export function useTraceSearch(search: TraceSearch | undefined, query: string, epoch: number) {
  const reader = useRef<(before: string | null) => void>(undefined);
  const result = useReadSnapshot<SearchResult & { query: string; epoch: number }>((signal, publish) => {
    if (!search || !query) return;
    let loading = false;
    let state: SearchResult = { records: [], before: null, loading: false };
    const current = () => !signal.aborted;
    const emit = (next: SearchResult) => {
      state = next;
      if (current()) publish({ ...next, query, epoch });
    };
    const load = (before: string | null) => {
      if (!current() || loading) return;
      loading = true;
      emit({ ...state, loading: true, error: undefined, errorKind: undefined });
      void search(query, before, current).then(page => {
        if (!current()) return;
        emit(page ? {
          records: before ? [...page.records, ...state.records] : page.records,
          before: page.next_cursor ?? null,
          loading: false,
        } : { ...state, loading: false });
      }).catch(error => {
        if (current() && !isReplacedScopeError(error)) {
          emit({ ...state, loading: false, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
        }
      }).finally(() => { loading = false; });
    };
    reader.current = load;
    const timer = window.setTimeout(() => load(null), 180);
    signal.addEventListener('abort', () => {
      if (reader.current === load) reader.current = undefined;
      window.clearTimeout(timer);
    }, { once: true });
  }, [search, query, epoch], Boolean(search && query));

  const visible = search && result?.query === query && result.epoch === epoch ? result : undefined;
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
