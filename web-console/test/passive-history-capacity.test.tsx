import { act, cleanup, fireEvent, render, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { waitFor as waitIdle } from 'xstate';
import type { RuntimeClientTranscriptEntry, TraceRecord } from '../../protocol/app-server/v108';
import { isDurableColdRead } from '../src/client/cold-reads';
import { RpcFailure } from '../src/client/errors';
import { deriveSessionProductState } from '../src/bindings/session-product';
import { translator } from '../src/locale/translation';
import { ConversationLive } from '../src/app/agent/ConversationLive';
import { TRACE_PAGE_SIZE } from '../src/client/trace';
import { HISTORY_PAGE_SIZE } from '../src/client/transcript';
import { checkpoint, Server, snapshot, traceReceipt } from './fixture';
import { nativeTraceFixture } from './native-trace-fixture';
import { routeFixture } from './shell-navigation-fixture';
import { requestDetail, traceRecord, traceTool } from './trace-fixture';

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const refusal = (kind: 'residency_capacity' | 'attachment_capacity' | 'operation_failed' | 'request_capacity') =>
  new RpcFailure({ code: -32000, message: 'Operation rejected', data: { kind } });
const message = (cursor: string, text: string, role: 'user' | 'assistant' = 'assistant'): RuntimeClientTranscriptEntry => role === 'user'
  ? { cursor, item: { type: 'message', message: { id: `message-${cursor}`, role, source: 'human', content: [{ type: 'text', text }] } } }
  : { cursor, item: { type: 'message', message: { id: `message-${cursor}`, role, content: [{ type: 'text', text }] } }, turn_process: {
    conversation_id: 'conversation-A', attempt_id: Number(cursor) < 40 ? 'attempt-early' : 'attempt-late', control_cursor: cursor, outcome: 'completed',
    message_count: 1, tool_call_count: 0, final_message_locator: null, final_message_id_deferred: false, final_message_id_source: null,
  } };
const historyOf = (entries: RuntimeClientTranscriptEntry[], next: string | null) => ({
  type: 'session_history' as const, conversation_id: 'conversation-A',
  window: { cut: { conversation_id: 'conversation-A', through: '1000', journal: '1000', transcript: '1000', mutation_revision: '0', ledger_through: '0', surface_revision: '0', transcript_total: '0', pending_through: '0', pending_total: '0' },
    page: { entries, next_cursor: next } },
});
const mutations = (server: Server) => server.requests.filter(row => ['thread/resume', 'thread/start', 'session/detach', 'session/switchNode', 'turn/start', 'turn/interrupt', 'session/checkpoint', 'session/subscribe'].includes(row.request.method)).map(row => row.request.method);

it.each(['residency_capacity', 'attachment_capacity'] as const)('%s leaves the selected session readable and pages durable history without activation or retry', async kind => {
  const server = new Server(); await server.connect();
  const older = [message('1', 'Fork source', 'user')], newer = [message('2', 'Completed fork answer.')];
  server.handlers.set('thread/resume', () => { throw refusal(kind); });
  server.handlers.set('session/history', request => {
    if (request.method !== 'session/history') throw Error('history');
    return request.params.at.type === 'latest' ? historyOf(newer, '2') : historyOf(older, null);
  });
  await expect(server.client.attach('A')).rejects.toThrow(/Operation rejected/);
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.preview?.history.page.entries?.map(entry => entry.cursor)).toEqual(['1', '2']));
  const view = server.client.getSnapshot().views.A;
  expect(view).toMatchObject({ passiveHistory: 'capacity', attachment: 'detached', attachmentIntent: 'wanted', error: undefined });
  expect(view.target).toBeUndefined();
  expect(view.snapshot).toBeUndefined();
  expect(mutations(server)).toEqual(['thread/resume']);
  expect(server.requests.filter(row => row.request.method === 'session/history').every(row => row.request.method === 'session/history' && row.request.params.node_id === 'node-A')).toBe(true);
  expect(deriveSessionProductState(translator('en'), server.client.getSnapshot(), view).status).toBe('idle');
  expect(deriveSessionProductState(translator('en'), server.client.getSnapshot(), view).label).toBe('Read-only history');

  server.socket.close();
  await server.connect();
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  expect(server.client.getSnapshot().views.A.passiveHistory).toBe('capacity');
  expect(server.client.getSnapshot().views.A.target).toBeUndefined();
  server.client.disconnect();
});

