import { useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { requestInputMessage, retainedAfterSummary } from '../../../../protocol/app-server/request-input';
import { checkpointReadCutKey } from '../../../../protocol/app-server/content-identity';
import type { CheckpointPage, CheckpointPageItem, CheckpointReadCut, TraceContentBlock, TraceRecord, TraceRequestDetail, TraceRequestMessage, TraceRequestSummary } from '../../../../protocol/app-server/v91';
import { PagedOriginal } from '../../client/content-text';
import { OriginalViewer } from '../agent/OriginalViewer';
import { readRequestField, readTracePage, readTraceValue } from '../../client/trace-content';
import { originalTraceId, traceReaderScope, type TraceFieldReader } from '../../client/trace';
import { useTranslation } from '../../locale/react';
import { parseJson } from '../../presentation/primitives/json';
import { trajectoryCss as css } from './trajectoryCss';

function inputSource(cut: CheckpointReadCut, root: string, reader: TraceFieldReader) {
  const pages = new Map<string, Promise<CheckpointPage>>();
  const values = new Map<string, Promise<unknown>>();
  function once<T>(cache: Map<string, Promise<T>>, key: string, read: () => Promise<T>) {
    const existing = cache.get(key);
    if (existing) return existing;
    const pending = read().catch(error => { cache.delete(key); throw error; });
    if (cache.size >= 32) cache.delete(cache.keys().next().value!);
    cache.set(key, pending);
    return pending;
  }
  let mounted = false;
  const current = () => mounted;
  return {
    cut, root,
    attach: (element: HTMLDivElement | null) => { mounted = element !== null; },
    page: (field: string, offset: number) => once(pages, `${field}:${offset}`, () => readTracePage(reader, cut, `${root}.${field}`, offset, current)),
    field: (field: string) => once(values, field, () => readRequestField(reader, cut, `${root}.${field}`, current)),
    item: (field: string, ordinal: number, path: string[] = []) => once(values, JSON.stringify([field, ordinal, path]), async () => {
      const value = await readTraceValue(reader, cut, { domain: `${root}.${field}`, item_offset: ordinal, path }, current);
      return value.representation === 'utf8_text' ? value.text : parseJson(value.text);
    }),
  };
}
type Source = ReturnType<typeof inputSource>;
const sources = new WeakMap<TraceFieldReader, Source>();
function selectedSource(cut: CheckpointReadCut, root: string, reader: TraceFieldReader) {
  const previous = sources.get(reader);
  if (previous?.root === root && checkpointReadCutKey(previous.cut) === checkpointReadCutKey(cut)) return previous;
  const source = inputSource(cut, root, reader);
  sources.set(reader, source);
  return source;
}

function ReadError({ error, partial, retry }: { error?: string; partial?: boolean; retry?: () => void }) {
  const tx = useTranslation();
  return <div role="status" className={css.noPayload}>
    {tx(partial ? 'trajectory:input.partial' : 'trajectory:input.unavailable')}
    {retry && <button type="button" className={css.action} onClick={retry}>{tx('interactions:interactions.retry-details')}</button>}
    {error && <details><summary>{tx('trajectory:input.details')}</summary><pre className={css.sourceBlockContent}>{error}</pre></details>}
  </div>;
}

function Read<T>({ load, children, partial = false }: { load: () => Promise<T>; children: (value: T) => ReactNode; partial?: boolean }) {
  const tx = useTranslation();
  const latest = useRef(load);
  latest.current = load;
  const [range] = useState(() => {
    let state: { value: T } | { error: string | PagedOriginal } | undefined;
    let pending = false;
    const listeners = new Set<() => void>();
    const read = () => {
      if (pending) return;
      pending = true;
      state = undefined;
      for (const notify of listeners) notify();
      void latest.current().then(value => { state = { value }; }, error => { state = { error: error instanceof PagedOriginal ? error : String(error) }; }).finally(() => {
        pending = false;
        for (const notify of listeners) notify();
      });
    };
    return { snapshot: () => state, retry: read, subscribe(notify: () => void) {
      listeners.add(notify);
      if (!state) read();
      return () => { listeners.delete(notify); };
    } };
  });
  const state = useSyncExternalStore(range.subscribe, range.snapshot);
  if (!state) return <p role="status">{tx('common:activity.loading')}</p>;
  if ('error' in state && state.error instanceof PagedOriginal) return <OriginalViewer source={state.error} owned={() => true}/>;
  if ('error' in state) return <ReadError error={String(state.error)} partial={partial} retry={range.retry} />;
  return children(state.value);
}

function Disclosure({ label, children }: { label: string; children: ReactNode }) {
  const [opened, setOpened] = useState(false);
  return <details onToggle={event => { if (event.currentTarget.open) setOpened(true); }}>
    <summary className="cursor-pointer py-1">{label}</summary>{opened && children}
  </details>;
}

function Value({ value }: { value: unknown }) {
  return <pre className={css.sourceBlockContent}>{typeof value === 'string' ? value : JSON.stringify(value, null, 2)}</pre>;
}

function Block({ block }: { block: TraceContentBlock }) {
  const tx = useTranslation();
  switch (block.type) {
    case 'reasoning': return <><small>{tx('trajectory:usage.reasoning')}</small>{!block.text_absent && <Value value={block.text.text} />}</>;
    case 'text': case 'refusal': return <Value value={block.text.text} />;
    case 'json': return <Value value={block.value.value} />;
    case 'tool_call': return <><strong>{block.name}</strong><Value value={block.arguments.value} /><Disclosure label={tx('trajectory:input.details')}><Value value={{ call_id: block.call_id, tool_id: block.tool_id }} /></Disclosure></>;
    case 'tool_result': return <>{block.blocks.map((child, index) => <Block key={index} block={child} />)}<Disclosure label={tx('trajectory:input.details')}><Value value={{ call_id: block.call_id, tool_id: block.tool_id, outcome: block.outcome }} /></Disclosure></>;
    case 'image': case 'file': case 'upload': {
      const name = block.type === 'upload' ? block.name : block.type === 'image' ? block.alt ?? block.artifact.name : block.artifact.name;
      return <><span>{name || tx('trajectory:attachment.list')}</span><Disclosure label={tx('trajectory:input.details')}><Value value={block} /></Disclosure></>;
    }
  }
}

function Pages<T>({ load, children, start = 0, lazy = false }: { start?: number; lazy?: boolean; load: (offset: number) => Promise<{ items: T[]; next?: number }>; children: (items: T[]) => ReactNode }) {
  const tx = useTranslation();
  const [offsets, setOffsets] = useState(lazy ? [] : [start]);
  if (!offsets.length) return <button type="button" className={css.action} onClick={() => setOffsets([start])}>{tx('trajectory:input.more')}</button>;
  return <>{offsets[0] !== start && <button type="button" className={css.action} onClick={() => setOffsets([start])}>↤</button>}{offsets.map((offset, index) => <Read key={offset} load={() => load(offset)} partial={offset > 0}>{page => <>
    {children(page.items)}
    {index === offsets.length - 1 && page.next !== undefined && <button type="button" className={css.action} onClick={() => setOffsets([offset, page.next!])}>{tx('trajectory:input.more')}</button>}
  </>}</Read>)}</>;
}

function Message({ message, ordinal, source }: { message: TraceRequestMessage; ordinal: number; source?: Source }) {
  const tx = useTranslation();
  const field = `messages.${ordinal}.blocks`;
  const renderBlock = (block: TraceContentBlock | undefined, index: number) => {
    if (source && (!block || block.type === 'json' || block.type === 'tool_call' || block.type === 'tool_result')) {
      return <Read key={index} partial load={() => source.item(field, index) as Promise<TraceContentBlock>}>{exact => <Block block={exact} />}</Read>;
    }
    return block && <Block key={index} block={block} />;
  };
  const full = source && message.truncated ? <Pages load={async offset => {
    const page = await source.page(field, offset);
    return { items: page.items, next: page.next_offset == null ? undefined : Number(page.next_offset) };
  }}>{items => items.map(item => renderBlock(item.deferred ? undefined : item.value as TraceContentBlock, Number(item.offset)))}</Pages> : undefined;
  return <>
    <strong>{message.compaction_summary ? `${tx('trajectory:kind.context')} · ${tx('trajectory:input.summary')}` : tx(`trajectory:kind.${message.role}`)}</strong>
    {full ? message.compaction_summary ? full : <Disclosure label={tx('trajectory:input.body')}>{full}</Disclosure>
      : message.blocks.map(renderBlock)}
    {(message.input_unavailable || message.truncated && !source) && <ReadError partial />}
    <Disclosure label={tx('trajectory:details.source')}>
      <Value value={{ role: message.role, source: message.source, occurrence: message.request_occurrence }} />
      {source ? <Read load={() => source.item('messages', ordinal, ['provenance'])} partial>{value => <Value value={value}/>}</Read> : <Value value={message.provenance} />}
    </Disclosure>
  </>;
}

type InputItem = { ordinal: number } & ({ message: TraceRequestMessage } | { deferred: CheckpointPageItem } | { error: string });

function inputItem(item: CheckpointPageItem, request: TraceRequestSummary): InputItem {
  const ordinal = Number(item.offset);
  if (item.deferred && item.value == null && item.identity === `messages.${ordinal}`) return { ordinal, deferred: item };
  try { return { ordinal, message: requestInputMessage(item, request) }; }
  catch (error) { return { ordinal, error: String(error) }; }
}

function InputRow({ item, source, request }: { item: InputItem; source?: Source; request: TraceRequestSummary }) {
  const tx = useTranslation();
  if ('message' in item) return <Message ordinal={item.ordinal} message={item.message} source={source} />;
  if ('error' in item || !source) return <ReadError partial error={'error' in item ? item.error : undefined} />;
  return <Disclosure label={tx('trajectory:input.body')}><Read partial load={async () => {
    const value = await source.item('messages', item.ordinal);
    return requestInputMessage({ ...item.deferred, value }, request);
  }}>{message => <div data-input-role={message.role}><Message ordinal={item.ordinal} message={message} /></div>}</Read></Disclosure>;
}

function Messages({ first, total, source, request }: { first: InputItem[]; total: number; source?: Source; request: TraceRequestSummary }) {
  const tx = useTranslation();
  const rows = (items: InputItem[]) => items.map(item => <section key={item.ordinal} data-input-ordinal={item.ordinal} data-input-role={'message' in item ? item.message.role : undefined} className="py-1">
    <InputRow item={item} source={source} request={request} />
  </section>);
  // The first page may end inside the retained prefix. Jump directly to the
  // new input and leave the remaining historical pages behind the disclosure.
  const range = (start: number, end: number) => {
    const next = Math.max(start, first.length);
    return <>{rows(first.slice(start, end))}
      {source && next < end && <Pages start={next} lazy={next > start} load={async offset => {
        const page = await source.page('messages', offset);
        if (Number(page.total) !== total) throw Error('Frozen input size changed.');
        const items = page.items.slice(0, end - offset).map(item => inputItem(item, request));
        return { items, next: page.next_offset != null && Number(page.next_offset) < end ? Number(page.next_offset) : undefined };
      }}>{rows}</Pages>}
    </>;
  };
  const head = first[0];
  const summary = head && 'message' in head && head.message.compaction_summary ? head.message : undefined;
  const start = summary ? 1 : 0;
  const relation = request.input_relation;
  const end = request.compaction_adoption ? start + retainedAfterSummary(request, summary, total)
    : relation.action === 'reuse' ? total : relation.action === 'append' ? relation.start_ordinal : 0;
  if (end <= start || end > total || head?.ordinal !== 0) return range(0, total);
  return <>{rows(first.slice(0, start))}
    <Disclosure label={tx('trajectory:input.history', { count: end - start })}>{range(start, end)}</Disclosure>
    {range(end, total)}
  </>;
}

interface InputProps {
  record: TraceRecord; cut?: CheckpointReadCut; reader?: TraceFieldReader; inline?: TraceRequestDetail; error?: string; retry: () => void;
}

export function RequestInput(props: InputProps) {
  const tx = useTranslation();
  if (!props.cut && !props.inline || !props.reader && !props.inline) {
    return props.error || !props.record.has_detail ? <ReadError error={props.error} retry={props.record.has_detail ? props.retry : undefined} /> : <p role="status">{tx('common:activity.loading')}</p>;
  }
  return <BoundInput key={JSON.stringify([props.record.id, props.reader && traceReaderScope(props.reader)])} {...props} />;
}

function BoundInput({ record, cut, reader, inline }: InputProps) {
  const tx = useTranslation(), request = record.request!;
  const [source] = useState(() => cut && reader ? selectedSource(cut, `trace.records.${originalTraceId(record.id).slice(6)}.detail.request`, reader) : undefined);
  return <div ref={source?.attach} className="grid gap-2" data-request-input={record.id}>
    <Disclosure label={tx('trajectory:tab.system-prompt')}>{source ? <Read load={() => source.field('effective_system_prompt')}>{value => <Value value={(value as TraceRequestDetail['effective_system_prompt']).text} />}</Read> : <Value value={inline!.effective_system_prompt.text} />}</Disclosure>
    <Disclosure label={tx('trajectory:tab.tools')}>{source ? <Pages load={async offset => {
      const page = await source.page('tools', offset);
      return { items: page.items, next: page.next_offset == null ? undefined : Number(page.next_offset) };
    }}>{items => items.map(item => {
      const preview = item.value;
      const name = preview && typeof preview === 'object' && 'name' in preview && typeof preview.name === 'string' ? preview.name : tx('trajectory:kind.tool');
      return <Disclosure key={item.offset} label={name}><Read partial load={() => source.item('tools', Number(item.offset))}>{value => <Value value={value} />}</Read></Disclosure>;
    })}</Pages> : <Value value={inline!.tools} />}</Disclosure>
    {source ? <Read load={() => source.page('messages', 0)}>{page =>
      <Messages first={page.items.map(item => inputItem(item, request))} total={Number(page.total)} source={source} request={request} />
    }</Read> : <Messages first={inline!.messages.map((message, ordinal) => ({ message, ordinal: message.request_occurrence?.item_index ?? ordinal }))} total={inline!.messages.length} request={request} />}
    {!source && inline && (inline.messages_truncated || inline.tools_truncated || inline.effective_system_prompt.truncated) && <ReadError partial />}
    <Disclosure label={tx('trajectory:input.details')}>
      <Value value={{ request_id: request.request_id ?? inline?.request_id, predecessor: request.predecessor, input_relation: request.input_relation, compaction_adoption: request.compaction_adoption }} />
      {source ? <Read load={() => source.field('input_header')}>{value => <Value value={value} />}</Read> : <Value value={inline!.input_header} />}
    </Disclosure>
  </div>;
}
