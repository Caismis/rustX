import {traceAttemptKey,traceStepKey,traceOccurrenceKey,sameTraceStep} from '../../../../protocol/app-server/trace-identity';
import {canonicalLocatorKey} from '../../../../protocol/app-server/content-identity';
import { traceStateLabel } from '../../bindings/status-labels';
import type { Translate } from '../../locale/translation';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from pinned Harness ui-trajectory/layout.ts; see PROVENANCE.md. */
import type { AttemptId, CompactionMode, TraceContextKind, TraceContextPresentation, TraceRecord } from '../../../../protocol/app-server/v89';
import type { WorkflowNodes, WorkflowTraceNode } from './workflow';

/** The Harness detail tab identities. Labels follow the locale; ids never do. */
export type TrajectoryFacet = 'overview' | 'rendered' | 'raw' | 'source' | 'input' | 'output' | 'schema' | 'timing' | 'options' | 'usage' | 'system-prompt' | 'tools' | 'diff' | 'request-input';
export interface TrajectorySelection {
  display_key: string;
  owner_record_id: string;
  facet: TrajectoryFacet;
  cell_type?: 'SystemPromptCell' | 'ContextRow';
  context_message_id?: string;
  workflow_node?: Pick<WorkflowTraceNode, 'id' | 'instance'>;
}
interface Origin extends TrajectorySelection {
  record: TraceRecord;
  label: string;
  preview: string;
}
/** A loaded anchor controls placement, never detail ownership. Headers never
 * own a detail read; an exact loaded native structural record is exposed only
 * as its own bounded summary evidence, never borrowed from a member. */
interface Structure {
  display_key: string;
  ownerKey: string;
  attempt_id?: string;
  anchor_record_id: string;
  record_ids: string[];
  native_record?: TraceRecord;
  label: string;
  preview: string;
}
export type StructuralDisplayItem =
  | (Structure & { type: 'GroupHeader'; kind: 'message' | 'step'; step_id?: string; stepKey?: string })
  | (Structure & { type: 'TurnHeader'; ordinal: number });
/** Only this closed union owns inspectable native records. */
export type InspectableDisplayItem =
  | (Origin & { type: 'RecordRow' })
  | (Origin & { type: 'WorkflowNode'; parent_record_id: string; workflowNode: WorkflowTraceNode; workflowSource: WorkflowNodes })
  | (Origin & { type: 'SystemPromptCell'; anchor?: TraceRecord })
  | (Origin & { type: 'ContextRow'; context: TraceContextPresentation })
  | (Origin & { type: 'RequestBoundary' });
/** As in Harness, Turns and Steps are context for records, never selections. */
export type TurnStructure = Extract<StructuralDisplayItem, { type: 'TurnHeader' }>;
/** The folded Tool calls of one Assistant record: a toggle, not a record. */
export interface CallsSummaryItem { type: 'CallsSummary'; display_key: string; owner_record_id: string; summary: string }
export type TrajectoryDisplayItem = InspectableDisplayItem | StructuralDisplayItem | CallsSummaryItem | { type: 'HistoryBoundary'; display_key: string; cursor: string };
export function isInspectable(item: TrajectoryDisplayItem): item is InspectableDisplayItem {
  return item.type !== 'HistoryBoundary' && item.type !== 'GroupHeader' && item.type !== 'TurnHeader' && item.type !== 'CallsSummary';
}
/** Causal ownership of a compaction record. Only a Turn attempt in location grants
 * Parent-Child ownership; operation status attribution is a Span Link, never a Turn. */
export type CompactionOwnership =
  | { kind: 'between-turns' }
  | { kind: 'turn'; attemptKey: string }
  | { kind: 'linked'; triggering?: AttemptId; waiting?: AttemptId };
/** Read ownership from a compaction record's own facts. Manual compactions run
 * outside any Turn; proactive ones link to the Attempt that triggered them and,
 * only while a foreground Turn is blocked on them, to that waiting Attempt: the
 * runtime clears `waiting_attempt_id` on settlement, so it is never history. */
