import { messageStepKey, type StepMember, type StepPiece } from './step-groups';
import { backgroundWork } from '../../../protocol/app-server/work-evidence';
import { statusIdentity } from '../../../protocol/app-server/projection';
import { jobStateLabel } from './status-labels';
import type { Translate } from '../locale/translation';
import type { AgentStatusModuleId, AgentStatusView, RuntimeClientStatusSection, RuntimeClientProjectionHeadView, RuntimeClientTranscriptEntry } from '../../../protocol/app-server/v106';

/** Where one composed Agent Status belongs, per the runtime's own published facts.
 *
 * `FreshInbound` wins unconditionally when both opportunities exist: an exact
 * message identity is a stronger fact than a transcript position, and choosing it
 * without looking at what is loaded is what keeps a doubly-eligible composition
 * from being drawn twice — or drawn in the wrong place while its target is off-page. */
export type AgentStatusAnchor =
  | { kind: 'inbound_message'; messageId: string }
  | { kind: 'transcript_position'; cursor: string }
  | { kind: 'unplaced' };

export function agentStatusAnchor(status: AgentStatusView): AgentStatusAnchor {
  const fresh = status.opportunities.fresh_inbound;
  if (fresh) {
    if (fresh.target_message_id != null) return { kind: 'inbound_message', messageId: fresh.target_message_id };
    if (fresh.transcript_anchor != null) return { kind: 'transcript_position', cursor: fresh.transcript_anchor };
    return { kind: 'unplaced' };
  }
  const anchor = status.opportunities.post_tool_batch?.transcript_anchor;
  if (anchor != null) return { kind: 'transcript_position', cursor: anchor };
  return { kind: 'unplaced' };
}

/** One composition at its anchor, carrying the runtime's composition ordinal.
 * `order` orders annotations that resolve to one transcript position; identity
 * is always `status.status_message_id`, never this number and never an index. */
export interface AnchoredStatus { status: AgentStatusView; order: number }
export interface AgentStatusPlacement {
  byCompaction: Map<string, AnchoredStatus[]>;
  byMessageId: Map<string, AnchoredStatus[]>;
  byCursor: Map<string, AnchoredStatus[]>;
}

function restored(section: RuntimeClientStatusSection) {
  return section.type === 'temporal' && section.reasons.includes('after_compaction')
    || section.type === 'todo' && section.reason === 'restore'
    || section.type === 'background_executions' && (section.evidence.delegates.length > 0 || section.evidence.jobs.some(job => job.reasons.includes('restore')));
}

export function isRoutineStatus(status: AgentStatusView) {
  return status.sections.every(section => section.type === 'temporal' || section.type === 'code_mode'
    || section.type === 'background_executions'
      && section.evidence.delegates.every(child => !child.waiting_for)
      && section.evidence.jobs.every(job => job.reasons.length === 0)
      && section.executions.every(job => job.state === 'running' || job.state === 'starting'));
}

/** Groups the authoritative bounded window by single anchor, in composition order.
 *
 * Repeated observation of one `status_message_id` collapses to the first: a
 * composition is one fact however many times a snapshot or a folded event
 * restates it, and a render key alone would not prevent a second annotation.
 * An unplaced composition enters no bucket, so it is never drawn in ordinary
 * transcript UI; the runtime still owns it. */
export function agentStatusPlacement(
  statuses?: readonly AgentStatusView[],
  compactionsInActivationOrder: readonly { head: Pick<RuntimeClientProjectionHeadView, 'activation_id' | 'transcript_anchor'> }[] = [],
  entries: readonly RuntimeClientTranscriptEntry[] = [],
): AgentStatusPlacement {
  const placement: AgentStatusPlacement = { byCompaction: new Map(), byMessageId: new Map(), byCursor: new Map() };
  const seen = new Set<string>();
  let order = 0;
  for (const status of statuses ?? []) {
    const identity = statusIdentity(status);
    if (seen.has(identity)) continue;
    seen.add(identity);
    const anchor = agentStatusAnchor(status);
    const anchored = { status, order: order++ };
    if (compactionsInActivationOrder.length && status.sections.some(restored)) {
      const cursor = anchor.kind === 'transcript_position' ? anchor.cursor
        : anchor.kind === 'inbound_message' ? entries.find(({ item }) => item.type === 'message' && item.message.id === anchor.messageId)?.cursor : undefined;
      const checkpoint = cursor == null ? undefined : compactionsInActivationOrder.filter(({ head }) => BigInt(head.transcript_anchor) <= BigInt(cursor)).at(-1);
      if (checkpoint) {
        append(placement.byCompaction, checkpoint.head.activation_id, anchored);
        continue;
      }
    }
    if (anchor.kind === 'inbound_message') append(placement.byMessageId, anchor.messageId, anchored);
    else if (anchor.kind === 'transcript_position') append(placement.byCursor, anchor.cursor, anchored);
  }
  return placement;
}

