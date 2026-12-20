import type { CheckpointPageItem, TraceRequestMessage, TraceRequestSummary } from './v101.ts';

function object(value: unknown): value is Record<string, unknown> {
  return value != null && typeof value === 'object' && !Array.isArray(value);
}
function readableBlock(block: unknown): boolean {
  if (!object(block)) return false;
  switch (block.type) {
    case 'text': case 'runtime_archive': case 'refusal': case 'reasoning': return object(block.text) && typeof block.text.text === 'string';
    case 'json': return object(block.value) && 'value' in block.value;
    case 'tool_call': return typeof block.name === 'string' && object(block.arguments) && 'value' in block.arguments;
    case 'tool_result': return Array.isArray(block.blocks) && block.blocks.every(readableBlock);
    case 'image': case 'file': return object(block.artifact) && (block.artifact.name == null || typeof block.artifact.name === 'string') && (block.alt == null || typeof block.alt === 'string');
    case 'upload': return typeof block.name === 'string';
    default: return false;
  }
}

/** Only the frozen adoption can certify retained rows across page boundaries. */
export function retainedAfterSummary(request: TraceRequestSummary, summary: TraceRequestMessage | undefined, total: number): number {
  if (request.compaction_adoption?.summary_ordinal !== 0 || !summary?.compaction_summary || !('retained_count' in summary)) return 0;
  const count = summary.retained_count;
  return typeof count === 'number' && Number.isSafeInteger(count) && count > 0 && count < total ? count : 0;
}

/** The native ordinal is always usable, including when a long request ID is deferred. */
export function requestInputMessage(item: CheckpointPageItem, request: TraceRequestSummary): TraceRequestMessage {
  const value = item.value;
  if (!object(value) || (value.role !== 'user' && value.role !== 'assistant' && value.role !== 'tool')
    || typeof value.truncated !== 'boolean' || !object(value.provenance)
    || (value.provenance.type !== 'original' && value.provenance.type !== 'derived' && value.provenance.type !== 'request_only')
    || !Array.isArray(value.blocks) || !value.blocks.every(readableBlock)
    || item.identity !== `messages.${item.offset}`) throw Error('Frozen request message is unavailable.');
  const message = value as unknown as TraceRequestMessage;
  const occurrence = message.request_occurrence;
  if (occurrence && (occurrence.item_index !== Number(item.offset) || request.request_id != null && occurrence.request_id !== request.request_id)) {
    throw Error('Frozen request occurrence changed.');
  }
  return message;
}