export function compactionOwnership(record: TraceRecord): CompactionOwnership {
  const mode = record.compaction?.mode;
  if (mode === 'proactive') {
    const status = record.compaction?.status;
    return {
      kind: 'linked',
      ...(status?.triggering_attempt_id ? { triggering: status.triggering_attempt_id } : {}),
      ...(status?.phase === 'foreground_waiting' && status.waiting_attempt_id ? { waiting: status.waiting_attempt_id } : {}),
    };
  }
  if (mode === 'manual') return { kind: 'between-turns' };
  const attemptKey = traceAttemptKey(record.location);
  return attemptKey == null ? { kind: 'between-turns' } : { kind: 'turn', attemptKey };
}
/** Trigger-mode label key per admission mode. */
export const COMPACTION_MODE_KEY = {
  manual: 'trajectory:compaction.mode.manual',
  proactive: 'trajectory:compaction.mode.background',
  blocking: 'trajectory:compaction.mode.blocking',
  overflow: 'trajectory:compaction.mode.overflow',
} as const satisfies Record<CompactionMode, string>;
export function compactionModeLabel(tx: Translate, record: TraceRecord): string | undefined {
  const mode = record.compaction?.mode;
  return mode == null ? undefined : tx(COMPACTION_MODE_KEY[mode]);
}
/** Compaction checkpoints without a Turn attempt and reused conversation material
 * are between Turns. Missing execution ownership alone does not give native activities that label. */
export function isBetweenTurnsItem(item: InspectableDisplayItem): boolean {
  if (item.record.kind === 'compaction') return compactionOwnership(item.record).kind === 'between-turns';
  if (traceAttemptKey(item.record.location) != null) return false;
  return item.type === 'ContextRow' || item.type === 'RecordRow'
    && ['user', 'assistant', 'context', 'hook'].includes(item.record.kind);
}
export const displayKey = (...parts: (string | number | null | undefined)[]) => JSON.stringify(parts);
/** The only visible names of these closed domains. The native context kind and
 * the facet identity stay untranslated; only their labels follow the locale. */
export const contextKindLabel = (tx: Translate, kind: TraceContextKind) => tx(`trajectory:context.${kind}`);

function origin(record: TraceRecord, tag: string, label: string, preview = '', facet: TrajectoryFacet = 'overview', ...parts: (string | number | null | undefined)[]): Origin {
  return { record, owner_record_id: record.id, display_key: displayKey(tag, ...parts), facet, label, preview };
}

/** Project each native dimension independently. Previews and neighboring requests
 * cannot establish a relationship or erase a fact from the other dimension. */
export function systemPresentation(tx: Translate, record: TraceRecord): { label: string; facet: TrajectoryFacet } | undefined {
  if (record.kind === 'configuration') return { label: tx('trajectory:layout.system-prompt-updated'), facet: 'system-prompt' };
  const request = record.request;
  if (!request) return;
  const prompt = request.system_prompt.state;
  const tools = request.tool_catalog;
  const promptLabel = {
    initial: tx('trajectory:layout.initial-system-prompt'), changed: tx('trajectory:layout.system-prompt-updated'),
    unchanged: '', previous_unavailable: '',
  }[prompt];
  const toolsLabel = {
    initial: tx('trajectory:copy.initial-tools'), changed: tx('trajectory:layout.tools-updated'),
    unchanged: '', previous_unavailable: '',
  }[tools];
  // These compact names retain the established presentation for complete facts.
  const label = prompt === 'initial' && tools === 'initial' ? tx('trajectory:layout.initial-system-prompt')
    : prompt === 'changed' && tools === 'changed' ? tx('trajectory:layout.system-prompt-and-tools-updated')
    : [promptLabel, toolsLabel].filter(Boolean).join(' · ') || (prompt === 'previous_unavailable' ? tx('trajectory:tab.system-prompt')
      : tools === 'previous_unavailable' ? tx('trajectory:tab.tools') : '');
  if (!label) return;
  const facet = prompt === 'changed' || tools === 'changed' ? 'diff' : prompt === 'initial' ? 'system-prompt'
    : tools === 'initial' || tools === 'previous_unavailable' && prompt === 'unchanged' ? 'tools' : 'system-prompt';
  return { label, facet };
}

export function isReadyCompaction(record: TraceRecord): boolean {
  return record.state === 'pending' && record.compaction?.outcome == null && record.compaction?.status?.phase === 'ready';
}

export function recordLabel(tx: Translate, record: TraceRecord): string {
  if (record.kind === 'compaction') {
    switch (record.compaction?.outcome) {
      case 'committed': return tx('trajectory:compacted');
      case 'skipped': return tx('trajectory:compaction.skipped');
      case 'superseded': return tx('trajectory:compaction.superseded');
      case 'no_effect': return tx('trajectory:compaction.no-effect');
    }
    if (isReadyCompaction(record)) return tx('trajectory:compaction.ready');
    return record.state === 'running' ? tx('trajectory:copy.compacting') : tx('trajectory:copy.compaction-value', { p0: traceStateLabel(tx, record.state) });
  }
  return tx(`trajectory:kind.${record.kind}`);
}

