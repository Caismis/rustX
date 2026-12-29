import { afterEach, expect, it } from 'vitest';
import type { RuntimeClientTranscriptEntry } from '../../protocol/app-server/v108';
import { Server, snapshot, readingWindow } from './fixture';
import { HISTORY_PAGE_MAX_BYTES, acceptOlderTranscriptPage, prependTranscript, refreshTranscript, replaceTranscript, transcriptCoverageComplete, transcriptRepairs } from '../src/client/transcript';
const entry = (n: number): RuntimeClientTranscriptEntry => ({ cursor: String(n), item: { type: 'message', message: { id: `m${n}`, role: 'assistant', content: [{ type: 'text', text: `Message ${n}` }] } } });
let server: Server;
afterEach(() => server?.client.disconnect());
it('prepends overlapping pages exactly once and retains native numeric order', () => {
  const first = replaceTranscript({ entries: [entry(10), entry(11)], next_cursor: '10' });
  const next = prependTranscript(first, { entries: [entry(9), entry(10)], next_cursor: '9' });
  expect(next.page.entries?.map(item => item.cursor)).toEqual(['9', '10', '11']);
  expect(prependTranscript(next, { entries: [entry(9), entry(10)], next_cursor: '9' })).toEqual(next);
  expect(prependTranscript(next, { entries: [] }).page.next_cursor).toBeUndefined();
});
it('uses a sparse native page and its terminal cursor as coverage', () => {
  const live = replaceTranscript({ entries: [entry(91), entry(109)], next_cursor: '91' });
  const earlier = acceptOlderTranscriptPage(live, [{ before: '91', page: { entries: [entry(12), entry(58)], next_cursor: null } }]);
  expect(earlier.page.entries?.map(row => row.cursor)).toEqual(['12', '58', '91', '109']);
  expect(earlier.page.next_cursor).toBeNull();
  expect(transcriptCoverageComplete(earlier)).toBe(true);
});
it('ordinary live refresh retains provable overlap; a forward head slide retains loaded history', () => {
  const first = replaceTranscript({ entries: [entry(8), entry(9)], next_cursor: '8' });
  const live = refreshTranscript(first, { entries: [entry(9), entry(10)], next_cursor: '9' });
  expect(live.epoch).toBe(first.epoch);
  expect(live.page.entries?.map(item => item.cursor)).toEqual(['8', '9', '10']);
  const slid = refreshTranscript(live, { entries: [entry(20)], next_cursor: '20' });
  expect(slid.epoch).toBe(live.epoch);
  expect(slid.page.entries?.map(item => item.cursor)).toEqual(['8', '9', '10', '20']);
  expect(slid.page.next_cursor).toBe('8');
  const divergent = (n: number): RuntimeClientTranscriptEntry => ({ cursor: String(n), item: { type: 'message', message: { id: `other-${n}`, role: 'assistant', content: [{ type: 'text', text: `Other ${n}` }] } } });
  const rewritten = refreshTranscript(slid, { entries: [divergent(9), divergent(20)], next_cursor: '9' });
  expect(rewritten.epoch).toBeGreaterThan(slid.epoch);
  expect(rewritten.page.entries?.map(item => item.cursor)).toEqual(['9', '20']);
});
it('a live message arriving during older read survives and advances only the live cursor', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), transcript: { entries: [entry(10)], next_cursor: '10' } });
  await server.attached('A'); server.held.add('session/history');
  const initialCursor = server.client.getSnapshot().views.A.cursor;
  const older = server.client.loadEarlier('A'); const request = await server.waitForWindow(1);
  expect(request.params).toMatchObject({ at: { type: 'older', before: '10' } });
  await server.update('A', { ...snapshot(), transcript: { entries: [entry(10), entry(11)], next_cursor: '10' } });
  const live = server.client.getSnapshot().views.A.cursor;
  server.socket.success(request, { type: 'session_history', conversation_id: 'conversation-A', window: readingWindow({ entries: [entry(8), entry(9)] }) }); await older;
  const view = server.client.getSnapshot().views.A;
  expect(view.cursor).toBe(live);
  expect(live).not.toBe(initialCursor);
  expect(view.history?.page.entries?.map(entry => entry.cursor)).toEqual(['8', '9', '10', '11']);
  await server.client.loadEarlier('A');
  expect(server.windowRequests()).toHaveLength(1);
});
it('resync fences an older read even when snapshot refresh installs the same content', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), transcript: { entries: [entry(10)], next_cursor: '10' } });
  await server.attached('A'); server.held.add('session/history');
  const older = server.client.loadEarlier('A'); const request = await server.waitForWindow(1);
  server.socket.deliver({ jsonrpc: '2.0', method: 'session/resyncRequired', params: { target: server.target('A'), after_cursor: '0', earliest_serviceable: '1' } });
  await server.client.refresh('A');
  server.socket.success(request, { type: 'session_history', conversation_id: 'conversation-A', window: readingWindow({ entries: [entry(9)] }) }); await older;
  expect(server.client.getSnapshot().views.A.history?.page.entries).toEqual([entry(10)]);
});
it('reconnect replaces historical read caches without replay', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), transcript: { entries: [entry(10)], next_cursor: '10' } });
  await server.attached('A'); server.held.add('session/history');
  const older = server.client.loadEarlier('A');
  const request = await server.waitForWindow(1); const old = server.socket;
  await server.connect(); await older;
  old.success(request, { type: 'session_history', conversation_id: 'conversation-A', window: readingWindow({ entries: [entry(9)] }) });
  expect(server.client.getSnapshot().views.A.history?.page.entries).toEqual([entry(10)]);
});
it('reattachment in the same connection rejects the old page and duplicate load gestures coalesce', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), transcript: { entries: [entry(10)], next_cursor: '10' } });
  await server.attached('A'); server.held.add('session/history');
  const older = server.client.loadEarlier('A'); await server.client.loadEarlier('A');
  const request = await server.waitForWindow(1);
  await server.client.release('A'); await server.client.attach('A');
  server.socket.success(request, { type: 'session_history', conversation_id: 'conversation-A', window: readingWindow({ entries: [entry(9)] }) }); await older;
  expect(server.client.getSnapshot().views.A.history?.page.entries).toEqual([entry(10)]);
  expect(server.windowRequests()).toHaveLength(1);
});

