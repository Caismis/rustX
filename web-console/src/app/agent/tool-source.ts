import { useReadSnapshot } from '../useReadSnapshot';
import { useRef, useState } from 'react';
import type { CanonicalContentLocator, CheckpointPage, ContentBinding, ForegroundToolExecution, ToolResultContent } from '../../../../protocol/app-server/v106';
import { ContentCache } from '../../../../protocol/app-server/content-cache';
import { canonicalLocatorKey, checkpointReadCutKey, entryReadCut, sameEntryReadCut } from '../../../../protocol/app-server/content-identity';
import { PagedOriginal, readContentText } from '../../client/content-text';
import { codeModeDomain } from '../../../../protocol/app-server/code-mode';
import type { TraceFieldReader } from '../../client/trace';
import { CollectionView, readTraceBlocks, readTraceJsonHeader } from '../../client/trace-content';
import { childHistoryReadCut, observationSourceIdentity, useContentSource, useObservationSource } from './ObservationSource';

type Source = NonNullable<ReturnType<typeof useObservationSource>>;
/** One native occurrence, including calls excluded by an inline header's byte budget. */
export async function readToolOccurrence(source: Source, locator: CanonicalContentLocator, blockIndex: number, current: () => boolean, frozen = false) {
  if (locator.type === 'by_workflow_delivery') throw Error('A Workflow delivery has no Tool descriptor.');
  const key = locator.type === 'by_message_id' ? `message:${locator.message_id}` : `ledger:${locator.position}`;
  const domain = `messages.${key}.tools`;
  const page = await readMessageObservation(source, domain, blockIndex, 1, current, frozen);
  const item = page.items[0];
  if (page.items.length !== 1 || item?.offset !== String(blockIndex)) throw Error('Original Tool occurrence is unavailable.');
  const tool = item.value as ForegroundToolExecution | undefined;
  if (!tool || tool.block_index !== blockIndex || tool.occurrence?.block_index !== blockIndex || typeof tool.name !== 'string'
    || !['assembled', 'running', 'settled'].includes(tool.state?.type) || typeof tool.state.arguments !== 'string') throw Error('Original Tool descriptor is unavailable.');
  if (locator.type === 'by_ledger_position' && canonicalLocatorKey(tool.occurrence.locator) !== canonicalLocatorKey(locator)
    || locator.type === 'by_message_id' && tool.message_id != null && tool.message_id !== locator.message_id) throw Error('Original Tool occurrence changed.');
  return { tool, content: item.content, page };
}

export function codeModeReader(source: Source, tool: ForegroundToolExecution) {
  const domain = codeModeDomain(tool.occurrence);
  const cut = source.cut();
  const fixed = { ...source, cut: () => cut };
  const frozen = source.historyFrozen === true;
  const history = 'historyCut' in fixed ? fixed.historyCut : frozen ? fixed.history?.source_cut : undefined;
  const historical = history && !('target' in fixed && fixed.agentId);
  const value: TraceFieldReader['value'] = async (cut, field, offset, current) => {
    const selection = { ...field, offset, max_bytes: 65536 };
    if (historical) {
      return (await fixed.client.request({ method: 'session/historyValueRead', params: {
        session_id: 'target' in fixed ? fixed.target.session_id : fixed.sessionId, node_id: 'nodeId' in fixed ? fixed.nodeId : null,
        cut: entryReadCut(history), ...selection } }, 'checkpoint_value_chunk', undefined, current)).chunk;
    }
    return 'target' in fixed
      ? (await fixed.client.request({ method: 'conversation/checkpointValueRead', params: { target: fixed.target, agent_id: fixed.agentId ?? null, cut, ...selection } }, 'checkpoint_value_chunk', undefined, current)).chunk
      : (await fixed.client.request({ method: 'session/traceValueRead', params: { session_id: fixed.sessionId, node_id: fixed.nodeId ?? null, cut, ...selection } }, 'checkpoint_value_chunk', undefined, current)).chunk;
  };
  const content: TraceFieldReader['content'] = async (cut, content_ref, offset, current) => {
    if ('target' in fixed && !historical) return fixed.client.reads.readContent(fixed.target, fixed.agentId, content_ref, offset, current);
    const params = { session_id: 'target' in fixed ? fixed.target.session_id : fixed.sessionId, node_id: 'nodeId' in fixed ? fixed.nodeId : null,
      content_ref, offset, max_bytes: 65536 };
    return historical
      ? (await fixed.client.request({ method: 'session/historyContentRead', params: { ...params, cut: entryReadCut(history) } }, 'content_chunk', undefined, current)).chunk
      : (await fixed.client.request({ method: 'session/traceContentRead', params: { ...params, cut } }, 'content_chunk', undefined, current)).chunk;
  };
  const occurrence = async (open: boolean, current: () => boolean, view: CollectionView) => {
    const { tool: original, page } = await readToolOccurrence(fixed, tool.occurrence.locator, tool.block_index, current, frozen);
    if (!original.committed_result_deferred || !original.committed_result) return original;
    const reader: TraceFieldReader = { value, content,
      page: (_cut, domain, offset, owns) => readMessageObservation(fixed, domain, offset, open ? 32 : 1, owns, frozen),
    };
    const blocks = open
      ? await readTraceBlocks(reader, page.read_cut, page.collections ?? [], current, undefined, undefined, view)
      : await readTraceJsonHeader(reader, page.read_cut, page.collections ?? [], current);
    if (!blocks) return original;
    const result = blocks.map((block): ToolResultContent => {
      if (block.type === 'text') return { type: 'text', text: block.text.text };
      if (block.type === 'json') return { type: 'json', value: block.value.value as Record<string, unknown> };
      if (block.type === 'image') return { type: 'image', artifact_id: block.artifact.artifact_id, alt: block.alt };
      if (block.type === 'file') return { type: 'file', artifact_id: block.artifact.artifact_id, name: block.artifact.name, mime_type: block.artifact.mime_type };
      throw Error('Unexpected Code Mode result block.');
    });
    return { ...original, committed_result: { ...original.committed_result, content: result }, committed_result_deferred: !open };
  };
  return { value, occurrence, page: (offset: number, limit: number, current: () => boolean) =>
    readMessageObservation(fixed, domain, offset, limit, current, frozen) };
}