/** One native Step, or attempt-owned material with no Step. No proximity inference. */
export interface TrajectoryGroupModel {
  kind: 'message' | 'step';
  nativeStepId?: string;
  stepKey?: string;
  label: string;
  records: TraceRecord[];
  cells: InspectableDisplayItem[];
}
export interface TrajectoryTurnModel {
  kind: 'turn';
  ownerKey: string;
  nativeAttemptId?: string;
  displayOrdinal: number;
  records: TraceRecord[];
  groups: TrajectoryGroupModel[];
}
export type TrajectorySection = TrajectoryTurnModel | {
  kind: 'outside'; record: TraceRecord; cells: InspectableDisplayItem[];
};
export interface TrajectoryProjection {
  sections: TrajectorySection[];
}

function contextCell(tx: Translate, record: TraceRecord, context: TraceContextPresentation): InspectableDisplayItem {
  return { ...origin(record, 'context', contextKindLabel(tx, context.context_kind), context.preview?.text ?? tx('trajectory:trajectory-inspector.content-unavailable'), 'overview', record.id, canonicalLocatorKey(context.locator)), type: 'ContextRow', context, context_message_id: context.message_id ?? undefined };
}

function requestBoundary(tx: Translate, record: TraceRecord): Extract<InspectableDisplayItem, { type: 'RequestBoundary' }> {
  return { ...origin(record, 'request-boundary', tx('trajectory:copy.request'), record.request?.model ?? tx('common:activity.loading'), 'overview', record.id), type: 'RequestBoundary' };
}

function systemCell(tx: Translate, record: TraceRecord, anchor?: TraceRecord): InspectableDisplayItem[] {
  const change = systemPresentation(tx, record);
  if (!change) return [];
  const request = record.request;
  const preview = request?.system_prompt.preview?.text ?? (request ? tx(change.facet === 'tools'
    ? (request.tool_catalog === 'changed' ? 'trajectory:copy.frozen-tool-catalog-changed' : 'trajectory:copy.initial-frozen-tool-catalog')
    : 'trajectory:copy.prompt-preview-unavailable') : '');
  const key = request ? [record.id, record.id] : [record.id];
  return [{ ...origin(record, 'system', change.label, preview, change.facet, ...key), type: 'SystemPromptCell', anchor }];
}

function cellsOf(tx: Translate, record: TraceRecord, emitted: ReadonlySet<string>, anchored: ReadonlyMap<string, TraceRecord>, moved: ReadonlySet<string>): InspectableDisplayItem[] {
  if (record.kind === 'attempt' || record.kind === 'step') return [];
  if (record.context) return [contextCell(tx, record, record.context)];
  if (record.kind === 'configuration') {
    const request = anchored.get(record.id);
    return systemCell(tx, request ?? record, request ? record : undefined);
  }
  if (record.kind !== 'request' || !record.request) return [{ ...origin(record, 'record', recordLabel(tx, record), record.preview?.text ?? '', 'overview', record.id), type: 'RecordRow' }];
  const request = record.request;
  const cells = moved.has(record.id) ? [] : systemCell(tx, record);
  for (const context of request.context_additions) {
    if (!context.emitted || !emitted.has(canonicalLocatorKey(context.locator))) cells.push(contextCell(tx, record, context));
  }
  cells.push(requestBoundary(tx, record));
  return cells;
}

function changesInstructions(record: TraceRecord): boolean {
  return record.kind === 'configuration' && !!record.configuration_instructions && !!record.configuration?.domains.includes('instructions');
}

/** Exactly one finite, native-owned Turn projection for ledger and overview.
 * Durable input order orders Turns and Steps, but never establishes ownership.
 * Interleaved records with the same exact location join the same group. Unscoped
 * records remain standalone sections, never members of a nearby Turn. */
