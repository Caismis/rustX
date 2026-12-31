import { afterEach, expect, it, vi } from 'vitest';
import { waitFor } from 'xstate';
import type { ThreadStatusEntry } from '../../protocol/app-server/v108';
import { draftSessionCurrent } from '../src/app/navigation/machine';
import { saveRoute, SessionTabs } from '../src/app/navigation/preferences';
import { PreviewWorkspaceOwner } from '../src/app/preview-workspace';
import { Server, readCut, snapshot } from './fixture';
import { requestDetail, traceRecord } from './trace-fixture';
import { routeFixture } from './shell-navigation-fixture';

let server: Server;
afterEach(() => server?.client.disconnect());

async function observe(holdPage = false) {
  server = new Server();
  server.idleHistory.add('B');
  if (holdPage) server.held.add('session/history');
  await server.connect();
  const route = routeFixture(server.client, server.workspaceHost);
  const tabs = new SessionTabs(route.actor, server.client, { openViews: [], route: { kind: 'new-conversation' } },
    new PreviewWorkspaceOwner(server.client, server.workspaceHost, route.workspaces));
  const stop = tabs.subscribe(() => {});
  route.actor.send({ type: 'OPEN', destination: { kind: 'session', sessionId: 'B', sidebar: false } });
  const idle = () => waitFor(route.actor, state => state.matches('idle'));
  await idle();
  return { actor: route.actor, idle, stop, tabs };
}
const resumes = () => server.requests.filter(row => row.request.method === 'thread/resume');

it('retains an idle history selection through Home and promotes the same editor only on demand', async () => {
  const { actor, idle, stop, tabs } = await observe();
  await vi.waitFor(() => expect(server.client.getSnapshot().views.B.preview).toBeDefined());
  const initial = actor.getSnapshot().context;
  expect(saveRoute(initial, tabs.snapshot().openViews)).toEqual({ kind: 'session', sessionId: 'B' });
  actor.send({ type: 'RESOURCES', module: 'skills' });
  await vi.waitFor(() => expect(server.client.getSnapshot().views.B.attachmentIntent).toBe('released'));
  actor.send({ type: 'HOME' }); await idle();
  expect(resumes()).toHaveLength(0);
  const current = draftSessionCurrent(actor, actor.getSnapshot().context.draftSession!.intent);
  await Promise.all([server.client.ensureAttached('B', current), server.client.ensureAttached('B', current)]);
  await idle();
  expect(resumes()).toHaveLength(1);
  expect(actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'B' });
  expect(actor.getSnapshot().context.binding).toBe(initial.binding);
  expect(current()).toBe(true);
  stop();
});

it('reconnects a pending history page without starting execution or retiring the editor', async () => {
  const { actor, stop } = await observe(true);
  await server.waitFor('session/history', 1);
  server.socket.close();
  server.held.delete('session/history');
  await server.connect();
  await vi.waitFor(() => expect(server.client.getSnapshot().views.B.preview).toBeDefined());
  expect(resumes()).toHaveLength(0);
  expect(draftSessionCurrent(actor, actor.getSnapshot().context.draftSession!.intent)()).toBe(true);
  stop();
});

it('rejects activation if the selected branch changed before dispatch', async () => {
  const { stop } = await observe();
  server.summaries.set('B', { active_node: 'changed' });
  await expect(server.client.ensureAttached('B', () => true)).rejects.toThrow(/Conversation changed/);
  expect(resumes()).toHaveLength(0);
  stop();
});

it('rereads the active branch after a disconnect during activation without resuming either branch', async () => {
  const { stop } = await observe();
  server.held.add('session/read');
  const opening = expect(server.client.ensureAttached('B', () => true)).rejects.toThrow();
  await server.waitFor('session/read', 2);
  server.socket.close();
  server.held.delete('session/read');
  server.summaries.set('B', { active_node: 'changed' });
  server.nodeSnapshots.set('changed', { ...server.snapshots.get('B')!, conversation_id: 'changed-conversation' });
  await server.connect();
  await opening;
  await vi.waitFor(() => expect(server.client.getSnapshot().views.B.attachment).not.toBe('attaching'));
  expect(resumes()).toHaveLength(0);
  await vi.waitFor(() => expect(server.client.getSnapshot().views.B).toMatchObject({
    nodeId: 'changed', nodeConversationId: 'changed-conversation', passiveHistory: 'observing',
    preview: { conversationId: 'changed-conversation' },
  }));
  expect(server.requests.some(row => row.request.method === 'turn/start')).toBe(false);
  stop();
});

it.each(['notification', 'list', 'summary', 'resync'])('joins an approval once when %s reports it first', async source => {
  const { actor, stop } = await observe();
  const params: ThreadStatusEntry = {
    threadId: 'conversation-B', revision: '10', runtimeIncarnation: '1', status: { type: 'active', activeFlags: ['waitingOnApproval'] },
  };
  server.idleHistory.delete('B');
  server.summaries.set('B', { thread_status: params });
  if (source === 'list') await server.client.listSessions();
  if (source === 'summary') await server.client.readSessionSummary('B');
  if (source === 'resync') {
    server.socket.deliver({ jsonrpc: '2.0', method: 'thread/status/resyncRequired', params: {} });
    await vi.waitFor(() => expect(server.client.getSnapshot().views.B.threadStatus?.revision).toBe('10'));
  }
  server.socket.deliver({ jsonrpc: '2.0', method: 'thread/status/changed', params });
  if (source === 'notification') {
    server.socket.deliver({ jsonrpc: '2.0', method: 'thread/status/changed', params: { ...params, revision: '11' } });
    await server.client.listSessions();
  }
  await vi.waitFor(() => expect(actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'B' }));
  expect(resumes()).toHaveLength(1);
  expect(server.client.getSnapshot().views.B.observationState).toBe('following');
  expect(server.requests.some(row => row.request.method === 'turn/start')).toBe(false);
  stop();
});

