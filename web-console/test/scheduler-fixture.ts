import type { ScheduleValue, ScheduleCommandResult, SessionTarget } from '../../protocol/app-server/v101';
import { Server } from './fixture';
import { cfg3Source } from './cfg3-data';
export const nodeA = 'node_00000000-0000-7000-8000-000000000001';
export const nodeB = 'node_00000000-0000-7000-8000-000000000002';
export function task(title = 'Review repository changes', session = 'A', id = 'schedule-1'): ScheduleValue {
  return { id, revision: '9007199254740993', title, target: { kind: 'session', sessionId: session },
    prompt: 'Review the latest changes and summarize anything that needs attention.', kind: 'rrule',
    rrule: 'DTSTART;TZID=Asia/Shanghai:20281101T090000\nRRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR',
    status: 'active', scheduledAt: '2028-11-01T01:00:00Z', scheduledAtLocal: '2028-11-01T09:00:00+08:00',
    timezone: 'Asia/Shanghai', updatedAt: '2026-10-01T10:00:00Z' };
}
export function workflowFixture() {
  const value = task('Summarize the weekly review');
  delete value.prompt;
  value.workflow_id = 'review'; value.workflow_arguments = { branch: 'main' }; value.pinned_workflow_version = 'v1';
  value.lastDelivery = { occurrenceId: 'occurrence-1', targetSessionId: 'A', scheduledAt: '2026-10-24T10:00:00Z', deliveredAt: '2026-10-24T10:00:02Z' };
  return { task: value };
}
function destination(target: SessionTarget, sessionId: string, id: string): ScheduleValue['target'] {
  if (target === 'new') return { kind: 'new' };
  return target === 'this_session' ? { kind: 'session', sessionId } : { kind: 'new_once', sessionId: 'reserved-' + id };
}
export function schedulerFixture(values = [task()]) {
  const server = new Server(), rows = new Map(values.map(value => [value.id, value]));
  server.summaries.set('A', { active_node: nodeA });
  const commands = new Map<string, ScheduleCommandResult>();
  const capabilities = { inputModalities: ['text' as const], outputModalities: ['text' as const], jsonSchemaOutput: false };
  server.workspaceHost.resolveWorkspace = async id => ({ cwd: id === 'workspace-b' ? '/workspace/B' : '/workspace' });
  server.workspaceHost.configureWorkspace = async id => ({ kind: 'read', projection: { ...cfg3Source(), target: { kind: 'workspace', directory: id === 'workspace-b' ? '/workspace/B' : '/workspace' }, prospective_approval_mode: 'plan',
    session_models: { kind: 'available', default_model: { model: 'fixture/native' }, catalog: { models: ['fixture/native', 'fixture/second'].map(model => ({ model, protocol: 'openai_responses', contextWindow: 8192, maxOutputTokens: 1024,
      credentialSource: { type: 'environment', variable: 'KEY' }, declaredCapabilities: capabilities, effectiveCapabilities: capabilities, profiles: [{ id: 'medium' }, { id: 'high' }], defaultProfile: 'medium' })) } } } });
  server.handlers.set('schedule/catalog', request => {
    if (request.method !== 'schedule/catalog') throw Error('catalog');
    const offset = Number(request.params.after?.offset ?? 0), limit = request.params.limit;
    const entries = [...rows.values()].slice(offset, offset + limit);
    return { type: 'schedule_catalog', page: { entries, next: offset + entries.length < rows.size ? { offset: String(offset + entries.length) } : null } };
  });
  server.handlers.set('schedule/command', request => {
    if (request.method !== 'schedule/command') throw Error('command');
    const { command, session_id } = request.params, mutation = command.mutation;
    const held = commands.get(command.command_id);
    if (held) return { type: 'schedule_command', result: held };
    const row = mutation.type === 'create' ? task(mutation.title, session_id, 'created-' + command.command_id) : rows.get(mutation.id);
    let result: ScheduleCommandResult;
    if (!row) result = { status: 'not_found' };
    else if (mutation.type === 'edit' && row.revision !== mutation.revision) result = { status: 'conflict', current: row };
    else if (mutation.type === 'edit' && mutation.action === 'delete') { rows.delete(row.id); result = { status: 'deleted', id: row.id }; }
    else {
      const next = { ...row, revision: mutation.type === 'create' ? '1' : String(BigInt(row.revision) + 1n) };
      if (mutation.title != null) next.title = mutation.title;
      if (mutation.rrule != null) next.rrule = mutation.rrule;
      if (mutation.target) next.target = destination(mutation.target, session_id, command.command_id);
      if (mutation.type === 'edit' && mutation.active != null) next.status = mutation.active ? 'active' : 'paused';
      if (mutation.prompt != null) {
        next.prompt = mutation.prompt;
        delete next.workflow_id; delete next.workflow_arguments; delete next.pinned_workflow_version;
      }
      if (mutation.workflow_id != null) {
        delete next.prompt; next.workflow_id = mutation.workflow_id; next.pinned_workflow_version = 'v2';
      }
      if ('workflow_arguments' in mutation) next.workflow_arguments = mutation.workflow_arguments;
      rows.set(row.id, next); result = { status: 'applied', receipt: next };
    }
    commands.set(command.command_id, result);
    return { type: 'schedule_command', result };
  });
  return { server, rows, notify: () => server.socket.deliver({ jsonrpc: '2.0', method: 'schedule/changed', params: {} }) };
}