export function projectTrajectory(tx: Translate, records: readonly TraceRecord[]): TrajectoryProjection {
  const sections: TrajectorySection[] = [];
  const turns = new Map<string, TrajectoryTurnModel>();
  const groups = new Map<string, TrajectoryGroupModel>();
  const emitted = new Set<string>();
  const anchored = new Map<string, TraceRecord>();
  const moved = new Set<string>();
  let instructionChange: string | undefined;
  for (const record of records) {
    if (record.kind === 'context' && record.context) emitted.add(canonicalLocatorKey(record.context.locator));
    if (changesInstructions(record)) instructionChange = record.id;
    if (record.kind !== 'request') continue;
    if (instructionChange && record.request?.system_prompt.state === 'changed') {
      anchored.set(instructionChange, record);
      moved.add(record.id);
    }
    instructionChange = undefined;
  }
  for (const record of records) {
    // Harness shows background work and Agent interactions through Tool calls
    // and delivered Context. Lifecycle audits stay out of rows, spans and Turns
    // even when the Tool or notice is on another page.
    if (record.kind === 'background' || record.kind === 'interaction' || record.kind === 'subagent' || record.kind === 'workflow' && record.originating_tool_call_id != null) continue;
    if (record.kind === 'context' && !record.context && !record.has_detail && !record.message_id && !record.preview) continue;
    if (record.kind === 'configuration' && !changesInstructions(record)) continue;
    const attempt = traceAttemptKey(record.location), step = traceStepKey(record.location);
    if (attempt == null) {
      sections.push({ kind: 'outside', record, cells: cellsOf(tx, record, emitted, anchored, moved) });
      continue;
    }
    let turn = turns.get(attempt);
    if (!turn) {
      turn = { kind: 'turn', ownerKey:attempt,nativeAttemptId:record.location.attempt_id??undefined, displayOrdinal: turns.size + 1, records: [], groups: [] };
      turns.set(attempt, turn);
      sections.push(turn);
    }
    turn.records.push(record);
    if (record.kind === 'attempt') continue;
    const key = displayKey(attempt, step);
    let group = step == null ? turn.groups.at(-1) : groups.get(key);
    if (step == null && group?.kind !== 'message') group = undefined;
    if (!group) {
      group = step == null
        ? { kind: 'message', label: tx('trajectory:group.message'), records: [], cells: [] }
        : { kind: 'step', stepKey:step,nativeStepId:record.location.step_id??undefined, label: tx('trajectory:group.step', { n: turn.groups.filter(group => group.kind === 'step').length + 1 }), records: [], cells: [] };
      if (step != null) groups.set(key, group);
      // Keep rows in native order within each Attempt and Step.
      turn.groups.push(group);
    }
    group.records.push(record);
    group.cells.push(...cellsOf(tx, record, emitted, anchored, moved));
  }
  return { sections };
}

/** Flatten only the shared projection, never reconstruct ownership in a renderer. */
export function trajectoryItems(tx: Translate, projection: TrajectoryProjection, cursor?: string | null): TrajectoryDisplayItem[] {
  const items: TrajectoryDisplayItem[] = [];
  if (cursor) items.push({ type: 'HistoryBoundary', display_key: displayKey('history-boundary', cursor), cursor });
  for (const section of projection.sections) {
    if (section.kind === 'outside') { items.push(...section.cells); continue; }
    const attempt = section.ownerKey;
    const native = section.records.find(record => record.kind === 'attempt');
    items.push({ type: 'TurnHeader', display_key: displayKey('turn', attempt), ownerKey:attempt,attempt_id:section.nativeAttemptId,
      anchor_record_id: section.records[0]!.id, record_ids: section.records.map(record => record.id),
      ordinal: section.displayOrdinal, label: tx('trajectory:copy.turn-value', { p0: section.displayOrdinal }), preview: '', ...(native ? { native_record: native } : {}) });
    for (const group of section.groups) {
      const native = group.records.find(record => record.kind === 'step');
      items.push({ type: 'GroupHeader', kind: group.kind, display_key: displayKey('group', attempt, group.stepKey ?? group.records[0]!.id), ownerKey:attempt,attempt_id:section.nativeAttemptId,
        stepKey:group.stepKey,...(group.nativeStepId === undefined ? {} : { step_id: group.nativeStepId }),
        anchor_record_id: group.records[0]!.id, record_ids: group.records.map(record => record.id),
        label: group.label, preview: '', ...(native ? { native_record: native } : {}) });
      items.push(...group.cells);
    }
  }
  return items;
}

/** Never correlate incomplete scope, or ambiguous proposals. Session/Conversation
 * isolation is supplied by the native Trace cache, not reconstructed from IDs. */
