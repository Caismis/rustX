import { useEffect, useRef, useState } from 'react';
import type { CheckpointPage, TraceArtifact, TraceContentBlock, TraceInspectionHead, TraceInspectionMessage, TraceToolDefinition, TraceToolResult, TraceToolSource, TraceText, UserSource } from '../../../../protocol/app-server/v91';
import { PagedOriginal } from '../../client/content-text';
import { traceFields } from '../../../../protocol/app-server/trace-identity';
import { CollectionView, type CollectionPosition, readBinding, readRequestField, readTraceBlocks, readTraceMessages, readTraceSource, traceProgram } from '../../client/trace-content';
import { traceReaderScope, type TraceFieldReader } from '../../client/trace';
import type { InspectableDisplayItem, TrajectoryFacet } from './layout';

export type ToolContent = { name?: string; arguments?: { value: unknown; truncated: boolean }; source?: TraceToolSource; definition?: TraceToolDefinition; result?: Pick<TraceToolResult, 'outcome' | 'detail' | 'blocks' | 'attachments'> | null };
export type RequestContent = { options?: Record<string, unknown>; effective_system_prompt?: TraceText; previous_system_prompt?: TraceText; tools?: TraceToolDefinition[]; previous_tools?: TraceToolDefinition[] };
interface Content { messages?: TraceInspectionMessage[]; blocks?: TraceContentBlock[]; source?: UserSource | null; attachments?: TraceArtifact[]; tool?: ToolContent; request?: RequestContent }
const object = (value: unknown): Record<string, unknown> => value != null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
function prompt(value: unknown): TraceText {
  const source = object(value);
  if (typeof source.text !== 'string' || typeof source.truncated !== 'boolean') throw Error('Original system prompt is unavailable.');
  return {text:source.text,truncated:source.truncated};
}
const optionFields = ['model', 'protocol', 'profile', 'max_output_tokens', 'context_window_tokens', 'options'] as const;

