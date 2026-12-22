import { randomUuid } from '../../../../protocol/app-server/random';
import type { ScheduleCommand, ScheduleValue } from '../../../../protocol/app-server/v103';
import type { AppServerClient } from '../../client/app-server';
import { isOutcomeUncertain, RequestNotDispatched, RpcFailure } from '../../client/errors';
import { prepare, type TaskDraft } from './editor';
import { schedulerModel, type TaskScope } from './model';
import type { TaskManagerKey } from './copy';

interface Operation { scope: TaskScope; command: ScheduleCommand; draft: TaskDraft }
interface CreationState {
  phase: 'idle' | 'pending' | 'uncertain' | 'failed' | 'created';
  operation?: Operation;
  error?: TaskManagerKey;
  reason?: string;
  receipt?: ScheduleValue;
}
const identity = (client: AppServerClient) => {
  const state = client.getSnapshot();
  return JSON.stringify([state.endpoint, state.authorityId, state.authorityRevision]);
};
/** Native scheduling reserves the target. The browser never starts a Session.
 * Only an explicit retry can resubmit an uncertain command, with its original scope. */
export class TaskCreation {
  private listeners = new Set<() => void>();
  private state: CreationState = { phase: 'idle' };
  constructor(private client: AppServerClient, readonly authority = identity(client)) {}
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  getSnapshot = () => this.state;
  private publish(state: CreationState) {
    this.state = state;
    for (const listener of this.listeners) listener();
  }
  reset() {
    if (this.state.phase === 'pending' || this.state.phase === 'uncertain') return;
    this.publish({ phase: 'idle' });
  }
  async submit(scope: TaskScope, draft: TaskDraft) {
    if (this.state.phase !== 'idle' && this.state.phase !== 'failed') return;
    const result = prepare(draft);
    if ('error' in result || !draft.target) {
      this.publish({ phase: 'failed', error: 'error' in result ? result.error : 'create.error.invalid' }); return;
    }
    const command: ScheduleCommand = { command_id: randomUuid(), mutation: {
      type: 'create', ...result.patch, title: draft.title.trim(), rrule: draft.rrule, target: draft.target,
    } };
    return this.send({ scope: { ...scope }, draft: { ...draft }, command });
  }
  async retry() {
    if (this.state.phase === 'uncertain' && this.state.operation) return this.send(this.state.operation);
  }
  private async send(operation: Operation) {
    const { generation } = this.client.getSnapshot();
    const current = () => identity(this.client) === this.authority && this.client.getSnapshot().generation === generation && this.client.getSnapshot().connection === 'connected';
    if (!current()) return;
    const retry = this.state.phase === 'uncertain';
    this.publish({ phase: 'pending', operation });
    let sent = false;
    try {
      const { result } = await this.client.request({ method: 'schedule/command', params: { ...operation.scope, command: operation.command } }, 'schedule_command', () => { sent = true; }, current);
      if (result.status !== 'applied') {
        this.publish({ phase: 'failed', error: 'create.error.schedule', reason: result.status === 'invalid' ? result.reason : undefined }); return;
      }
      this.publish({ phase: 'created', receipt: result.receipt });
      if (current()) void schedulerModel(this.client).refresh();
      return result.receipt;
    } catch (cause) {
      const uncertain = isOutcomeUncertain(cause) || !(cause instanceof RpcFailure) && (retry || sent || !(cause instanceof RequestNotDispatched));
      this.publish(uncertain ? { phase: 'uncertain', operation, error: 'create.error.schedule-uncertain' } : { phase: 'failed', error: 'create.error.schedule', reason: String(cause) });
    }
  }
}
const owners = new WeakMap<AppServerClient, TaskCreation>();
export function taskCreation(client: AppServerClient) {
  let owner = owners.get(client);
  if (!owner || owner.authority !== identity(client)) {
    owner = new TaskCreation(client);
    owners.set(client, owner);
  }
  return owner;
}
