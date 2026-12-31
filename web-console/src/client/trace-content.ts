import { CODE_MODE_TOOL_ID } from '../../../protocol/app-server/code-mode';
import type { CheckpointPage, CheckpointPageItem, CheckpointReadCut, CollectionFrontier, CanonicalContentLocator, ContentBinding, TraceContentBlock, TraceFieldSource, TraceInspectionMessage, TraceInspectionMessages, TraceToolSource, RuntimeClientToolOccurrence } from '../../../protocol/app-server/v107';
import { checkpointReadCutKey, messageSource } from '../../../protocol/app-server/content-identity';
import { ContentCache } from '../../../protocol/app-server/content-cache';
import { readTraceFieldWindow, readTraceSelectedWindow, type TraceValueField, type TraceValueSelector } from '../../../protocol/app-server/trace-field';
import { validateCanonicalInspectionPage, traceInspectionMessage } from '../../../protocol/app-server/trace-inspection';
import { parseJson } from '../presentation/primitives/json';
import { PagedOriginal, readContentText, STRUCTURED_BYTES, textPage } from './content-text';
import { TraceScopeReplacedError } from './errors';
import { isReadCutExpiredError } from './trace-errors';
import type { TraceFieldReader } from './trace';

export const MAX_CUT_RECOVERY_ATTEMPTS = 2;

/** Restart a read-only request at its head. Never replay a control operation. */
export async function readFreshCut<T>(current: () => boolean, read: (retry: boolean) => Promise<T>): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try { return await read(attempt > 0); }
    catch (error) {
      if (!isReadCutExpiredError(error) || attempt >= MAX_CUT_RECOVERY_ATTEMPTS || !current()) throw error;
    }
  }
}

export interface CutReadState {
  readonly cut: CheckpointReadCut;
  readonly reader: TraceFieldReader;
  readonly page?: CheckpointPage;
}

/**
 * Runs a trace read against one coherent cut. If the server reports
 * `read_cut_expired` at any page, value, chunk offset, or content read,
 * discards all partial state from the expired cut, recovers a fresh cut
 * through the reader, and restarts cleanly from offset 0 (bounded by
 * {@link MAX_CUT_RECOVERY_ATTEMPTS}).
 */
export async function runWithCutRecovery<T>(
  initial: CutReadState,
  current: () => boolean,
  read: (state: CutReadState) => Promise<T>,
  recordId?: string,
): Promise<{ result: T; state: CutReadState }> {
  let state = initial;
  for (let attempt = 0; ; attempt++) {
    if (!current()) throw new TraceScopeReplacedError('Trace content view was replaced.');
    try {
      const result = await read(state);
      return { result, state };
    } catch (error) {
      if (!isReadCutExpiredError(error) || attempt >= MAX_CUT_RECOVERY_ATTEMPTS || !current()) {
        throw error;
      }
      const recovered = state.reader.recover
        ? await state.reader.recover(state.cut, current)
        : recordId && state.reader.recoverRecord
          ? await state.reader.recoverRecord(recordId, state.cut, current)
          : undefined;
      if (!recovered || !current()) throw error;
      state = {
        cut: recovered.cut,
        reader: recovered.reader,
        page: recovered.page ?? state.page,
      };
    }
  }
}

export async function readTraceValue(reader: Pick<TraceFieldReader, 'value'>, cut: CheckpointReadCut, field: TraceValueField | TraceValueSelector, current: () => boolean) {
  const range = (at: number, owns: () => boolean, end?: number) => {
    const read = (offset: number) => reader.value(cut, field, offset, owns);
    return 'encoded_bytes' in field ? readTraceFieldWindow(field, cut, at, read, owns)
      : readTraceSelectedWindow(field, cut, at, read, owns, end);
  };
  const first = await range(0, current);
  const { representation, readable_end: end } = first;
  const source = new PagedOriginal(async (offset, owns) => {
    const chunk = offset === 0 ? first : await range(offset, owns, end);
    if (chunk.representation !== representation) throw Error('Trace field representation changed.');
    return chunk;
  }, end);
  if (end > STRUCTURED_BYTES) throw source;
  return { text: await textPage(source, 0, current, STRUCTURED_BYTES), representation };
}
export function originalBinding(reader: Pick<TraceFieldReader, 'content'>, cut: CheckpointReadCut, binding: ContentBinding) {
  const cache = new ContentCache((ref, offset, _max, owned) => reader.content(cut, ref, offset, owned), 0);
  const ref = binding.content_ref;
  return new PagedOriginal((at, current) => cache.read(ref, at, current), ref.readable_end, ref.representation === 'binary_bytes');
}

