import { afterEach, expect, it, vi } from 'vitest';
import { RpcFailure } from '../src/client/errors';
import type { ViewTranscriptEntry } from '../../protocol/app-server/v110';
import { Server } from './fixture';

let server: Server;
afterEach(() => server?.client.disconnect());

const row = (cursor: number): ViewTranscriptEntry => ({
  cursor: String(cursor),
  item: { type: 'message', message: { id: `message-${cursor}`, role: 'assistant', content: [{ type: 'text', text: `Historical answer ${cursor}` }] } },
  turn_process: {
    conversation_id: 'conversation-A', attempt_id: cursor < 40 ? 'attempt-early' : 'attempt-late', control_cursor: String(cursor), outcome: 'completed',
    message_count: 1, tool_call_count: 0, final_message_locator: null, final_message_id_deferred: false, final_message_id_source: null,
  },
});
const historyOf = (entries: ViewTranscriptEntry[], next: string | null) => ({
  type: 'session_history' as const, conversation_id: 'conversation-A',
  window: { cut: { conversation_id: 'conversation-A', through: '1000', journal: '1000', transcript: '1000', mutation_revision: '0', ledger_through: '0', surface_revision: '0', transcript_total: '0', pending_through: '0', pending_total: '0' },
    page: { entries, next_cursor: next } },
});

it('starts durable history before attachment admission while resume remains unsent', async () => {
  server = new Server();
  let allowValidation!: (valid: boolean) => void;
  const validation = new Promise<boolean>(resolve => { allowValidation = resolve; });
  server.client.setSessionAdmission(async (_id, current) => ({ current, validate: async () => validation }));
  server.snapshots.set('A', { ...server.snapshots.get('A')!, transcript: { entries: [row(70)], next_cursor: null } });
  await server.connect();

  const opening = server.client.attach('A');
  await server.waitFor('session/history', 1);
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.preview?.history.page.entries?.map(entry => entry.cursor)).toEqual(['70']));
  expect(server.requests.filter(item => item.request.method === 'thread/resume')).toEqual([]);
  expect(server.requests.filter(item => item.request.method === 'session/node')).toEqual([]);

  allowValidation(true);
  await server.waitFor('thread/resume', 1);
  await opening;
});

it('hydrates the same initial durable window before a slow cold resume completes', async () => {
  server = new Server();
  const rows = Array.from({ length: 70 }, (_, index) => row(index + 1));
  server.held.add('thread/resume');
  server.handlers.set('session/history', request => {
    if (request.method !== 'session/history') throw new Error('Expected history read');
    const at = request.params.at;
    const all = at.type === 'older' ? rows.filter(entry => Number(entry.cursor) < Number(at.before)) : rows;
    const selected = all.slice(-request.params.limit);
    const first = Number(selected[0]?.cursor ?? '1');
    return historyOf(selected, first > 1 ? String(first) : null);
  });
  await server.connect();

  const opening = server.client.attach('A');
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.preview?.history.loading).toBe(false));
  const history = server.client.getSnapshot().views.A.preview?.history;
  expect(history?.initialLoading).toBe(false);
  expect(history?.page.entries).toHaveLength(64);
  expect(history?.page.entries?.at(0)?.cursor).toBe('7');
  expect(history?.page.entries?.at(-1)?.cursor).toBe('70');
  expect(server.requests.filter(item => item.request.method === 'session/history')).toHaveLength(2);
  expect(server.requests.filter(item => item.request.method === 'thread/resume')).toHaveLength(1);
  void opening.catch(() => {});
});

