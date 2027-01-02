import type {
  AttachmentTarget,
  AttemptPatch,
  CollectionFrontier,
  CollectionsPatch,
  ContentBinding,
  DescriptorsPatch,
  InFlightBlock,
  InFlightPatch,
  MessagesPatch,
  MethodResult,
  TranscriptContentPatch,
  TranscriptEntriesPatch,
  ViewCheckpoint,
  ViewDelta,
  ViewMessageDescriptor,
  ViewSnapshot,
  ViewSnapshotPatch,
  ViewSources,
  ViewSourcesPatch,
  ViewTranscriptEntry,
} from './v110.ts';
import { sameTarget } from './attachment-identity.ts';

type OptPatch<T> = { type: 'clear' } | { type: 'set'; value: T };

function applyOptionPatch<T>(patch: OptPatch<T>): T | null {
  return patch.type === 'clear' ? null : patch.value;
}

function assertNonNegativeSafeInt(value: unknown, label: string): asserts value is number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`Invalid ${label}.`);
  }
}

function assertDropBound(drop: unknown, length: number, label: string): asserts drop is number {
  assertNonNegativeSafeInt(drop, `${label} shift drop`);
  if (drop > length) throw new Error(`${label} shift drop exceeds base length.`);
}

function compareDomains(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function applyCollectionsPatch(
  patch: CollectionsPatch,
  base: CollectionFrontier[],
): CollectionFrontier[] {
  if (patch.type === 'replace') return patch.items;
  const remove = patch.remove;
  const upsert = patch.upsert;
  if (!remove?.length && !upsert?.length) return base;
  const removed = remove?.length ? new Set(remove) : undefined;
  const items = removed ? base.filter(frontier => !removed.has(frontier.domain)) : base.slice();
  if (upsert?.length) {
    for (const entry of upsert) {
      const index = items.findIndex(frontier => frontier.domain === entry.domain);
      if (index !== -1) {
        const existing = items[index]!;
        items[index] = {
          ...existing,
          ...(entry.revision != null ? { revision: entry.revision } : {}),
          ...(entry.total != null ? { total: entry.total } : {}),
          ...(entry.loaded != null ? { loaded: entry.loaded } : {}),
          ...(entry.next_offset != null ? { next_offset: applyOptionPatch(entry.next_offset) } : {}),
        };
      } else {
        if (entry.next_offset == null) {
          throw new Error(`new collection frontier ${entry.domain} missing next_offset`);
        }
        if (entry.revision == null) {
          throw new Error(`new collection frontier ${entry.domain} missing revision`);
        }
        if (entry.total == null) {
          throw new Error(`new collection frontier ${entry.domain} missing total`);
        }
        if (entry.loaded == null) {
          throw new Error(`new collection frontier ${entry.domain} missing loaded`);
        }
        items.push({
          domain: entry.domain,
          revision: entry.revision,
          total: entry.total,
          loaded: entry.loaded,
          next_offset: applyOptionPatch(entry.next_offset),
        });
      }
    }
  }
  items.sort((a, b) => compareDomains(a.domain, b.domain));
  return items;
}

function applyReadCutPatch(patch: ViewSourcesPatch, base: ViewSources): ViewSources {
  if (patch.type === 'replace') return patch.value;
  const next: ViewSources = { ...base };
  if (patch.through != null) next.through = patch.through;
  if (patch.canonical_foreground != null) {
    next.canonical_foreground = applyOptionPatch(patch.canonical_foreground);
  }
  if (patch.live != null) next.live = applyOptionPatch(patch.live);
  if (patch.source_cut != null) next.source_cut = applyOptionPatch(patch.source_cut);
  const revRemove = patch.domain_revisions_remove;
  const revUpsert = patch.domain_revisions_upsert;
  if (revRemove?.length || (revUpsert && Object.keys(revUpsert).length)) {
    const map = { ...base.domain_revisions };
    if (revRemove) for (const key of revRemove) delete map[key];
    if (revUpsert) for (const [key, value] of Object.entries(revUpsert)) map[key] = value;
    next.domain_revisions = map;
  }
  const cutRemove = patch.collection_cuts_remove;
  const cutUpsert = patch.collection_cuts_upsert;
  if (cutRemove?.length || (cutUpsert && Object.keys(cutUpsert).length)) {
    const map = { ...base.collection_cuts };
    if (cutRemove) for (const key of cutRemove) delete map[key];
    if (cutUpsert) for (const [key, value] of Object.entries(cutUpsert)) map[key] = value;
    next.collection_cuts = map;
  }
  return next;
}

function canonicalEntryIndex(binding: ContentBinding): number | undefined {
  if (binding.path[0] !== 'entries') return undefined;
  const raw = binding.path[1];
  if (raw === undefined || !/^(0|[1-9][0-9]*)$/.test(raw)) return undefined;
  const parsed = Number(raw);
  if (!Number.isSafeInteger(parsed) || String(parsed) !== raw) return undefined;
  return parsed;
}

function rebaseTranscriptContent(base: ContentBinding[], drop: number, context: string): ContentBinding[] {
  assertNonNegativeSafeInt(drop, `transcript.content ${context} drop`);
  const rebased: ContentBinding[] = [];
  for (const binding of base) {
    const index = canonicalEntryIndex(binding);
    if (index === undefined) {
      throw new Error(`transcript.content contains non-entry binding during ${context}`);
    }
    if (index < drop) continue;
    const path = binding.path.slice();
    path[1] = String(index - drop);
    rebased.push({ ...binding, path });
  }
  return rebased;
}

function deriveTranscriptContentFromDescriptors(
  entries: ViewTranscriptEntry[],
  descriptors: ViewMessageDescriptor[],
  startEntryIndex: number,
): ContentBinding[] {
  assertNonNegativeSafeInt(startEntryIndex, 'ShiftFromDescriptors start');
  const derived: ContentBinding[] = [];
  for (let entryIndex = startEntryIndex; entryIndex < entries.length; entryIndex++) {
    const entry = entries[entryIndex]!;
    const descriptor = descriptors.find(
      candidate => candidate.transcript_cursor != null && candidate.transcript_cursor === entry.cursor,
    );
    if (!descriptor) continue;
    for (const binding of descriptor.content ?? []) {
      if (!binding.path.length) {
        throw new Error('descriptor content missing path during ShiftFromDescriptors');
      }
      const path = ['entries', String(entryIndex), 'item', 'message', ...binding.path.slice(1)];
      derived.push({
        ...(binding.source_path !== undefined ? { source_path: binding.source_path } : {}),
        path,
        content_ref: binding.content_ref,
        deferred: binding.deferred,
      });
    }
  }
  return derived;
}

function applyDescriptorsPatch(
  patch: DescriptorsPatch,
  base: ViewMessageDescriptor[],
): ViewMessageDescriptor[] {
  if (patch.type === 'replace') return patch.items;
  assertDropBound(patch.drop, base.length, 'message_descriptors');
  const append = patch.append;
  if (patch.drop === 0 && !append?.length) return base;
  const kept = patch.drop === 0 ? base.slice() : base.slice(patch.drop);
  return append?.length ? kept.concat(append) : kept;
}

function applyTranscriptEntriesPatch(
  patch: TranscriptEntriesPatch,
  base: ViewTranscriptEntry[],
): ViewTranscriptEntry[] {
  if (patch.type === 'replace') return patch.items;
  assertDropBound(patch.drop, base.length, 'transcript.entries');
  const append = patch.append;
  if (patch.drop === 0 && !append?.length) return base;
  const kept = patch.drop === 0 ? base.slice() : base.slice(patch.drop);
  return append?.length ? kept.concat(append) : kept;
}

function applyTranscriptContentPatch(
  patch: TranscriptContentPatch,
  base: ContentBinding[],
  entries: ViewTranscriptEntry[],
  descriptors: ViewMessageDescriptor[],
): ContentBinding[] {
  if (patch.type === 'replace') return patch.items;
  if (patch.type === 'shift_rebase') {
    const rebased = rebaseTranscriptContent(base, patch.drop, 'ShiftRebase');
    return patch.append?.length ? rebased.concat(patch.append) : rebased;
  }
  const rebased = rebaseTranscriptContent(base, patch.drop, 'ShiftFromDescriptors');
  const derived = deriveTranscriptContentFromDescriptors(entries, descriptors, patch.start);
  return derived.length ? rebased.concat(derived) : rebased;
}

function trailingTranscriptMessages(
  entries: ViewTranscriptEntry[],
  take: number,
): ViewSnapshot['messages'] {
  const messages: ViewSnapshot['messages'] = [];
  if (take === 0) return messages;
  for (let i = entries.length - 1; i >= 0 && messages.length < take; i--) {
    const item = entries[i]!.item;
    if (item.type === 'message') messages.push(item.message);
  }
  messages.reverse();
  return messages;
}

function applyMessagesPatch(
  patch: MessagesPatch,
  base: ViewSnapshot['messages'],
  entries: ViewTranscriptEntry[],
): ViewSnapshot['messages'] {
  if (patch.type === 'replace') return patch.items;
  assertDropBound(patch.drop, base.length, 'messages');
  if (patch.type === 'shift') {
    const append = patch.append;
    if (patch.drop === 0 && !append?.length) return base;
    const kept = patch.drop === 0 ? base.slice() : base.slice(patch.drop);
    return append?.length ? kept.concat(append) : kept;
  }
  assertNonNegativeSafeInt(patch.take, 'messages shift_from_transcript take');
  const derived = trailingTranscriptMessages(entries, patch.take);
  if (derived.length !== patch.take) {
    throw new Error(`transcript contains only ${derived.length} messages, expected ${patch.take}`);
  }
  const kept = patch.drop === 0 ? base.slice() : base.slice(patch.drop);
  return derived.length ? kept.concat(derived) : kept;
}

function applyInFlightPatch(
  patch: InFlightPatch,
  base: NonNullable<ViewSnapshot['attempt']>['in_flight'],
): NonNullable<ViewSnapshot['attempt']>['in_flight'] {
  if (patch.type === 'replace') return patch.value ?? null;
  if (!base) throw new Error('in_flight patch applied to absent in_flight message');
  const next = { ...base };
  if (patch.request_id != null) next.request_id = applyOptionPatch(patch.request_id);
  if (patch.message_id != null) next.message_id = patch.message_id;
  if (patch.blocks != null) {
    if (patch.blocks.type === 'replace') {
      next.blocks = patch.blocks.items;
    } else {
      const baseBlocks = base.blocks ?? [];
      assertNonNegativeSafeInt(patch.blocks.keep, 'in_flight blocks keep');
      if (patch.blocks.keep > baseBlocks.length) {
        throw new Error('in_flight blocks keep exceeds base length');
      }
      const nextBlocks: InFlightBlock[] = baseBlocks.slice(0, patch.blocks.keep);
      for (const update of patch.blocks.updates ?? []) {
        assertNonNegativeSafeInt(update.index, 'in_flight block update index');
        if (update.index >= nextBlocks.length) {
          throw new Error('in_flight block update index out of bounds');
        }
        const target = nextBlocks[update.index]!;
        const bp = update.patch;
        if (bp.type === 'replace') {
          nextBlocks[update.index] = bp.block;
        } else if (bp.type === 'text_append') {
          if (
            (target.type !== 'text' && target.type !== 'reasoning' && target.type !== 'refusal')
            || target.block_index !== bp.block_index
          ) {
            throw new Error('in_flight text_append block kind or index mismatch');
          }
          nextBlocks[update.index] = { ...target, text: target.text + bp.append };
        } else if (bp.type === 'arguments_append') {
          if (target.type !== 'tool_call' || target.block_index !== bp.block_index) {
            throw new Error('in_flight arguments_append block kind or index mismatch');
          }
          nextBlocks[update.index] = { ...target, arguments: target.arguments + bp.append };
        } else {
          throw new Error('Unknown in_flight block patch type');
        }
      }
      if (patch.blocks.append?.length) nextBlocks.push(...patch.blocks.append);
      next.blocks = nextBlocks;
    }
  }
  return next;
}

function applyAttemptPatch(
  patch: AttemptPatch,
  base: ViewSnapshot['attempt'],
): ViewSnapshot['attempt'] {
  if (patch.type === 'replace') return patch.value ?? null;
  if (!base) throw new Error('attempt patch applied to absent attempt');
  const next = { ...base };
  if (patch.attempt_id != null) next.attempt_id = applyOptionPatch(patch.attempt_id);
  if (patch.attempt_id_source != null) {
    next.attempt_id_source = applyOptionPatch(patch.attempt_id_source);
  }
  if (patch.phase != null) next.phase = patch.phase;
  if (patch.turn != null) next.turn = patch.turn;
  if (patch.last_usage != null) next.last_usage = applyOptionPatch(patch.last_usage);
  if (patch.in_flight != null) next.in_flight = applyInFlightPatch(patch.in_flight, base.in_flight);
  if (patch.foreground != null) next.foreground = patch.foreground;
  if (patch.model != null) next.model = applyOptionPatch(patch.model);
  if (patch.execution_settings != null) {
    next.execution_settings = applyOptionPatch(patch.execution_settings);
  }
  return next;
}

function applySnapshotPatch(
  patch: ViewSnapshotPatch,
  base: ViewSnapshot,
  nextReadCut: ViewSources,
): ViewSnapshot {
  const next: ViewSnapshot = { ...base };
  if (patch.settings_evidence != null) next.settings_evidence = patch.settings_evidence;
  if (patch.effective_plugins != null) {
    next.effective_plugins = applyOptionPatch(patch.effective_plugins);
  }
  if (patch.workflows != null) next.workflows = patch.workflows;
  if (patch.conversation_id != null) next.conversation_id = patch.conversation_id;
  if (patch.shutting_down != null) next.shutting_down = patch.shutting_down;
  if (patch.effective_approval_mode != null) {
    next.effective_approval_mode = patch.effective_approval_mode;
  }
  if (patch.durability_failure != null) {
    next.durability_failure = applyOptionPatch(patch.durability_failure);
  }
  // Apply descriptors and transcript.entries before messages and transcript.content
  // so shift_from_transcript and shift_from_descriptors observe the updated arrays.
  if (patch.message_descriptors != null) {
    next.message_descriptors = applyDescriptorsPatch(
      patch.message_descriptors,
      base.message_descriptors,
    );
  }
  if (patch.transcript != null) {
    const tp = patch.transcript;
    const transcript = { ...base.transcript };
    if (tp.model_recovery != null) transcript.model_recovery = applyOptionPatch(tp.model_recovery);
    if (tp.source_cut != null) {
      transcript.source_cut = tp.source_cut.type === 'same_as_read_cut'
        ? (nextReadCut.source_cut ?? null)
        : (tp.source_cut.value ?? null);
    }
    if (tp.collections != null) {
      transcript.collections = applyCollectionsPatch(tp.collections, base.transcript.collections ?? []);
    }
    if (tp.deferred_entries != null) transcript.deferred_entries = tp.deferred_entries;
    if (tp.inherited_through != null) {
      transcript.inherited_through = applyOptionPatch(tp.inherited_through);
    }
    if (tp.statistics != null) transcript.statistics = applyOptionPatch(tp.statistics);
    if (tp.entries != null) {
      transcript.entries = applyTranscriptEntriesPatch(tp.entries, base.transcript.entries ?? []);
    }
    if (tp.next_cursor != null) transcript.next_cursor = applyOptionPatch(tp.next_cursor);
    if (tp.content != null) {
      transcript.content = applyTranscriptContentPatch(
        tp.content,
        base.transcript.content ?? [],
        transcript.entries ?? [],
        next.message_descriptors,
      );
    }
    next.transcript = transcript;
  }
  if (patch.messages != null) {
    next.messages = applyMessagesPatch(patch.messages, base.messages, next.transcript.entries ?? []);
  }
  if (patch.trace != null) {
    const tp = patch.trace;
    const trace = { ...base.trace };
    if (tp.read_cut != null) trace.read_cut = applyOptionPatch(tp.read_cut);
    if (tp.records != null) trace.records = tp.records;
    if (tp.updates != null) trace.updates = tp.updates;
    if (tp.next_cursor != null) trace.next_cursor = applyOptionPatch(tp.next_cursor);
    next.trace = trace;
  }
  if (patch.trace_updates != null) next.trace_updates = patch.trace_updates;
  if (patch.attempt != null) next.attempt = applyAttemptPatch(patch.attempt, base.attempt);
  if (patch.inbound != null) next.inbound = patch.inbound;
  if (patch.pending_interactions != null) next.pending_interactions = patch.pending_interactions;
  if (patch.jobs != null) next.jobs = patch.jobs;
  if (patch.agents != null) next.agents = patch.agents;
  if (patch.statuses != null) next.statuses = patch.statuses;
  if (patch.context != null) next.context = patch.context;
  if (patch.capabilities != null) next.capabilities = patch.capabilities;
  if (patch.resources != null) next.resources = patch.resources;
  if (patch.model != null) next.model = applyOptionPatch(patch.model);
  if (patch.model_status != null) next.model_status = applyOptionPatch(patch.model_status);
  if (patch.todos != null) next.todos = applyOptionPatch(patch.todos);
  if (patch.goal != null) next.goal = applyOptionPatch(patch.goal);
  return next;
}

/**
 * Applies a lossless `ViewDelta` onto `current`, preserving reference identity
 * (`===`) for every unchanged domain object and array.
 */
export function applyViewDelta(current: ViewCheckpoint, delta: ViewDelta): ViewCheckpoint {
  if (delta.base_cursor !== current.cursor) {
    throw new Error(`delta base cursor mismatch: expected ${delta.base_cursor}, got ${current.cursor}`);
  }
  const baseVersion = checkpointCursor(current.cursor);
  const nextVersion = checkpointCursor(delta.cursor);
  if (nextVersion <= baseVersion) {
    throw new Error(`delta cursor ${delta.cursor} does not advance past ${current.cursor}`);
  }
  const nextReadCut = delta.read_cut != null
    ? applyReadCutPatch(delta.read_cut, current.read_cut)
    : current.read_cut;
  const nextCollections = delta.collections != null
    ? applyCollectionsPatch(delta.collections, current.collections)
    : current.collections;
  const nextContent = delta.content != null ? delta.content : current.content;
  const nextSnapshot = delta.snapshot != null
    ? applySnapshotPatch(delta.snapshot, current.snapshot, nextReadCut)
    : current.snapshot;
  return {
    ...current,
    cursor: delta.cursor,
    read_cut: nextReadCut,
    collections: nextCollections,
    content: nextContent,
    snapshot: nextSnapshot,
  };
}

export function validateRootCheckpoint(target: AttachmentTarget, view: ViewCheckpoint, applied?: string) {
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

  deliver(registration: string, view: ViewCheckpoint, install: (view: ViewCheckpoint) => void) {
    if (!this.follows(registration) || checkpointCursor(view.cursor) <= BigInt(this.applied)) return;
    validateRootCheckpoint(this.target, view);
    install(view);
    this.applied = view.cursor;
  }

  deliverDelta(
    registration: string,
    delta: ViewDelta,
    current: ViewCheckpoint | undefined,
    install: (view: ViewCheckpoint) => void,
    onGap: () => void,
  ): void {
    if (!this.follows(registration)) return;
    let nextCursor: bigint;
    try {
      nextCursor = checkpointCursor(delta.cursor);
    } catch {
      this.markUnavailable();
      onGap();
      return;
    }
    if (nextCursor <= BigInt(this.applied)) return;
    if (!current || delta.base_cursor !== this.applied) {
      this.markUnavailable();
      onGap();
      return;
    }
    try {
      const next = applyViewDelta(current, delta);
      validateRootCheckpoint(this.target, next, this.applied);
      install(next);
      this.applied = delta.cursor;
    } catch {
      this.markUnavailable();
      onGap();
    }
  }

  markUnavailable() { this.phase = 'unavailable'; }
  retire() { this.phase = 'retired'; }
}