export async function readBinding(reader: Pick<TraceFieldReader, 'content'>, cut: CheckpointReadCut, binding: ContentBinding, current: () => boolean): Promise<unknown> {
  const cache = new ContentCache((ref, offset, _max, owned) => reader.content(cut, ref, offset, owned));
  try {
    const text = await readContentText(cache, binding.content_ref, current);
    const value = binding.content_ref.representation === 'utf8_text' ? text : parseJson(text);
    let selected = value;
    for (const key of binding.content_ref.representation === 'raw_json_utf8' ? [] : binding.source_path ?? []) {
      if (selected == null || typeof selected !== 'object' || !(key in selected)) throw Error('Original Trace content path is unavailable.');
      selected = (selected as Record<string, unknown>)[key];
    }
    return selected;
  } finally { cache.clear(); }
}
export async function readTraceSource(reader: TraceFieldReader, cut: CheckpointReadCut, field: TraceFieldSource, current: () => boolean): Promise<unknown> {
  if (field.type === 'content') return readBinding(reader, cut, field.binding, current);
  const value = await readTraceValue(reader, cut, field, current);
  return value.representation === 'utf8_text' ? value.text : parseJson(value.text);
}
/** Workflow I/O is retained as JSON text in the original Journal value. */
export async function readWorkflowNodeBody(reader: TraceFieldReader, cut: CheckpointReadCut, field: TraceFieldSource, current: () => boolean): Promise<unknown> {
  const value = await readTraceSource(reader, cut, field, current);
  if (typeof value !== 'string') throw Error('Original Workflow node body is unavailable.');
  return parseJson(value);
}
export type TraceDisplayBlock = TraceContentBlock & { nativeOccurrence?: RuntimeClientToolOccurrence };
const object = (value: unknown): Record<string, unknown> => value != null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
const text = (value: string) => ({ text: value, truncated: false });
function checkPage(page: CheckpointPage, cut: CheckpointReadCut, domain: string) {
  if (page.domain !== domain || page.cursor !== cut.revision || checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(cut)
    || !Array.isArray(page.items) || page.items.length > 32 || new TextEncoder().encode(JSON.stringify(page)).length > 786432) throw Error('Original Trace content page changed.');
}
export async function readTracePage(reader: TraceFieldReader, cut: CheckpointReadCut, domain: string, offset: number, current: () => boolean) {
  const page = await reader.page(cut, domain, offset, current);
  checkPage(page, cut, domain);
  validateCanonicalInspectionPage(page, offset, page.total, offset !== 0);
  return page;
}

export interface CollectionPosition { domain: string; offset: number; total: string }
export class CollectionView {
  readonly originals: PagedOriginal[] = [];
  readonly pages: (CollectionPosition & { next?: number })[] = [];
  constructor(readonly positions: CollectionPosition[] = []) {}
  start(domain: string, total?: string) {
    const previous = this.positions.find(row => row.domain === domain);
    if (previous && total !== undefined && previous.total !== total) throw Error('Original collection extent changed.');
    return previous?.offset ?? 0;
  }
  retain(domain: string, total: string, offset: number, next?: string | number | null) {
    this.start(domain, total);
    if (offset || next != null) this.pages.push({ domain, total, offset, next: next == null ? undefined : Number(next) });
  }
}