it.each(['attached', 'resync', 'slow', 'checkpoint', 'resync-checkpoint', 'capacity'])('previews a resident Session only if its checkpoint is unavailable (%s)', async mode => {
  server = new Server();
  server.loaded.add('A');
  server.coldLoads.set('A', 1);
  server.residentConversations.set('A', server.snapshots.get('A')!.conversation_id);
  const status = server.statusFor('A');
  server.threadStatuses.set(status.threadId, { ...status, runtimeIncarnation: '9007199254740993' });
  if (mode === 'slow') server.held.add('thread/resume');
  const waitingForCheckpoint = mode === 'checkpoint' || mode === 'resync-checkpoint';
  if (waitingForCheckpoint) server.held.add('session/checkpoint');
  if (mode === 'capacity') server.handlers.set('thread/resume', () => {
    throw new RpcFailure({ code: -32000, message: 'Operation rejected', data: { kind: 'attachment_capacity' } });
  });
  server.handlers.set('session/history', () => historyOf([row(70)], null));
  await server.connect();
  if (mode === 'resync' || mode === 'resync-checkpoint') {
    server.held.add('thread/status/read');
    server.socket.deliver({ jsonrpc: '2.0', method: 'thread/status/resyncRequired', params: {} });
    await server.waitFor('thread/status/read', 1);
    expect(server.client.getSnapshot().threadStatusSynchronized).toBe(false);
  }
  const opening = server.client.attach('A');
  const previews = () => server.requests.filter(r => r.request.method === 'session/history');
  if (mode === 'attached' || mode === 'resync') {
    await opening;
    expect(previews()).toHaveLength(0);
    expect(server.requests.some(r => r.request.method === 'session/statistics')).toBe(false);
    return;
  }
  if (mode === 'capacity') await expect(opening).rejects.toThrow('Operation rejected');
  else void opening.catch(() => {});
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.preview?.history.loading).toBe(false));
  expect(previews()).toHaveLength(1);
  expect(server.client.getSnapshot().views.A.preview?.history.page.entries).toEqual([row(70)]);
  if (waitingForCheckpoint) {
    server.reply(await server.waitFor('session/checkpoint', 1));
    await opening;
    expect(server.client.getSnapshot().views.A.preview).toBeUndefined();
    if (mode === 'resync-checkpoint') {
      server.held.delete('thread/status/read');
      server.reply(await server.waitFor('thread/status/read', 1));
      await vi.waitFor(() => expect(server.client.getSnapshot().views.A.settings).toBeDefined());
    }
    expect(server.requests.filter(r => r.request.method === 'session/settings')).toHaveLength(1);
  }
});

it('keeps one durable history reader when capacity refusal lands before the first page', async () => {
  server = new Server();
  await server.connect();
  server.held.add('session/history');
  server.handlers.set('session/history', () => historyOf([row(70)], null));
  server.handlers.set('thread/resume', () => {
    throw new RpcFailure({ code: -32000, message: 'Operation rejected', data: { kind: 'attachment_capacity' } });
  });

  const opening = server.client.attach('A');
  const latest = await server.waitFor('session/history', 1);
  await expect(opening).rejects.toThrow('Operation rejected');
  server.reply(latest);
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.preview?.history.loading).toBe(false));
  expect(server.client.getSnapshot().views.A.preview?.history.page.entries).toEqual([row(70)]);
  expect(server.requests.filter(item => item.request.method === 'session/history')).toHaveLength(1);
});

it('rejects a read-only selection revoked during native node lookup', async () => {
  server = new Server();
  await server.connect();
  server.idleHistory.add('A');
  server.held.add('session/read');
  const opening = server.client.browseHistory('A', () => true);
  const selected = await server.waitFor('session/read', 1);
  const releasing = server.client.release('A');
  server.reply(selected);
  await releasing;
  await expect(opening).resolves.toBe(false);
  expect(server.client.getSnapshot().views.A.passiveHistory).toBeUndefined();
  expect(server.requests.filter(item => ['session/history', 'thread/resume'].includes(item.request.method))).toEqual([]);
});

it('uses the totals and occupancy returned with the passive history page at its exact cut', async () => {
  server = new Server();
  await server.connect();
  server.idleHistory.add('A');
  const latest = historyOf([row(70)], null);
  const source = { read: latest.window.cut, inherited_through: '0', surface_revision: '0', ledger_through: '0', transcript_total: '0' };
  const statistics = { turns: '1', steps: '1', completed_responses: '1', model_requests: '1', requests_with_usage: '0' };
  server.handlers.set('session/history', () => ({ ...latest, window: {
    ...latest.window, occupancy: null, page: { ...latest.window.page, statistics, source_cut: source },
  } }));
  await expect(server.client.browseHistory('A', () => true)).resolves.toBe(true);
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.statisticsPreview).toMatchObject({
    conversationId: 'conversation-A', statistics, occupancy: null, cut: { source_cut: source, through: '1000' },
  }));
  const page = await server.waitFor('session/history', 1);
  expect(page.params).toMatchObject({ statistics: true });
  expect(server.requests.filter(item => ['session/statistics', 'session/checkpoint', 'thread/resume'].includes(item.request.method))).toEqual([]);
});