/** Transport adapters feed the same semantic views used by the Harness-aligned UI. */
export function useTraceContent(page: CheckpointPage | undefined, reader: TraceFieldReader | undefined, inspection: TraceInspectionHead | undefined, item: InspectableDisplayItem, facet: TrajectoryFacet, previousDomain?: string) {
  const section = inspection?.content.type === 'tool' ? 'tool' : inspection?.content.type === 'messages' ? facet === 'source' ? 'source' : 'message' : item.record.kind === 'request' && (facet === 'overview' || facet === 'options') ? 'options' : facet;
  const selection = JSON.stringify([page, item.type, item.type === 'ContextRow' ? item.context.locator : undefined, section, previousDomain]);
  const owner = JSON.stringify([page?.read_cut.conversation_id, page?.read_cut.activation_id,
    reader && traceReaderScope(reader),
    item.owner_record_id, item.type, item.type === 'ContextRow' ? item.context.locator : undefined, section, previousDomain]);
  const [cursor, move] = useState<{ selection: string; positions: CollectionPosition[] }>();
  const positions = cursor?.selection === selection ? cursor.positions : [];
  const identity = selection + JSON.stringify(positions);
  const latest = useRef({ identity, reader }); latest.current = { identity, reader };
  const [state, setState] = useState<{ identity: string; owner: string; reader: typeof reader; view?: CollectionView; content?: Content; original?: PagedOriginal; error?: string }>();
  const loaded = state?.identity === identity && state.reader === reader ? state : undefined;
  // A new cut for the same selected content is read behind the resident view.
  // Facet/record/source changes and missing native headers never borrow a body.
  const displayed = loaded ?? (page && state?.owner === owner ? state : undefined);
  useEffect(() => {
    if (!page || !reader) return;
    let mounted = true;
    const current = () => mounted && latest.current.identity === identity && latest.current.reader === reader;
    const view = new CollectionView(positions);
    const fieldValue = (domain: string) => readRequestField(reader, page.read_cut, domain, current, view);
    void (async (): Promise<Content> => {
      const cut = page.read_cut;
      if (inspection?.content.type === 'messages') {
        if (facet === 'source') return { source: inspection.content.page.items[0]?.source ?? undefined };
        return readTraceMessages(reader, cut, inspection.content.page, current, view);
      }
      if (inspection?.content.type === 'tool') {
        const record = inspection.record, fields = traceFields(record), tool: ToolContent = {};
        const nameField = fields.find(field => field.field === 'name'), idField = fields.find(field => field.field === 'tool_id');
        const name = record.tool?.name ?? (nameField ? await readTraceSource(reader, cut, nameField, current) : undefined);
        const toolId = record.tool?.tool_id ?? (idField ? await readTraceSource(reader, cut, idField, current) : undefined);
        if (typeof name === 'string') tool.name = name;
        const argumentsField = fields.find(field => field.field === 'arguments');
        if (argumentsField) {
          tool.arguments = { value: await readTraceSource(reader, cut, argumentsField, current), truncated: false };
          tool.source = traceProgram(typeof toolId === 'string' ? toolId : undefined, tool.arguments.value);
        }
        if (inspection.content.definition.type === 'available') tool.definition = await readTraceSource(reader, cut, inspection.content.definition.field, current) as TraceToolDefinition;
        const blocks = await readTraceBlocks(reader, cut, record.collections, current, undefined, undefined, view);
        const resultField = fields.find(field => field.field === 'result');
        const metadata = resultField ? object(await readTraceSource(reader, cut, resultField, current)) : undefined;
        if (blocks !== undefined || metadata) {
          const status = object(metadata?.status), outcome = record.tool?.outcome ?? status.type;
          if (typeof outcome !== 'string' || !['success', 'failed', 'denied', 'cancelled', 'timed_out', 'outcome_unknown'].includes(outcome)) throw Error('Original Tool outcome is unavailable.');
          const detail = status.type === 'failed' ? status.error : status.type === 'denied' ? status.reason : status.type === 'outcome_unknown' ? status.detail : undefined;
          tool.result = { outcome: outcome as TraceToolResult['outcome'], blocks: blocks ?? [], attachments: record.attachments, detail: typeof detail === 'string' ? {text:detail,truncated:false} : record.tool?.detail };
        }
        return { tool };
      }
      if (item.type === 'ContextRow' && item.context.locator.type === 'by_ledger_position') {
        if (facet === 'source') return {};
        const locator = item.context.locator;
        const domain = `messages.ledger:${locator.position}.blocks`;
        const first = await reader.page(cut, domain, 0, current);
        // The selected native locator fixes its blocks extent before the bounded reads.
        const blocks = await readTraceBlocks(reader, cut, [{ domain, total: first.total, revision: '1', loaded: '0' }], current, first, locator, view);
        return { blocks, attachments: item.context.attachments };
      }
      if (item.record.kind === 'configuration' && item.record.configuration_instructions) {
        const text = await readBinding(reader, cut, { path: [], deferred: true, content_ref: item.record.configuration_instructions }, current);
        if (typeof text !== 'string') throw Error('Original system prompt is unavailable.');
        return { request: { effective_system_prompt: { text, truncated: false } } };
      }
      if (item.record.kind !== 'request') return {};
      const request: RequestContent = {}, domain = `${page.domain}.request`;
      if (facet === 'overview' || facet === 'options') {
        const values: Record<string, unknown> = {};
        for (const field of optionFields) values[field] = await fieldValue(`${domain}.${field}`);
        const metadata = item.record.request;
        request.options = { model: values.model, protocol: values.protocol, ...(values.profile ? { profile: values.profile } : {}), maxTokens: values.max_output_tokens, contextWindowTokens: values.context_window_tokens,
          ...(metadata?.provider_id == null ? {} : { provider: metadata.provider_id }),
          ...(metadata?.max_retries == null ? {} : { maxRetries: metadata.max_retries }),
          ...(metadata?.retry_delay_ms == null ? {} : { retryDelayMs: metadata.retry_delay_ms }),
          ...Object.fromEntries((values.options as { name: string; value: { value: unknown } }[]).map(option => [option.name, option.value.value])) };
      }
      const previousRequestDomain = previousDomain?.replace(/\.effective_system_prompt$/, '');
      const preceding = facet === 'diff' && item.record.request?.predecessor.availability === 'available';
      if (facet === 'system-prompt' || facet === 'diff') request.effective_system_prompt = prompt(await readRequestField(reader, cut, `${domain}.effective_system_prompt`, current));
      if (preceding && item.record.request?.system_prompt.state === 'changed') {
        const previousPrompt = previousRequestDomain ? `${previousRequestDomain}.effective_system_prompt` : `${domain}.previous_system_prompt`;
        request.previous_system_prompt = prompt(await readRequestField(reader, cut, previousPrompt, current));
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
      return { request };
    })().then(content => { if (current()) setState({ identity, owner, reader, content, view }); })
      .catch(error => { if (current() && error instanceof PagedOriginal) setState({ identity, owner, reader, original: error, view });
        else if (current()) setState(previous => ({ identity, owner, reader,
        content: previous?.owner === owner ? previous.content : undefined, error: String(error).slice(0, 512) })); });
    return () => { mounted = false; };
  }, [identity, reader]);
  return displayed && { ...displayed, pages: loaded?.view?.pages ?? [], navigate(position: CollectionPosition) {
    const pages = loaded?.view?.pages ?? [];
    move({ selection, positions: [...pages.slice(0, pages.findIndex(row => row.domain === position.domain)), position] });
  } };
}