export async function readTraceCollection(reader: Pick<TraceFieldReader, 'page'>, cut: CheckpointReadCut, frontier: Pick<CollectionFrontier, 'domain' | 'total'>, current: () => boolean, first?: CheckpointPage, start = 0, view?: CollectionView) {
  const items: CheckpointPageItem[] = []; let offset = start;
  do {
    if (!current()) throw new TraceScopeReplacedError('Trace content view was replaced.');
    const page = offset === start && first ? first : await reader.page(cut, frontier.domain, offset, current);
    if (!current()) throw new TraceScopeReplacedError('Trace content view was replaced.');
    checkPage(page, cut, frontier.domain); validateCanonicalInspectionPage(page, offset, frontier.total, offset !== 0 && BigInt(offset) < BigInt(frontier.total));
    items.push(...page.items);
    if (BigInt(frontier.total) > 32n && (view || frontier.domain.startsWith('messages.') || frontier.domain.startsWith('trace.'))) {
      view?.retain(frontier.domain, frontier.total, start, page.next_offset);
      return items;
    }
    if (page.next_offset == null) return items;
    offset = Number(page.next_offset);
  } while (current());
  throw new TraceScopeReplacedError('Trace content view was replaced.');
}
/** Read the original canonical blocks once; a tools frontier is an index of the same calls. */
export async function readTraceBlocks(reader: TraceFieldReader, cut: CheckpointReadCut, collections: readonly CollectionFrontier[], current: () => boolean, first?: CheckpointPage, owner?: CanonicalContentLocator, view = new CollectionView()): Promise<TraceDisplayBlock[] | undefined> {
  if (owner?.type === 'by_workflow_delivery') throw Error('A workflow delivery has no message blocks.');
  const frontier = collections.find(collection => /^messages\.ledger:[1-9][0-9]*\.blocks$/.test(collection.domain));
  if (!frontier) return;
  if (owner?.type === 'by_ledger_position' && frontier.domain !== `messages.ledger:${owner.position}.blocks`) throw Error('Original message blocks owner changed.');
  const start = view.start(frontier.domain, frontier.total);
  const rows = await readTraceCollection(reader, cut, frontier, current, start ? undefined : first, start, view);
  return decodeTraceBlocks(reader, cut, rows, current, owner, view);
}

/** Code Mode receipts are the first JSON block. Never follow the script output continuation here. */
export async function readTraceJsonHeader(reader: TraceFieldReader, cut: CheckpointReadCut, collections: readonly CollectionFrontier[], current: () => boolean) {
  const frontier = collections.find(collection => /^messages\.ledger:[1-9][0-9]*\.blocks$/.test(collection.domain));
  if (!frontier || frontier.total === '0') return;
  const page = await readTracePage(reader, cut, frontier.domain, 0, current);
  const first = page.items[0];
  if (page.total !== frontier.total || first?.identity !== 'json') return;
  return decodeTraceBlocks(reader, cut, [first], current, undefined, new CollectionView());
}