it('does not follow a selection released during activation', async () => {
  const { stop } = await observe();
  server.held.add('session/read');
  const opening = server.client.ensureAttached('B', () => true);
  const read = await server.waitFor('session/read', 2);
  const releasing = server.client.release('B');
  server.reply(read);
  await expect(opening).rejects.toThrow();
  await releasing;
  expect(resumes()).toHaveLength(0);
  stop();
});

it('rejects a changed workspace admission before activation', async () => {
  const { stop } = await observe();
  server.held.add('session/read');
  const opening = server.client.ensureAttached('B', () => true);
  const read = await server.waitFor('session/read', 2);
  server.client.setSessionAdmission(async () => false);
  server.reply(read);
  await expect(opening).rejects.toThrow();
  expect(resumes()).toHaveLength(0);
  stop();
});

it('retains unchanged Trace evidence and refreshes a newer transcript journal after reconnect', async () => {
  server = new Server();
  server.idleHistory.add('A');
  await server.connect();
  const view = () => server.client.getSnapshot().views.A;
  const trace = () => view().tracePreview!.cache;
  const calls = () => server.requests.filter(row => row.request.method === 'session/traceHistory');
  const advance = (journal: string) => {
    const read = { ...readCut(), journal, through: journal };
    const source_cut = { read, ledger_through: '0', transcript_total: '0', surface_revision: '0', inherited_through: '0' };
    const saved = server.snapshots.get('A')!;
    saved.transcript = { entries: [], source_cut };
    saved.trace = { records: Array.from({ length: Number(journal) - 6 }, (_, i) => traceRecord(i + 7)),
      read_cut: { conversation_id: read.conversation_id, through: journal, source_cut, domain_revisions: {}, collection_cuts: {} } };
  };
  advance('7');
  await server.client.browseHistory('A', () => true);
  await vi.waitFor(() => expect(view().preview).toBeDefined());
  await server.client.loadInitialTrace('A');
  server.traceDetails.set('trace:7', requestDetail(7));
  server.client.selectTrace('A', 'trace:7');
  await server.client.loadTraceDetail('A', 'trace:7');
  const original = trace();
  expect(original.details['trace:7']?.detail).toEqual(requestDetail(7));
  await server.client.browseHistory('A', () => true);
  await vi.waitFor(() => expect(view().preview).toBeDefined());
  await server.client.loadInitialTrace('A');
  expect(calls()).toHaveLength(1);
  expect(trace().fields).not.toBe(original.fields);
  expect(trace().details['trace:7']?.detail).toBe(original.details['trace:7']?.detail);
  await expect(original.fields!.page(original.page.read_cut!, 'trace.records.7.detail', 0, () => true)).rejects.toThrow('replaced');

  server.socket.close();
  advance('8');
  await server.connect();
  await vi.waitFor(() => expect(view().preview?.history.page.source_cut?.read.journal).toBe('8'));
  await server.client.loadInitialTrace('A');
  expect(trace().page.records.at(-1)?.id).toBe('trace:8');
  expect(trace().selection?.id).toBe('trace:7');
  expect(calls()).toHaveLength(2);
  server.held.add('session/history');
  await server.client.browseHistory('A', () => true);
  const pending = await server.waitFor('session/history', 4);
  advance('9');
  await server.client.returnToLatestTrace('A');
  const latest = trace();
  server.reply(pending);
  await vi.waitFor(() => expect(view().preview?.history.page.source_cut?.read.journal).toBe('9'));
  expect(trace()).toBe(latest);
  expect(server.requests.some(row => row.request.method === 'thread/resume')).toBe(false);
});

it.each([false, true])('preserves a warm transcript only while its branch matches (changed %s)', async changed => {
  server = new Server();
  await server.connect();
  for (const id of ['A', 'B']) {
    server.idleHistory.add(id);
    const saved = server.snapshots.get(id)!;
    const read = readCut(saved.conversation_id);
    saved.transcript = { source_cut: { read, ledger_through: '0', transcript_total: '0', surface_revision: '0', inherited_through: '0' },
      entries: [{ cursor: '1', item: { type: 'message', message: { id, role: 'assistant', content: [{ type: 'text', text: 'Reply ' + id }] } } }] };
    await server.client.browseHistory(id, () => true);
    await vi.waitFor(() => expect(server.client.getSnapshot().views[id].preview).toBeDefined());
    await server.client.focusSession();
  }
  const current = () => server.client.getSnapshot().views.A;
  const rows = () => current().preview?.history.page.entries;
  const old = server.snapshots.get('A')!.transcript.entries;
  server.held.add('session/read');
  server.held.add('session/history');
  const opening = server.client.browseHistory('A', () => true);
  const metadata = await server.waitFor('session/read', 3);
  expect(current().preview?.history.page.source_cut).toBeUndefined();
  expect(rows()).toEqual(old);
  expect(current().target).toBeUndefined();
  if (changed) {
    server.summaries.set('A', { active_node: 'fork' });
    server.nodeSnapshots.set('fork', snapshot('fork'));
  }
  server.reply(metadata);
  expect(await opening).toBe(true);
  const history = await server.waitFor('session/history', 3);
  expect(rows()).toEqual(changed ? undefined : old);
  expect(history.params).toMatchObject({ session_id: 'A', node_id: changed ? 'fork' : 'node-A' });
  server.snapshots.get('A')!.transcript = { entries: [] };
  server.reply(history);
  await vi.waitFor(() => expect(rows()).toEqual([]));
  expect(server.requests.some(row => row.request.method === 'thread/resume')).toBe(false);
});
