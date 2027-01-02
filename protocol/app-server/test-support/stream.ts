import type { ContentRef } from '../v110.ts';

export function streamRef(
  conversation_id: string,
  attempt_id: string,
  message_id: string,
  block_index: number,
  text: string,
  representation: ContentRef['representation'] = 'utf8_text',
): ContentRef {
  const bytes = new TextEncoder().encode(text).length;
  return {
    conversation_id, representation, readable_end: bytes, content_revision: Math.max(1, bytes),
    source: {type:'live_publication_prefix', component:'payload', stream_id:'stream-'+attempt_id,
      message_id, attempt_id, turn_id:'turn-'+attempt_id, publication_request_id:'request-'+attempt_id, block_index},
  };
}
