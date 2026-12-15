import { checkpointReadCutKey } from '../../../protocol/app-server/content-identity';
export {traceInspectionHead} from '../../../protocol/app-server/trace-inspection';
import {traceInspectionHead} from '../../../protocol/app-server/trace-inspection';
import type {TraceValueSelector} from '../../../protocol/app-server/trace-field';
import type { TraceDetail, TracePage, TraceRecord, TraceLifecycle,CheckpointReadCut,CheckpointPage,CheckpointValueChunk,ContentRef,ContentChunk, Request1, WorkflowNodeInstance, WorkflowTraceNode } from '../../../protocol/app-server/v93';
import { TraceOfflineError, TraceScopeReplacedError } from './errors';
import type { TraceReadErrorKind } from './trace-errors';

/** Records requested per older page. */
export const TRACE_PAGE_SIZE = 32;
/** Most record details retained at once; selection is one, neighbours warm. */
export const TRACE_DETAIL_LIMIT = 8;
/** Aggregate UTF-8 encoded detail/cache evidence budget. */
export const TRACE_DETAIL_MAX_BYTES = 16 * 1024 * 1024;
export const TRACE_IMMUTABLE_CACHE_LIMIT = 64;
export const TRACE_IMMUTABLE_CACHE_MAX_BYTES = 4 * 1024 * 1024;

export class TraceImmutableCache {
  private readonly entries = new Map<string, { value: unknown; bytes: number }>();
  private totalBytes = 0;
  constructor(
    private readonly maxEntries = TRACE_IMMUTABLE_CACHE_LIMIT,
    private readonly maxBytes = TRACE_IMMUTABLE_CACHE_MAX_BYTES,
  ) {}

  get<T>(key: string): T | undefined {
    const found = this.entries.get(key);
    if (!found) return undefined;
    this.entries.delete(key);
    this.entries.set(key, found);
    return found.value as T;
  }

  set(key: string, value: unknown): boolean {
    const existing = this.entries.get(key);
    if (existing) {
      this.totalBytes -= existing.bytes;
      this.entries.delete(key);
    }
    let bytes: number;
    try {
      bytes = new TextEncoder().encode(JSON.stringify(value) ?? '').length + key.length * 2;
    } catch {
      return false;
    }
    if (bytes > this.maxBytes) return false;
    this.entries.set(key, { value, bytes });
    this.totalBytes += bytes;
    while (this.entries.size > this.maxEntries || this.totalBytes > this.maxBytes) {
      const oldest = this.entries.keys().next().value;
      if (oldest === undefined) break;
      const dropped = this.entries.get(oldest)!;
      this.entries.delete(oldest);
      this.totalBytes -= dropped.bytes;
    }
    return true;
  }

  delete(key: string): void {
    const found = this.entries.get(key);
    if (!found) return;
    this.entries.delete(key);
    this.totalBytes -= found.bytes;
  }

  deleteMatching(predicate: (key: string) => boolean): void {
    for (const [key, entry] of [...this.entries]) {
      if (!predicate(key)) continue;
      this.entries.delete(key);
      this.totalBytes -= entry.bytes;
    }
  }

  clear(): void {
    this.entries.clear();
    this.totalBytes = 0;
  }

  get size(): number { return this.entries.size; }
  get bytes(): number { return this.totalBytes; }
}
const detailWeights = new WeakMap<TraceDetailEntry, number>();
function detailWeight(entry: TraceDetailEntry) {
  let bytes=detailWeights.get(entry);
  if(bytes===undefined){bytes=new TextEncoder().encode(JSON.stringify(entry)).length;detailWeights.set(entry,bytes);}
  return bytes;
}

/**
 * One fetched detail, fenced by the identity and epoch it was read for.
 *
 * Fencing is the whole point of the wrapper: a detail read is asynchronous,
 * so a reply can arrive after the reader selected another record, after the
 * window rebased onto a new interval, or after the browser reattached to a
 * different Session. Recording what the reply was asked for lets every one of
 * those cases be rejected instead of attaching the wrong detail to a record.
 */