async function readMessageObservation(source: Source, domain: string, offset: number, limit: number, current: () => boolean, frozen: boolean): Promise<CheckpointPage> {
  const history = 'historyCut' in source ? source.historyCut : frozen ? source.history?.source_cut : undefined;
  if (!current() || !source.owned()) throw Error('Tool source is unavailable.');
  if (frozen && !history) throw Error('Original Tool history cut is unavailable.');
  const childHistory = history && 'target' in source && source.agentId;
  const cut = childHistory ? childHistoryReadCut(source, history) : source.cut();
  const result = history && !('target' in source && source.agentId)
    ? await source.client.request({ method: 'session/historyPage', params: { session_id: 'target' in source ? source.target.session_id : source.sessionId, node_id: 'nodeId' in source ? source.nodeId : null, cut: entryReadCut(history), domain, offset, limit } }, 'checkpoint_page', undefined, current)
    : 'target' in source && cut
      ? await source.client.request({ method: 'conversation/checkpointPage', params: { target: source.target, agent_id: source.agentId ?? null, cut, domain, offset, limit } }, 'checkpoint_page', undefined, current)
      : !('target' in source) && cut
        ? await source.client.request({ method: 'session/tracePage', params: { session_id: source.sessionId, node_id: source.nodeId ?? null, cut, domain, offset, limit } }, 'checkpoint_page', undefined, current)
        : undefined;
  if (!current()) throw Error('Tool view changed.');
  const page = result?.page;
  if (!page || page.domain !== domain || (history && !childHistory ? !sameEntryReadCut(page.read_cut.source_cut, history) : !cut || checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(cut))) throw Error('Original Tool occurrence is unavailable.');
  return page;
}

/** Input bytes are immutable; reading them never replaces execution settlement. */
export function useToolInput(tool: ForegroundToolExecution, { initiallyExpanded = false, automaticallyExpanded = false }: {
  initiallyExpanded?: boolean;
  automaticallyExpanded?: boolean;
} = {}) {
  const { source, read } = useContentSource();
  const identity = JSON.stringify([observationSourceIdentity(source), canonicalLocatorKey(tool.occurrence.locator), tool.block_index]);
  const latest = useRef({ identity, source }); latest.current = { identity, source };
  const [requestedManually, request] = useState(initiallyExpanded), [retry, setRetry] = useState(0);
  const requested = automaticallyExpanded || requestedManually;
  const deferred = tool.assembly_complete && tool.state.arguments === '', active = !!source?.owned();
  const loaded = useReadSnapshot<{ arguments: string; original?: PagedOriginal; error?: string }>((signal, publish, previous) => {
    if (!source || previous && !previous.error) return;
    const current = () => !signal.aborted && latest.current.identity === identity && !!latest.current.source?.owned();
    const cache = new ContentCache((ref, offset, _max, owned) => read(ref, offset, owned));
    void (async () => {
      const original = await readToolOccurrence(source, tool.occurrence.locator, tool.block_index, current);
      let args = original.tool.state.arguments;
      if (args === '') {
        const binding = original.content.find((binding: ContentBinding) => binding.path.join('.') === 'state.arguments');
        if (!binding) throw Error('Original Tool arguments are unavailable.');
        args = await readContentText(cache, binding.content_ref, current);
      }
      if (current()) publish({ arguments: args });
    })().catch(error => { if (current()) publish({ arguments: '', ...(error instanceof PagedOriginal ? { original: error } : { error: String(error) }) }); });
  }, [identity, retry, read, source?.client], requested && deferred && active);
  return { original: loaded?.original, owned: () => latest.current.identity === identity && !!latest.current.source?.owned(),
    tool: loaded && !loaded.error ? { ...tool, state: { ...tool.state, arguments: loaded.arguments } } : tool,
    pending: requested && deferred && active && !loaded, error: loaded?.error ?? (requested && deferred && !active ? 'Tool source is unavailable.' : undefined),
    expand: () => request(true), retry: () => setRetry(value => value + 1) };
}
