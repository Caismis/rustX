import { useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { CheckpointReadCut, TraceInspectionCompactionCall, TraceInspectionCompactionCalls, RuntimeClientProjectionHeadView } from '../../../../protocol/app-server/v95';
import { checkpointReadCutKey } from '../../../../protocol/app-server/content-identity';
import { compactionCallsPage, compactionPageOffset, compactionRequestsPage, type CompactionPhysicalRequest } from '../../client/compaction-inspection';
import { runWithCutRecovery } from '../../client/trace-content';
import { traceReaderIdentity, traceReaderScope, type TraceFieldReader } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import { useTranslation } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { MarkdownText } from '../../presentation/markdown/MarkdownText';
import { TraceErrorNotice } from './TraceErrorNotice';

interface CallView { identity: string; items: TraceInspectionCompactionCall[]; next?: string | null; busy?: boolean; error?: string; errorKind?: TraceReadErrorKind }

/** One selected native operation and one frozen read family; all actions read. */
export function CompactionInspection({ initial, checkpoint, cut, reader, accepted, onRetryDetail }: {
  initial: TraceInspectionCompactionCalls; checkpoint?: RuntimeClientProjectionHeadView | null;
  cut: CheckpointReadCut; reader: TraceFieldReader; accepted?: number;
  onRetryDetail?: () => void;
}) {
  const tx = useTranslation();
  const identity = JSON.stringify([traceReaderIdentity(reader), checkpointReadCutKey(cut), initial]);
  const owner = JSON.stringify([traceReaderScope(reader), cut.conversation_id, cut.activation_id, initial.domain]);
  const [selection, select] = useState<{ owner: string; call: TraceInspectionCompactionCall }>();
  const [more, setMore] = useState<CallView>();
  const collection: CallView = more?.identity === identity ? more : { identity, items: initial.items, next: initial.next_offset };
  const selectedId = selection?.owner === owner ? selection.call.call_id : collection.items[0]?.call_id;
  const inCollection = collection.items.find(item => item.call_id === selectedId);
  const [retry, setRetry] = useState(0);
  const latest = useRef({ identity, reader, selectedId });
  latest.current = { identity, reader, selectedId };
  const mountedRef = useRef(false);
  const attach = (element: HTMLElement | null) => { mountedRef.current = element !== null; };

  // A changing cut keeps the selected native Call, including one beyond the
  // first page. Its old location is a selector, never a current metadata body.
  const needsLookup = Boolean(!inCollection && selectedId && selection?.owner === owner);
  const located = useReadSnapshot<{ identity: string; call?: TraceInspectionCompactionCall; error?: string; errorKind?: TraceReadErrorKind }>((signal, publish) => {
    if (!needsLookup || !selectedId || !selection) return;
    const current = () => !signal.aborted && latest.current.identity === identity && latest.current.reader === reader && latest.current.selectedId === selectedId;
    const after = (BigInt(selection.call.started_sequence) - 1n).toString();
    void runWithCutRecovery(
      { cut, reader },
      current,
      async ({ cut: activeCut, reader: activeReader }) => {
        const page = await activeReader.page(activeCut, initial.domain, compactionPageOffset(after), current);
        const selected = compactionCallsPage(page, activeCut, initial, after).items.find(item => item.call_id === selectedId);
        if (!selected) throw Error('Selected native Compaction Call is unavailable at this cut.');
        return selected;
      },
    ).then(({ result: selected }) => {
      if (current()) publish({ identity, call: selected });
    }).catch(error => {
      if (current() && !isReplacedScopeError(error)) {
        publish({ identity, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
      }
    });
  }, [identity, selectedId, retry], needsLookup);

  const call = inCollection ?? (located?.identity === identity && located.call?.call_id === selectedId ? located.call : undefined);
  const lookupError = located?.identity === identity ? located.error : undefined;
  const lookupErrorKind = located?.identity === identity ? located.errorKind : undefined;

  const loadMore = async () => {
    if (collection.next == null || collection.busy) return;
    const current = () => mountedRef.current && latest.current.identity === identity && latest.current.reader === reader;
    setMore({ ...collection, busy: true, error: undefined, errorKind: undefined });
    try {
      const { result: next } = await runWithCutRecovery(
        { cut, reader },
        current,
        async ({ cut: activeCut, reader: activeReader }) => {
          const page = await activeReader.page(activeCut, initial.domain, compactionPageOffset(collection.next!), current);
          const parsed = compactionCallsPage(page, activeCut, initial, collection.next!);
          if (parsed.items.some(item => collection.items.some(previous => previous.call_id === item.call_id))) {
            throw Error('Compaction Call page repeated an identity.');
          }
          const loaded = BigInt(collection.items.length + parsed.items.length);
          if (loaded > BigInt(initial.total) || parsed.next_offset == null && loaded !== BigInt(initial.total)) {
            throw Error('Compaction Call page omitted native entries.');
          }
          return parsed;
        },
      );
      if (current()) setMore({ identity, items: [...collection.items, ...next.items], next: next.next_offset });
    } catch (error) {
      if (!current()) return;
      if (isReplacedScopeError(error)) {
        setMore({ ...collection, busy: false });
        return;
      }
      setMore({ ...collection, busy: false, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
    }
  };

  const retryLookup = () => {
    if (lookupErrorKind === 'read_cut_expired' || lookupErrorKind === 'offline' || lookupErrorKind === 'stale_scope') {
      onRetryDetail?.();
    }
    setRetry(value => value + 1);
  };

  const option = call ?? (selection?.owner === owner ? selection.call : undefined);
  return <section ref={attach} className="flex flex-col gap-2 min-h-0 overflow-auto text-xs py-2" data-compaction-inspection="">
    {checkpoint && <details open className="py-1 [overflow-wrap:anywhere] [&_summary]:cursor-pointer" data-inspected-checkpoint={checkpoint.checkpoint_id}>
      <summary>{tx('trajectory:compaction.checkpoint')} · <code>{checkpoint.checkpoint_id}</code></summary>
      {checkpoint.summary_preview ? <>
        <MarkdownText text={checkpoint.summary_preview.text}/>
        {checkpoint.summary_preview.truncated && <p>{tx('agent:context.summary-truncated')}</p>}
      </> : <p>{tx('agent:context.summary-unavailable')}</p>}
    </details>}
    <dl className="m-0 grid gap-1.5 [&>div]:grid [&>div]:grid-cols-[minmax(92px,1fr)_minmax(0,2fr)] [&>div]:gap-2 [&_dt]:text-text-muted-foreground [&_dd]:m-0 [&_dd]:min-w-0 [&_dd]:[overflow-wrap:anywhere]">
      <div><dt>{tx('trajectory:compaction.calls')}</dt><dd>{BigInt(initial.total).toLocaleString()}</dd></div>
      {accepted != null && <div><dt>{tx('trajectory:compaction.accepted')}</dt><dd>{accepted}</dd></div>}
      <div><dt>{tx('trajectory:compaction.read-cut')}</dt><dd>{cut.through}</dd></div>
    </dl>
    {collection.items.length ? <label className="flex flex-col gap-1 [&_select]:w-full [&_select]:min-w-0 [&_select]:text-inherit [&_select]:bg-card [&_select]:border [&_select]:border-[var(--border)] [&_select]:rounded-md [&_select]:p-1.5 [&_select]:font-[inherit] [&_select:focus-visible]:outline-2 [&_select:focus-visible]:[outline-color:var(--primary)] [&_select:focus-visible]:outline-offset-2">
      <span>{tx('trajectory:compaction.call')}</span>
      <select aria-label={tx('trajectory:compaction.call')} value={selectedId} onChange={event => {
        const selected = collection.items.find(item => item.call_id === event.target.value);
        if (selected) select({ owner, call: selected });
      }}>
        {option && !collection.items.some(item => item.call_id === option.call_id) && <option value={option.call_id}>{option.call_id}</option>}
        {collection.items.map(item => <option key={item.call_id} value={item.call_id}>{item.call_id}</option>)}
      </select>
    </label> : <p>{tx('trajectory:compaction.no-requests')}</p>}
    {collection.next != null && <Button variant="ghost" disabled={collection.busy} onClick={() => { void loadMore(); }}>{tx(collection.busy ? 'trajectory:compaction.loading' : 'trajectory:compaction.more-calls')}</Button>}
    {collection.error && <TraceErrorNotice error={collection.error} errorKind={collection.errorKind} onRetry={() => { if (collection.errorKind === 'read_cut_expired' || collection.errorKind === 'offline') onRetryDetail?.(); void loadMore(); }} retryLabel={tx('trajectory:compaction.retry')} />}
    {!call && selectedId && (lookupError
      ? <TraceErrorNotice error={lookupError} errorKind={lookupErrorKind} onRetry={retryLookup} retryLabel={tx('trajectory:compaction.retry')} />
      : <p role="status">{tx('trajectory:compaction.loading')}</p>)}
    {call && <PhysicalRequests call={call} cut={cut} reader={reader} owner={owner} onRetryDetail={onRetryDetail}/>}
  </section>;
}

interface PhysicalRequestRange {
  readonly offset: string;
  readonly items: readonly CompactionPhysicalRequest[];
}

interface PhysicalRequestState {
  identity: string;
  owner: string;
  ranges?: readonly PhysicalRequestRange[];
  items?: CompactionPhysicalRequest[];
  next?: string | null;
  busy?: boolean;
  failure?: { message: string; kind: TraceReadErrorKind; offset: string; append: boolean };
}

function PhysicalRequests({ call, cut, reader, owner, onRetryDetail }: {
  call: TraceInspectionCompactionCall;
  cut: CheckpointReadCut;
  reader: TraceFieldReader;
  owner: string;
  onRetryDetail?: () => void;
}) {
  const tx = useTranslation();
  const identity = JSON.stringify([checkpointReadCutKey(cut), call]);
  const requestOwner = JSON.stringify([owner, call.call_id]);
  const latest = useRef({ identity, reader, requestOwner });
  latest.current = { identity, reader, requestOwner };
  const [paging, setPaging] = useState<{ owner: string; identity: string; offset: string; append: boolean; seq: number }>({
    owner: requestOwner,
    identity,
    offset: '0',
    append: false,
    seq: 0,
  });
  const activePage = paging.owner === requestOwner && paging.identity === identity
    ? paging
    : { owner: requestOwner, identity, offset: '0', append: false, seq: 0 };

  const state = useReadSnapshot<PhysicalRequestState>((signal, publish, previous) => {
    const current = () => !signal.aborted && latest.current.identity === identity && latest.current.reader === reader && latest.current.requestOwner === requestOwner;
    const priorItems = previous?.owner === requestOwner ? previous.items : undefined;
    const sameIdentity = previous?.owner === requestOwner && previous.identity === identity;
    const priorRanges = sameIdentity ? previous.ranges : undefined;
    const priorNext = sameIdentity ? previous.next : undefined;
    publish({ identity, owner: requestOwner, busy: true, ranges: priorRanges, items: priorItems, next: priorNext });
    void runWithCutRecovery(
      { cut, reader },
      current,
      async ({ cut: activeCut, reader: activeReader }) => {
        const page = await activeReader.page(activeCut, call.requests_domain, compactionPageOffset(activePage.offset), current);
        return compactionRequestsPage(page, activeCut, call, activePage.offset);
      },
    ).then(({ result: requests }) => {
      if (!current()) return;
      const nextRanges: PhysicalRequestRange[] = activePage.append && priorRanges
        ? [...priorRanges.filter(range => range.offset !== activePage.offset), { offset: activePage.offset, items: requests.items }]
        : [{ offset: activePage.offset, items: requests.items }];
      publish({
        identity,
        owner: requestOwner,
        ranges: nextRanges,
        items: nextRanges.flatMap(range => range.items),
        next: requests.next,
      });
    }).catch(error => {
      if (!current()) return;
      if (isReplacedScopeError(error)) {
        publish({ identity, owner: requestOwner, ranges: priorRanges, items: priorItems, next: priorNext });
        return;
      }
      publish({
        identity,
        owner: requestOwner,
        ranges: priorRanges,
        items: priorItems,
        next: priorNext,
        failure: {
          message: rawTraceErrorDetail(error) ?? '',
          kind: classifyTraceError(error),
          offset: activePage.offset,
          append: activePage.append,
        },
      });
    });
  }, [requestOwner], true, `${identity}:${traceReaderIdentity(reader)}:${activePage.offset}:${activePage.append}:${activePage.seq}`);

  const shown = state?.owner === requestOwner ? state : undefined;
  const busy = shown?.identity !== identity || shown.busy;
  const failure = busy ? undefined : shown?.failure;
  const strategy = call.strategy === 'native' ? 'trajectory:compaction.native'
    : call.strategy === 'prompt' ? 'trajectory:compaction.prompt'
      : call.strategy ? 'trajectory:compaction.fallback' : undefined;
  const tokens = (value?: string) => value == null ? tx('trajectory:usage.not-reported') : BigInt(value).toLocaleString();
  const triggerLoad = (offset: string, append: boolean, forceDetail = false) => {
    if (forceDetail) onRetryDetail?.();
    setPaging(prev => ({ owner: requestOwner, identity, offset, append, seq: prev.seq + 1 }));
  };

  return <div className="flex flex-col gap-3">
    <dl className="m-0 grid gap-1.5 [&>div]:grid [&>div]:grid-cols-[minmax(92px,1fr)_minmax(0,2fr)] [&>div]:gap-2 [&_dt]:text-text-muted-foreground [&_dd]:m-0 [&_dd]:min-w-0 [&_dd]:[overflow-wrap:anywhere]">
      <div><dt>{tx('trajectory:compaction.strategy')}</dt><dd>{strategy ? tx(strategy) : '—'}</dd></div>
      <div><dt>{tx('trajectory:compaction.preceding')}</dt><dd>{call.preceding_call?.call_id ?? '—'}</dd></div>
      <div><dt>{tx('trajectory:compaction.previous-summary')}</dt><dd>{call.previous_summary?.call_id ?? '—'}</dd></div>
    </dl>
    {busy && <p role="status">{tx(shown?.items ? 'trajectory:compaction.refreshing' : 'trajectory:compaction.loading')}</p>}
    {failure && (
      <TraceErrorNotice
        error={failure.message}
        errorKind={failure.kind}
        retryLabel={tx('trajectory:compaction.retry')}
        onRetry={() => triggerLoad(failure.offset, failure.append, failure.kind === 'read_cut_expired' || failure.kind === 'offline' || failure.kind === 'stale_scope')}
      />
    )}
    {shown?.items?.map(request => <div className="border-t border-[var(--border)] py-2 [&_h4]:font-semibold [&_h4]:m-0 [&_h4]:mb-2 [&_h4]:[font:inherit]" key={request.id} data-compaction-request={request.id}>
      <h4>{tx('trajectory:compaction.physical-request')} {request.ordinal + 1}</h4>
      <dl className="m-0 grid gap-1.5 [&>div]:grid [&>div]:grid-cols-[minmax(92px,1fr)_minmax(0,2fr)] [&>div]:gap-2 [&_dt]:text-text-muted-foreground [&_dd]:m-0 [&_dd]:min-w-0 [&_dd]:[overflow-wrap:anywhere]">
        <div><dt>{tx('trajectory:compaction.request-id')}</dt><dd><code>{request.id}</code></dd></div>
        <div><dt>{tx('trajectory:compaction.provider')}</dt><dd>{request.provider}</dd></div>
        <div><dt>{tx('trajectory:compaction.model')}</dt><dd>{request.model}</dd></div>
        <div><dt>{tx('trajectory:compaction.profile')}</dt><dd>{request.profile === null ? tx('trajectory:compaction.base-profile') : request.profile ?? '—'}</dd></div>
        <div><dt>{tx('trajectory:compaction.wire-model')}</dt><dd>{request.wireModel}</dd></div>
        <div><dt>{tx('trajectory:details.status')}</dt><dd>{request.terminal === 'completed' ? tx('trajectory:compaction.request-completed') : request.terminal === 'failed' ? tx('trajectory:compaction.request-failed') : tx('trajectory:compaction.unsettled')}</dd></div>
        {request.failure && <div><dt>{tx('trajectory:compaction.failure-kind')}</dt><dd>{request.failure}</dd></div>}
        <div><dt>{tx('trajectory:usage.input')}</dt><dd>{tokens(request.input)}</dd></div>
        <div><dt>{tx('trajectory:usage.output')}</dt><dd>{tokens(request.output)}</dd></div>
        <div><dt>{tx('trajectory:usage.reasoning')}</dt><dd>{tokens(request.reasoning)}</dd></div>
      </dl>
      {request.remoteUncertain && <p>{tx('trajectory:compaction.remote-unknown')}</p>}
    </div>)}
    {shown?.items?.length === 0 && <p>{tx('trajectory:compaction.no-requests')}</p>}
    {!busy && shown?.next != null && <Button variant="ghost" onClick={() => triggerLoad(shown.next!, true)}>{tx('trajectory:compaction.more-requests')}</Button>}
  </div>;
}