it('fresh native Tool projections replace overlaps while unresolved old rows remain available for silent rereading', () => {
  const call = entry(8);
  call.tool_calls = [{committed_result_deferred:false,occurrence:{locator:{type:'by_message_id' as const,message_id:'m8'},block_index:0},assembly_complete:true, message_id: 'm8', block_index: 0, call_id: 'native-call', tool_id: 'tool-bash', name: 'bash', state: { type: 'assembled', arguments: "{}" } }];
  const first = replaceTranscript({ entries: [call, entry(9)], next_cursor: '8' });
  const rebased = refreshTranscript(first, { entries: [entry(9), entry(10)], next_cursor: '9' });
  expect(rebased.page.entries).toEqual([call, entry(9), entry(10)]);
  expect(rebased.epoch).toBe(first.epoch);
  expect(rebased.error).toBeUndefined();
  expect(transcriptRepairs(rebased, { entries: [entry(9), entry(10)] })).toEqual([call]);
  const settled = structuredClone(call);
  settled.tool_calls![0].state = { type: 'settled', arguments: "{}", result: { status: { type: 'success' }, duration_ms: "1" } };
  const repaired = refreshTranscript(first, { entries: [settled, entry(9)], next_cursor: '8' });
  expect(repaired.page.entries![0].tool_calls![0].state.type).toBe('settled');
});

it('reserves window replacement for explicit navigation when another page would evict the live head', () => {
  const latest = replaceTranscript({ entries: Array.from({ length: 488 }, (_, i) => entry(633 + i)), next_cursor: '633' });
  const page = { entries: Array.from({ length: 32 }, (_, i) => entry(601 + i)), next_cursor: '601' };
  const earlier = [{ before: '633', page, window: readingWindow(page) }];
  const opening = { ...latest, initialLoading: true };
  expect(acceptOlderTranscriptPage(opening, earlier).page).toEqual(latest.page);
  expect(prependTranscript(opening, page).page).toEqual(latest.page);
  expect(acceptOlderTranscriptPage(latest, earlier).window?.page).toEqual(page);
});

it('charges retained history by UTF-8 bytes across multibyte pages', () => {
  const text = '界'.repeat(9000);
  let cache = replaceTranscript({ entries: [], next_cursor: '513' });
  for (let end = 513; end > 1; end -= 32) {
    const page = { entries: Array.from({ length: 32 }, (_, i) => {
      const row = entry(end - 32 + i);
      if (row.item.type === 'message' && row.item.message.role === 'assistant') row.item.message.content = [{ type: 'text', text }];
      return row;
    }), next_cursor: String(end - 32) };
    cache = acceptOlderTranscriptPage({ ...cache, initialLoading: true }, [{ before: String(end), page, window: readingWindow(page) }]);
  }
  const bytes = new TextEncoder().encode(JSON.stringify(cache.page)).length;
  expect(bytes).toBeLessThanOrEqual(HISTORY_PAGE_MAX_BYTES);
  expect(cache.page.entries?.at(-1)?.cursor).toBe('512');
  expect(cache.page.entries?.length).toBeGreaterThan(32);
});