export interface TraceDetailEntry {
  readonly epoch: number;
  /** One in-flight read; lifecycle refreshes may mark its result stale without cancelling it. */
  readonly read?: object;
  readonly stale?: boolean;
  readonly content?:import('../../../protocol/app-server/v93').ContentBinding[];
  readonly readContent?:(ref:import('../../../protocol/app-server/v93').ContentRef,offset:number,current:()=>boolean)=>Promise<import('../../../protocol/app-server/v93').ContentChunk>;
  /** A positive finite descriptor is not a complete TraceDetail. */
  readonly page?: CheckpointPage;
  readonly reader?: TraceFieldReader;
  readonly detail?: TraceDetail;
  readonly loading?: boolean;
  readonly error?: string;
  readonly errorKind?: TraceReadErrorKind;
}

export interface TraceFieldRecovery {
  readonly cut: CheckpointReadCut;
  readonly page?: CheckpointPage;
  readonly reader: TraceFieldReader;
}

/**
 * The browser's replaceable Trace read domain.
 *
 * It holds server-ordered summary intervals, explicit paging boundaries
 * between disconnected intervals, and the details fetched for inspected
 * records, and the current selection. It folds no events, derives no
 * execution semantics, and is discarded wholesale whenever the server says
 * the interval it described no longer applies.
 */
export interface TraceFieldReader {
 readonly scope?:string;
 value(cut:CheckpointReadCut,field:TraceValueSelector,offset:number,current:()=>boolean):Promise<CheckpointValueChunk>;
 content(cut:CheckpointReadCut,reference:ContentRef,offset:number,current:()=>boolean):Promise<ContentChunk>;
 page(cut:CheckpointReadCut,domain:string,offset:number,current:()=>boolean,limit?:number):Promise<CheckpointPage>;
 workflowNode?(cut:CheckpointReadCut,instance:WorkflowNodeInstance,current:()=>boolean):Promise<WorkflowTraceNode|null>;
 recover?(expiredCut:CheckpointReadCut,current:()=>boolean):Promise<TraceFieldRecovery|undefined>;
 recoverRecord?(recordId:string,expiredCut:CheckpointReadCut,current:()=>boolean):Promise<TraceFieldRecovery|undefined>;
}
const readerScopes = new WeakMap<TraceFieldReader, string>();
const readerIdentities = new WeakMap<TraceFieldReader, number>();
let nextReaderScope = 0n;
let nextReaderIdentity = 0;
/** Cache ownership only; native read authorization remains with the reader. */
export function traceReaderScope(reader: TraceFieldReader): string {
 if (reader.scope) return reader.scope;
 let scope = readerScopes.get(reader);
 if (!scope) { scope = `reader:${++nextReaderScope}`; readerScopes.set(reader, scope); }
 return scope;
}
export function traceReaderIdentity(reader: TraceFieldReader | undefined): number {
 if (!reader) return 0;
 let id = readerIdentities.get(reader);
 if (id === undefined) { id = ++nextReaderIdentity; readerIdentities.set(reader, id); }
 return id;
}
export interface TraceCache {
  /** Navigation marker only; locating history never pauses live appends. */
  located?: true;
  page: TracePage;
  /** Composed lineage cursor: `undefined` unprobed, `null` exhausted, else the
   * next source-owned prefix page boundary. Never sent to live reads. */
  lineageCursor?: string | null;
  lineageRecords?: readonly TraceRecord[];
  /** A failed prefix read; kept apart from `error` so live reads continue. */
  lineageError?: string;
  lineageErrorKind?: TraceReadErrorKind;
  /** Unloaded history between retained records and a newer native interval. */
  gaps?: readonly TraceGap[];
  /** Issued for each represented row; renewed only by that row's native head. */
  readCuts?:Readonly<Record<string,CheckpointReadCut>>;
  fields?:TraceFieldReader;
  contentCache?: TraceImmutableCache;
  epoch: number;
  /** Retained separately so a rebase cannot close the open inspector. */
  selection?: TraceRecord;
  details: Readonly<Record<string, TraceDetailEntry>>;
  loading?: boolean;
  error?: string;
  errorKind?: TraceReadErrorKind;
}
export interface TraceGap { after: string; before: string; cursor: string }