it('returns from an evicted tail to the latest history without activating', async () => {
  const server = new Server();
  server.idleHistory.add('A');
  await server.connect();
  server.handlers.set('session/history', request => {
    if (request.method !== 'session/history') throw Error('history');
    const at = request.params.at;
    const before = at.type === 'older' ? Number(at.before) : 1001;
    const start = before - HISTORY_PAGE_SIZE;
    return historyOf(Array.from({ length: HISTORY_PAGE_SIZE }, (_, i) =>
      message(String(start + i), `Answer ${start + i}`)), String(start));
  });
  await server.client.browseHistory('A', () => true);
  const history = () => server.client.getSnapshot().views.A.preview?.history;
  const last = () => history()?.page.entries?.at(-1)?.cursor;
  await vi.waitFor(() => expect(history()?.loading).toBe(false));
  expect(last()).toBe('1000');
  await server.client.loadEarlierPreview('A');
  expect(history()?.window).toBeDefined();
  expect(last()).not.toBe('1000');
  server.client.returnToLatest('A');
  await vi.waitFor(() => expect(last()).toBe('1000'));
  expect(history()?.window).toBeUndefined();
  expect(mutations(server)).toEqual([]);
  server.client.disconnect();
});

it('a window that is already useful still pages one older durable page, and a released read cannot land', async () => {
  const server = new Server(); await server.connect();
  const ready = Array.from({ length: 50 }, (_, index) => ({ ...message(String(index + 51), `Ready ${index + 51}`), turn_process: { ...message(String(index + 51), '').turn_process!, attempt_id: index < 25 ? 'attempt-early' : 'attempt-late' } }));
  const hidden = message('50', 'Hidden earlier answer');
  server.handlers.set('thread/resume', () => { throw refusal('residency_capacity'); });
  server.handlers.set('session/history', request => {
    if (request.method !== 'session/history') throw Error('history');
    if (request.params.at.type === 'latest') return historyOf(ready, '51');
    expect(request.params.at).toMatchObject({ type: 'older', before: '51' });
    expect(request.params.limit).toBe(HISTORY_PAGE_SIZE);
    return historyOf([hidden], null);
  });
  await expect(server.client.attach('A')).rejects.toThrow(/Operation rejected/);
  await vi.waitFor(() => expect(server.client.getSnapshot().views.A.preview?.history.loading).toBe(false));
  expect(server.client.getSnapshot().views.A.preview?.history.page.entries).toHaveLength(50);
  expect(server.client.getSnapshot().views.A.preview?.history.page.next_cursor).toBe('51');

  server.held.add('session/history');
  const paging = server.client.loadEarlierPreview('A');
  const page = await server.waitFor('session/history', server.requests.filter(row => row.request.method === 'session/history').length);
  await server.client.release('A');
  server.reply(page);
  await paging;
  await Promise.resolve();
  expect(server.client.getSnapshot().views.A.passiveHistory).toBeUndefined();
  expect(server.client.getSnapshot().views.A.preview?.history.page.entries?.some(entry => entry.cursor === '50')).toBeFalsy();
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  server.client.disconnect();
});

it.each(['operation_failed', 'request_capacity'] as const)('%s still fails activation and does not install passive history', async kind => {
  const server = new Server(); await server.connect();
  server.held.add('session/history');
  server.handlers.set('thread/resume', () => { throw refusal(kind); });
  const opening = server.client.attach('A');
  const history = await server.waitFor('session/history', 1);
  await expect(opening).rejects.toThrow(/Operation rejected/);
  server.reply(history);
  await Promise.resolve(); await Promise.resolve();
  const view = server.client.getSnapshot().views.A;
  expect(view.passiveHistory).toBeUndefined();
  expect(view.preview).toBeUndefined();
  expect(view.error).toContain('Operation rejected');
  expect(view.target).toBeUndefined();
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  server.client.disconnect();
});

