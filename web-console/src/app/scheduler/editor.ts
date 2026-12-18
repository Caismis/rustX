import type { ScheduleMutation, ScheduleValue, SessionTarget } from '../../../../protocol/app-server/v101';
import { hasUnrepresentableProperty, readJson } from '../../../shared/json-numbers';
import type { TaskManagerKey } from './copy';
import { explicitRule } from './timing';

export interface TaskDraft {
  title: string;
  rrule: string;
  target?: SessionTarget;
  kind: 'prompt' | 'workflow';
  content: string;
  workflowId: string;
  repin?: boolean;
}
function saved(value: ScheduleValue, prompt = value.prompt) {
  if (value.prompt_ref && prompt == null) throw Error('Unresolved schedule prompt');
  const unsafeArguments = hasUnrepresentableProperty(value, 'workflow_arguments');
  const values: TaskDraft = {
    title: value.title, rrule: value.rrule, kind: value.workflow_id ? 'workflow' : 'prompt',
    workflowId: value.workflow_id ?? '', content: unsafeArguments ? '' : prompt ?? JSON.stringify(value.workflow_arguments === undefined ? {} : value.workflow_arguments, null, 2),
  };
  return { revision: value.revision, values, unsafeArguments };
}
type SavedDraft = ReturnType<typeof saved>;
const same = (a: TaskDraft, b: TaskDraft) => a.title === b.title && a.content === b.content && a.kind === b.kind
  && a.workflowId === b.workflowId && a.rrule === b.rrule && a.target === b.target && !!a.repin === !!b.repin;

/** Omitted fields retain the native target and pin. Even the same explicit
 * new_once or Workflow ID is meaningful, so keep those choices separate. */
export function prepare(draft: TaskDraft, original?: TaskDraft, unsafe = false):
  { error: TaskManagerKey } | { patch: { title?: string; rrule?: string; target?: SessionTarget; prompt?: string; workflow_id?: string; workflow_arguments?: unknown } } {
  const title = draft.title.trim();
  if (!title) return { error: 'content.invalid-name' };
  if (draft.rrule !== original?.rrule && !explicitRule(draft.rrule)) return { error: 'rule.invalid' };
  const patch = {
    ...(title !== original?.title ? { title } : {}),
    ...(draft.rrule !== original?.rrule ? { rrule: draft.rrule } : {}),
    ...(draft.target ? { target: draft.target } : {}),
  };
  if (draft.kind === 'prompt') {
    if (!draft.content.trim()) return { error: 'content.invalid-message' };
    return { patch: original?.kind === 'prompt' && original.content === draft.content ? patch : { ...patch, prompt: draft.content } };
  }
  const id = draft.workflowId.trim();
  if (!id) return { error: 'workflow.required' };
  const replace = draft.repin || original?.kind !== 'workflow' || id !== original.workflowId;
  if (!replace && draft.content === original?.content) return { patch };
  if (unsafe) return { error: 'content.unsafe-numbers' };
  const parsed = readJson(draft.content);
  if (!parsed.ok) return { error: parsed.reason === 'number' ? 'content.unsafe-numbers' : 'content.invalid-json' };
  return { patch: { ...patch, ...(replace ? { workflow_id: id } : {}), workflow_arguments: parsed.value } };
}

interface EditorState {
  baseline: SavedDraft; draft: TaskDraft; incoming?: SavedDraft;
  saving: boolean; error?: 'conflict' | 'uncertain' | 'invalid'; detail?: string;
}
/** Dirty intent survives a Workbench remount. A new revision never silently
 * rebases a draft or admits a second mutation. */
export class TaskEditor {
  private listeners = new Set<() => void>();
  private state: EditorState;
  private submitted?: { commandId: string; draft: TaskDraft };
  constructor(value: ScheduleValue, private release: () => void) {
    const baseline = saved(value);
    this.state = { baseline, draft: baseline.values, saving: false };
  }
  getSnapshot = () => this.state;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); this.releaseUnused(); };
  };
  private releaseUnused() {
    queueMicrotask(() => { if (!this.listeners.size && !this.state.saving && !this.dirty && !this.submitted) this.release(); });
  }
  private publish(patch: Partial<EditorState>) {
    this.state = { ...this.state, ...patch };
    for (const listener of this.listeners) listener();
    this.releaseUnused();
  }
  get dirty() { return !same(this.state.draft, this.state.baseline.values); }
  observe(value: ScheduleValue) {
    if (BigInt(value.revision) <= BigInt((this.state.incoming ?? this.state.baseline).revision)) return;
    const baseline = saved(value);
    if (!this.dirty && !this.state.saving || same(this.state.draft, baseline.values) && !baseline.unsafeArguments) {
      this.publish({ baseline, draft: baseline.values, incoming: undefined, error: undefined, detail: undefined });
    } else this.publish({ incoming: baseline });
  }
  edit(change: Partial<TaskDraft>) {
    if (!this.state.saving) this.publish({ draft: { ...this.state.draft, ...change }, error: undefined, detail: undefined });
  }
  discard = () => {
    const baseline = this.state.incoming ?? this.state.baseline;
    this.publish({ baseline, draft: baseline.values, incoming: undefined, error: undefined, detail: undefined });
  };
  rebase = () => {
    const { incoming, baseline: { values: original }, draft } = this.state;
    if (!incoming) return;
    const next = incoming.values;
    const untouched = draft.kind === original.kind && draft.workflowId === original.workflowId && draft.content === original.content && !draft.repin;
    this.publish({ baseline: incoming, draft: { ...draft,
      ...(untouched ? { kind: next.kind, workflowId: next.workflowId, content: next.content } : {}),
      title: draft.title === original.title ? next.title : draft.title,
      rrule: draft.rrule === original.rrule ? next.rrule : draft.rrule,
    }, incoming: undefined, error: undefined, detail: undefined });
  };
  beginSave(id: string): Extract<ScheduleMutation, { type: 'edit' }> | undefined {
    const { baseline, draft, saving, incoming } = this.state;
    if (saving || incoming || !this.dirty) return;
    const result = prepare(draft, baseline.values, baseline.unsafeArguments);
    if ('error' in result || !Object.keys(result.patch).length) return;
    this.publish({ saving: true, error: undefined, detail: undefined });
    return { type: 'edit', action: 'update', id, revision: baseline.revision, ...result.patch };
  }
  applied(receipt: ScheduleValue, draft: TaskDraft) {
    this.submitted = undefined;
    if (BigInt(receipt.revision) < BigInt(this.state.baseline.revision)) { this.publish({ saving: false, error: undefined }); return; }
    const baseline = saved(receipt, receipt.prompt_ref ? draft.content : receipt.prompt);
    const incoming = this.state.incoming && BigInt(this.state.incoming.revision) > BigInt(receipt.revision) ? this.state.incoming : undefined;
    this.publish({ baseline, draft: !this.dirty || same(this.state.draft, draft) ? baseline.values : this.state.draft, incoming, saving: false, error: undefined, detail: undefined });
  }
  dispatched(commandId: string) { if (this.state.saving) this.submitted = { commandId, draft: this.state.draft }; }
  recovered(receipt: ScheduleValue, commandId: string) { if (this.submitted?.commandId === commandId) this.applied(receipt, this.submitted.draft); }
  failed(error: EditorState['error'], detail?: string) { if (error !== 'uncertain') this.submitted = undefined; this.publish({ saving: false, error, detail }); }
}
