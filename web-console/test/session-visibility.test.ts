import { afterEach, expect, it } from 'vitest';
import { resumableViews } from '../src/app/navigation/preferences';
import { RpcFailure } from '../src/client/errors';
import { interaction, Server } from './fixture';

let server: Server;
afterEach(async () => server.client.dispose());

it.each(['turn/start', 'session/uploadPrepare'] as const)('navigation releases a hidden claim when %s settles', async method => {
  server = new Server();
  const { client } = server;
  await server.attached('A');
  const target = client.target('A');
  server.held.add(method);
  server.held.add('session/detach');
  const delivery = method === 'turn/start' ? client.send('A', 'hello') : client.upload('A', [new File(['data'], 'file.txt')]);
  const request = await server.waitFor(method, 1);
  await client.focusSession('B');
  expect(server.claims()).toEqual([target]);
  server.reply(request);
  await delivery;
  const detach = await server.waitFor('session/detach', 1);
  expect(detach.params).toEqual({ target });
  server.reply(detach);
  expect(server.claims()).toEqual([]);
});

it('refocus during a delayed detach follows the new owner only', async () => {
  server = new Server();
  const { client } = server;
  await server.attached('A');
  const old = client.target('A');
  server.held.add('session/detach');
  const leaving = client.focusSession('B');
  const request = await server.waitFor('session/detach', 1);
  expect(request.params).toEqual({ target: old });
  const returning = client.attach('A');
  const joined = client.attach('A');
  server.reply(request);
  await Promise.all([leaving, returning, joined]);
  expect(server.claims()).toEqual([client.target('A')]);
  expect(client.target('A')).not.toEqual(old);
  expect(client.getSnapshot().views.A.snapshot).toBeDefined();
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(2);
});

it('a rejected release rechecks the captured native target before retrying', async () => {
  server = new Server();
  await server.attached('A');
  server.held.add('session/detach');
  const leaving = server.client.focusSession('B');
  const request = await server.waitFor('session/detach', 1);
  server.socket.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32000, message: 'refused' } });
  const retry = await server.waitFor('session/detach', 2);
  expect(retry.params).toEqual(request.params);
  server.reply(retry);
  await leaving;
  expect(server.claims()).toEqual([]);
  expect(resumableViews(['A'], server.client.getSnapshot())).toEqual(['A']);
  expect(server.requests.filter(row => row.request.method === 'session/attachmentStatus')).toHaveLength(1);
});

it('a late resume after navigation is released without starting a display', async () => {
  server = new Server();
  await server.connect();
  server.held.add('thread/resume');
  const opening = server.client.attach('A');
  const request = await server.waitFor('thread/resume', 1);
  const leaving = server.client.focusSession('B');
  server.reply(request);
  await Promise.all([opening, leaving]);
  expect(server.claims()).toEqual([]);
  expect(server.requests.some(row => row.request.method === 'session/subscribe')).toBe(false);
});

it('a delayed reply from the prior transport cannot retire a refocused Session', async () => {
  server = new Server();
  await server.attached('A');
  const { client, socket } = server;
  server.held.add('session/detach');
  const leaving = client.focusSession('B');
  const request = await server.waitFor('session/detach', 1);
  await client.disconnect();
  await server.connect();
  await client.attach('A');
  const live = client.target('A');
  server.reply(request, socket);
  await leaving;
  expect(client.target('A')).toEqual(live);
  expect(server.claims()).toEqual([live]);
});

it.each(['approval', 'questionnaire'] as const)('a background %s is visible before reopening, then answered once', async kind => {
  server = new Server();
  const { client } = server;
  await server.attached('A');
  await client.focusSession('B');
  await client.attach('B');
  const pending = interaction(kind);
  server.snapshots.get('A')!.pending_interactions = [pending];
  const status = server.statusFor('A');
  server.socket.deliver({ jsonrpc: '2.0', method: 'thread/status/changed', params: status });
  expect(client.getSnapshot().views.A.summary?.thread_status?.status).toEqual({
    type: 'active', activeFlags: [kind === 'approval' ? 'waitingOnApproval' : 'waitingOnUserInput'],
  });
  expect(client.getSnapshot().views.A.snapshot).toBeUndefined();
  expect(() => client.target('A')).toThrow();
  await client.focusSession('A');
  server.held.add('session/subscribe');
  const follow = client.attach('A');
  const request = await server.waitFor('session/subscribe', 3);
  expect(client.isAttachmentControlCurrent('A', client.getSnapshot().views.A.attachmentObservation)).toBe(false);
  server.reply(request);
  await follow;
  expect(client.pendingInteractions('A')).toEqual([pending]);
  await client.answer('A', pending.interaction, kind === 'approval' ? { type: kind, decision: { type: 'allow' } } : { type: kind, response: { type: 'declined' } });
  expect(server.replies).toHaveLength(1);
  expect(server.claims()).toEqual([client.target('A')]);
  expect(server.requests.some(row => row.request.method === 'turn/start')).toBe(false);
});