it('selecting a capacity-refused session shows durable history and does not surface the refusal', async () => {
  const server = new Server(); await server.connect();
  server.snapshots.set('B', { ...snapshot('B'), transcript: { entries: [message('1', 'Fork source', 'user'), message('2', 'Completed fork answer.')] } });
  server.handlers.set('thread/resume', request => {
    if (request.method === 'thread/resume' && request.params.threadId === 'conversation-B') throw refusal('attachment_capacity');
    throw Error('unexpected resume');
  });
  const navigation = routeFixture(server.client, server.workspaceHost);
  navigation.actor.send({ type: 'OPEN', destination: { kind: 'session', sessionId: 'B', sidebar: false } });
  await waitIdle(navigation.actor, snapshot => snapshot.matches('idle'));
  expect(navigation.actor.getSnapshot().context.error).toBeUndefined();
  expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session-draft', sessionId: 'B' });
  await vi.waitFor(() => expect(server.client.getSnapshot().views.B.preview?.history.page.entries?.map(entry => entry.cursor)).toEqual(['1', '2']));
  expect(server.client.getSnapshot().views.B.target).toBeUndefined();
  expect(mutations(server)).toEqual(['thread/resume']);

  const ui = await act(async () => render(<ConversationLive client={server.client} sessionId="B" mode="chat" disabled={false} onHistorical={() => {}}/>));
  await waitFor(() => expect(ui.getByLabelText('Canonical conversation').textContent).toContain('Fork source'));
  expect(ui.getByLabelText('Canonical conversation').textContent).toContain('Completed fork answer.');
  expect(ui.queryByText(/Operation rejected/)).toBeNull();
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  server.client.disconnect();
});

const traceCut = (id = 'A') => checkpoint(snapshot(id)).read_cut;
const traceHistoryOf = (records: TraceRecord[], next: string | null, id = 'A') => ({
  type: 'session_trace_history' as const,
  conversation_id: `conversation-${id}`,
  page: { read_cut: traceCut(id), records, next_cursor: next },
});