export function pageTraceCuts(page:TracePage,outerCut?:CheckpointReadCut):Record<string,CheckpointReadCut> {
 const cut=page.read_cut??outerCut;
 const cuts:Record<string,CheckpointReadCut>=cut?Object.fromEntries(page.records.map(record=>[record.id,cut])):{};
 for(const [id,recordCut] of Object.entries(page.record_cuts??{}))if(cuts[id]||page.records.some(record=>record.id===id))cuts[id]=recordCut;
 return cuts;
}
function retainedCuts(cuts:Readonly<Record<string,CheckpointReadCut>>,records:readonly TraceRecord[],selection?:TraceRecord,lineageRecords?:readonly TraceRecord[]) {
 return Object.fromEntries([...records,...(lineageRecords??[]),...(selection?[selection]:[])].flatMap(record=>cuts[record.id]?[[record.id,cuts[record.id]]]:[]));
}
export function replaceTrace(page: TracePage, previous?: TraceCache,outerCut?:CheckpointReadCut): TraceCache {
  return { page,readCuts:pageTraceCuts(page,outerCut),fields:previous?.fields,contentCache:previous?.contentCache, epoch: (previous?.epoch ?? 0) + 1, details: {} };
}

function merge(older: TraceRecord[], newer: TraceRecord[]) {
  const oldPositions = new Map(older.map((record, index) => [record.id, index]));
  const merged: TraceRecord[] = [];
  let pending: TraceRecord[] = [];
  let offset = 0;
  // Shared stable identities anchor the two server-ordered inputs. A fresh
  // page can reveal a prefix before the already-loaded tail (byte limits can
  // shrink a page), so appending every unfamiliar row would put that prefix
  // out of order. No opaque cursor, Turn ID or Journal sequence is read here.
  for (const record of newer) {
    const anchor = oldPositions.get(record.id);
    if (anchor === undefined) { pending.push(record); continue; }
    merged.push(...older.slice(offset, anchor), ...pending, record);
    pending = [];
    offset = anchor + 1;
  }
  return [...merged, ...older.slice(offset), ...pending];
}

/** Standalone responses supply their own complete immutable reader scope. */
export function standaloneTraceCut(page:TracePage,conversationId:string,activation?:CheckpointReadCut['activation_id']) {
  const cut=page.read_cut;
  if(!cut||cut.conversation_id!==conversationId||JSON.stringify(cut.activation_id??null)!==JSON.stringify(activation??null))throw new Error('Original Trace page cut is unavailable.');
  return cut;
}

/** A detail header may itself be deferred; that never authorizes whole-item hydration. */
export function originalTraceId(recordId: string): string {
  return isComposedTraceId(recordId) ? `trace:${BigInt(recordId.slice(6)) % (1n << 64n)}` : recordId;
}

export function inlineTraceDetail(page:CheckpointPage,recordId:string):TraceDetail|undefined {
  recordId = originalTraceId(recordId);
  const item=page.items[0];
  if(!item||item.deferred)return;
  const value=item.value;
  if(!value||typeof value!=='object'||Array.isArray(value)||!('id' in value)||value.id!==recordId)throw new Error('Trace detail header identity changed.');
  if((!('kind' in value)||value.kind!=='request')||!('request' in value)||value.request==null||'record' in value||'content' in value)throw new Error('Original non-Request Trace requires its finite inspection head.');
  return value as unknown as TraceDetail;
}

