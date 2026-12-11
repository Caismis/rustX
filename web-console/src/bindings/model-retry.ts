import type { AbortedDraftProvenance, ModelStepKey, RuntimeClientTranscriptPage, TurnProcessView } from '../../../protocol/app-server/v88';

export function modelStepKey(step: ModelStepKey) {
  return JSON.stringify([step.conversation_id, step.attempt_id, step.step_id]);
}

export function modelRecovery(page: RuntimeClientTranscriptPage, live: RuntimeClientTranscriptPage) {
  const drafts = new Map((page.model_recovery?.drafts ?? []).map(draft => [draft.cursor, draft]));
  const chains = new Map((page.model_recovery?.chains ?? []).map(chain => [modelStepKey(chain.step), chain]));
  if (live !== page) {
    for (const draft of live.model_recovery?.drafts ?? []) drafts.set(draft.cursor, draft);
    for (const chain of live.model_recovery?.chains ?? []) chains.set(modelStepKey(chain.step), chain);
  }
  return { drafts, chains };
}

export function stoppedDraft(provenance: AbortedDraftProvenance | null | undefined) {
  return provenance === 'user_cancelled' || provenance === 'interrupted';
}

export function stoppedTurn(outcome: TurnProcessView['outcome'] | undefined, reason: TurnProcessView['cancellation_reason'], failure?: TurnProcessView['failure']) {
  return outcome === 'cancelled' && (reason === 'user_requested' || reason === 'runtime_shutdown')
    || outcome === 'failed' && failure?.type === 'runtime' && failure.error.type === 'restart_interrupted';
}

export function modelStepMessageId(step: ModelStepKey) {
  return `${step.attempt_id}-agent-${step.step_id}`;
}

export function retryMessageId(step: ModelStepKey, requestId: string) {
  const { attempt_id: attempt, step_id: turn } = step;
  // RequestIdentity in rustx-types freezes both IDs from the same physical
  // ordinal. The budget-local retry_index can reset when recovery mode changes.
  const bytes = new TextEncoder();
  const prefix = `request:${bytes.encode(attempt).length}:${attempt}:${bytes.encode(turn).length}:${turn}:`;
  if (!requestId.startsWith(prefix)) return undefined;
  const ordinal = requestId.slice(prefix.length);
  if (!/^(0|[1-9]\d*)$/.test(ordinal)) return undefined;
  return `${modelStepMessageId(step)}${ordinal === '0' ? '' : `-retry-${ordinal}`}`;
}