it('only an explicit tool provider follows the same live owner without a display', async () => {
  server = new Server();
  const { client } = server;
  await server.attached('A');
  const target = client.target('A');
  const requests = () => server.requests.filter(row => row.request.method === 'thread/tools/provide');
  let runs = 0;
  client.installHostToolHandler('business', 'lookup', async () => {
    runs++;
    return { success: true, contentItems: [] };
  });
  await client.provideHostTools(target, true);
  await client.focusSession();
  await client.disconnect();
  await server.connect();
  expect(server.claims()).toEqual([]);
  expect(requests().map(row => row.request.params)).toEqual(Array(2).fill({
    threadId: target.conversation_id, runtimeIncarnation: target.runtime_incarnation, enabled: true,
  }));
  const call = { jsonrpc: '2.0', id: 'old', method: 'item/tool/call', params: {
    threadId: target.conversation_id, turnId: 'turn', callId: 'lookup-1', namespace: 'business', tool: 'lookup', arguments: {},
  } } as const;
  server.socket.deliver(call);
  await Promise.resolve();
  expect(runs).toBe(1);
  await client.disconnect();
  server.authorityId = 'restarted';
  await server.connect();
  server.socket.deliver({ ...call, id: 'new' });
  await Promise.resolve();
  expect(requests()).toHaveLength(2);
  expect(runs).toBe(1);
  expect(server.claims()).toEqual([]);
});

it('a retired provider is dropped on reconnect without reacquiring the thread', async () => {
  server = new Server();
  const { client } = server;
  await server.attached('A');
  await client.provideHostTools(client.target('A'), true);
  await client.focusSession();
  await client.disconnect();
  server.handlers.set('thread/tools/provide', () => {
    throw new RpcFailure({ code: -32000, message: 'retired', data: { kind: 'stale_attachment' } });
  });
  await server.connect();
  await client.disconnect();
  await server.connect();
  expect(server.requests.filter(row => row.request.method === 'thread/tools/provide')).toHaveLength(2);
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  expect(server.claims()).toEqual([]);
});

it('persistent release failure leaves a visible diagnostic and retries the captured claim on return', async () => {
  server = new Server();
  const { client } = server;
  await server.attached('A');
  const old = client.target('A');
  server.handlers.set('session/detach', () => {
    throw new RpcFailure({ code: -32000, message: 'still busy', data: { kind: 'invalid_state' } });
  });
  await client.focusSession('B');
  const view = client.getSnapshot().views.A;
  expect(view.error).toContain('still busy');
  expect(view.target).toEqual(old);
  expect(view.snapshot).toBeUndefined();
  expect(() => client.target('A')).toThrow();
  server.handlers.delete('session/detach');
  await client.attach('A');
  expect(client.target('A')).not.toEqual(old);
  expect(server.claims()).toEqual([client.target('A')]);
});

it.each(['rejected', 'superseded'] as const)('retains unread work through a %s reopen until observation is ready', async outcome => {
  server = new Server();
  await server.attached('A');
  const { client, socket } = server;
  const threadId = 'conversation-A';
  socket.deliver({ jsonrpc: '2.0', method: 'thread/status/changed', params: {
    threadId, revision: '100', runtimeIncarnation: '1', status: { type: 'active', activeFlags: [] },
  } });
  await client.focusSession('B');
  socket.deliver({ jsonrpc: '2.0', method: 'thread/status/changed', params: {
    threadId, revision: '101', runtimeIncarnation: '1', status: { type: 'idle' },
  } });
  const view = () => client.getSnapshot().views.A;
  expect(view().background).toBe('unread');
  server.held.add('thread/resume');
  const opening = client.attach('A');
  const request = await server.waitFor('thread/resume', 2);
  expect(view().background).toBe('unread');
  server.held.delete('thread/resume');
  if (outcome === 'rejected') {
    server.handlers.set('thread/resume', () => { throw new RpcFailure({ code: -32000, message: 'refused', data: { kind: 'operation_failed' } }); });
    server.reply(request);
    server.handlers.delete('thread/resume');
    await expect(opening).rejects.toThrow('refused');
  } else {
    const leaving = client.focusSession('B');
    server.reply(request);
    await Promise.all([opening, leaving]);
  }
  expect(server.claims()).toEqual([]);
  expect(view().background).toBe('unread');
  await client.attach('A');
  expect(view().background).toBeUndefined();
  expect(client.isAttachmentControlCurrent('A', view().attachmentObservation)).toBe(true);
});
