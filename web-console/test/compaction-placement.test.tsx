import { act, cleanup, fireEvent, render, renderHook, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { RuntimeClientTranscriptEntry } from '../../protocol/app-server/v108';
import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { CompactionCheckpoint } from '../src/app/agent/CompactionCheckpoint';
import { useCompactionHistory } from '../src/app/agent/useCompactionHistory';
import { installTranscriptWindow } from '../src/client/transcript';
import { projectionHead, readingWindow, Server, snapshot } from './fixture';

afterEach(cleanup);
const entry = (cursor: string, text: string): RuntimeClientTranscriptEntry => ({ cursor, item: { type: 'message', message: { role: 'assistant', id: `message-${cursor}`, content: [{ type: 'text', text }] } } });
const marker = (id: string, anchor: string) => {
  const head = { ...projectionHead(`Summary ${id}`), checkpoint_id: id, activation_id: id, transcript_anchor: anchor };
  return { head, content: <CompactionCheckpoint head={head}/> };
};
const before = (a: Element, b: Element) => expect(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

it('keeps each checkpoint after its original response tail through later replies and a second compaction', () => {
  const first = entry('10', 'First answer'), second = entry('20', 'Next answer');
  first.completed_response = { closing_locator: { type: 'by_message_id', message_id: 'message-10' }, retry_locator: { type: 'by_message_id', message_id: 'user' }, deferred_fields: [], closing_message_id: 'message-10', origin: { conversation_id: 'original', attempt_id: 'first' }, surface_revision: '2', retry_message_id: 'user', completed_at: '2026-10-20T00:00:00Z' };
  const marks = [marker('1', '10')];
  const ui = render(<AgentTranscript snapshot={{ ...snapshot(), messages: [], transcript: { entries: [first] } }} compactions={marks}/>);
  const checkpoint = ui.container.querySelector('[data-compaction-checkpoint="1"]')!;
  before(ui.container.querySelector('[data-turn-tail]')!, checkpoint);
  fireEvent.click(ui.getByRole('button', { name: 'Context compacted · View compaction summary' }));
  ui.rerender(<AgentTranscript snapshot={{ ...snapshot(), messages: [], transcript: { entries: [first, second, entry('30', 'Latest answer')] } }} compactions={[...marks, marker('2', '20')]}/>);
  expect(ui.container.querySelector('[data-compaction-checkpoint="1"]')).toBe(checkpoint);
  expect(ui.getByText('Summary 1')).toBeTruthy();
  before(checkpoint, ui.getByText('Next answer'));
  before(ui.getByText('Next answer'), ui.container.querySelector('[data-compaction-checkpoint="2"]')!);
  before(ui.container.querySelector('[data-compaction-checkpoint="2"]')!, ui.getByText('Latest answer'));
});

it('does not append out-of-window checkpoints or put gap markers beside unrelated messages', () => {
  const old = entry('10', 'Old answer'), live = entry('90', 'Live answer');
  const history = installTranscriptWindow({ ...readingWindow({ entries: [old], next_cursor: '10' }), newer_cursor: '10' });
  const ui = render(<AgentTranscript snapshot={{ ...snapshot(), messages: [], transcript: { entries: [live], next_cursor: '90' } }} history={history} loadLater={vi.fn()} compactions={[marker('1', '5'), marker('2', '10'), marker('3', '50'), marker('4', '90'), marker('5', '95')]}/>);
  expect([...ui.container.querySelectorAll('[data-compaction-checkpoint]')].map(el => el.getAttribute('data-compaction-checkpoint'))).toEqual(['2', '4']);
  before(ui.container.querySelector('[data-compaction-checkpoint="2"]')!, ui.container.querySelector('[data-chat-history-boundary]')!);
  before(ui.getByText('Live answer'), ui.container.querySelector('[data-compaction-checkpoint="4"]')!);
});

it('keeps inherited checkpoints before new branch messages and orders checkpoints sharing a position', () => {
  const ui = render(<AgentTranscript snapshot={{ ...snapshot(), messages: [], transcript: { inherited_through: '10', entries: [entry('10', 'Inherited answer'), entry('20', 'Branch answer')] } }} compactions={[marker('2', '10'), marker('1', '10')]}/>);
  expect([...ui.container.querySelectorAll('[data-compaction-checkpoint]')].map(el => el.getAttribute('data-compaction-checkpoint'))).toEqual(['1', '2']);
  before(ui.container.querySelector('[data-compaction-checkpoint="2"]')!, ui.getByText('Branch answer'));
});

it('splits process steps at an automatic checkpoint rather than collecting later reasoning above it', () => {
  const first = entry('10', ''), later = entry('20', '');
  const process = { conversation_id: 'original', attempt_id: 'attempt', final_message_id_deferred: false, outcome: 'completed' as const, control_cursor: '10', tool_call_count: 0, message_count: 2 };
  for (const [row, text] of [[first, 'Before compression'], [later, 'After compression']] as const) {
    row.turn_process = process;
    if (row.item.type === 'message' && row.item.message.role === 'assistant') row.item.message.content = [{ type: 'reasoning', text }];
  }
  const ui = render(<AgentTranscript snapshot={{ ...snapshot(), messages: [], transcript: { entries: [first, later] } }} compactions={[marker('1', '10')]}/>);
  const checkpoint = ui.container.querySelector('[data-compaction-checkpoint]')!;
  before(ui.getByText('Before compression'), checkpoint);
  before(checkpoint, ui.getByText('After compression'));
});

it('returns to the immediately preceding summaries when byte-limited replies end early', async () => {
  const server = new Server(); await server.attached('A');
  try {
    const heads = Array.from({ length: 32 }, (_, i) => marker(String(i + 1), String(i + 1)).head);
    server.snapshots.set('A', { ...snapshot(), context: { compaction_count: 32, compaction_in_progress: false, projection_head: heads[31] } });
    await server.client.refresh('A');
    server.handlers.set('session/projections', request => {
      if (request.method !== 'session/projections') throw Error('method');
      const start = Number(request.params.after), end = Math.min(start + Math.min(3, request.params.limit!), heads.length);
      return { type: 'projections', page: { records: heads.slice(start, end), next_activation: end < heads.length ? String(end) : null } };
    });
    const ui = renderHook(() => useCompactionHistory(server.client, 'A', true));
    await waitFor(() => expect(ui.result.current.earlier).toBeDefined());
    await act(async () => ui.result.current.earlier!());
    await waitFor(() => expect(ui.result.current.markers.map(item => item.head.activation_id)).toEqual([...heads.slice(0, 16), heads[31]!].map(head => head.activation_id)));
    await act(async () => ui.result.current.later!());
    await waitFor(() => expect(ui.result.current.markers.map(item => item.head.activation_id)).toEqual(heads.slice(16).map(head => head.activation_id)));
  } finally { server.client.disconnect(); }
});

it('reads one bounded native checkpoint page, navigates explicitly, and rejects replaced attachment reads', async () => {
  const server = new Server(); await server.attached('A');
  try {
    const heads = Array.from({ length: 32 }, (_, i) => marker(String(i + 1), String((i + 1) * 10)).head);
    const latest = heads.at(-1)!;
    server.snapshots.set('A', { ...snapshot(), context: { compaction_count: 32, compaction_in_progress: false, projection_head: latest } });
    await server.client.refresh('A');
    const read = vi.spyOn(server.client, 'projections').mockImplementation(async (_id, after) => ({ records: heads.slice(Number(after), Number(after) + 16), next_activation: after === '0' ? '16' : null }));
    const ui = renderHook(() => useCompactionHistory(server.client, 'A', true));
    await waitFor(() => expect(ui.result.current.markers.map(item => item.head.activation_id)).toEqual(heads.slice(16).map(head => head.activation_id)));
    expect(read.mock.calls).toEqual([['A', '16']]);
    await act(async () => { ui.result.current.earlier!(); });
    await waitFor(() => expect(ui.result.current.markers.map(item => item.head.activation_id)).toEqual([...heads.slice(0, 16), latest].map(head => head.activation_id)));
    expect(read.mock.calls).toEqual([['A', '16'], ['A', '0']]);
    await act(async () => { ui.result.current.later!(); });
    await waitFor(() => expect(ui.result.current.busy).toBe(false));
    expect(read.mock.calls).toEqual([['A', '16'], ['A', '0'], ['A', '16']]);
    const finishes: ((page: { records: typeof heads; next_activation: null }) => void)[] = [];
    read.mockImplementation(() => new Promise(resolve => { finishes.push(resolve); }));
    await act(async () => { await server.client.release('A'); await server.client.attach('A'); });
    await waitFor(() => expect(finishes.length).toBeGreaterThan(0));
    await act(async () => { await server.client.release('A'); });
    await act(async () => { for (const finish of finishes) finish({ records: heads.slice(16), next_activation: null }); });
    expect(ui.result.current.markers).toEqual([]);
  } finally { server.client.disconnect(); }
});

it('clears a projection history error and blocks navigation and duplicate retries while reading', async () => {
  const server = new Server(); await server.attached('A');
  try {
    const latest = marker('20', '100').head;
    await server.update('A', { ...snapshot(), context: { compaction_count: 20, compaction_in_progress: false, projection_head: latest } });
    let finish!: (page: { records: typeof latest[]; next_activation: null }) => void;
    const read = vi.spyOn(server.client, 'projections')
      .mockRejectedValueOnce(new Error('projection read failed'))
      .mockImplementation(() => new Promise(resolve => { finish = resolve; }));
    const ui = renderHook(() => useCompactionHistory(server.client, 'A', true));
    await waitFor(() => expect(ui.result.current.error).toContain('projection read failed'));
    expect(ui.result.current.busy).toBe(false);
    act(() => ui.result.current.retry());
    await waitFor(() => expect(read).toHaveBeenCalledTimes(2));
    expect(ui.result.current.busy).toBe(true);
    expect(ui.result.current.error).toBeUndefined();
    expect(ui.result.current.earlier).toBeUndefined();
    expect(ui.result.current.later).toBeUndefined();
    act(() => ui.result.current.retry());
    expect(read).toHaveBeenCalledTimes(2);
    await act(async () => finish({ records: [latest], next_activation: null }));
    expect(ui.result.current.busy).toBe(false);
    expect(ui.result.current.error).toBeUndefined();
    expect(ui.result.current.earlier).toBeTypeOf('function');
  } finally { server.client.disconnect(); }
});

it('pages byte-limited summaries at the idle history cut, retains the active checkpoint and never resumes execution', async () => {
  const server = new Server();
  await server.connect();
  try {
    server.idleHistory.add('A');
    const read = readingWindow({ entries: [] }).cut;
    const source_cut = { read, ledger_through: read.ledger_through, transcript_total: read.transcript_total, surface_revision: read.surface_revision, inherited_through: '0' };
    const read_cut = { source_cut, conversation_id: read.conversation_id, through: read.journal, domain_revisions: {}, collection_cuts: {} };
    server.handlers.set('session/history', () => ({ type: 'session_history', conversation_id: read.conversation_id,
      window: readingWindow({ source_cut, entries: [entry('19', 'Latest answer')] }) }));
    const heads = Array.from({ length: 19 }, (_, i) => marker(String(19 - i), String(19 - i)).head);
    const offsets: number[] = [];
    server.handlers.set('session/historyPage', request => {
      if (request.method !== 'session/historyPage') throw Error('method');
      const { domain, offset, limit, cut } = request.params;
      expect(cut).toEqual({ conversation_id: read.conversation_id, through: read.through });
      expect(domain).toEqual('projections');
      offsets.push(offset);
      const items = heads.slice(offset, offset + Math.min(5, limit)).map((value, i) => ({
        value, identity: value.activation_id, offset: String(offset + i), content: [], deferred: false,
      }));
      const next = offset + items.length;
      return { type: 'checkpoint_page', page: { read_cut, domain, total: String(heads.length), items, next_offset: next < heads.length ? String(next) : null } };
    });
    await server.client.browseHistory('A', () => true);
    const ui = renderHook(() => useCompactionHistory(server.client, 'A', true));
    await waitFor(() => expect(ui.result.current.markers.map(item => item.head)).toEqual(heads.slice(0, 16).reverse()));
    const card = render(<CompactionCheckpoint head={ui.result.current.markers.at(-1)!.head}/>);
    fireEvent.click(card.getByRole('button', { name: 'Context compacted · View compaction summary' }));
    expect(card.getByText('Summary 19')).toBeTruthy();
    ui.rerender();
    expect(offsets).toEqual([0, 5, 10, 15]);
    await act(async () => ui.result.current.earlier!());
    await waitFor(() => expect(ui.result.current.markers.map(item => item.head)).toEqual([...heads.slice(16).reverse(), heads[0]!]));
    expect(ui.result.current.earlier).toBeUndefined();
    await act(async () => ui.result.current.later!());
    await waitFor(() => expect(ui.result.current.markers.map(item => item.head)).toEqual(heads.slice(0, 16).reverse()));
    expect(offsets).toEqual([0, 5, 10, 15, 16, 0, 5, 10, 15]);
    server.held.add('session/historyPage');
    await act(async () => ui.result.current.earlier!());
    const pending = await server.waitFor('session/historyPage', offsets.length + 1);
    await act(async () => { await server.client.release('A'); server.reply(pending); });
    expect(ui.result.current.markers).toEqual([]);
    expect(server.requests.filter(({ request }) => ['thread/resume', 'session/projections'].includes(request.method))).toEqual([]);
  } finally { server.client.disconnect(); }
});