function callScope(record:TraceRecord,call:{occurrence?:import('../../../../protocol/app-server/v89').RuntimeClientToolOccurrence|null}):string|undefined {
 const owner=traceAttemptKey(record.location),step=traceStepKey(record.location);
 if(owner==null||step==null||!call.occurrence)return;
 return displayKey(owner,step,traceOccurrenceKey(call.occurrence));
}
export function matchingCalls(records: readonly TraceRecord[]): Map<string, TraceRecord[]> {
  const owners = new Map<string, string[]>();
  for (const record of records) {
    if (record.kind !== 'assistant') continue;
    for (const call of record.calls) {
      const scope = callScope(record, call);
      if (scope) owners.set(scope, [...(owners.get(scope) ?? []), record.id]);
    }
  }
  const matches = new Map<string, TraceRecord[]>();
  for (const record of records) {
    if (record.kind !== 'tool' || !record.tool) continue;
    const scope = callScope(record, record.tool);
    const candidates = scope ? owners.get(scope) : undefined;
    if (candidates?.length !== 1) continue;
    const owner = candidates[0]!;
    matches.set(owner, [...(matches.get(owner) ?? []), record]);
  }
  return matches;
}

/** Harness folded-calls copy: the count, then the distinct Tool names. */
export function callsSummary(tx: Translate, executions: readonly TraceRecord[]): string {
  const names = [...new Set(executions.map(record => record.tool?.name ?? record.tool?.tool_id ?? ''))].filter(Boolean);
  const count = tx(executions.length === 1 ? 'trajectory:summary.tool-calls.one' : 'trajectory:summary.tool-calls.other', { count: executions.length });
  return names.length ? `${count} · ${names.join(', ')}` : count;
}

/** Search visibility and timeline dimming share the projection's exact membership.
 * Structural labels are evidence, never identities used to reconstruct ownership. */
export function matchedRecordIds(items: readonly TrajectoryDisplayItem[], matches: ReadonlySet<string> | null): ReadonlySet<string> | null {
  if (matches === null) return null;
  const owners = new Set<string>();
  for (const item of items) {
    if (isInspectable(item) && matches.has(item.display_key)) owners.add(item.owner_record_id);
  }
  return owners;
}

/** Search bypasses Tool-call folding; ledgerRows independently bypasses Turn
 * folding for the same query. Neither projection performs a read. */
export function visibleItems(tx: Translate, items: readonly TrajectoryDisplayItem[], records: readonly TraceRecord[], calls: ReadonlySet<string>, matches: ReadonlySet<string> | null): TrajectoryDisplayItem[] {
  if (matches) {
    const owners = matchedRecordIds(items, matches)!;
    return items.filter(item => isInspectable(item) ? matches.has(item.display_key)
      : (item.type === 'TurnHeader' || item.type === 'GroupHeader') && item.record_ids.some(id => owners.has(id)));
  }
  const matching = matchingCalls(records);
  const hidden = new Set<string>();
  for (const owner of calls) for (const record of matching.get(owner) ?? []) hidden.add(record.id);
  return items.flatMap<TrajectoryDisplayItem>(item => {
    if (item.type === 'HistoryBoundary') return [item];
    // Turn folding belongs to the semantic ledger projection, where System
    // cells and the first main row remain visible with their native chrome.
    if (item.type === 'RecordRow' && hidden.has(item.owner_record_id)) return [];
    const executions = item.type === 'RecordRow' && calls.has(item.owner_record_id) ? matching.get(item.owner_record_id) ?? [] : [];
    if (item.type === 'RecordRow' && executions.length) {
      const summary: CallsSummaryItem = { type: 'CallsSummary', display_key: displayKey('collapsed-calls', item.owner_record_id), owner_record_id: item.owner_record_id, summary: callsSummary(tx, executions) };
      return [item, summary];
    }
    return [item];
  });
}

/** Base items retain owner/facet targets even when filtered. Current policy items
 * contribute their own identities only while that policy produces them. */
export function displayUniverse(base: readonly TrajectoryDisplayItem[], current: readonly TrajectoryDisplayItem[]): TrajectoryDisplayItem[] {
  return [...new Map([...base, ...current].map(item => [item.display_key, item])).values()];
}

function workflowNodeIdentity(node: Pick<WorkflowTraceNode, 'id' | 'instance'>): string {
  const { block, node: name, visit } = node.instance, { run, definition } = block;
  return JSON.stringify([node.id, run.conversation_id, run.origin.type,
    run.origin.type === 'tool' ? run.origin.attempt_id : run.origin.start_id, run.invocation,
    definition.workflow_id, definition.blocks, block.invocations, name, visit]);
}

