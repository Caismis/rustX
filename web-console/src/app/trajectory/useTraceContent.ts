import { useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { CheckpointPage, TraceArtifact, TraceContentBlock, TraceInspectionHead, TraceInspectionMessage, TraceToolDefinition, TraceToolResult, TraceToolSource, TraceText, UserSource } from '../../../../protocol/app-server/v92';
import { PagedOriginal } from '../../client/content-text';
import { traceFields } from '../../../../protocol/app-server/trace-identity';
import { CollectionView, type CollectionPosition, readBinding, readRequestField, readTraceBlocks, readTraceMessages, readTraceSource, runWithCutRecovery, traceProgram } from '../../client/trace-content';
import { isImmutableTraceRecord, originalTraceId, traceContentIdentity, traceInspectionHead, traceReaderScope, type TraceFieldReader, type TraceImmutableCache } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import type { InspectableDisplayItem, TrajectoryFacet } from './layout';

export type ToolContent = { name?: string; arguments?: { value: unknown; truncated: boolean }; source?: TraceToolSource; definition?: TraceToolDefinition; result?: Pick<TraceToolResult, 'outcome' | 'detail' | 'blocks' | 'attachments'> | null };
export type RequestContent = { options?: Record<string, unknown>; effective_system_prompt?: TraceText; previous_system_prompt?: TraceText; tools?: TraceToolDefinition[]; previous_tools?: TraceToolDefinition[] };
interface Content { messages?: TraceInspectionMessage[]; blocks?: TraceContentBlock[]; source?: UserSource | null; attachments?: TraceArtifact[]; tool?: ToolContent; request?: RequestContent }
const object = (value: unknown): Record<string, unknown> => value != null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
function prompt(value: unknown): TraceText {
  const source = object(value);
  if (typeof source.text !== 'string' || typeof source.truncated !== 'boolean') throw Error('Original system prompt is unavailable.');
  return { text: source.text, truncated: source.truncated };
}
const optionFields = ['model', 'protocol', 'profile', 'max_output_tokens', 'context_window_tokens', 'options'] as const;

/** Transport adapters feed the same semantic views used by the Harness-aligned UI. */
export function useTraceContent(
  page: CheckpointPage | undefined,
  reader: TraceFieldReader | undefined,
  inspection: TraceInspectionHead | undefined,
  item: InspectableDisplayItem,
  facet: TrajectoryFacet,
  previousDomain?: string,
  contentCache?: TraceImmutableCache,
  conversationId?: string,
  activationId?: string | null,
) {
  const section = item.type === 'RecordRow' && item.record.kind === 'tool'
    ? 'tool'
    : item.type === 'RecordRow' && (item.record.kind === 'assistant' || item.record.kind === 'user' || item.record.kind === 'context')
      ? facet === 'source' ? 'source' : 'message'
      : item.record.kind === 'request' && (facet === 'overview' || facet === 'options')
        ? 'options'
        : facet;
  const selection = JSON.stringify([page, item.type, item.type === 'ContextRow' ? item.context.locator : undefined, section, previousDomain]);
  const ownerConversation = page?.read_cut.conversation_id ?? conversationId;
  const ownerActivation = page?.read_cut.activation_id ?? activationId ?? null;
  const owner = JSON.stringify([ownerConversation, ownerActivation,
    item.owner_record_id, item.type, item.type === 'ContextRow' ? item.context.locator : undefined, section, previousDomain]);
  const [cursor, move] = useState<{ selection: string; positions: CollectionPosition[] }>();
  const positions = cursor?.selection === selection ? cursor.positions : [];
  const identity = selection + JSON.stringify(positions);
  const immutable = isImmutableTraceRecord(item.record) && positions.length === 0;
  const cacheKey = immutable && ownerConversation
    ? JSON.stringify([
      ownerConversation,
      ownerActivation,
      item.owner_record_id,
      item.type,
      item.type === 'ContextRow' ? item.context.locator : null,
      section,
      previousDomain ?? null,
      traceContentIdentity(item.record),
    ])
    : undefined;
  const cachedContent = cacheKey ? contentCache?.get<Content>(cacheKey) : undefined;
  const latest = useRef({ identity, reader, generation: 0 });
  const generation = latest.current.generation + Number(latest.current.reader !== reader);
  latest.current = { identity, reader, generation };

  // A new cut or reader for the same selection refreshes behind the resident view.
  const displayed = useReadSnapshot<{ identity: string; reader: typeof reader; view?: CollectionView; content?: Content; original?: PagedOriginal; error?: string; errorKind?: TraceReadErrorKind }>((signal, publish, previous) => {
    if (cachedContent) {
      publish({ identity, reader, content: cachedContent });
      return;
    }
    if (!page || !reader) return;
    const current = () => !signal.aborted && latest.current.identity === identity && latest.current.reader === reader;
    void runWithCutRecovery(
      { cut: page.read_cut, reader, page },
      current,
      async ({ cut, reader: activeReader, page: activePage }): Promise<{ content: Content; view: CollectionView }> => {
        const view = new CollectionView(positions);
        const activeInspection = activePage && activePage !== page
          ? traceInspectionHead(activePage, originalTraceId(item.record.id))
          : inspection;
        const fieldValue = (domain: string) => readRequestField(activeReader, cut, domain, current, view);
        if (activeInspection?.content.type === 'messages') {
          if (facet === 'source') return { content: { source: activeInspection.content.page.items[0]?.source ?? undefined }, view };
          return { content: await readTraceMessages(activeReader, cut, activeInspection.content.page, current, view), view };
        }
        if (activeInspection?.content.type === 'tool') {
          const record = activeInspection.record, fields = traceFields(record), tool: ToolContent = {};
          const nameField = fields.find(field => field.field === 'name'), idField = fields.find(field => field.field === 'tool_id');
          const name = record.tool?.name ?? (nameField ? await readTraceSource(activeReader, cut, nameField, current) : undefined);
          const toolId = record.tool?.tool_id ?? (idField ? await readTraceSource(activeReader, cut, idField, current) : undefined);
          if (typeof name === 'string') tool.name = name;
          const argumentsField = fields.find(field => field.field === 'arguments');
          if (argumentsField) {
            tool.arguments = { value: await readTraceSource(activeReader, cut, argumentsField, current), truncated: false };
            tool.source = traceProgram(typeof toolId === 'string' ? toolId : undefined, tool.arguments.value);
          }
          if (activeInspection.content.definition.type === 'available') tool.definition = await readTraceSource(activeReader, cut, activeInspection.content.definition.field, current) as TraceToolDefinition;
          const blocks = await readTraceBlocks(activeReader, cut, record.collections, current, undefined, undefined, view);
          const resultField = fields.find(field => field.field === 'result');
          const metadata = resultField ? object(await readTraceSource(activeReader, cut, resultField, current)) : undefined;
          if (blocks !== undefined || metadata) {
            const status = object(metadata?.status), outcome = record.tool?.outcome ?? status.type;
            if (typeof outcome !== 'string' || !['success', 'failed', 'denied', 'cancelled', 'timed_out', 'outcome_unknown'].includes(outcome)) throw Error('Original Tool outcome is unavailable.');
            const detail = status.type === 'failed' ? status.error : status.type === 'denied' ? status.reason : status.type === 'outcome_unknown' ? status.detail : undefined;
            tool.result = { outcome: outcome as TraceToolResult['outcome'], blocks: blocks ?? [], attachments: record.attachments, detail: typeof detail === 'string' ? { text: detail, truncated: false } : record.tool?.detail };
          }
          return { content: { tool }, view };
        }
        if (item.type === 'ContextRow' && item.context.locator.type === 'by_ledger_position') {
          if (facet === 'source') return { content: {}, view };
          const locator = item.context.locator;
          const domain = `messages.ledger:${locator.position}.blocks`;
          const first = await activeReader.page(cut, domain, 0, current);
          // The selected native locator fixes its blocks extent before the bounded reads.
          const blocks = await readTraceBlocks(activeReader, cut, [{ domain, total: first.total, revision: '1', loaded: '0' }], current, first, locator, view);
          return { content: { blocks, attachments: item.context.attachments }, view };
        }
        if (item.record.kind === 'configuration' && item.record.configuration_instructions) {
          const text = await readBinding(activeReader, cut, { path: [], deferred: true, content_ref: item.record.configuration_instructions }, current);
          if (typeof text !== 'string') throw Error('Original system prompt is unavailable.');
          return { content: { request: { effective_system_prompt: { text, truncated: false } } }, view };
        }
        if (item.record.kind !== 'request') return { content: {}, view };
        const request: RequestContent = {}, domain = `${(activePage ?? page).domain}.request`;
        if (facet === 'overview' || facet === 'options') {
          const values: Record<string, unknown> = {};
          for (const field of optionFields) values[field] = await fieldValue(`${domain}.${field}`);
          const metadata = item.record.request;
          request.options = {
            model: values.model, protocol: values.protocol, ...(values.profile ? { profile: values.profile } : {}), maxTokens: values.max_output_tokens, contextWindowTokens: values.context_window_tokens,
            ...(metadata?.provider_id == null ? {} : { provider: metadata.provider_id }),
            ...(metadata?.max_retries == null ? {} : { maxRetries: metadata.max_retries }),
            ...(metadata?.retry_delay_ms == null ? {} : { retryDelayMs: metadata.retry_delay_ms }),
            ...Object.fromEntries((values.options as { name: string; value: { value: unknown } }[]).map(option => [option.name, option.value.value])),
          };
        }
        const previousRequestDomain = previousDomain?.replace(/\.effective_system_prompt$/, '');
        const preceding = facet === 'diff' && item.record.request?.predecessor.availability === 'available';
        if (facet === 'system-prompt' || facet === 'diff') request.effective_system_prompt = prompt(await readRequestField(activeReader, cut, `${domain}.effective_system_prompt`, current));
        if (preceding && item.record.request?.system_prompt.state === 'changed') {
          const previousPrompt = previousRequestDomain ? `${previousRequestDomain}.effective_system_prompt` : `${domain}.previous_system_prompt`;
          request.previous_system_prompt = prompt(await readRequestField(activeReader, cut, previousPrompt, current));
        }
        if (facet === 'tools' || facet === 'diff' && item.record.request?.tool_catalog === 'changed') {
          const tools = await fieldValue(`${domain}.tools`);
          if (!Array.isArray(tools)) throw Error('Original Tool catalog is unavailable.');
          request.tools = tools as TraceToolDefinition[];
          if (preceding) {
            const previousToolsDomain = previousRequestDomain ? `${previousRequestDomain}.tools` : `${domain}.previous_tools`;
            const previousTools = await fieldValue(previousToolsDomain);
            if (!Array.isArray(previousTools)) throw Error('Original preceding Tool catalog is unavailable.');
            request.previous_tools = previousTools as TraceToolDefinition[];
          }
        }
        return { content: { request }, view };
      },
      item.owner_record_id,
    ).then(({ result: { content, view } }) => {
      if (!current()) return;
      if (cacheKey && contentCache && view.originals.length === 0 && view.pages.length === 0) {
        contentCache.set(cacheKey, content);
      }
      publish({ identity, reader, content, view });
    }).catch(error => {
      if (!current() || isReplacedScopeError(error)) return;
      if (error instanceof PagedOriginal) publish({ identity, reader, original: error });
      else publish({ identity, reader, content: previous?.content ?? cachedContent, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) });
    });
  }, [owner, reader ? traceReaderScope(reader) : undefined, Boolean(page || cachedContent)], Boolean((page && reader) || cachedContent), `${generation}:${identity}`);

  if (cachedContent && !displayed) {
    return {
      identity,
      reader,
      content: cachedContent,
      pages: [] as (CollectionPosition & { next?: number })[],
      refreshing: false,
      navigate() {},
    };
  }
  const loaded = displayed?.identity === identity && displayed.reader === reader ? displayed : undefined;
  return displayed && {
    ...displayed,
    pages: displayed.view?.pages ?? [],
    refreshing: !loaded && !cachedContent,
    navigate(position: CollectionPosition) {
      if (!loaded) return;
      const pages = loaded.view?.pages ?? [];
      move({ selection, positions: [...pages.slice(0, pages.findIndex(row => row.domain === position.domain)), position] });
    },
  };
}