/** A deferred header remains read evidence, never an incomplete typed detail. */
export function retainedTraceDetailPage(page:CheckpointPage,id:string):CheckpointPage|undefined {
 id=originalTraceId(id);
 const item=page.items[0];
 if(!item?.deferred)return;
 const sequence=/^trace:(0|[1-9][0-9]*)$/.exec(id)?.[1];
 if(!sequence||page.domain!==`trace.records.${sequence}.detail`||page.total!=='1'||page.cursor!==page.read_cut.revision||page.items.length!==1||page.next_offset!=null
  ||item.offset!=='0'||item.identity!==id||!item.value||typeof item.value!=='object'||Array.isArray(item.value)||!('id' in item.value)||item.value.id!==id)throw new Error('Original Trace detail descriptor changed.');
 traceInspectionHead(page,id);
 return page;
}
/** The selected page keeps its own owner and cut, independently of a later Trace head. */
export function bindTraceDetailReader(reader:TraceFieldReader,page:CheckpointPage,current:()=>boolean,recover?:TraceFieldReader['recover']):TraceFieldReader {
 const valid=(cut:CheckpointReadCut,owned:()=>boolean)=>{
  if(!current()||!owned()||checkpointReadCutKey(cut)!==checkpointReadCutKey(page.read_cut))throw new TraceScopeReplacedError('Original Trace detail view was replaced.');
 };
 return {
  scope:traceReaderScope(reader),
  value:async(cut,field,offset,owned)=>{valid(cut,owned);const chunk=await reader.value(cut,field,offset,()=>current()&&owned());valid(cut,owned);return chunk;},
  page:async(cut,domain,offset,owned,limit)=>{valid(cut,owned);const result=await reader.page(cut,domain,offset,()=>current()&&owned(),limit);valid(cut,owned);return result;},
  content:async(cut,ref,offset,owned)=>{valid(cut,owned);const chunk=await reader.content(cut,ref,offset,()=>current()&&owned());valid(cut,owned);return chunk;},
  ...(reader.workflowNode?{workflowNode:async(cut,instance,owned)=>{valid(cut,owned);const node=await reader.workflowNode!(cut,instance,()=>current()&&owned());valid(cut,owned);return node;}}:{}),
  ...(recover?{recover}:{}),
 };
}

type TraceInterests = NonNullable<Extract<Request1, {method:'session/checkpoint'}>['params']['trace_records']>;
/** Standalone admission; checkpoint and Agent enrichment still use eight. */
export const TRACE_REFRESH_SIZE = 128;

function appendInterest(batch: TraceInterests, value: string): TraceInterests {
  if (batch.length === 8) throw new Error('Trace refresh exceeds eight interests.');
  return [...batch, value];
}

/** Construct the schema-bounded tuple without widening the admission limit. */
function interestBatch(values: readonly string[]): TraceInterests {
  return values.reduce<TraceInterests>(appendInterest, []);
}

/** Composed lineage records own immutable source cuts; live refreshes never
 * address them, so they stay out of checkpoint interest batches. */
export function isComposedTraceId(id: string): boolean {
  const match = /^trace:(\d+)$/.exec(id);
  return match != null && BigInt(match[1]) >= (1n << 64n);
}

/** Loaded identities the server should refresh at the next snapshot cut. */
export function traceInterestBatches(cache?: TraceCache) {
  const records = cache ? [...(cache.selection ? [cache.selection] : []), ...cache.page.records].filter(record => !isComposedTraceId(record.id)) : [];
  const interests=[...new Map(records.map(record => [record.id, record.position])).values()];
  return Array.from({length:Math.max(1,Math.ceil(interests.length/8))},(_,index)=>interestBatch(interests.slice(index*8,index*8+8)));
}

export function traceInterests(cache?:TraceCache){return traceInterestBatches(cache)[0]!;}

/**
 * Retains at most {@link TRACE_DETAIL_LIMIT} details, keeping the selected
 * one. Detail is heavy, so the browser caches a working set rather than the
 * whole window; the selected record is never the entry that gets evicted.
 */
function boundDetails(
  details: Readonly<Record<string, TraceDetailEntry>>,
  ...keep: (string | undefined)[]
): Readonly<Record<string, TraceDetailEntry>> {
  const ids = Object.keys(details);
  const protectedIds = keep.filter((id): id is string => id !== undefined && details[id] !== undefined);
  const retained = [
    ...new Set([...protectedIds, ...ids.filter(id => !protectedIds.includes(id))]),
  ];
  let bytes=2;
  const entries: [string, TraceDetailEntry][]=[];
  for(const id of retained){
    if(entries.length===TRACE_DETAIL_LIMIT)break;
    const entry=details[id]!, keyBytes=new TextEncoder().encode(JSON.stringify(id)).length+2, weight=detailWeight(entry)+keyBytes;
    if(weight>TRACE_DETAIL_MAX_BYTES){
      const refusal={epoch:entry.epoch,error:"Record detail exceeds the local observation cache budget."};
      const refusalBytes=detailWeight(refusal)+keyBytes;
      if(bytes+refusalBytes<=TRACE_DETAIL_MAX_BYTES){bytes+=refusalBytes;entries.push([id,refusal]);}
      continue;
    }
    if(bytes+weight>TRACE_DETAIL_MAX_BYTES)continue;
    bytes+=weight;entries.push([id,entry]);
  }
  return Object.fromEntries(entries);
}