/** Workflow visits resolve exactly; other cells may follow semantic regrouping. */
export function preferredItem(items: readonly TrajectoryDisplayItem[], owner: string, selection?: TrajectorySelection): InspectableDisplayItem | undefined {
  const candidates = items.filter((item): item is InspectableDisplayItem => isInspectable(item) && item.owner_record_id === owner);
  const exact = candidates.find(item => item.display_key === selection?.display_key);
  // Reader renewal can temporarily hide all visits. Sharing an owner with
  // another visit or the Scheduled run never authorizes a selection migration.
  if (selection?.workflow_node) return exact?.type === 'WorkflowNode'
    && workflowNodeIdentity(exact.workflowNode) === workflowNodeIdentity(selection.workflow_node) ? exact : undefined;
  return exact
    ?? candidates.find(item => item.facet === selection?.facet && item.context_message_id === selection?.context_message_id)
    ?? candidates.find(item => item.type === 'RequestBoundary' || item.type === 'RecordRow')
    ?? candidates[0];
}
export function selectionOf(item: InspectableDisplayItem): TrajectorySelection {
  return { display_key: item.display_key, owner_record_id: item.owner_record_id, facet: item.facet, ...(item.type === 'SystemPromptCell' || item.type === 'ContextRow' ? { cell_type: item.type } : {}), ...(item.context_message_id ? { context_message_id: item.context_message_id } : {}), ...(item.type === 'WorkflowNode' ? { workflow_node: { id: item.workflowNode.id, instance: item.workflowNode.instance } } : {}) };
}

/** A measurable ledger seat. Turn and Step structure is metadata on content
 * rows, never a row of its own. All relationships are resolved here, before rendering. */
export interface TrajectoryLedgerRow {
  display_key: string;
  kind: 'semantic' | 'marker' | 'structure' | 'summary' | 'history' | 'input';
  inputChange?: 'compacted' | 'updated';
  /** A middle boundary loads its own native continuation, not the oldest page. */
  historyBefore?: string;
  height: 30 | 20 | 10;
  item?: InspectableDisplayItem;
  turn?: TurnStructure;
  request?: Extract<InspectableDisplayItem, { type: 'RequestBoundary' }>;
  /** Marker seats immediately before this Request's dot, as in Harness's
   * request-boundary runs: consecutive dots step right instead of stacking. */
  requestRun?: number;
  turnStart: boolean;
  /** Presentation of unscoped history and checkpoint summaries, never execution ownership. */
  betweenTurns?: boolean;
  summary?: string;
  /** The Assistant record whose folded Tool calls a summary row expands. */
  callsOwner?: string;
  /** End the workflow's visual branch on its last loaded node, including virtual rows. */
  workflowLast?: boolean;
}

export function withHistoryGaps(rows: TrajectoryLedgerRow[], records: readonly TraceRecord[], gaps: readonly { before: string }[] = []): TrajectoryLedgerRow[] {
  if (!gaps.length) return rows;
  const positions = new Map(records.map((record, index) => [record.id, index]));
  const insertions = new Map<number, TrajectoryLedgerRow[]>();
  const boundaries = gaps.map(gap => ({ gap, boundary: positions.get(gap.before) ?? records.length }))
    .sort((left, right) => left.boundary - right.boundary);
  for (const { gap, boundary } of boundaries) {
    const successor = rows.findIndex(row => {
      const owner = row.item?.owner_record_id ?? row.callsOwner;
      return owner !== undefined && (positions.get(owner) ?? -1) >= boundary;
    });
    // Audit-only intervals, folding and search can leave no visible successor.
    // The native gap still owns a paging control at that ledger boundary.
    const index = successor < 0 ? rows.length : successor;
    insertions.set(index, [...(insertions.get(index) ?? []), {
      display_key: displayKey('history-gap', gap.before), historyBefore: gap.before, kind: 'history', height: 30, turnStart: false,
    }]);
  }
  return [...rows.flatMap((row, index) => [...(insertions.get(index) ?? []), row]), ...(insertions.get(rows.length) ?? [])];
}

/** A cumulative fact requires the whole native prefix through its selected
 * owner. Later gaps do not invalidate an earlier, already complete prefix. */
