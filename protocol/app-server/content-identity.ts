import type { CanonicalContentLocator, ViewSources, ContentRef, ContentSource, EntryReadCut, ObservationReadCut } from './v108.ts';

/** Closed native identities are independent of JSON object property order. */
export function canonicalLocatorKey(locator: CanonicalContentLocator): string {
  switch (locator.type) {
    case 'by_message_id': return JSON.stringify([locator.type, locator.message_id]);
    case 'by_ledger_position': return JSON.stringify([locator.type, locator.position]);
    case 'by_workflow_delivery': return JSON.stringify([locator.type, locator.sequence]);
  }
}

/** Every content source a message, audit or live publication owns. */
export type MessageContentSource = Exclude<ContentSource, { type: 'configuration_instructions' | 'configuration_catalog' }>;

/** The message-owned source, or undefined for a configuration fact's retained content. */
export function messageSource(source: ContentSource): MessageContentSource | undefined {
  return source.type === 'configuration_instructions' || source.type === 'configuration_catalog' ? undefined : source;
}

function sourceIdentity(source: ContentSource): readonly unknown[] {
  switch (source.type) {
    case 'configuration_instructions':
    case 'configuration_catalog':
      return [source.type, source.journal_sequence];
    case 'canonical_message_block':
      return [source.type, source.component, canonicalLocatorKey(source.locator), source.block_index];
    case 'live_publication_prefix':
      return [source.type, source.component, source.stream_id, source.message_id,
        source.attempt_id, source.turn_id, source.publication_request_id, source.block_index];
  }
}

/** Logical content identity; each advancement retains its source and representation. */
export function contentSourceKey(reference: ContentRef): string {
  return JSON.stringify([reference.conversation_id, sourceIdentity(reference.source),
    reference.representation]);
}

/** Exact read evidence additionally binds the retained revision and byte frontier. */
export function contentRefKey(reference: ContentRef): string {
  return JSON.stringify([contentSourceKey(reference), reference.content_revision, reference.readable_end]);
}

export function sameContentRef(left: ContentRef, right: ContentRef): boolean {
  return contentRefKey(left) === contentRefKey(right);
}

export function entryReadCut({ read }: ObservationReadCut): EntryReadCut {
  return { conversation_id: read.conversation_id, through: read.through };
}

export function sameEntryReadCut(actual: ObservationReadCut | null | undefined, expected: ObservationReadCut): boolean {
  return actual?.read.conversation_id === expected.read.conversation_id && actual.read.through === expected.read.through;
}

/** Exact durable frontier, independent of transport object property order. */
export function observationReadCutKey(cut: ObservationReadCut): string {
  const read = cut.read;
  return JSON.stringify([read.conversation_id, read.through, read.journal, read.transcript, read.mutation_revision,
    read.ledger_through, read.surface_revision, read.transcript_total, read.pending_through, read.pending_total,
    cut.ledger_through, cut.transcript_total, cut.surface_revision, cut.inherited_through]);
}

export function traceSourceKey(cut: ViewSources): string {
  return JSON.stringify([cut.conversation_id, cut.activation_id ?? null, cut.through,
    cut.source_cut ? observationReadCutKey(cut.source_cut) : null]);
}

/** Closed read evidence normalizes optional native selectors and map ordering. */
export function viewSourcesKey(cut: ViewSources): string {
  const foreground = cut.canonical_foreground;
  return JSON.stringify([cut.conversation_id, cut.activation_id ?? null, cut.live ? [cut.live.stream_id, cut.live.revision] : null, cut.through,
    cut.source_cut ? observationReadCutKey(cut.source_cut) : null,
    foreground ? [canonicalLocatorKey(foreground.locator), foreground.total] : null,
    Object.keys(cut.domain_revisions).sort().map(key => [key, cut.domain_revisions[key]]),
    Object.keys(cut.collection_cuts).sort().map(key => {
      const collection = cut.collection_cuts[key]!;
      return [key, collection.generation, collection.total];
    })]);
}