it.each(['residency_capacity', 'attachment_capacity'] as const)('%s supports passive Trajectory initial load, pagination, selection, details and release fencing without retrying thread/resume', async kind => {
  const server = new Server(); await server.connect();
  const ready: TraceRecord[] = [
    ...Array.from({ length: 50 }, (_, index) => traceRecord(index + 52, {
      kind: index % 2 === 0 ? 'user' : 'assistant',
      request: null,
      location: { attempt_id: index < 25 ? 'attempt-early' : 'attempt-late', step_id: null },
      preview: { text: `Trace message ${index + 52}`, truncated: false },
    })),
    traceRecord(102, { location: { attempt_id: 'attempt-late', step_id: '1' } }),
  ];
  const earlier = traceRecord(51, { location: { attempt_id: 'attempt-early', step_id: '1' } });
  const cut = traceCut('A'), native = nativeTraceFixture(earlier, requestDetail(51), cut);
  const payload = 'reconnected payload';
  const ref = { conversation_id: 'conversation-A', source: { type: 'canonical_message_block' as const, component: 'payload' as const, locator: { type: 'by_ledger_position' as const, position: 1 }, block_index: 0 }, representation: 'utf8_text' as const, content_revision: 1, readable_end: payload.length };
  native.contents.set(JSON.stringify(ref), payload);
  server.held.add('session/traceHistory');
  server.handlers.set('thread/resume', () => { throw refusal(kind); });
  server.handlers.set('session/traceHistory', request => {
    if (request.method !== 'session/traceHistory') throw Error('trace history');
    if (request.params.before == null) return traceHistoryOf(ready, 'trace:52');
    expect(request.params.before).toBe('trace:52');
    expect(request.params.limit).toBe(TRACE_PAGE_SIZE);
    return traceHistoryOf([earlier], null);
  });
  server.handlers.set('session/traceHistoryDetail', request => {
    if (request.method !== 'session/traceHistoryDetail') throw Error('trace detail');
    return { type: 'session_trace_history_detail', conversation_id: 'conversation-A',
      page: request.params.record_id === 'trace:51' ? native.page : traceReceipt(requestDetail(Number(request.params.record_id.slice(6)))).page };
  });
  server.handlers.set('session/traceValueRead', request => {
    if (request.method !== 'session/traceValueRead') throw Error('trace value');
    return { type: 'checkpoint_value_chunk', chunk: native.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceContentRead', request => {
    if (request.method !== 'session/traceContentRead') throw Error('trace content');
    return { type: 'content_chunk', chunk: native.original.content(request.params.cut, request.params.content_ref, request.params.offset, () => true) };
  });

  const opening = server.client.attach('A');
  await expect(opening).rejects.toThrow(/Operation rejected/);
  expect(server.requests.some(row => row.request.method === 'session/traceHistory')).toBe(false);
  await Promise.resolve();
  expect(isDurableColdRead(server.client.getSnapshot().views.A)).toBe(true);
  expect(server.client.getSnapshot().views.A.tracePreview).toBeUndefined();

  server.held.delete('session/traceHistory');
  await server.client.loadInitialTrace('A');
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.page.records).toHaveLength(51);
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.page.next_cursor).toBe('trace:52');

  await server.client.loadEarlierTrace('A');
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.page.records[0]?.id).toBe('trace:51');
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.page.next_cursor).toBeNull();

  server.client.selectTrace('A', 'trace:51');
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.selection?.id).toBe('trace:51');

  await server.client.loadTraceDetail('A', 'trace:51');
  const cached = server.client.getSnapshot().views.A!.tracePreview!.cache.details['trace:51']!;
  expect(cached.page).toEqual(native.page);
  expect(cached.detail).toBeUndefined();
  expect(cached.reader).toBeTruthy();
  expect(server.requests.filter(row => row.request.method === 'session/traceHistory' || row.request.method === 'session/traceHistoryDetail')
    .every(row => 'node_id' in row.request.params && row.request.params.node_id === 'node-A')).toBe(true);
  expect(mutations(server)).toEqual(['thread/resume']);

  server.held.add('session/traceHistoryDetail');
  const stale = server.client.loadTraceDetail('A', 'trace:52');
  const staleRequest = await server.waitFor('session/traceHistoryDetail');
  const retired = server.socket;
  server.socket.close();
  server.reply(staleRequest, retired);
  await stale;
  server.held.delete('session/traceHistoryDetail');
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.details['trace:52']).toBeUndefined();

  await server.connect();
  await server.client.loadInitialTrace('A');
  const preserved = server.client.getSnapshot().views.A!.tracePreview!.cache;
  expect(preserved.page.records).toHaveLength(52);
  expect(preserved.selection?.id).toBe('trace:51');
  expect(preserved.details['trace:51']).toBeUndefined();
  expect(preserved.details['trace:52']).toBeUndefined();

  await server.client.loadTraceDetail('A', 'trace:51');
  const rebound = server.client.getSnapshot().views.A!.tracePreview!.cache.details['trace:51']!;
  expect(rebound).not.toBe(cached);
  expect(rebound.page).toEqual(native.page);
  expect(rebound.reader).toBeTruthy();
  expect(rebound.readContent).toBeTruthy();
  const field = { domain: 'trace.records.51.detail.request.model', item_offset: 0, path: [] };
  await expect(cached.reader!.value(cut, field, 0, () => true)).rejects.toThrow('replaced');
  await expect(rebound.reader!.value(cut, field, 0, () => true)).resolves.toMatchObject({ domain: field.domain, offset: 0 });
  await expect(rebound.readContent!(ref, 0, () => true)).resolves.toMatchObject({ content_ref: ref, complete: true });
  expect(server.requests.filter(row => ['session/traceValueRead', 'session/traceContentRead'].includes(row.request.method)).every(row => row.socket === server.socket)).toBe(true);
  expect(server.requests.filter(row => row.request.method === 'session/traceHistoryDetail' && row.socket === server.socket)).toHaveLength(1);

  await server.client.loadTraceDetail('A', 'trace:102');
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.details['trace:102']?.detail).toEqual(requestDetail(102));
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);

  server.held.add('session/traceHistoryDetail');
  const pending = server.client.loadTraceDetail('A', 'trace:52');
  const inFlight = await server.waitFor('session/traceHistoryDetail');
  await server.client.release('A');
  server.reply(inFlight);
  await pending;
  expect(isDurableColdRead(server.client.getSnapshot().views.A)).toBe(false);
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.details['trace:52']?.detail).toBeUndefined();
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  server.client.disconnect();
});

