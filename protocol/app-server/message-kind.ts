import type {InboundKind} from './v103.ts';

/** Mailbox queue intent is still ordinary user content in every client surface. */
export function isPlainMessageKind(kind: InboundKind | null | undefined): kind is 'message' | 'queued_message' | 'inject' | 'actionable' | 'required_result' | null | undefined {
  return kind == null || kind === 'message' || kind === 'queued_message' || kind === 'inject' || kind === 'actionable' || kind === 'required_result';
}
