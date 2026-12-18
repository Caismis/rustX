import { useCallback, useMemo, useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { TraceContextPresentation, TraceRecord } from '../../../../protocol/app-server/v100';
import { canonicalLocatorKey, checkpointReadCutKey } from '../../../../protocol/app-server/content-identity';
import { validateCanonicalInspectionPage } from '../../../../protocol/app-server/trace-inspection';
import { runWithCutRecovery } from '../../client/trace-content';
import { isComposedTraceId, TRACE_DETAIL_LIMIT, traceReaderIdentity, type TraceCache, type TraceFieldReader } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';

type ContextEntry = { identity: string; attempt: number; reader?: TraceFieldReader; rows?: TraceContextPresentation[]; error?: string; errorKind?: TraceReadErrorKind };

/** Context continuation adds normal ledger rows for the inspected request. */
export function useTraceContexts(cache: TraceCache, owner?: string) {
  const cutOf = (record: TraceRecord) => cache.details[record.id]?.page?.read_cut ?? cache.readCuts?.[record.id];
  const contextIdentity = (target: TraceRecord) => {
    const targetCut = cutOf(target);
    return JSON.stringify([
      cache.epoch,
      target.id,
      targetCut ? checkpointReadCutKey(targetCut) : undefined,
      target.request?.context_domain,
      target.request?.context_total,
    ]);
  };
  const record = cache.page.records.find(record => record.id === owner)
    ?? cache.lineageRecords?.find(record => record.id === owner);
  const request = record?.request;
  const cut = record && cutOf(record);
  const reader = record && (isComposedTraceId(record.id) ? (cache.details[record.id]?.reader ?? cache.fields) : cache.fields);
  const identity = record ? contextIdentity(record) : JSON.stringify([cache.epoch, undefined, undefined, undefined, undefined]);
  const [retryState, setRetryState] = useState<{ identity: string; count: number }>({ identity: '', count: 0 });
  const retryAttempt = retryState.identity === identity ? retryState.count : 0;
  const latest = useRef({ identity, reader, attempt: retryAttempt });
  latest.current = { identity, reader, attempt: retryAttempt };
  const retained = useRef<Record<string, ContextEntry>>({});
  const previousOwner = useRef<string | undefined>(owner);
  if (previousOwner.current !== owner) {
    previousOwner.current = owner;
    if (record && retained.current[record.id]?.error != null) {
      const next = { ...retained.current };
      delete next[record.id];
      retained.current = next;
    }
  }
  const currentEntry = record ? retained.current[record.id] : undefined;
  const hasCurrentResult = Boolean(
    currentEntry
    && currentEntry.identity === identity
    && (currentEntry.rows != null
      || (currentEntry.error != null
        && currentEntry.attempt === retryAttempt
        && (currentEntry.errorKind !== 'offline' || currentEntry.reader === reader))),
  );
  const shouldRead = Boolean(record && reader && request && cut && request.context_next_offset != null && !hasCurrentResult);

  const snapshot = useReadSnapshot<Record<string, ContextEntry>>((signal, publish, previous) => {
    if (!record || !reader || !request || !cut || request.context_next_offset == null) return;
    const current = () => !signal.aborted
      && latest.current.identity === identity
      && latest.current.reader === reader
      && latest.current.attempt === retryAttempt;
    const base = previous ?? retained.current;
    if (base[record.id]?.identity === identity && base[record.id]?.rows) {
      publish(base);
      return;
    }
    const storeEntry = (value: Omit<ContextEntry, 'identity' | 'attempt' | 'reader'>) => {
      const next: Record<string, ContextEntry> = {
        ...Object.fromEntries(Object.entries(retained.current).filter(([id]) => id !== record.id).slice(-(TRACE_DETAIL_LIMIT - 1))),
        [record.id]: { identity, attempt: retryAttempt, reader, ...value },
      };
      retained.current = next;
      publish(next);
    };
    void runWithCutRecovery(
      { cut, reader },
      current,
      async ({ cut: activeCut, reader: activeReader }) => {
        const rows: TraceContextPresentation[] = [];
        let offset: number | null | undefined = request.context_next_offset;
        while (offset != null) {
          const page = await activeReader.page(activeCut, request.context_domain, offset, current);
          if (!current()) return rows;
          if (!Array.isArray(page.items) || page.items.length > 32 || page.domain !== request.context_domain || page.cursor !== activeCut.revision || checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(activeCut)) {
            throw Error('Original Context page changed.');
          }
          validateCanonicalInspectionPage(page, offset, request.context_total, true);
          for (const item of page.items) {
            if (item.deferred || !item.value || typeof item.value !== 'object' || !('locator' in item.value) || !('fields' in item.value) || !Array.isArray(item.value.fields)) {
              throw Error('Original Context header is unavailable.');
            }
            const row = item.value as unknown as TraceContextPresentation;
            canonicalLocatorKey(row.locator);
            rows.push(row);
          }
          offset = page.next_offset == null ? undefined : Number(page.next_offset);
        }
        return rows;
      },
      record.id,
    ).then(({ result: rows }) => {
      if (current()) storeEntry({ rows });
    }).catch(error => {
      if (current() && !isReplacedScopeError(error)) {
        storeEntry({ error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
      }
    });
  }, [cache.epoch], shouldRead, `${identity}:${retryAttempt}:${traceReaderIdentity(reader)}`);

  const retry = useCallback(() => {
    if (!record || latest.current.identity !== identity) return;
    const existing = retained.current[record.id];
    if (!existing || existing.identity !== identity || existing.error == null) return;
    const next = { ...retained.current };
    delete next[record.id];
    retained.current = next;
    setRetryState(current => ({
      identity,
      count: current.identity === identity ? current.count + 1 : 1,
    }));
  }, [record?.id, identity]);

  const state = snapshot ?? retained.current;
  const loaded = record && state[record.id]?.identity === identity && state[record.id]?.attempt === retryAttempt
    ? state[record.id]
    : undefined;
  const apply = (source: readonly TraceRecord[]) => source.map(record => {
    const request = record.request, entry = state[record.id];
    if (!request || !entry?.rows || entry.identity !== contextIdentity(record)) return record;
    return { ...record, request: { ...request, context_additions: [...request.context_additions, ...entry.rows], context_next_offset: null } };
  });
  const records = useMemo(() => apply(cache.page.records), [cache.page.records, cache.epoch, cache.readCuts, cache.details, state]);
  const lineageRecords = useMemo(() => cache.lineageRecords ? apply(cache.lineageRecords) : undefined, [cache.lineageRecords, cache.epoch, cache.readCuts, cache.details, state]);
  return { records, lineageRecords, error: loaded?.error, errorKind: loaded?.errorKind, retry };
}