function append<K, T>(index: Map<K, T[]>, key: K, anchored: T) {
  const bucket = index.get(key);
  if (bucket) bucket.push(anchored); else index.set(key, [anchored]);
}

/** The compositions drawn after one transcript entry, in runtime composition order.
 * A message-anchored and a position-anchored composition can resolve to the same
 * entry; both orders come from one window, so they interleave correctly. */
export function statusesAt(placement: AgentStatusPlacement, entry: { messageId?: string; cursor: string }): AgentStatusView[] {
  const attached = (entry.messageId != null ? placement.byMessageId.get(entry.messageId) : undefined) ?? [];
  const standalone = placement.byCursor.get(entry.cursor) ?? [];
  if (!attached.length && !standalone.length) return [];
  return [...attached, ...standalone].sort((a, b) => a.order - b.order).map(anchored => anchored.status);
}

/** Place routine input before the first step of its own attempt.
 * A tool observation belongs after the member at its exact transcript cursor. */
export function stepInjections(entries: readonly RuntimeClientTranscriptEntry[], placement: AgentStatusPlacement, steps: ReadonlyMap<string, StepPiece[]>) {
  const before = new Map<StepMember, AgentStatusView[]>();
  const after = new Map<StepMember, AgentStatusView[]>();
  const grouped = new Set<AgentStatusView>();
  const pending = new Map<string, AgentStatusView[]>();
  const lastMember = new Map<string, StepMember>();
  const byBlock = new Map<string, StepMember>();
  // Tool results have a cursor but render inside their originating call.
  // Index that occurrence even when the group starts in an earlier message.
  if (placement.byCursor.size) for (const pieces of steps.values()) {
    for (const piece of pieces) {
      if (piece.kind !== 'group') continue;
      for (const member of piece.group.members) {
        if (member.entry) lastMember.set(member.entry.cursor, member);
        const message = 'head' in member ? member.head.message
          : member.entry.item.type === 'message' ? member.entry.item.message : undefined;
        if (message?.role !== 'assistant') continue;
        for (const block of member.blocks ?? []) byBlock.set(messageStepKey(message.id, block), member);
      }
    }
  }
  for (const entry of entries) {
    const owner = entry.turn_process;
    const pieces = steps.get(entry.cursor);
    if (owner?.attempt_id && pieces?.length) {
      const first = pieces[0];
      if (first.kind === 'group') {
        for (const status of pending.get(owner.attempt_id) ?? []) {
          append(before, first.group.members[0], status);
          grouped.add(status);
        }
      }
      pending.delete(owner.attempt_id);
    }
    const messageId = entry.item.type === 'message' ? entry.item.message.id : undefined;
    for (const status of statusesAt(placement, { cursor: entry.cursor, messageId })) {
      if (!isRoutineStatus(status)) continue;
      if (status.opportunities.fresh_inbound) append(pending, status.attempt_id, status);
      else {
        const result = entry.item.type === 'message' && entry.item.message.role === 'tool' ? entry.item.message.occurrence : undefined;
        const member = result ? byBlock.get(messageStepKey(result.assistant_message_id, result.block_index)) : lastMember.get(entry.cursor);
        if (!member || pieces?.at(-1)?.kind === 'reply') continue;
        const attempt = 'head' in member ? member.head.owner : member.entry.turn_process;
        if (attempt?.attempt_id !== status.attempt_id || owner && owner.attempt_id !== status.attempt_id) continue;
        append(after, member, status);
        grouped.add(status);
      }
    }
  }
  return { before, after, grouped };
}

/** Native status Context messages, by typed kind — never by text.
 * Goal observations belong to the Goal dock and trajectory diagnostics, while
 * Agent Status has its anchored annotation. Neither is an ordinary chat message.
 * It is request-scoped model history with its own annotation presentation, so it
 * must not reappear through generic Context / "Current context" chrome as a second
 * ordinary-chat representation or as purported live state. */
/** Whether `message` is a Context injection: native or extension
 * environment, a runtime Tool observation, Agent or Goal status. Harness hides
 * these rows from Chat in every work-detail mode; Agent/Goal status keep their
 * own surfaces and Trace keeps the content. A Goal continuation is not one. */
export function isContextInjection(message: { role: string; kind?: unknown }): boolean {
  if (message.role !== 'user') return false;
  const kind = message.kind;
  if (typeof kind === 'string') return kind.startsWith('context/');
  return !!kind && typeof kind === 'object' && 'context' in kind;
}

export function isRuntimeStatusContext(message: { role: string; kind?: unknown }): boolean {
  if (message.role !== 'user') return false;
  const kind = message.kind;
  if (typeof kind === 'string') return kind === 'context/goal_status' || kind === 'context/agent_status';
  return !!kind && typeof kind === 'object' && 'context' in kind
    && typeof kind.context === 'object' && kind.context !== null && ('agent_status' in kind.context || 'goal_status' in kind.context);
}

const moduleBySection: Record<RuntimeClientStatusSection['type'], AgentStatusModuleId> = {
  temporal: 'time',
  background_executions: 'background',
  todo: 'todo',
  code_mode: 'code_mode',
};

