import { randomUUID } from 'node:crypto';
import { parseObservedValue } from '../../../protocol/app-server/domain-observation.ts';
import type { ScheduleCatalogPage, ScheduleMutation } from '../../../protocol/app-server/v101.ts';
import type { AppServerHost } from '../app-server/host.ts';
import type { AppServerSession } from '../app-server/session.ts';
import { inspect, transient, type CommandOutcome } from './outcome.ts';

const help = [
  '/schedules [list [offset] | view <id> | pause|resume|delete <id> <revision>]',
  '/schedules create {"title":"Review","rrule":"DTSTART:20300101T090000Z\\nRRULE:FREQ=DAILY","target":"this_session","prompt":"Review changes"}',
  '/schedules edit <id> <revision> {"target":"new_once"}',
  'Targets are this_session, new_once (one reserved Session) and new (a fresh Session each time).',
  'Use prompt or workflow_id with optional workflow_arguments. Editing arguments alone keeps the pin.',
].join('\n');

function decimal(value: string): boolean {
  return /^(0|[1-9]\d{0,19})$/.test(value) && BigInt(value) <= 18446744073709551615n;
}

function parsePatch(input: string) {
  const value = parseObservedValue(input);
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new Error(help);
  const keys = ['title', 'rrule', 'target', 'active', 'prompt', 'workflow_id', 'workflow_arguments'];
  if (Object.keys(value).some(key => !keys.includes(key)) || !Object.keys(value).length) throw new Error(help);
  const target = 'target' in value ? value.target : undefined;
  if (target !== undefined && target !== 'this_session' && target !== 'new_once' && target !== 'new') throw new Error(help);
  const active = 'active' in value ? value.active : undefined;
  if (active !== undefined && typeof active !== 'boolean') throw new Error(help);
  const string = (field: unknown) => {
    if (typeof field !== 'string' || !field.trim()) throw new Error(help);
    return field;
  };
  if ('prompt' in value && ('workflow_id' in value || 'workflow_arguments' in value)) throw new Error(help);
  return {
    ...('title' in value && { title: string(value.title) }),
    ...('rrule' in value && { rrule: string(value.rrule) }),
    ...(target && { target } as const),
    ...(active !== undefined && { active }),
    ...('prompt' in value && { prompt: string(value.prompt) }),
    ...('workflow_id' in value && { workflow_id: string(value.workflow_id) }),
    ...('workflow_arguments' in value && { workflow_arguments: value.workflow_arguments }),
  };
}

export function scheduleMutation(input: string): ScheduleMutation {
  if (input.startsWith('create ')) {
    const patch = parsePatch(input.slice(7));
    const { title, rrule, target } = patch;
    if (!title || !rrule || !target || patch.active !== undefined || !(patch.prompt || patch.workflow_id)) throw new Error(help);
    return { type: 'create', ...patch, title, rrule, target };
  }
  const match = /^(edit|pause|resume|delete)\s+(\S+)\s+(\d+)(?:\s+([\s\S]+))?$/.exec(input);
  if (!match) throw new Error(help);
  const [, action, id, revision, body] = match;
  if (!id || !revision || !decimal(revision) || revision === '0' || (action === 'edit') !== Boolean(body)) throw new Error(help);
  if (action === 'delete') return { type: 'edit', id, revision, action: 'delete' };
  return { type: 'edit', id, revision, action: 'update', ...(body ? parsePatch(body) : { active: action === 'resume' }) };
}

function describe(item: ScheduleCatalogPage['entries'][number]): string {
  const target = item.target.kind === 'new' ? 'new Session per occurrence' : `${item.target.kind} · ${item.target.sessionId}`;
  return [
    `${item.title} · ${item.status} · ${item.id} r${item.revision}`,
    `${target} · ${item.rrule} · ${item.timezone}`,
    `Next ${item.scheduledAtLocal ?? item.scheduledAt ?? 'none'} · updated ${item.updatedAt}`,
    item.workflow_id ? `Workflow ${item.workflow_id} · ${item.pinned_workflow_version ?? 'version unavailable'}\n${JSON.stringify(item.workflow_arguments)}` : item.prompt,
    item.lastDelivery && `Delivered ${item.lastDelivery.deliveredAt} to ${item.lastDelivery.targetSessionId}`,
    item.lastError && `Last error ${item.lastError.code} · ${item.lastError.message}`,
    item.status === 'ended' ? `/schedules edit ${item.id} ${item.revision} with a new rrule`
      : `/schedules ${item.status === 'active' ? 'pause' : 'resume'} ${item.id} ${item.revision}`,
    `/schedules delete ${item.id} ${item.revision}`,
  ].filter(Boolean).join('\n');
}

export async function schedules(host: AppServerHost, session: AppServerSession | undefined, input: string, current: () => boolean): Promise<CommandOutcome> {
  const list = /^(?:list(?:\s+(\d+))?)?$/.exec(input);
  if (input === 'help') return inspect('Schedules', help);
  if (list) {
    const offset = list[1] ?? '0';
    if (!decimal(offset)) return transient('error', help);
    const { page } = await host.client.call('schedule/catalog', { limit: 20, ...(list[1] && { after: { offset } }) }, 'schedule_catalog');
    if (!current()) return { kind: 'none' };
    return inspect('Schedules', [page.entries.map(describe).join('\n\n') || 'No schedules on this page.',
      page.next && `/schedules list ${page.next.offset}`, '/schedules help'].filter(Boolean).join('\n\n'));
  }
  if (!session) return transient('error', 'Focus a Session to view or change an individual schedule.');
  const view = /^view\s+(\S+)$/.exec(input)?.[1];
  const mutation = view ? undefined : scheduleMutation(input);
  const session_id = session.sessionId;
  const node_id = session.nodeId ?? (await host.client.call('session/read', { session_id }, 'session')).session.active_node;
  if (!current()) return { kind: 'none' };
  if (!node_id) return transient('error', 'The selected Session has no active node.');
  if (view) {
    const { schedule } = await host.client.call('schedule/get', { session_id, node_id, id: view }, 'schedule');
    if (!current()) return { kind: 'none' };
    return inspect('Schedule', schedule ? describe(schedule) : 'Schedule not found.');
  }
  if (!mutation) return transient('error', help);
  const { result } = await host.client.call('schedule/command', { session_id, node_id, command: { command_id: randomUUID(), mutation } }, 'schedule_command');
  if (!current()) return { kind: 'none' };
  switch (result.status) {
    case 'applied': return inspect('Schedule saved', describe(result.receipt));
    case 'deleted': return inspect('Schedule deleted', result.id);
    case 'conflict': return inspect('Schedule conflict', `Nothing changed. Review the current revision before editing.\n${describe(result.current)}`);
    case 'not_found': return transient('error', 'Schedule not found.');
    case 'invalid': return transient('error', result.reason);
  }
}