it('keeps the first read cut, drops revoked pages and refreshes an explicit browse without activation', async () => {
  server = new Server();
  await server.connect();
  server.idleHistory.add('A');
  let authorized = true;
  server.client.setSessionAdmission(async (_id, current) => ({ current: () => authorized && current(), validate: async () => authorized }));
  const latest = historyOf([row(70)], '70');
  server.handlers.set('session/history', request => request.method === 'session/history' && request.params.at.type === 'older'
    ? historyOf([row(69)], null) : latest);
  server.held.add('session/history');
  await expect(server.client.browseHistory('A', () => true)).resolves.toBe(true);
  server.reply(await server.waitFor('session/history', 1));
  const page = await server.waitFor('session/history', 2);
  expect(page.params).toMatchObject({ at: { type: 'older', before: '70', cut: latest.window.cut } });
  authorized = false;
  server.reply(page);
  const preview = () => server.client.getSnapshot().views.A.preview?.history;
  await vi.waitFor(() => expect(preview()?.loading).toBe(false));
  expect(preview()?.page.entries).toEqual([row(70)]);
  authorized = true;
  server.held.delete('session/history');
  server.handlers.set('session/history', () => historyOf([row(71)], null));
  await server.client.browseHistory('A', () => true);
  await vi.waitFor(() => expect(preview()?.page.entries).toEqual([row(71)]));
  expect(server.requests.filter(item => ['thread/resume', 'session/checkpoint', 'session/statistics'].includes(item.request.method))).toEqual([]);
});

it.each([[2, false], [20, false], [20, true]] as const)('reconnects a retained %i-row transcript without another cold preview (interrupted %s)', async (count, interrupted) => {
  server = new Server();
  const entries = Array.from({ length: count }, (_, i) => row(i + 1));
  const snapshot = server.snapshots.get('A')!;
  const statistics = { turns: '1', steps: '1', completed_responses: '1', model_requests: '1', requests_with_usage: '0' };
  snapshot.transcript = { entries, next_cursor: null, statistics };
  await server.attached('A');
  server.socket.close();
  const before = server.requests.length;
  snapshot.transcript = { entries: [...entries.slice(-7), row(count + 1)], next_cursor: count > 7 ? String(count - 6) : null };
  server.held.add('session/checkpoint');
  await server.connect();
  let checkpoint = await server.waitFor('session/checkpoint', 2);
  if (interrupted) {
    server.socket.close();
    server.held.add('thread/resume');
    server.held.add('session/history');
    await server.connect();
    const resume = await server.waitFor('thread/resume', 3);
    expect(server.client.getSnapshot().views.A.preview?.history.page.entries).toEqual(entries);
    server.reply(resume);
    checkpoint = await server.waitFor('session/checkpoint', 3);
  }
  expect(server.client.getSnapshot().views.A.statisticsPreview?.statistics).toEqual(statistics);
  server.reply(checkpoint);
  await server.client.waitForAttachment('A', () => true);
  await server.client.attach('A');
  const view = server.client.getSnapshot().views.A;
  expect(view.statisticsPreview).toBeUndefined();
  expect(view.history?.page.entries).toEqual([...entries, row(count + 1)]);
  expect(server.requests.slice(before).filter(row => ['session/history', 'session/statistics'].includes(row.request.method))).toEqual([]);
});

it('reads durable history after a warm reconnect hits capacity', async () => {
  server = new Server();
  await server.attached('A');
  server.socket.close();
  server.handlers.set('thread/resume', () => {
    throw new RpcFailure({ code: -32000, message: 'Operation rejected', data: { kind: 'attachment_capacity' } });
  });
  server.handlers.set('session/history', () => historyOf([row(70)], null));
  await server.connect();
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.preview?.history.page.entries).toEqual([row(70)]));
});
