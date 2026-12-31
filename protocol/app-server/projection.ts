import type { RuntimeClientSnapshot as Snapshot, ForegroundToolExecution, ContentBinding, CanonicalContentLocator, RuntimeClientCheckpoint } from './v108.ts';
import { canonicalLocatorKey } from './content-identity.ts';

const views = new WeakMap<Snapshot, {view:RuntimeClientCheckpoint; bindings?:ContentBinding[]}>();
const empty: ContentBinding[] = [];

export function checkpointSnapshot(view: RuntimeClientCheckpoint, previous?: Snapshot): Snapshot {
  const {snapshot} = view;
  const prior = previous && views.get(previous);
  const bindings = prior?.view.content === view.content && previous?.messages === snapshot.messages
    && previous?.message_descriptors === snapshot.message_descriptors
    && previous?.transcript.content === snapshot.transcript.content ? prior?.bindings : undefined;
  views.set(snapshot, {view, bindings});
  return snapshot;
}

export function contentBindings(snapshot: Snapshot): ContentBinding[] {
  const entry = views.get(snapshot);
  if (!entry) return empty;
  if (entry.bindings) return entry.bindings;
  const content = [...entry.view.content];
  for (const row of snapshot.message_descriptors ?? []) {
    if (!row.identity || !row.content?.length) continue;
    const index = snapshot.messages.findIndex(message => message.id === row.identity);
    if (index < 0) continue;
    for (const binding of row.content) {
      const path = binding.path[0] === 'display' ? binding.path.slice(1) : binding.path;
      content.push({...binding, path:['messages', String(index), ...path]});
    }
  }
  content.push(...snapshot.transcript.content ?? []);
  entry.bindings = content;
  return content;
}

export function observationCheckpoint(snapshot: Snapshot): RuntimeClientCheckpoint | undefined {
  return views.get(snapshot)?.view;
}

/** Inline identity when finite, otherwise the exact native canonical locator. */
export function statusIdentity(status: {status_message_id?:string|null;source_locator?:CanonicalContentLocator|null}):string {
  if (status.status_message_id != null) return status.status_message_id;
  if (status.source_locator != null) return `status:${canonicalLocatorKey(status.source_locator)}`;
  throw new Error('Status observation has no authoritative identity.');
}

/** Exact native canonical identity; serialized object field order is irrelevant. */
export function sameCanonicalLocator(a: CanonicalContentLocator, b: CanonicalContentLocator): boolean {
  switch (a.type) {
    case 'by_message_id': return b.type === a.type && a.message_id === b.message_id;
    case 'by_ledger_position': return b.type === a.type && a.position === b.position;
    case 'by_workflow_delivery': return b.type === a.type && a.sequence === b.sequence;
  }
}
/** Deferred optional IDs never establish a tool occurrence by themselves. */
export function sameToolOccurrence(a: Pick<ForegroundToolExecution, 'occurrence'>, b: Pick<ForegroundToolExecution, 'occurrence'>): boolean {
  return a.occurrence.block_index === b.occurrence.block_index
    && sameCanonicalLocator(a.occurrence.locator, b.occurrence.locator);
}