export function agentStatusModules(status: AgentStatusView) {
  type Name = AgentStatusModuleId | 'skills' | 'tools';
  const modules = new Map<Name, RuntimeClientStatusSection[]>();
  for (const section of status.sections) {
    if (section.type !== 'code_mode' || !section.changes.length) {
      append(modules, moduleBySection[section.type], section);
      continue;
    }
    const groups = new Map<Name, typeof section.changes>();
    for (const change of section.changes) {
      switch (change.kind) {
        case 'skill_reader': case 'available_skill': case 'removed_skill':
          append(groups, 'skills', change);
          break;
        case 'withdrawn_direct': case 'restored_direct': case 'pending_direct': case 'cancelled_direct':
          append(groups, 'tools', change);
          break;
        default:
          append(groups, 'code_mode', change);
      }
    }
    for (const [name, changes] of groups) append(modules, name, { ...section, changes });
  }
  return modules;
}

/** One typed section reduced to presentation values. `kind` mirrors the runtime's
 * section identity so a caller styles by section without re-deciding which it is. */
export interface AgentStatusFacet {
  kind: RuntimeClientStatusSection['type'];
  label: string;
  /** Detail lines, already bounded. Never empty. */
  values: string[];
  tasks?: ReturnType<typeof backgroundWork>['visible'];
}

const VALUE_LIMIT = 64;
const DETAIL_LIMIT = 160;

export function agentStatusFacets(tx: Translate, sections: readonly RuntimeClientStatusSection[]): AgentStatusFacet[] {
  return sections.flatMap(section => { const facet = facetOf(tx, section); return facet ? [facet] : []; });
}

function facetOf(tx: Translate, section: RuntimeClientStatusSection): AgentStatusFacet | undefined {
  if (section.type === 'temporal') {
    const time = formatStatusTime(tx, section.current_time, section.timezone ?? undefined);
    return { kind: 'temporal', label: tx('agent:agent-status.time'), values: [time, ...section.reasons.map(reason => tx(`agent:agent-status.${reason}`))] };
  }
  if (section.type === 'background_executions') {
    const { total, visible, hidden } = backgroundWork(section, Infinity);
    if (!total) return undefined;
    const values = visible.map(row => {
      if (row.kind === 'child') {
        return [tx('agent:agent-status.child', { id: row.id }), tx(`agent:agent-status.${row.state}`), clip(row.name, DETAIL_LIMIT)].join(' · ');
      }
      const parts = [row.name, jobStateLabel(tx, row.state)];
      if (row.id) parts.unshift(`#${row.id}`);
      for (const detail of row.details) {
        parts.push(tx(`agent:agent-status.${detail.kind}`, 'minutes' in detail ? { n: detail.minutes } : {}));
      }
      return parts.join(' · ');
    });
    if (hidden > 0) values.push(tx('agent:copy.and-value-more', { p0: hidden }));
    return { kind: 'background_executions', label: tx('agent:agent-status.background'), tasks: visible, values };
  }
  if (section.type !== 'todo') return undefined;
  const values = [tx(`agent:agent-status.todo-${section.reason}`)];
  if (section.current) values.push(clip(section.current.content, DETAIL_LIMIT));
  const counts = [tx('agent:copy.value-active', { p0: section.active_count })];
  if (section.completed_count > 0) counts.push(tx('agent:copy.value-completed', { p0: section.completed_count }));
  values.push(counts.join(' · '));
  return { kind: 'todo', label: tx('agent:agent-status.todo'), values };
}

/** The sampled runtime clock, in the timezone the runtime configured. Both the
 * instant and the zone are runtime-published, so one composition reads the same
 * on every machine; an unparseable instant is shown verbatim rather than guessed. */
export function formatStatusTime(tx: Translate, currentTime: string, timezone?: string): string {
  const instant = new Date(currentTime);
  if (Number.isNaN(instant.getTime())) return clip(currentTime, VALUE_LIMIT);
  return zonedParts(tx, instant, timezone ?? 'UTC') ?? zonedParts(tx, instant, 'UTC') ?? instant.toISOString();
}

function zonedParts(tx: Translate, instant: Date, zone: string): string | undefined {
  let parts;
  try { parts = new Intl.DateTimeFormat(tx.language, { timeZone: zone, hour: '2-digit', minute: '2-digit', hour12: false, timeZoneName: 'short' }).formatToParts(instant); }
  catch { return undefined; }
  const value = (type: string) => parts.find(part => part.type === type)?.value;
  const hour = value('hour'), minute = value('minute'), name = value('timeZoneName');
  if (hour === undefined || minute === undefined) return undefined;
  return name === undefined ? `${hour}:${minute}` : `${hour}:${minute} ${name}`;
}

function clip(text: string, limit: number): string {
  const flat = text.replace(/\s+/gu, ' ').trim();
  const characters = [...flat];
  return characters.length <= limit ? flat : `${characters.slice(0, Math.max(0, limit - 1)).join('')}…`;
}
