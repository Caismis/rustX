import { useRef, useCallback, useMemo, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { CheckpointReadCut, TraceFieldSource } from '../../../../protocol/app-server/v101';
import { traceFieldKey } from '../../../../protocol/app-server/trace-identity';
import { PagedOriginal } from '../../client/content-text';
import { readTraceValue, runWithCutRecovery } from '../../client/trace-content';
import { OriginalViewer } from '../agent/OriginalViewer';
import { type TraceValueSelector, type TraceValueField } from '../../../../protocol/app-server/trace-field';
import type { TraceFieldReader } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import { SourceContent } from '../agent/SourceContent';
import { useTranslation } from '../../locale/react';
import { TraceErrorNotice } from './TraceErrorNotice';
import { trajectoryCss } from './trajectoryCss';

/** Opening a detail owns its reads; byte windows never become user controls. */
export function TraceFields({ fields, cut, reader, owned, onRetry }: { fields: readonly TraceFieldSource[]; cut?: CheckpointReadCut; reader?: TraceFieldReader; owned: () => boolean; onRetry?: () => void }) {
  return <>{fields.map(field => <TraceField key={traceFieldKey(field)} field={field} cut={cut} reader={reader} owned={owned} onRetry={onRetry}/>)}</>;
}
function TraceField({ field, cut, reader, owned, onRetry }: { field: TraceFieldSource; cut?: CheckpointReadCut; reader?: TraceFieldReader; owned: () => boolean; onRetry?: () => void }) {
  const key = JSON.stringify(cut), stableCut = useMemo(() => cut, [key]);
  const read = useCallback(
    (reference: Parameters<TraceFieldReader['content']>[1], offset: number, current: () => boolean) =>
      runWithCutRecovery(
        { cut: stableCut!, reader: reader! },
        current,
        ({ cut: activeCut, reader: activeReader }) => activeReader.content(activeCut, reference, offset, current),
      ).then(({ result }) => result),
    [reader, stableCut],
  );
  return field.type === 'content'
    ? <SourceContent explicit bindings={[field.binding]} owned={owned} read={reader && stableCut ? read : undefined} onRetry={onRetry}>{text => <pre className={trajectoryCss.payload}>{text}</pre>}</SourceContent>
    : <TraceValue field={field} cut={cut} reader={reader} owned={owned} onRetry={onRetry}/>;
}
export function TraceValue({ field, cut, reader, owned, onRetry }: { field: TraceValueField | TraceValueSelector; cut?: CheckpointReadCut; reader?: TraceFieldReader; owned: () => boolean; onRetry?: () => void }) {
  const tx = useTranslation(), latestOwned = useRef(owned); latestOwned.current = owned;
  const [retryCount, setRetryCount] = useState(0);
  const identity = JSON.stringify([field, cut, retryCount]);
  const latest = useRef(identity); latest.current = identity;
  const loaded = useReadSnapshot<{ text?: string; source?: PagedOriginal; error?: string; errorKind?: TraceReadErrorKind }>((signal, publish) => {
    if (!reader || !cut) return;
    const current = () => !signal.aborted && latest.current === identity && latestOwned.current();
    void runWithCutRecovery(
      { cut, reader },
      current,
      ({ cut: activeCut, reader: activeReader }) => readTraceValue(activeReader, activeCut, field, current),
    ).then(({ result: { text } }) => {
      if (current()) publish({ text });
    }, error => {
      if (!current() || isReplacedScopeError(error)) return;
      publish(error instanceof PagedOriginal
        ? { source: error }
        : { error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
    });
  }, [identity, reader], owned());
  if (loaded?.source) return <OriginalViewer source={loaded.source} owned={owned} onRetry={onRetry}/>;
  if (loaded?.error) {
    return (
      <TraceErrorNotice
        error={loaded.error}
        errorKind={loaded.errorKind}
        onRetry={() => {
          if (loaded.errorKind === 'read_cut_expired' || loaded.errorKind === 'offline' || loaded.errorKind === 'stale_scope') {
            onRetry?.();
          }
          setRetryCount(count => count + 1);
        }}
      />
    );
  }
  return loaded?.text !== undefined
    ? <pre className={trajectoryCss.payload}>{loaded.text}</pre>
    : <p role="status">{tx(!reader || !cut ? 'trajectory:source.cut-unavailable' : 'trajectory:details.loading')}</p>;
}
