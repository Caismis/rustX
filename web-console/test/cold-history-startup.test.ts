import { afterEach, expect, it, vi } from 'vitest';
import type { RuntimeClientTranscriptEntry } from '../../protocol/app-server/v102';
import { Server } from './fixture';

let server: Server;
afterEach(() => server?.client.disconnect());

const row = (cursor: number): RuntimeClientTranscriptEntry => ({
  cursor: String(cursor),
  item: { type: 'message', message: { id: `message-${cursor}`, role: 'assistant', content: [{ type: 'text', text: `Historical answer ${cursor}` }] } },
  turn_process: {
    conversation_id: 'conversation-A', attempt_id: cursor < 40 ? 'attempt-early' : 'attempt-late', control_cursor: String(cursor), outcome: 'completed',
    message_count: 1, tool_call_count: 0, final_message_locator: null, final_message_id_deferred: false, final_message_id_source: null,
  },
});
const historyOf = (entries: RuntimeClientTranscriptEntry[], next: string | null) => ({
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
