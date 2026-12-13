import { afterEach, expect, it } from 'vitest';
import { taskCreation } from '../src/app/scheduler/creation';
import type { TaskDraft } from '../src/app/scheduler/editor';
import { nodeA, schedulerFixture } from './scheduler-fixture';
import type { Server } from './fixture';

const servers: Server[] = [];
afterEach(() => { for (const server of servers.splice(0)) server.client.dispose(); });
const scope = { session_id: 'A', node_id: nodeA };
const draft = (): TaskDraft => ({ title: 'Daily review', kind: 'prompt', content: 'Review repository changes.',
  target: 'new_once', workflowId: '', rrule: 'DTSTART;TZID=Asia/Shanghai:20281101T090000\nRRULE:FREQ=DAILY' });
async function fixture() {
  const f = schedulerFixture([]); servers.push(f.server); await f.server.connect();
  return { ...f, creation: taskCreation(f.server.client) };
}
const commands = (server: Server) => server.requests.flatMap(row => row.request.method === 'schedule/command' ? [row.request.params] : []);

it.each(['new_once', 'new', 'this_session'] as const)('leaves %s target resolution to the native scheduler', async target => {
  const { creation, server } = await fixture(), input = { ...draft(), target };
  const receipt = await creation.submit(scope, input);
  expect(commands(server)).toEqual([{ ...scope, command: { command_id: expect.any(String), mutation: {
    type: 'create', title: input.title, prompt: input.content, rrule: input.rrule, target,
  } } }]);
  expect(receipt?.target.kind).toBe(target === 'this_session' ? 'session' : target);
  expect(server.requests.some(row => ['thread/start', 'thread/resume', 'turn/start'].includes(row.request.method))).toBe(false);
  expect(server.claims()).toEqual([]);
});
it('admits a Workflow with an explicit null argument and no prompt', async () => {
  const { creation, server } = await fixture();
  await creation.submit(scope, { ...draft(), kind: 'workflow', workflowId: 'review', content: 'null' });
  expect(commands(server)[0].command.mutation).toEqual({ type: 'create', title: draft().title, rrule: draft().rrule,
    target: 'new_once', workflow_id: 'review', workflow_arguments: null });
});
it('retains an immutable operation and suppresses concurrent submits', async () => {
  const { server, creation } = await fixture(); server.held.add('schedule/command');
  const input = draft(), context = { ...scope }, pending = creation.submit(context, input);
  const request = await server.waitFor('schedule/command', 1);
  input.content = 'Changed while pending'; context.session_id = 'B'; creation.reset();
  expect(await creation.submit(scope, input)).toBeUndefined();
  expect(creation.getSnapshot()).toMatchObject({ phase: 'pending', operation: { scope, draft: draft() } });
  server.reply(request); await pending;
  expect(commands(server)).toHaveLength(1); expect(creation.getSnapshot().phase).toBe('created');
});
it('only retries a lost acknowledgement on request with the original command and scope', async () => {
  const { server, creation, rows } = await fixture(); server.held.add('schedule/command');
  const pending = creation.submit(scope, draft()), request = await server.waitFor('schedule/command', 1);
  server.commit(request); server.socket.close(); await pending;
  creation.reset(); expect(creation.getSnapshot().phase).toBe('uncertain');
  await server.connect(); server.held.delete('schedule/command');
  expect(taskCreation(server.client)).toBe(creation); expect(await creation.submit(scope, draft())).toBeUndefined();
  expect(commands(server)).toHaveLength(1); expect(await creation.retry()).toBeDefined();
  expect(commands(server)).toEqual([request.params, request.params]); expect(rows.size).toBe(1);
});
it('isolates an uncertain create from a replacement authority', async () => {
  const { server, creation } = await fixture(); server.held.add('schedule/command');
  const pending = creation.submit(scope, draft()); await server.waitFor('schedule/command', 1);
  server.socket.close(); await pending; server.authorityId = 'replacement'; await server.connect();
  expect(taskCreation(server.client).getSnapshot().phase).toBe('idle');
  expect(await creation.retry()).toBeUndefined(); expect(commands(server)).toHaveLength(1);
});
it.each(['title', 'content', 'rrule', 'target'] as const)('rejects an empty %s locally', async field => {
  const { server, creation } = await fixture();
  await creation.submit(scope, { ...draft(), [field]: field === 'target' ? undefined : '' });
  expect(creation.getSnapshot().phase).toBe('failed'); expect(commands(server)).toEqual([]);
});