export function completeHistoryThrough(records: readonly TraceRecord[], owner: string, nextCursor: string | null | undefined, gaps: readonly { before: string }[] = []): boolean {
  if (nextCursor !== null) return false;
  const positions = new Map(records.map((record, index) => [record.id, index]));
  const selected = positions.get(owner);
  return selected !== undefined && gaps.every(gap => (positions.get(gap.before) ?? -1) > selected);
}

export function ledgerRows(tx: Translate, projection: TrajectoryProjection, items: readonly TrajectoryDisplayItem[], folded: ReadonlySet<string>, searching: boolean): TrajectoryLedgerRow[] {
  const turns = new Map<string, TurnStructure>();
  const requests = new Map<string, Extract<InspectableDisplayItem, { type: 'RequestBoundary' }>>();
  const owners = new Map<string, TraceRecord>();
  for (const item of items) {
    if (item.type === 'TurnHeader') turns.set(item.ownerKey, item);
    if (isInspectable(item)) owners.set(item.owner_record_id, item.record);
    if (item.type === 'RequestBoundary') requests.set(item.owner_record_id, item);
    else if (isInspectable(item) && item.record.request && !requests.has(item.owner_record_id)) {
      requests.set(item.owner_record_id, requestBoundary(tx, item.record));
    }
  }
  const ledgerItems = searching ? items : items.filter(item => {
    if (item.type !== 'RecordRow' || !item.record.compaction) return true;
    const { mode, status, outcome } = item.record.compaction;
    if (mode === 'manual' || outcome === 'failed' || item.record.state === 'failed' || item.record.state === 'interrupted') return true;
    if (mode === 'proactive' && !status?.waiting_attempt_id) return false;
    return item.record.state !== 'completed' || outcome !== 'committed';
  });
  const cells = ledgerItems.filter(isInspectable);
  // As in Harness, a Request's marker sits on the boundary above the first
  // output its own Step shows after the Request's own System/Context cells.
  // That row hosts the marker only; the Request keeps its own owner. Without
  // such a row (still running, or a retry follows) it keeps a marker seat.
  const hosts = new Map<string, Extract<InspectableDisplayItem, { type: 'RequestBoundary' }>>();
  const markerSeats = new Set<string>();
  for (const [owner, marker] of requests) {
    const last = cells.reduce((found, cell, index) => cell.owner_record_id === owner ? index : found, -1);
    const next = cells[last + 1];
    const output = next && !next.record.request && sameTraceStep(next.record.location,marker.record.location) ? next : undefined;
    hosts.set((output ?? marker).display_key, marker);
    if (!output) markerSeats.add(marker.display_key);
  }
  const turnOf = (record: TraceRecord | undefined) => {
    const attempt = record&&traceAttemptKey(record.location);
    return attempt == null ? undefined : turns.get(attempt);
  };
  const seats: TrajectoryLedgerRow[] = ledgerItems.flatMap<TrajectoryLedgerRow>(item => {
    if (item.type === 'HistoryBoundary') return [{ display_key: item.display_key, kind: 'history', height: 30, turnStart: false }];
    if (item.type === 'CallsSummary') return [{ display_key: item.display_key, kind: 'summary', height: 20, turn: turnOf(owners.get(item.owner_record_id)), turnStart: false, summary: item.summary, callsOwner: item.owner_record_id }];
    if (!isInspectable(item)) return [];
    const boundary: TrajectoryLedgerRow[] = [];
    if (item.type === 'RequestBoundary') {
      const request = item.record.request;
      const relation = request?.input_relation;
      const inputChange = request?.compaction_adoption ? 'compacted' : relation?.action === 'independent' && (relation.reason === 'header_changed' || relation.reason === 'input_shortened') ? 'updated' : undefined;
      if (inputChange) boundary.push({ display_key: displayKey('request-input', item.owner_record_id), kind: 'input', inputChange, height: 30, item, turn: turnOf(item.record), turnStart: false });
      if (!markerSeats.has(item.display_key)) return boundary;
    }
    return [...boundary, { display_key: item.type === 'RequestBoundary' ? displayKey('marker-seat', item.display_key) : item.display_key, kind: item.type === 'RequestBoundary' ? 'marker' : 'semantic', height: item.type === 'RequestBoundary' ? 10 : 30,
      item, betweenTurns: isBetweenTurnsItem(item), turn: turnOf(item.type === 'SystemPromptCell' ? item.anchor ?? item.record : item.record), request: hosts.get(item.display_key), turnStart: false }];
  });
  const ownerOf = (row: TrajectoryLedgerRow) => (row.item?.type === 'SystemPromptCell' ? row.item.anchor?.id : undefined) ?? row.item?.owner_record_id ?? row.callsOwner;
  const rows = seats.filter(row => row.kind === 'history');
  // Sections and groups are the native ordering authority. Visibility changes
  // a group's representation, never its position relative to another group.
  for (const section of projection.sections) {
    if (section.kind === 'outside') {
      rows.push(...seats.filter(row => ownerOf(row) === section.record.id));
      continue;
    }
    const turn = turns.get(section.ownerKey);
    if (!turn) continue;
    const owned = seats.filter(row => row.turn === turn);
    const firstRequest = section.records.some(record => record.kind === 'attempt')
      ? section.records.find(record => record.kind === 'request') : undefined;
    const atTurnStart = (row: TrajectoryLedgerRow) => row.item?.type === 'SystemPromptCell' && (row.item.record.request?.system_prompt.state === 'initial'
      || row.item.owner_record_id === firstRequest?.id && firstRequest?.request?.retry_number === 0);
    // As in Harness, a Turn folds only when it has more than one content row;
    // its System cells and first content row stay visible above the summary.
    const content = owned.filter(row => row.kind === 'semantic' && row.item?.type !== 'SystemPromptCell' && !row.betweenTurns);
    const collapsed = !searching && folded.has(turn.ownerKey) && content.length > 1;
    const main = content[0];
    // Promotion changes presentation only; the native Request/Step stays intact.
    rows.push(...owned.filter(atTurnStart));
    const body: TrajectoryLedgerRow[] = [];
    for (const group of section.groups) {
      // Group membership was already resolved from native locations. In
      // particular, wire null and omitted Step identities both belong to the
      // Attempt's message group; neither creates a synthetic Step.
      const members = new Set(group.records.map(record => record.id));
      const segment = owned.filter(row => members.has(ownerOf(row) ?? '') && !atTurnStart(row)
        && (!collapsed || row.item?.type === 'SystemPromptCell' || row.betweenTurns || row === main));
      // As in Harness, a Step has no chrome of its own: a Step with no visible
      // content has no seat, and a folded Turn counts Steps in its summary.
      body.push(...segment);
    }
    if (collapsed) {
      const steps = section.groups.filter(group => group.kind === 'step').length;
      const calls = section.records.filter(record => record.kind === 'tool').length;
      body.push({ display_key: displayKey('turn-summary', turn.ownerKey), kind: 'summary', height: 20, turn, turnStart: false,
        summary: [tx(steps === 1 ? 'trajectory:summary.steps.one' : 'trajectory:summary.steps.other', { count: steps }),
          tx(calls === 1 ? 'trajectory:summary.tool-calls.one' : 'trajectory:summary.tool-calls.other', { count: calls })].join(' · ') });
    }
    if (!body.length) body.push({ display_key: displayKey('structure-marker', turn.ownerKey), kind: 'structure', height: 20, turn, turnStart: false });
    const firstTurnRow = body.find(row => !row.betweenTurns);
    if (firstTurnRow) firstTurnRow.turnStart = true;
    // A tiny Request seat cannot carry the Turn label.
    if (firstTurnRow?.kind === 'marker') { firstTurnRow.kind = 'structure'; firstTurnRow.height = 20; }
    rows.push(...body);
  }
  let run = 0;
  for (const row of rows) {
    if (row.request) row.requestRun = run;
    run = row.request && row.kind === 'marker' ? run + 1 : 0;
  }
  return rows;
}

export function rowOwnsKey(row: TrajectoryLedgerRow, key: string): boolean {
  return row.display_key === key || row.request?.display_key === key;
}

/** Logical navigation is projected from resolved native ownership, not DOM order.
 * A Request boundary has one target, even when it owns an otherwise empty seat. */
export interface LedgerFocusTarget {
  display_key: string;
  row_key: string;
  item: InspectableDisplayItem;
}
export function ledgerFocusTargets(rows: readonly TrajectoryLedgerRow[]): LedgerFocusTarget[] {
  return rows.flatMap(row => {
    const targets: LedgerFocusTarget[] = [];
    const add = (item: InspectableDisplayItem) => targets.push({ item, display_key: item.display_key, row_key: row.display_key });
    if (row.request) add(row.request);
    if (row.item && row.item.type !== 'RequestBoundary') add(row.item);
    return targets;
  });
}
