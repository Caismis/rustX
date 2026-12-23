import type { Translate } from '../locale/translation';
import type { CollectionFrontier, RuntimeClientGoalSnapshot, RuntimeClientSnapshot, TodoTask, UserContentBlock, UserInputBlock } from '../../../protocol/app-server/v104';

/** `todos` is present exactly when the attached runtime composes Todo. An
 * empty list under a composed runtime is a current fact, not an absence. */
export type TodoDockState = { kind: 'absent' } | { kind: 'current'; tasks: readonly TodoTask[]; deferred?: boolean };
export function todoDock(snapshot?: RuntimeClientSnapshot, frontier?: CollectionFrontier): TodoDockState {
  if (!snapshot?.todos) return { kind: 'absent' };
  const deferred = frontier?.domain === 'todos.todos' && BigInt(frontier.total) > BigInt(frontier.loaded);
  return { kind: 'current', tasks: snapshot.todos.todos ?? [], ...(deferred ? { deferred: true } : {}) };
}

/** Activation determines whether an active Goal may continue autonomously. */
export interface GoalDockState {
  goal: RuntimeClientGoalSnapshot;
}
/** Extension absent, no Goal and terminal Complete occupy no composer space. */
export function goalDock(snapshot?: RuntimeClientSnapshot): GoalDockState | undefined {
  const view = snapshot?.goal;
  return view?.current && view.current.phase !== 'complete' ? { goal: view.current } : undefined;
}

export type InboundRow = NonNullable<RuntimeClientSnapshot['inbound']['pending']>[number];
type MailboxWindow = Pick<RuntimeClientSnapshot, 'transcript'> & Partial<Pick<RuntimeClientSnapshot, 'inbound' | 'message_descriptors'>>;

function unadopted(snapshot?: MailboxWindow, pending?: readonly InboundRow[]): readonly InboundRow[] {
  if (!snapshot || !pending?.length) return [];
  const adopted = new Set<string>();
  for (const entry of snapshot.transcript.entries ?? []) {
    if (entry.item.type === 'message' && (entry.inbound || entry.input_id)) adopted.add(entry.item.message.id);
  }
  for (const row of snapshot.message_descriptors ?? []) {
    if (row.identity && (row.inbound || row.input_id)) adopted.add(row.identity);
  }
  return pending.filter(row => !adopted.has(row.message.id));
}

export const pendingInbound = (snapshot?: MailboxWindow) => unadopted(snapshot, snapshot?.inbound?.pending);

export const queueRows = (snapshot?: MailboxWindow, more: readonly InboundRow[] = []) =>
  unadopted(snapshot, [...snapshot?.inbound?.followups ?? [], ...more]);

/** Presentation-only one-line summary of submitted content. Native inbound rows
 * carry canonical `UserContentBlock`s; an accepted submission carries the
 * `UserInputBlock`s this client authored. Both name text the same way. */
export function contentPreview(tx: Translate, content: readonly (UserContentBlock | UserInputBlock)[]): string {
  const text = content.flatMap(block => block.type === 'text' ? [block.text] : []).join(' ').replace(/\s+/g, ' ').trim();
  const other = content.length - content.filter(block => block.type === 'text' || block.type === 'runtime_archive').length;
  return [text, other ? tx(other === 1 ? 'agent:attachments.one' : 'agent:attachments.other', { n: other }) : ''].filter(Boolean).join(' · ') || tx('agent:copy.empty-content');
}