it.each([true, false])('passive Trajectory loads, paginates and opens details without extra activation (idle history %s)', async idleHistory => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(360);
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(800);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(360);
  const server = new Server(); await server.connect();
  const ready: TraceRecord[] = [
    ...Array.from({ length: 50 }, (_, index) => traceRecord(index + 20, {
      kind: index % 2 === 0 ? 'user' : 'assistant',
      request: null,
      location: { attempt_id: index < 25 ? 'attempt-early' : 'attempt-late', step_id: null },
      preview: { text: `Passive row ${index + 20}`, truncated: false },
    })),
    traceRecord(70, { location: { attempt_id: 'attempt-late', step_id: '1' } }),
  ];
  const earlier = traceRecord(19, { location: { attempt_id: 'attempt-early', step_id: '1' } });
  server.snapshots.set('B', { ...snapshot('B'), transcript: { entries: [message('1', 'Fork source', 'user'), message('2', 'Completed fork answer.')] } });
  server.held.add('session/traceHistory');
  server.handlers.set('thread/resume', request => {
    if (request.method === 'thread/resume' && request.params.threadId === 'conversation-B') throw refusal('attachment_capacity');
    throw Error('unexpected resume');
  });
  server.handlers.set('session/traceHistory', request => {
    if (request.method !== 'session/traceHistory') throw Error('trace history');
    return request.params.before == null ? traceHistoryOf(ready, 'trace:20', 'B') : traceHistoryOf([earlier], null, 'B');
  });
  const native = nativeTraceFixture(ready.at(-1)!, requestDetail(70), traceCut('B'));
  server.handlers.set('session/traceHistoryDetail', request => {
    if (request.method !== 'session/traceHistoryDetail') throw Error('trace detail');
    return { type: 'session_trace_history_detail', conversation_id: 'conversation-B',
      page: request.params.record_id === 'trace:70' ? native.page : traceReceipt(requestDetail(Number(request.params.record_id.slice(6)))).page };
  });
  server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('trace page');
    return { type: 'checkpoint_page', page: native.original.page(request.params.cut, request.params.domain, request.params.offset, () => true) };
  });
  server.handlers.set('session/traceValueRead', request => {
    if (request.method !== 'session/traceValueRead') throw Error('trace value');
    return { type: 'checkpoint_value_chunk', chunk: native.original.value(request.params.cut, request.params, request.params.offset, () => true) };
  });

  if (idleHistory) server.idleHistory.add('B');
  const navigation = routeFixture(server.client, server.workspaceHost);
  navigation.actor.send({ type: 'OPEN', destination: { kind: 'session', sessionId: 'B', sidebar: false } });
  await waitIdle(navigation.actor, snapshot => snapshot.matches('idle'));
  await vi.waitFor(() => expect(server.client.getSnapshot().views.B.preview?.history.page.entries?.map(entry => entry.cursor)).toEqual(['1', '2']));
  expect(server.client.getSnapshot().views.B.tracePreview).toBeUndefined();

  const ui = await act(async () => render(<ConversationLive client={server.client} sessionId="B" mode="chat" disabled={false} onHistorical={() => {}}/>));
  await waitFor(() => expect(ui.getByLabelText('Canonical conversation').textContent).toContain('Completed fork answer.'));

  await act(async () => ui.rerender(<ConversationLive client={server.client} sessionId="B" mode="trajectory" disabled={false} onHistorical={() => {}}/>));
  expect(server.requests.filter(row => row.request.method === 'session/traceHistory')).toHaveLength(1);
  expect(ui.queryByLabelText('Canonical conversation')).toBeNull();
  server.reply(await server.waitFor('session/traceHistory', 1));
  server.held.delete('session/traceHistory');
  await waitFor(() => expect(ui.getByRole('table', { name: 'Trace ledger' })).toBeTruthy());
  expect(ui.queryByLabelText('Canonical conversation')).toBeNull();
  expect(ui.queryByText(/Operation rejected/)).toBeNull();
  await waitFor(() => expect(server.client.getSnapshot().views.B.tracePreview?.cache.page.records).toHaveLength(51));

  await act(async () => { fireEvent.click(within(ui.getByRole('region', { name: 'Trajectory timeline' })).getByRole('button', { name: 'Load earlier history' })); });
  await waitFor(() => expect(server.client.getSnapshot().views.B.tracePreview?.cache.page.records[0]?.id).toBe('trace:19'));

  await act(async () => { fireEvent.click(ui.container.querySelector('[data-request-owner="trace:70"]')!); });
  await waitFor(() => expect(ui.getByRole('complementary', { name: 'Event details' }).textContent).toContain('openai_chat_completions'));
  expect(server.client.getSnapshot().views.B.tracePreview?.cache.selection?.id).toBe('trace:70');
  expect(server.client.getSnapshot().views.B.tracePreview?.cache.details['trace:70']?.page).toEqual(native.page);
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(idleHistory ? 0 : 1);

  await act(async () => { server.socket.close(); });
  expect(server.client.getSnapshot().views.B.tracePreview?.cache.details['trace:70']).toBeUndefined();
  await act(async () => { await server.connect(); });
  await waitFor(() => expect(server.requests.filter(row => row.request.method === 'session/traceHistoryDetail' && row.socket === server.socket)).toHaveLength(1));
  await waitFor(() => expect(ui.getByRole('complementary', { name: 'Event details' }).textContent).toContain('openai_chat_completions'));
  expect(server.client.getSnapshot().views.B.tracePreview?.cache.selection?.id).toBe('trace:70');
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(idleHistory ? 0 : 1);
  server.client.disconnect();
});

