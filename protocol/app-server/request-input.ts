import type { CheckpointPageItem, TraceRequestMessage, TraceRequestSummary } from './v88.ts';

/** The native ordinal is always usable, including when a long request ID is deferred. */
export function requestInputMessage(item: CheckpointPageItem, request: TraceRequestSummary): TraceRequestMessage {
  const value = item.value;
  if (!value || typeof value !== 'object' || Array.isArray(value) || !('role' in value)
    || !['user', 'assistant', 'tool'].includes(String(value.role)) || !('blocks' in value) || !Array.isArray(value.blocks)
    || item.identity !== `messages.${item.offset}`) throw Error('Frozen request message is unavailable.');
  const message = value as unknown as TraceRequestMessage;
  const occurrence = message.request_occurrence;
  if (occurrence && (occurrence.item_index !== Number(item.offset) || request.request_id != null && occurrence.request_id !== request.request_id)) {
    throw Error('Frozen request occurrence changed.');
  }
  return message;
}
