import type { ModelRetryEntry, ModelStepKey, RuntimeClientTranscriptPage } from '../../../protocol/app-server/v89';

const deadlines = new Map<string, number>();

function scheduleKey(step: ModelStepKey, entry: ModelRetryEntry) {
  return JSON.stringify([step.conversation_id, step.attempt_id, step.step_id, entry.scheduled_sequence]);
}

export function observeRetrySchedules(previous: RuntimeClientTranscriptPage, next: RuntimeClientTranscriptPage, receivedAt: number, journalThrough: bigint) {
  if (previous.model_recovery === next.model_recovery || !next.model_recovery) return;
  const existing = new Set<string>();
  for (const chain of previous.model_recovery?.chains ?? []) {
    for (const entry of chain.entries) existing.add(scheduleKey(chain.step, entry));
  }
  for (const [key, deadline] of deadlines) {
    if (deadline <= receivedAt) deadlines.delete(key);
  }
  for (const chain of next.model_recovery.chains) {
    const entry = chain.entries.at(-1);
    // A replayed schedule may first appear in a newly hydrated transcript.
    if (entry?.state !== 'scheduled' || BigInt(entry.scheduled_sequence) <= journalThrough) continue;
    const delay = Number(entry.retry_delay_ms);
    if (!Number.isFinite(delay) || delay <= 0) continue;
    const key = scheduleKey(chain.step, entry);
    if (!existing.has(key) && !deadlines.has(key)) deadlines.set(key, receivedAt + delay);
  }
}

export function retryDeadline(step: ModelStepKey, entry: ModelRetryEntry) {
  return entry.state === 'scheduled' ? deadlines.get(scheduleKey(step, entry)) : undefined;
}