it('defers Trace across attach, native publication and reconnect until the first Trace request', async () => {
  const server = new Server();
  const initial = checkpoint(snapshot());
  initial.snapshot.trace = { records: [], next_cursor: null };
  server.handlers.set('session/checkpoint', () => ({ type: 'checkpoint', checkpoint: initial }));
  await server.attached('A');
  const conversation = (mode: 'chat' | 'trajectory') =>
    <ConversationLive client={server.client} sessionId="A" mode={mode} disabled={false} onHistorical={() => {}}/>;
  const ui = await act(async () => render(conversation('chat')));
  const published = checkpoint(snapshot(), '1');
  await act(async () => {
    server.socket.view(server.target('A'), published);
  });
  expect(server.client.getSnapshot().views.A.cursor).toBe('1');
  const rejoined = checkpoint(snapshot(), '2');
  rejoined.snapshot.trace = { records: [], next_cursor: null };
  server.handlers.set('session/checkpoint', () => ({ type: 'checkpoint', checkpoint: rejoined }));
  await act(async () => { await server.connect(); await server.client.attach('A'); });
  expect(server.client.getSnapshot().views.A).toMatchObject({ cursor: '2', observationState: 'following' });
  const reads = () => server.requests.filter(row => row.request.method.startsWith('session/trace'));
  expect(reads()).toHaveLength(0);
  const page = { read_cut: published.read_cut, records: [traceRecord(11, { has_detail: false })], next_cursor: null };
  server.handlers.set('session/trace', () => ({ type: 'trace', refreshed: 0, page }));
  await act(async () => ui.rerender(conversation('trajectory')));
  await waitFor(() => expect(ui.getByRole('table', { name: 'Trace ledger' })).toBeTruthy());
  expect(reads().map(row => row.request.method)).toEqual(['session/trace']);
  expect(server.client.getSnapshot().views.A.trace?.page).toEqual(page);
  expect(server.client.getSnapshot().views.A.trace?.readCuts?.['trace:11']).toEqual(published.read_cut);
});

it('a late capacity refusal leaves Trace available after a preview closes', async () => {
  const server = new Server();
  await server.connect();
  server.idleHistory.add('A');
  await server.client.browseHistory('A', () => true);
  server.held.add('thread/resume');
  server.handlers.set('thread/resume', () => { throw refusal('attachment_capacity'); });
  let visible = true;
  const opening = server.client.ensureAttached('A', () => visible);
  const resume = await server.waitFor('thread/resume', 1);
  visible = false;
  server.reply(resume);
  await expect(opening).rejects.toThrow(/Operation rejected/);
  await server.client.loadInitialTrace('A');
  expect(server.client.getSnapshot().views.A.passiveHistory).toBe('capacity');
  expect(server.requests.filter(row => row.request.method === 'session/traceHistory')).toHaveLength(1);
  expect(mutations(server)).toEqual(['thread/resume']);
});