export function selectTrace(cache: TraceCache, id?: string): TraceCache {
  const selection = cache.page.records.find(record => record.id === id)
    ?? cache.lineageRecords?.find(record => record.id === id)
    ?? (cache.selection?.id === id ? cache.selection : undefined);
  const details = { ...cache.details };
  // An explicit selection is a fresh read opportunity after a failed inspection.
  if (id && details[id]?.error) details[id] = { ...details[id], error: undefined, errorKind: undefined, stale: true };
  return { ...cache, selection, readCuts:retainedCuts(cache.readCuts??{},cache.page.records,selection,cache.lineageRecords),details: boundDetails(details, id) };
}

/** Records a detail request so a late or superseded reply can be rejected. */
export function beginTraceDetail(cache: TraceCache, id: string): TraceCache {
  return {
    ...cache,
    details: boundDetails(
      { ...cache.details, [id]: { ...cache.details[id], epoch: cache.epoch, read: {}, stale: false, loading: true, error: undefined, errorKind: undefined } },
      cache.selection?.id,
      id,
    ),
  };
}

export function markTraceDetailOffline(cache: TraceCache, id: string): TraceCache {
  const previous = cache.details[id];
  return {
    ...cache,
    details: boundDetails(
      { ...cache.details, [id]: { ...previous, epoch: cache.epoch, read: undefined, loading: false, error: new TraceOfflineError().message, errorKind: 'offline' } },
      cache.selection?.id,
      id,
    ),
  };
}

export function detachTraceTransport(cache: TraceCache): TraceCache {
  const details = Object.fromEntries(
    Object.entries(cache.details).flatMap(([id, entry]): [string, TraceDetailEntry][] => {
      if (entry.detail && !entry.content?.length && !entry.page && !entry.loading) {
        return [[id, { ...entry, read: undefined, reader: undefined, readContent: undefined, loading: false }]];
      }
      return [];
    }),
  );
  return { ...cache, loading: false, fields: undefined, details };
}

/**
 * Applies a detail reply only when it still belongs to this cache epoch.
 *
 * A reply whose epoch no longer matches describes a Trace interval the
 * browser has already replaced, so it is dropped rather than attached to a
 * record that happens to share an identity.
 */
export function completeTraceDetail(
  cache: TraceCache,
  id: string,
  epoch: number,
  detail?: TraceDetail,
  error?: string,
  content?:TraceDetailEntry['content'],
  readContent?:TraceDetailEntry['readContent'],
  page?:CheckpointPage,
  reader?:TraceFieldReader,
  errorKind?: TraceReadErrorKind,
): TraceCache {
  if (cache.epoch !== epoch) return cache;
  const previous = cache.details[id];
  const failure = !detail && !page ? error ?? 'Record detail is unavailable at this read cut.' : undefined;
  return {
    ...cache,
    details: boundDetails(
      { ...cache.details, [id]: failure
        ? { ...previous, epoch, read: undefined, loading: false, stale: false, error: failure, errorKind: errorKind ?? 'unavailable' }
        : { epoch, content, readContent, page, reader, detail, stale: previous?.stale, error: undefined, errorKind: undefined } },
      cache.selection?.id,
      id,
    ),
  };
}

/** Only native content selectors change a detail's read source. Timing, usage,
 * status and Turn placement belong to the outer live row, not its frozen body. */
