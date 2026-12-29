import type { AttachmentTarget, InteractionRef, InteractionRequest, MethodResult, RoutedInteraction, RuntimeClientInteractionHeader } from './v108.ts';
import { parseJson } from './json.ts';
import { sameTarget } from './attachment-identity.ts';

export function interactionBody(header: Header) {
  return header.body_complete && header.body ? routed(header, header.body) : undefined;
}

function sameValue(left: unknown, right: unknown) {
  return JSON.stringify(comparable(left)) === JSON.stringify(comparable(right));
}
function comparable(value:unknown):unknown {
  if(Array.isArray(value))return value.map(comparable);
  if(value&&typeof value==='object')return Object.fromEntries(Object.entries(value).filter(([,item])=>item!==undefined).sort(([a],[b])=>a.localeCompare(b)).map(([key,item])=>[key,comparable(item)]));
  return value;
}
export function parseInteractionBody(header: Header, text: string) {
  return routed(header, parseJson(text) as InteractionRequest);
}

function routed(header: Header, request: InteractionRequest): RoutedInteraction {
  const { interaction, approval, source } = header;
  if (request.id !== header.request_id || request.id !== interaction.interaction_id
    || request.conversation_id !== header.conversation_id || request.conversation_id !== interaction.conversation_id
    || !sameValue(request.execution, header.execution)
    || request.kind.type !== header.kind) throw Error('Interaction body identity or revision evidence changed.');
  const { kind } = request;
  if (approval && (kind.type !== 'approval' || kind.approval_mode !== approval.approval_mode || kind.mode !== approval.mode
    || (approval.tool_id != null && kind.tool_id !== approval.tool_id))) throw Error('Approval request changed.');
  return { interaction, source, request, ...(header.workflow_node == null ? {} : { workflow_node: header.workflow_node }) };
}

type Chunk = Extract<MethodResult, { type: 'interaction_value_chunk' }>;
type Header = RuntimeClientInteractionHeader;
export interface InteractionRange { bytes: Uint8Array; next?: number; readableEnd: number }
const byteLimit = 16 * 1024 * 1024;

export function interactionRange(chunk: Chunk, interaction: InteractionRef, path: readonly string[], offset: number): InteractionRange {
  if (chunk.interaction.conversation_id !== interaction.conversation_id || chunk.interaction.interaction_id !== interaction.interaction_id
      || chunk.path.length !== path.length || path.some((part, index) => chunk.path[index] !== part)
      || chunk.offset !== offset || !Number.isSafeInteger(offset) || offset < 0 || !Number.isSafeInteger(chunk.readable_end))
    throw Error('Interaction range identity changed.');
  if (chunk.bytes_base64.length > 87_384 || chunk.bytes_base64.length % 4 !== 0) throw Error('Invalid interaction byte range.');
  const bytes = Uint8Array.from(atob(chunk.bytes_base64), value => value.charCodeAt(0));
  const end = offset + bytes.length;
  if (bytes.length > 65_536 || end > chunk.readable_end || (offset < chunk.readable_end && !bytes.length)
      || (chunk.next_offset ?? null) !== (end < chunk.readable_end ? end : null)) throw Error('Interaction range failed to advance exactly.');
  return { bytes, next: chunk.next_offset ?? undefined, readableEnd: chunk.readable_end };
}

export interface InteractionPage {
  text: string;
  offset: number;
  next?: number;
  end: number;
  decoder: InstanceType<typeof TextDecoder>;
}

export function interactionPage(chunk: InteractionRange, previous?: InteractionPage): InteractionPage {
  if (previous && (previous.next === undefined || previous.end !== chunk.readableEnd)) throw Error('Approval input changed.');
  const decoder = previous?.decoder ?? new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
  return { text: decoder.decode(chunk.bytes, { stream: chunk.next !== undefined }),
    offset: previous?.next ?? 0, next: chunk.next, end: chunk.readableEnd, decoder };
}

type ReadRange = (offset: number, path?: string[]) => Promise<InteractionRange>;

async function checkApproval(header: Header, read: ReadRange) {
  const { approval, interaction } = header;
  if (!approval || header.request_id !== interaction.interaction_id || header.conversation_id !== interaction.conversation_id)
    throw Error('Approval identity changed.');
  const check = async (path: string[], expected: unknown) => {
    const chunk = await read(0, path);
    if (chunk.next !== undefined || !sameValue(parseJson(new TextDecoder('utf-8', { fatal: true }).decode(chunk.bytes)), expected))
      throw Error('Approval request changed.');
  };
  await Promise.all([
    check(['execution'], header.execution),
    check(['kind', 'mode'], approval.mode),
    check(['kind', 'approval_mode'], approval.approval_mode),
    approval.tool_id == null ? undefined : check(['kind', 'tool_id'], approval.tool_id),
  ]);
}

async function readInteractionBody(header: Header, read: ReadRange) {
  const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
  const parts: string[] = [];
  let offset: number | undefined = 0, total: number | undefined;
  do {
    const chunk = await read(offset);
    const { bytes, next, readableEnd } = chunk;
    if (!offset && readableEnd > byteLimit && header.kind === 'approval') {
      await checkApproval(header, read);
      return { page: interactionPage(chunk) };
    }
    if (readableEnd > byteLimit || (total !== undefined && total !== readableEnd)) throw Error('Interaction size changed or exceeds the byte limit.');
    total = readableEnd;
    parts.push(decoder.decode(bytes, { stream: next !== undefined }));
    offset = next;
  } while (offset !== undefined);
  return { body: parseInteractionBody(header, parts.join('')), size: total };
}

export class InteractionBodies {
  private loaded = new Map<Header, { target: AttachmentTarget; body: RoutedInteraction; size: number }>();
  private loading = new Map<Header, { target: AttachmentTarget; request: Promise<RoutedInteraction | InteractionPage> }>();
  private bytes = 0;

  retire(header: Header) {
    this.loading.delete(header);
    this.bytes -= this.loaded.get(header)?.size ?? 0;
    this.loaded.delete(header);
  }

  get(header: Header, target: AttachmentTarget) {
    const cached = this.loaded.get(header);
    if (!cached || !sameTarget(cached.target, target)) return interactionBody(header);
    this.loaded.delete(header);
    this.loaded.set(header, cached);
    return cached.body;
  }

  load(header: Header, target: AttachmentTarget, read: ReadRange) {
    const body = this.get(header, target);
    if (body) return Promise.resolve(body);
    const active = this.loading.get(header);
    if (active && sameTarget(active.target, target)) return active.request;
    this.retire(header);
    const request: Promise<RoutedInteraction | InteractionPage> = readInteractionBody(header, read).then(value => {
      if (this.loading.get(header)?.request !== request) throw Error('Interaction was replaced.');
      if (value.page) return value.page;
      while (this.bytes + value.size > byteLimit) this.retire(this.loaded.keys().next().value!);
      this.loaded.set(header, { target, ...value });
      this.bytes += value.size;
      return value.body;
    }).finally(() => {
      if (this.loading.get(header)?.request === request) this.loading.delete(header);
    });
    this.loading.set(header, { target, request });
    return request;
  }
}