async function decodeTraceBlocks(reader: TraceFieldReader, cut: CheckpointReadCut, rows: CheckpointPageItem[], current: () => boolean, owner: CanonicalContentLocator | undefined, view: CollectionView) {
  const blocks: TraceDisplayBlock[] = [];
  for (const row of rows) {
    const oversized = row.content.filter(binding => binding.content_ref.representation !== 'binary_bytes' && binding.content_ref.readable_end > STRUCTURED_BYTES);
    if (oversized.length) {
      for (const binding of oversized) view.originals.push(originalBinding(reader, cut, binding));
      continue;
    }
    let metadata = object(row.value);
    const metadataBinding = row.content.find(binding => messageSource(binding.content_ref.source)?.component === 'block_metadata');
    if (row.value == null && metadataBinding) metadata = object(await readBinding(reader, cut, metadataBinding, current));
    const payload = row.content.find(binding => messageSource(binding.content_ref.source)?.component === 'payload' && binding.content_ref.representation !== 'binary_bytes');
    const value = payload ? await readBinding(reader, cut, payload, current) : undefined;
    const kind = row.identity;
    if (kind === 'text' || kind === 'runtime_archive' || kind === 'reasoning' || kind === 'refusal') {
      const body = typeof value === 'string' ? value : metadata.text;
      if (typeof body === 'string') blocks.push({ type: kind, text: text(body) });
    } else if (kind === 'tool_call') {
      const callId = metadata.id ?? metadata.call_id;
      if (typeof callId !== 'string' || typeof metadata.tool_id !== 'string' || typeof metadata.name !== 'string') throw Error('Original Tool proposal metadata is unavailable.');
      const source = payload?.content_ref.source;
      blocks.push({ type: 'tool_call', call_id: callId, tool_id: metadata.tool_id, name: metadata.name, arguments: { value: value ?? metadata.arguments, truncated: false }, ...(source?.type === 'canonical_message_block' ? { nativeOccurrence: { locator: owner ?? source.locator, block_index: source.block_index } } : {}) });
    } else if (kind === 'json') {
      blocks.push({ type: 'json', value: { value: value ?? metadata.value, truncated: false } });
    } else if (kind === 'image' || kind === 'file') {
      const file = { ...metadata, ...object(value) };
      if (typeof file.artifact_id === 'string') blocks.push(kind === 'image' ? { type: 'image', artifact: { artifact_id: file.artifact_id, image: true }, alt: typeof file.alt === 'string' ? file.alt : undefined }
        : { type: 'file', artifact: { artifact_id: file.artifact_id, image: false, name: typeof file.name === 'string' ? file.name : undefined, mime_type: typeof file.mime_type === 'string' ? file.mime_type : undefined } });
    } else if (kind === 'uploaded_file' && typeof metadata.name === 'string') blocks.push({ type: 'upload', name: metadata.name });
  }
  return blocks;
}
export async function readTraceMessages(reader: TraceFieldReader, cut: CheckpointReadCut, head: TraceInspectionMessages, current: () => boolean, view = new CollectionView()) {
  const start = view.start(head.domain, String(head.total));
  const messages: TraceInspectionMessage[] = start ? [] : [...head.items]; let next = start || head.next_offset;
  while (next != null && (!messages.length || BigInt(head.total) <= 32n)) {
    const page = await reader.page(cut, head.domain, next, current);
    if (!current()) throw new TraceScopeReplacedError('Trace content view was replaced.');
    checkPage(page, cut, head.domain); validateCanonicalInspectionPage(page, next, head.total, true);
    messages.push(...page.items.map(item => {
      if (!item.deferred || item.body_complete !== false) throw Error('Original Trace message descriptor changed.');
      return traceInspectionMessage(item.value);
    })); next = page.next_offset == null ? undefined : Number(page.next_offset);
  }
  view.retain(head.domain, String(head.total), start, next);
  const blocks: TraceDisplayBlock[] = [];
  for (const message of messages) {
    const body = await readTraceBlocks(reader, cut, message.collections, current, undefined, message.locator, view);
    blocks.push(...body ?? (message.preview ? [{ type: 'text' as const, text: message.preview }] : []));
  }
  return { messages, blocks, source: messages[0]?.source, attachments: messages.flatMap(message => message.attachments) };
}
/** Request fields retain the native child ordinals and original value windows. */
export async function readRequestField(reader: TraceFieldReader, cut: CheckpointReadCut, domain: string, current: () => boolean, view = new CollectionView()): Promise<unknown> {
  const start = view.start(domain);
  let offset = start, total: string | undefined; const rows: CheckpointPageItem[] = [];
  do {
    const page = await reader.page(cut, domain, offset, current);
    if (!current()) throw new TraceScopeReplacedError('Trace content view was replaced.');
    checkPage(page, cut, domain); total ??= page.total; validateCanonicalInspectionPage(page, offset, total, offset !== 0);
    if (page.total === '0') {
      const value = await readTraceValue(reader, cut, { domain, item_offset: 0, path: [] }, current);
      return value.representation === 'utf8_text' ? value.text : parseJson(value.text);
    }
    rows.push(...page.items);
    if (BigInt(total) > 32n) { view.retain(domain, total, start, page.next_offset); break; }
    if (page.next_offset == null) break;
    offset = Number(page.next_offset);
  } while (current());
  const requestedField = domain.split('.detail.request.')[1];
  if (!requestedField) throw Error('Original request field is unavailable.');
  const field = requestedField === 'previous_tools' ? 'tools'
    : requestedField === 'previous_system_prompt' ? 'effective_system_prompt' : requestedField;
  const array = ['options', 'tools', 'contributions', 'hook_context', 'messages'].includes(field);
  const entries: [string, unknown][] = [];
  for (const row of rows) {
    const value = await readTraceValue(reader, cut, { domain, item_offset: Number(row.offset), path: [] }, current);
    const key = row.key?.preview ?? (row.identity.startsWith(`${field}.`) ? row.identity.slice(field.length + 1) : undefined);
    if (key === undefined) throw Error('Original request field identity changed.');
    entries.push([key, value.representation === 'utf8_text' ? value.text : parseJson(value.text)]);
  }
  return array ? entries.map(([, value]) => value) : Object.fromEntries(entries);
}
/** These native contracts match runtime_client/trace/tool.rs, never a name or file extension. */
export function traceProgram(toolId: string | null | undefined, args: unknown): TraceToolSource | undefined {
  const field = toolId === 'tool-bash' ? 'command' : toolId === 'tool-write' ? 'content' : toolId === CODE_MODE_TOOL_ID ? 'code' : undefined;
  if (!field || !args || typeof args !== 'object') return;
  const body = (args as Record<string, unknown>)[field];
  const language = toolId === 'tool-bash' ? 'shell' : toolId === CODE_MODE_TOOL_ID ? 'javascript' : undefined;
  return typeof body === 'string' ? { field, text: text(body), language } : undefined;
}