export function traceContentIdentity(record: TraceRecord | undefined): string | undefined {
  if (!record) return undefined;
  const request = record.request;
  return JSON.stringify([record.kind, record.has_detail, record.fields, record.collections, record.calls,
    record.message_id, record.attachments, record.tool, record.preview,
    request && [request.request_id, request.request_id_source, request.context_domain, request.context_total,
      request.context_next_offset, request.context_additions, request.system_prompt, request.tool_catalog]]);
}

export function isImmutableTraceRecord(record: TraceRecord | undefined): boolean {
  if (!record || record.id.startsWith('partial:')) return false;
  if (record.state === 'running' || record.state === 'pending' || record.state === 'waiting') return false;
  if (record.kind === 'compaction' && record.compaction?.outcome == null) return false;
  return true;
}

/** One continuous native interval can bridge or advance several retained gaps. */
function mergeTraceGaps(gaps: readonly TraceGap[], page: TracePage, paging?: TraceGap): TraceGap[] {
  const incoming = new Set(page.records.map(record => record.id));
  return gaps.flatMap(gap => {
    // A paging response connects to its requested right boundary even though
    // that exclusive boundary is absent from the response itself. Other gaps
    // move only when the interval actually crosses their right boundary.
    if (gap !== paging && !incoming.has(gap.before)) return [gap];
    if (incoming.has(gap.after)) return [];
    const first = page.records[0]?.id;
    if (gap !== paging && first === gap.before) return [gap];
    return page.next_cursor == null ? [] : [{ ...gap, before: first ?? gap.before, cursor: page.next_cursor }];
  });
}

export function refreshTrace(previous: TraceCache | undefined, page: TracePage, updates: TraceLifecycle[] = [],outerCut?:CheckpointReadCut,lifecycleOnly=false): TraceCache {
  if (!previous) return replaceTrace(page,undefined,outerCut);
  const overlap = new Set(previous.page.records.map(record => record.id));
  const retainPage = lifecycleOnly;
  const cut=page.read_cut??outerCut;
  const readCuts={...previous.readCuts,...(retainPage?{}:pageTraceCuts(page,outerCut)),...(cut?Object.fromEntries(updates.map(update=>[update.id,cut])):{})};
  const repairs = new Map(updates.map(update => [update.id, update]));
  const repair = (record: TraceRecord): TraceRecord => {
    const update = repairs.get(record.id);
    if (!update) return record;
    // Adoption lifecycle facts can attach an answering attempt. The original
    // summary still owns the input's immutable message and content coordinates.
    const adopted = record.kind === 'user' || record.kind === 'context';
    return retainRecord(record, {
      ...record,
      ...(!adopted && {
        fields: update.fields, collections: update.collections,
        message_id: update.message_id, attachments: update.attachments, truncated: update.truncated,
      }),
      location: update.location,
      state: update.state,
      timing: update.timing,
      request: record.request && update.request ? { ...record.request, ...update.request } : record.request,
      tool: record.tool && update.tool ? { ...record.tool, ...update.tool } : record.tool,
      compaction: update.compaction,
    });
  };
  if (retainPage) page = { ...previous.page, records: previous.page.records.map(repair) };
  else {
    const old = new Map(previous.page.records.map(record => [record.id, record]));
    page = { ...page, records: page.records.map(record => retainRecord(old.get(record.id), record)) };
  }
  const selection = previous.selection
    ? repair(page.records.find(record => record.id === previous.selection!.id) ?? previous.selection)
    : undefined;
  if (previous.page.records.length === 0) return { ...previous, page, selection,readCuts:retainedCuts(readCuts,page.records,selection,previous.lineageRecords) };
  // Latest pages advance independently of the reading position. Keep an
  // explicit native paging boundary wherever they leave unloaded history.
  const gaps = retainPage ? [...previous.gaps ?? []] : mergeTraceGaps(previous.gaps ?? [], page);
  if (!retainPage && page.records.length && !page.records.some(record => overlap.has(record.id)) && page.next_cursor) {
    gaps.push({ after: previous.page.records.at(-1)!.id, before: page.records[0]!.id, cursor: page.next_cursor });
  }
  const merged = merge(previous.page.records.map(repair), page.records);
  const records = merged.length === previous.page.records.length && merged.every((record,index) => record === previous.page.records[index])
    ? previous.page.records : merged;
  const latest = new Map(records.map(record => [record.id, record]));
  if (selection) latest.set(selection.id, selection);
  const old = new Map(previous.page.records.map(record => [record.id, record]));
  if (previous.selection) old.set(previous.selection.id, previous.selection);
  // Keep the original reader while the same native content remains represented.
  // A changed body is refreshed in the background; it never blanks the inspector.
  const unchanged = (id: string) => old.get(id) === latest.get(id) || traceContentIdentity(old.get(id)) === traceContentIdentity(latest.get(id));
  // Compaction inspection owns a growing Call/request collection even when
  // its visible record and phase are unchanged. Renew only at a later J cut.
  const newerCompactionCut = (id: string) => {
    const before = previous.readCuts?.[id] ?? previous.details[id]?.page?.read_cut;
    const after = readCuts[id];
    return latest.get(id)?.kind === 'compaction' && before != null && after != null
      && before.conversation_id === after.conversation_id && BigInt(after.through) > BigInt(before.through);
  };
  // Workflow collections are opened lazily through the live reader, rather
  // than an independently retained detail page. A freshly advertised native
  // head renews that row's cut even when its node extent is unchanged.
  for (const id of Object.keys(readCuts)) if (previous.readCuts?.[id] && unchanged(id) && latest.get(id)?.kind !== 'workflow' && !newerCompactionCut(id)) readCuts[id] = previous.readCuts[id];
  const details = Object.fromEntries(Object.entries(previous.details).map(([id, entry]) =>
    [id, unchanged(id) && !newerCompactionCut(id) && !(entry.error && old.get(id)?.state !== latest.get(id)?.state)
      ? entry : { ...entry, stale: true, error: undefined, errorKind: undefined }],
  ));
  // A fuller native head may reveal an older prefix before the retained tail.
  // Its oldest row owns that pagination boundary; the shorter checkpoint's
  // null cursor cannot declare the newly revealed interval complete.
  const nextCursor = records[0]?.id === previous.page.records[0]?.id
    ? previous.page.next_cursor : page.next_cursor;
  return { ...previous, gaps, selection, details, readCuts:retainedCuts(readCuts,records,selection,previous.lineageRecords),page: { read_cut:null,records, next_cursor: nextCursor } };
}

