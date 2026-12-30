import type { AttachmentTarget, MethodResult, RuntimeClientCheckpoint, ViewSources } from './v108.ts';
import { sameTarget } from './attachment-identity.ts';

export function validateRootCheckpoint(target: AttachmentTarget, view: RuntimeClientCheckpoint, applied?: string) {
  if (view.snapshot.conversation_id !== target.conversation_id) throw new Error('Mismatched Root checkpoint identity.');
  validateObservationCut(view.read_cut, target.conversation_id, null);
  const version = checkpointCursor(view.cursor);
  if (applied !== undefined && version < BigInt(applied)) throw new Error('Checkpoint predates the applied view.');
}

export function validateObservationCut(cut: ViewSources, conversationId: string, activationId: string | null): void {
  if (cut.conversation_id !== conversationId || (cut.activation_id ?? null) !== activationId) throw new Error('Mismatched checkpoint identity.');
  checkpointCursor(cut.through);
  const source = cut.source_cut;
  if (source && (source.read.conversation_id !== conversationId || source.read.journal !== cut.through
    || source.read.ledger_through !== source.ledger_through || source.read.surface_revision !== source.surface_revision
    || source.read.transcript_total !== source.transcript_total)) throw new Error('Mismatched checkpoint source cut.');
}

export function checkpointCursor(value: string): bigint {
  if (typeof value !== 'string' || value.length > 20 || !/^(0|[1-9][0-9]*)$/.test(value)) throw new Error('Invalid native checkpoint cursor.');
  const exact = BigInt(value);
  if (exact > 18_446_744_073_709_551_615n) throw new Error('Invalid native checkpoint cursor.');
  return exact;
}

export type ObservationPhase = 'attached' | 'checkpointLoading' | 'subscribePending' | 'following' | 'unavailable' | 'retired';

export class ViewSubscription {
  phase: ObservationPhase = 'subscribePending';
  registrationId?: string;
  journalThrough = 0n;
  readonly target: AttachmentTarget;
  applied: string;

  constructor(target: AttachmentTarget, cursor: string) {
    this.target = target;
    this.applied = cursor;
  }

  accept(receipt: Extract<MethodResult, {type: 'subscribed'}>) {
    if (this.phase !== 'subscribePending' || !sameTarget(receipt.target, this.target)
      || receipt.after_cursor !== this.applied || !receipt.registration_id) return;
    this.journalThrough = BigInt(receipt.journal_through ?? '0');
    this.registrationId = receipt.registration_id;
    this.phase = 'following';
  }

  follows(registration: string) {
    return this.phase === 'following' && registration === this.registrationId;
  }

  deliver(registration: string, view: RuntimeClientCheckpoint, install: (view: RuntimeClientCheckpoint) => void) {
    if (!this.follows(registration) || checkpointCursor(view.cursor) <= BigInt(this.applied)) return;
    validateRootCheckpoint(this.target, view);
    install(view);
    this.applied = view.cursor;
  }

  markUnavailable() { this.phase = 'unavailable'; }
  retire() { this.phase = 'retired'; }
}