it('a passive history window can page forward again after replacing a full cache', async () => {
  const server = new Server();
  await server.connect();
  server.handlers.set('thread/resume', () => { throw refusal('attachment_capacity'); });
  server.handlers.set('session/history', request => {
    if (request.method !== 'session/history') throw Error('history');
    const { at, limit } = request.params;
    const start = at.type === 'newer' ? Number(at.after) + 1 : Number(at.type === 'older' ? at.before : 993) - limit;
    const rows = Array.from({ length: limit }, (_, index) => message(String(start + index), 'Body', 'user'));
    const result = historyOf(rows, String(start));
    return { ...result, window: { ...result.window, newer_cursor: start === 961 ? null : String(start + limit - 1) } };
  });
  await expect(server.client.attach('A')).rejects.toThrow(/Operation rejected/);
  const history = () => server.client.getSnapshot().views.A.preview?.history;
  await vi.waitFor(() => expect(history()?.loading).toBe(false));
  expect(history()?.page.entries).toHaveLength(512);
  await server.client.loadEarlierPreview('A');
  expect(history()?.window?.newer_cursor).toBe('480');
  await server.client.loadLaterPreview('A');
  expect(history()?.page.entries?.at(-1)?.cursor).toBe('512');
  expect(history()?.window?.newer_cursor).toBe('512');
  server.client.disconnect();
});

it('opens Tool inspection from a passive transcript and returns to the latest Trace without resuming', async () => {
  const server = new Server();
  server.idleHistory.add('A');
  const saved = server.snapshots.get('A')!;
  const occurrence = { locator: { type: 'by_message_id' as const, message_id: 'assistant-7' }, block_index: 0 };
  saved.transcript.entries = [message('1', 'Run a tool', 'user'), {
    cursor: '2',
    item: { type: 'message', message: { role: 'assistant', id: 'assistant-7', content: [
      { type: 'tool_call', id: 'call-7', tool_id: 'tool-bash', name: 'example-tool', arguments: {} },
    ] } },
    tool_calls: [{ committed_result_deferred: false, occurrence, assembly_complete: true, message_id: 'assistant-7', block_index: 0,
      call_id: 'call-7', tool_id: 'tool-bash', name: 'example-tool',
      state: { type: 'settled', arguments: '{}', result: { status: { type: 'success' }, duration_ms: '1' } },
    }],
  }];
  server.handlers.set('session/traceHistoryLocateTool', request => {
    expect(request.params).toEqual({ session_id: 'A', node_id: 'node-A', locator: { occurrence, call_id: 'call-7', tool_id: 'tool-bash' } });
    return { type: 'trace_tool_location', location: { record_id: 'trace:7', page: traceHistoryOf([traceTool(7)], null).page } };
  });
  server.handlers.set('session/traceHistory', () => traceHistoryOf([traceRecord(10)], null));
  await server.connect();
  await server.client.browseHistory('A', () => true);
  const onMode = vi.fn();
  const conversation = (mode: 'chat' | 'trajectory') =>
    <ConversationLive client={server.client} sessionId="A" mode={mode} disabled={false} onMode={onMode} onHistorical={() => {}}/>;
  const ui = await act(async () => render(conversation('chat')));
  fireEvent.click(await ui.findByRole('button', { name: /example-tool/ }));
  fireEvent.click(await ui.findByRole('button', { name: 'Inspect' }));
  await waitFor(() => expect(onMode).toHaveBeenCalledWith('trajectory'));
  await act(async () => ui.rerender(conversation('trajectory')));
  const cache = () => server.client.getSnapshot().views.A.tracePreview?.cache;
  expect(cache()?.selection?.id).toBe('trace:7');
  fireEvent.click(await ui.findByRole('button', { name: 'Return to latest' }));
  await waitFor(() => expect(cache()?.page.records[0]?.id).toBe('trace:10'));
  expect(cache()?.located).toBeUndefined();
  expect(mutations(server)).toEqual([]);
  server.client.disconnect();
});