/** Insert one bounded native page at its own gap, without replacing the live tail. */
export function fillTraceGap(previous: TraceCache, gap: TraceGap, page: TracePage): TraceCache {
  if (!previous.gaps?.includes(gap)) return previous;
  const boundary = previous.page.records.findIndex(record => record.id === gap.before);
  const older = previous.page.records.slice(0, boundary);
  const newer = previous.page.records.slice(boundary);
  const oldRecords = new Map(older.map(record => [record.id, record]));
  // A paging reply can predate live repairs. Retain each resident row together
  // with its own immutable field cut; the subsequent interest read repairs it.
  const records = [...merge(older, page.records.map(record => oldRecords.get(record.id) ?? record)), ...newer];
  const gaps = mergeTraceGaps(previous.gaps, page, gap);
  return { ...previous, gaps, loading: false, error: undefined, errorKind: undefined,
    readCuts: retainedCuts({ ...pageTraceCuts(page), ...previous.readCuts }, records, previous.selection, previous.lineageRecords),
    page: { read_cut: null, records, next_cursor: previous.page.next_cursor } };
}

export function prependTrace(previous: TraceCache, page: TracePage): TraceCache {
  const records = merge(page.records, previous.page.records);
  // A freshly read page renews the cut of every record it carries, including
  // ancestor rows that own their store's cut.
  return { ...previous, loading: false, error: undefined, errorKind: undefined,readCuts:retainedCuts({...previous.readCuts,...pageTraceCuts(page)},records,previous.selection,previous.lineageRecords),page: { read_cut:null,records, next_cursor: page.next_cursor } };
}

function retainRecord(previous: TraceRecord | undefined, current: TraceRecord): TraceRecord {
  return previous && JSON.stringify(previous) === JSON.stringify(current) ? previous : current;
}
