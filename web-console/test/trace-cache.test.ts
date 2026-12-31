import {traceRefreshed} from './fixture';
import{traceReceipt}from'./fixture';
import { afterEach, expect, it } from 'vitest';
import { RpcFailure } from '../src/client/errors';
import { Server, snapshot,checkpoint } from './fixture';
import { beginTraceDetail, completeTraceDetail, fillTraceGap, prependTrace, readTraceWindow, refreshTrace, replaceTrace, selectTrace,traceInterestBatches, traceInterests, TRACE_DETAIL_LIMIT, TRACE_DETAIL_MAX_BYTES } from '../src/client/trace';
import { requestDetail as detail, traceRecord as entry } from './trace-fixture';
const rootCut=()=>checkpoint(snapshot()).read_cut;
let server: Server;
afterEach(() => server?.client.disconnect());
it('lifecycle updates preserve a bounded history and the continuation to the evicted row', async () => {
  server=new Server();let tail=512;
  const record=(n:number)=>entry(n,{state:n>=504&&n<=512?'running':'completed'});
  server.snapshots.set('A',{...snapshot(),trace:{read_cut:rootCut(),records:Array.from({length:32},(_,i)=>record(481+i)),next_cursor:'trace:481'}});
  server.handlers.set('session/trace',request=>{
    if(request.method!=='session/trace')throw Error('Trace fixture method');
    const end=request.params.before==null?tail+1:Number(request.params.before.slice(6));
    const start=Math.max(1,end-request.params.limit);
    return {refreshed:traceRefreshed(request),type:'trace',page:{read_cut:{...rootCut(),through:tail===512?'0':'1'},records:Array.from({length:end-start},(_,i)=>record(start+i)),next_cursor:start>1?`trace:${start}`:null}};
  });
  await server.attached('A');
  await server.client.loadEarlierTrace('A');
  const older = server.requests.filter(row => row.request.method === 'session/trace' && row.request.params.before);
  expect(older).toHaveLength(4);
  expect(server.client.getSnapshot().views.A.trace?.page.records).toHaveLength(160);
  for (let i = 0; i < 3; i++) await server.client.loadEarlierTrace('A');
  expect(server.client.getSnapshot().views.A.trace?.page.records).toHaveLength(512);
  tail=513;
  server.advanceJournal('1');
  await server.client['traces']['traceReads'].get('A')!.work;
  const latest = server.client.getSnapshot().views.A.trace!;
  expect(latest.page.records.map(row => row.id)).toEqual(Array.from({ length: 512 }, (_, i) => 'trace:' + (2 + i)));
  expect(latest.page.next_cursor).toBe('trace:2');
  expect(Object.keys(latest.readCuts ?? {})).toHaveLength(512);
  await server.client.loadEarlierTrace('A');
  const earlier = server.client.getSnapshot().views.A.trace!;
  expect(earlier.page.records[0]!.id).toBe('trace:1');
  expect(earlier.page.records.at(-1)!.id).toBe('trace:513');
  expect(earlier.gaps).toHaveLength(1);
  expect(server.client.getSnapshot().views.A.trace?.error).toBeUndefined();
});
it('a later automatic overlapping Trace repair clears its failure and retains pending old-cut detail', async () => {
  server=new Server();
  server.snapshots.set('A',{...snapshot(),trace:{read_cut:rootCut(),records:[entry(9),entry(10)],next_cursor:'trace:9'}});
  await server.attached('A');
  server.held.add('session/trace');server.held.add('session/traceHistoryDetail');
  const pending=server.client.loadTraceDetail('A','trace:9');
  const detailRequest=await server.waitFor('session/traceHistoryDetail',1);
  const before=server.client.getSnapshot().views.A.trace!;
  const emit = (cursor:string) => server.advanceJournal(cursor);
  emit('1');
  const failed=await server.waitFor('session/trace',1);
  const failedWork=server.client['traces']['traceReads'].get('A')!.work.catch(()=>{});
  server.socket.deliver({jsonrpc:'2.0',id:failed.id,error:{code:-32000,message:'Automatic Trace repair unavailable',data:{kind:'operation_failed'}}});
  await failedWork;
  expect(server.client.getSnapshot().views.A.trace?.error).toContain('Automatic Trace repair unavailable');
  emit('2');
  const repair=await server.waitFor('session/trace',2);
  const work=server.client['traces']['traceReads'].get('A')!.work;
  server.socket.success(repair,{refreshed:traceRefreshed(repair),type:'trace',page:{read_cut:{...rootCut(),through:'2'},records:[entry(10),entry(11)]}});
  await work;
  const repaired=server.client.getSnapshot().views.A.trace!;
  expect(repaired.error).toBeUndefined();
  expect(repaired.page.records.map(row=>row.id)).toEqual(['trace:9','trace:10','trace:11']);
  expect(repaired.page.next_cursor).toBe(before.page.next_cursor);
  expect(repaired.epoch).toBe(before.epoch);
  expect(repaired.readCuts?.['trace:9']).toEqual(before.readCuts?.['trace:9']);
  expect(repaired.details['trace:9']).toBe(before.details['trace:9']);
  expect(repaired.details['trace:9'].loading).toBe(true);
  server.socket.success(detailRequest,{type:'session_trace_history_detail',conversation_id:'conversation-A',page:traceReceipt(detail(9)).page});await pending;
  expect(server.client.getSnapshot().views.A.trace?.details['trace:9'].detail).toEqual(detail(9));
  expect(server.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(1);
  expect(server.requests.filter(row=>row.request.method==='session/traceHistoryDetail')).toHaveLength(1);
});
it('same-incarnation reattachment reads a fresh view and repairs the opened Trace head', async () => {
  server = new Server();
  await server.attached('A');
  server.held.add('session/trace');
  server.advanceJournal('1');
  const firstWork = server.client.loadInitialTrace('A');
  const first=await server.waitFor('session/trace',1);
  const page={read_cut:{...rootCut(),through:'1'},records:[entry(10),entry(11,{state:'running'})]};
  server.socket.success(first,{refreshed:traceRefreshed(first),type:'trace',page});await firstWork;
  expect(server.client.getSnapshot().views.A.snapshot?.trace.records).toEqual([]);
  expect(server.client.getSnapshot().views.A.trace?.page.records.at(-1)?.state).toBe('running');
  const originalTarget=server.target('A');
  await server.connect();
  await server.client.attach('A');
  expect(server.target('A').runtime_incarnation).toBe(originalTarget.runtime_incarnation);
  expect(server.target('A').attachment_id).not.toBe(originalTarget.attachment_id);
  expect(server.client.getSnapshot().views.A.observationState).toBe('following');
  expect(server.client.getSnapshot().views.A.cursor).toBe('1');
  expect(server.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(2);
  expect(server.requests.filter(row=>row.request.method==='session/trace')).toHaveLength(2);
  const repair=await server.waitFor('session/trace',2);
  const work=server.client['traces']['traceReads'].get('A')!.work;
  server.socket.success(repair,{refreshed:traceRefreshed(repair),type:'trace',page});await work;
  expect(server.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(2);
  expect(server.requests.filter(row=>row.request.method==='session/subscribe').at(-1)?.request.params).toMatchObject({after_cursor:'1'});
  expect(server.client.getSnapshot().views.A.cursor).toBe('1');
  expect(server.client.getSnapshot().views.A.trace?.page.records).toEqual(page.records);
});
it('a failed native Trace repair stays visible while Session follows and a later explicit retry succeeds', async () => {
  server = new Server();
  server.snapshots.set('A', {...snapshot(), trace:{records:[entry(10)], read_cut:rootCut()}});
  await server.attached('A');
  server.held.add('session/trace');
  server.advanceJournal('1');
  const failed = await server.waitFor('session/trace',1);
  const work = server.client['traces']['traceReads'].get('A')!.work.catch(()=>{});
  server.socket.deliver({jsonrpc:'2.0',id:failed.id,error:{code:-32000,message:'Trace read unavailable',data:{kind:'operation_failed'}}});
  await work;
  expect(server.client.getSnapshot().views.A.trace?.error).toContain('Trace read unavailable');
  expect(server.client.getSnapshot().views.A.cursor).toBe('1');
  const firstRetry = server.client.returnToLatestTrace('A');
  const retry = await server.waitFor('session/trace',2);
  server.socket.deliver({jsonrpc:'2.0',id:retry.id,error:{code:-32000,message:'Trace repair still unavailable',data:{kind:'operation_failed'}}});
  await firstRetry;
  expect(server.client.getSnapshot().views.A.trace?.error).toContain('Trace repair still unavailable');
  const laterRetry = server.client.returnToLatestTrace('A');
  const repaired = await server.waitFor('session/trace',3);
  const cut={...rootCut(),through:'1'};
  server.socket.success(repaired,{refreshed:traceRefreshed(repaired),type:'trace',page:{read_cut:cut,records:[entry(10),entry(11)]}});
  await laterRetry;
  expect(server.client.getSnapshot().views.A.trace?.error).toBeUndefined();
  expect(server.client.getSnapshot().views.A.trace?.readCuts?.['trace:11']).toEqual(cut);
  expect(server.client.getSnapshot().views.A.trace?.page.records.map(row=>row.id)).toEqual(['trace:10','trace:11']);
  expect(server.client.getSnapshot().views.A.cursor).toBe('1');
});
it('prepends overlapping pages exactly once and retains native numeric order', () => {
  const first = replaceTrace({ records: [entry(10), entry(11)], next_cursor: 'trace:10' });
  const next = prependTrace(first, { records: [entry(9), entry(10)], next_cursor: 'trace:9' });
  expect(next.page.records?.map(item => item.id)).toEqual(['trace:9', 'trace:10', 'trace:11']);
  expect(prependTrace(next, { records: [entry(9), entry(10)], next_cursor: 'trace:9' })).toEqual(next);
  expect(prependTrace(next, { records: [] }).page.next_cursor).toBeUndefined();
});
it('live refresh preserves loaded history and represents disjoint tails with native paging boundaries', () => {
  const first = replaceTrace({ records: [entry(8), entry(9)], next_cursor: 'trace:8' });
  const live = refreshTrace(first, { records: [entry(9), entry(10)], next_cursor: 'trace:9' });
  expect(live.epoch).toBe(first.epoch);
  expect(live.page.next_cursor).toBe(first.page.next_cursor);
  expect(live.page.records?.map(item => item.id)).toEqual(['trace:8', 'trace:9', 'trace:10']);
  const gap = refreshTrace(live, { records: [entry(20)], next_cursor: 'trace:20' });
  expect(gap.epoch).toBe(live.epoch);
  expect(gap.page.next_cursor).toBe('trace:8');
  expect(gap.page.records.map(item => item.id)).toEqual(['trace:8', 'trace:9', 'trace:10', 'trace:20']);
  expect(gap.gaps).toEqual([{ after: 'trace:10', before: 'trace:20', cursor: 'trace:20' }]);
});
it('a fuller head carries its own older boundary beyond a short checkpoint tail', () => {
  const retained = replaceTrace({ records: [entry(10)], next_cursor: null });
  const refreshed = refreshTrace(retained, { records: [entry(8), entry(9), entry(10)], next_cursor: 'trace:8' });
  expect(refreshed.page.records.map(record => record.id)).toEqual(['trace:8', 'trace:9', 'trace:10']);
  expect(refreshed.page.next_cursor).toBe('trace:8');
  expect(refreshed.epoch).toBe(retained.epoch);
  expect(refreshed.page.records[2]).toBe(retained.page.records[0]);
});
it('keeps both ends of a full window and fills the gap from the native cursor', () => {
  const full = replaceTrace({ records: Array.from({ length: 512 }, (_, i) => entry(i + 1)), next_cursor: 'trace:1' });
  const earlier = prependTrace(full, { records: [entry(0)] });
  expect(earlier.page.records).toHaveLength(512);
  expect(earlier.epoch).toBe(full.epoch);
  const gap = earlier.gaps![0]!;
  expect(gap).toEqual({ after: 'trace:479', before: 'trace:481', cursor: 'trace:481' });
  const filled = fillTraceGap(earlier, gap, { records: [entry(479), entry(480)], next_cursor: 'trace:479' });
  expect(filled.page.records.map(record => record.id)).toEqual(full.page.records.map(record => record.id));
  expect(filled.page.next_cursor).toBe('trace:1');
  expect(filled.gaps).toEqual([]);
});

it('charges UTF-8 summary bytes independently from the Trace row limit', () => {
  const record = (n: number) => entry(n, { preview: { text: '🌞'.repeat(5500), truncated: true } });
  let trace = replaceTrace({ records: [record(0)] });
  for (let first = 1; first < 448; first += 32) {
    const records = Array.from({ length: 32 }, (_, i) => record(first + i));
    trace = refreshTrace(trace, { records, next_cursor: records[0]!.position });
  }
  expect(new TextEncoder().encode(JSON.stringify(trace.page)).length).toBeLessThan(8 * 1024 * 1024);
  expect(trace.page.next_cursor).toBe(trace.page.records[0]!.position);
  expect(trace.page.records.at(-1)?.id).toBe('trace:448');
  const ids = new Set(trace.page.records.map(record => record.id));
  for (const gap of trace.gaps ?? []) {
    expect(ids.has(gap.before) && ids.has(gap.after)).toBe(true);
  }
});
it('rejects an opaque native continuation cycle without discarding the loaded ledger', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(100)], next_cursor: 'before-a' } });
  await server.attached('A');
  const previous = server.client.getSnapshot().views.A.trace!.page;
  server.handlers.set('session/trace', request => {
    if (request.method !== 'session/trace') throw Error('Expected Trace page');
    return {refreshed:traceRefreshed(request), type: 'trace', page: { read_cut: rootCut(), records: [entry(request.params.before === 'before-a' ? 90 : 80)], next_cursor: request.params.before === 'before-a' ? 'before-b' : 'before-a' } };
  });
  await expect(server.client.loadEarlierTrace('A')).rejects.toThrow('did not advance');
  expect(server.client.getSnapshot().views.A.trace!.page).toBe(previous);
  expect(server.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(2);
});
it('a live message arriving during older read survives and advances only the live cursor', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: 'trace:10' } });
  await server.attached('A'); server.held.add('session/trace');
  const initialCursor = server.client.getSnapshot().views.A.cursor;
  const older = server.client.loadEarlierTrace('A'); const request = await server.waitFor('session/trace', 1);
  expect(request.params).toMatchObject({ before: 'trace:10' });
  server.durableUpdate('A', {...server.snapshots.get('A')!, messages: [{id:'live-message',role:'user',source:'human',content:[]}]});
  const live = server.client.getSnapshot().views.A.cursor;
  server.socket.success(request, {refreshed:traceRefreshed(request), type: 'trace', page: {read_cut:rootCut(), records: [entry(8), entry(9)] } });
  const repair = await server.waitFor('session/trace', 2);
  server.socket.success(repair, {refreshed:traceRefreshed(repair), type: 'trace', page: {read_cut:rootCut(), records: [entry(10), entry(11)], next_cursor: 'trace:10' } }); await older;
  const view = server.client.getSnapshot().views.A;
  expect(view.cursor).toBe(live);
  expect(view.snapshot?.messages[0]?.id).toBe('live-message');
  expect(live).not.toBe(initialCursor);
  expect(view.trace?.page.records?.map(entry => entry.id)).toEqual(['trace:8', 'trace:9', 'trace:10', 'trace:11']);
  await server.client.loadEarlierTrace('A');
  expect(server.requests.filter(item => item.request.method === 'session/trace')).toHaveLength(2);
});
it('explicit refresh fences an older read even when snapshot refresh installs the same content', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: 'trace:10' } });
  await server.attached('A'); server.held.add('session/trace');
  const older = server.client.loadEarlierTrace('A'); const request = await server.waitFor('session/trace', 1);
  await server.client.refresh('A');
  server.socket.success(request, {refreshed:traceRefreshed(request), type: 'trace', page: {read_cut:rootCut(), records: [entry(9)] } }); await older;
  expect(server.client.getSnapshot().views.A.trace?.page.records).toEqual([entry(10)]);
});
it('reconnect replaces historical read caches without replay', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: 'trace:10' } });
  await server.attached('A'); server.held.add('session/trace');
  const older = server.client.loadEarlierTrace('A'); const rejected = expect(older).rejects.toThrow();
  const request = await server.waitFor('session/trace', 1); const old = server.socket;
  await server.connect(); await rejected;
  old.success(request, {refreshed:traceRefreshed(request), type: 'trace', page: {read_cut:rootCut(), records: [entry(9)] } });
  expect(server.client.getSnapshot().views.A.trace?.page.records).toEqual([entry(10)]);
});
it('reattachment in the same connection rejects the old page and duplicate load gestures coalesce', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: 'trace:10' } });
  await server.attached('A'); server.held.add('session/trace');
  const older = server.client.loadEarlierTrace('A'); await server.client.loadEarlierTrace('A');
  const request = await server.waitFor('session/trace', 1);
  await server.client.release('A'); await server.client.attach('A');
  server.socket.success(request, {refreshed:traceRefreshed(request), type: 'trace', page: {read_cut:rootCut(), records: [entry(9)] } }); await older;
  expect(server.client.getSnapshot().views.A.trace?.page.records).toEqual([entry(10)]);
  expect(server.requests.filter(item => item.request.method === 'session/trace')).toHaveLength(1);
});

it('native lifecycle patches repair selected history alongside a disjoint live tail', () => {
  const old = { ...entry(1), state: 'running' as const };
  const first = selectTrace(replaceTrace({ records: [old, entry(2)], next_cursor: 'trace:1' }), old.id);
  const updated = refreshTrace(first, { records: [entry(100)] }, [
    { fields:old.fields,collections:old.collections,id: old.id, location: old.location, state: 'completed', attachments: [], truncated: false, timing: { ...old.timing, duration_ms: '123' } },
  ]);
  expect(updated.epoch).toBe(first.epoch);
  expect(updated.page.next_cursor).toBe('trace:1');
  expect(updated.page.records.map(item => item.id)).toEqual(['trace:1', 'trace:2', 'trace:100']);
  expect(updated.selection).toMatchObject({ state: 'completed', timing: { ...old.timing, duration_ms: '123' } });
});

it('keeps the canonical input boundary when a lifecycle patch assigns its answering attempt', () => {
  const input = entry(1, {
    kind: 'user', request: null, location: {}, message_id: 'retained-input',
    collections: [{ domain: 'messages.ledger:4.blocks', total: '1', loaded: '0', revision: '1', next_offset: '0' }],
  });
  const history = selectTrace(replaceTrace({ records: [input] }), input.id);
  const location = { attempt_id: 'answering-attempt' };
  const refreshed = refreshTrace(history, { records: [] }, [{
    id: input.id, location, state: input.state, timing: input.timing,
    fields: [], collections: [], attachments: [], truncated: false,
  }], undefined, true);
  expect(refreshed.page.records).toEqual([{ ...input, location }]);
  expect(refreshed.selection).toEqual({ ...input, location });
});

it('repairs only the exact compaction row with its latest native phase', () => {
  const generating = { mode: 'proactive', status: { operation_id: 'op-1', admission_generation: '1', triggering_attempt_id: null,
    waiting_attempt_id: null, phase: 'generating', accepted_fragments: 0, diagnostic: null }, outcome: null } as const;
  const ready = { ...generating, status: { ...generating.status, phase: 'ready' as const } };
  const old = entry(1, { kind: 'compaction', request: null, state: 'running', compaction: generating });
  const unrelated = entry(2, { kind: 'compaction', request: null, compaction: { ...generating, status: { ...generating.status, operation_id: 'op-2' } } });
  const cache = selectTrace(replaceTrace({ records: [old, unrelated] }), old.id);
  const next = refreshTrace(cache, { records: [old, unrelated] }, [{
    fields: old.fields, collections: old.collections, id: old.id, location: old.location,
    state: 'pending', timing: old.timing, attachments: [], truncated: false, compaction: ready,
  }], undefined, true);
  expect(next.page.records[0].compaction).toEqual(ready);
  expect(next.selection?.compaction).toEqual(ready);
  expect(next.page.records[1].compaction).toEqual(unrelated.compaction);
});

it('paging completion repairs newly loaded interests after a terminal notification raced the page', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(100)], next_cursor: 'trace:100' } });
  await server.attached('A'); server.held.add('session/trace');
  const older = server.client.loadEarlierTrace('A');
  const request = await server.waitFor('session/trace', 1);
  const old = entry(1, { state: 'running' });
  server.advanceJournal('1');
  const live = await server.waitFor('session/trace', 2);
  const liveWork = server.client['traces']['traceReads'].get('A')!.work;
  server.socket.success(live, {refreshed:traceRefreshed(live), type: 'trace', page: {read_cut:rootCut(), records: [entry(100), entry(101)], next_cursor: 'trace:100', updates: [{
    fields:old.fields,collections:old.collections,id: old.id, location: old.location, state: 'completed', timing: old.timing, attachments: [], truncated: false,
  }] } });
  await liveWork;
  server.socket.success(request, {refreshed:traceRefreshed(request), type: 'trace', page: {read_cut:rootCut(), records: [old] } });
  const repair = await server.waitFor('session/trace', 3);
  expect(repair.params).toMatchObject({ records: ['trace:1', 'trace:100', 'trace:101'] });
  server.socket.success(repair, {refreshed:traceRefreshed(repair), type: 'trace', page: {read_cut:rootCut(), records: [entry(100), entry(101)], updates: [{ fields:old.fields,collections:old.collections,id: old.id, location: old.location, state: 'completed', timing: old.timing, attachments: [], truncated: false }] } });
  await older;
  expect(server.client.getSnapshot().views.A.trace?.page.records[0]).toMatchObject({ id: old.id, state: 'completed' });
  expect(server.requests.filter(item => item.request.method === 'session/checkpoint')).toHaveLength(1);

});

it('newly revealed prefix rows keep server order around stable overlap anchors', () => {
  const cache = replaceTrace({ records: [entry(1), entry(2), entry(100)], next_cursor: 'trace:1' });
  const refreshed = refreshTrace(cache, { records: [entry(98), entry(99), entry(100), entry(101)] });
  expect(refreshed.page.records.map(row => row.id)).toEqual(['trace:1', 'trace:2', 'trace:98', 'trace:99', 'trace:100', 'trace:101']);
  expect(refreshed.epoch).toBe(cache.epoch);
});

it('the first repaired tail restores older paging in a new resync epoch', () => {
  const old = replaceTrace({ records: [entry(1)], next_cursor: 'trace:1' });
  const empty = replaceTrace({ records: [], next_cursor: null }, old);
  const repaired = refreshTrace(empty, { records: [entry(100)], next_cursor: 'trace:100' });
  expect(repaired.epoch).toBe(empty.epoch);
  expect(repaired.epoch).toBeGreaterThan(old.epoch);
  expect(repaired.page.next_cursor).toBe('trace:100');
});

it('forty new anchors retain history, exact selection, and bounded interest batches', () => {
  const old = entry(4, { state: 'running' });
  const cache = selectTrace(replaceTrace({ records: [old, entry(8), entry(9), entry(10)], next_cursor: 'before-four' }), old.id);
  const committed = Array.from({ length: 40 }, (_, index) => entry(11 + index));
  const tail = { records: committed.slice(-32), next_cursor: 'before-nineteen' };
  const next = refreshTrace(cache, tail);
  expect(next.page.records).toEqual([...cache.page.records, ...tail.records]);
  expect(next.gaps).toEqual([{ after: 'trace:10', before: 'trace:19', cursor: 'before-nineteen' }]);
  expect(next.epoch).toBe(cache.epoch);
  expect(next.selection).toEqual(old);
  expect(traceInterests(next)[0]).toBe(old.position);
  const settled = refreshTrace(next, tail, [{ fields:old.fields,collections:old.collections,id: old.id, location: old.location, state: 'completed', timing: old.timing, attachments: [], truncated: false }]);
  expect(settled.selection).toMatchObject({ id: old.id, state: 'completed' });
  expect(settled.page.records.slice(-32)).toEqual(tail.records);
  expect(settled.page.records[0]).toMatchObject({id:old.id,state:'completed'});
  const batches=traceInterestBatches({ ...settled, page: { records: Array.from({ length: 1024 }, (_, i) => entry(i + 100)) } });
  expect(batches.flat()).toHaveLength(1025);
  expect(batches.every(batch=>batch.length<=8)).toBe(true);
});
it('disjoint appends preserve an in-flight older read and its native continuation', async () => {
  server = new Server(); server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(8), entry(9), entry(10)], next_cursor: 'before-eight' } });
  await server.attached('A'); server.held.add('session/trace');
  server.client.selectTrace('A', 'trace:8');
  const older = server.client.loadEarlierTrace('A'); const request = await server.waitFor('session/trace', 1);
  await server.update('A', { ...snapshot(), trace: { records: [entry(20), entry(21), entry(22)], next_cursor: 'before-twenty' } });
  server.socket.success(request, {refreshed:traceRefreshed(request), type: 'trace', page: {read_cut:rootCut(), records: [entry(7)] } });
  const repair = await server.waitFor('session/trace', 2);
  server.socket.success(repair, {refreshed:traceRefreshed(repair), type: 'trace', page: {read_cut:rootCut(), records: [entry(20), entry(21), entry(22)], next_cursor: 'before-twenty' } }); await older;
  const trace = server.client.getSnapshot().views.A.trace!;
  expect(trace.page.records.map(row => row.id)).toEqual(['trace:7', 'trace:8', 'trace:9', 'trace:10', 'trace:20', 'trace:21', 'trace:22']);
  expect(trace.selection?.id).toBe('trace:8');
  expect(trace.page.next_cursor).toBeUndefined();
  expect(trace.gaps).toEqual([{ after:'trace:10', before:'trace:20', cursor:'before-twenty' }]);
});

it('a detail reply is fenced by the epoch it was requested in', () => {
  const cache = selectTrace(replaceTrace({ records: [entry(1)], next_cursor: null }), 'trace:1');
  const requested = beginTraceDetail(cache, 'trace:1');
  expect(requested.details['trace:1']).toMatchObject({ epoch: cache.epoch, loading: true });
  const rebased = replaceTrace({ records: [entry(50)], next_cursor: null }, requested);
  expect(rebased.epoch).toBeGreaterThan(cache.epoch);
  const stale = completeTraceDetail(rebased, 'trace:1', cache.epoch, detail(1));
  expect(stale).toBe(rebased);
  const current = completeTraceDetail(rebased, 'trace:1', rebased.epoch, detail(1));
  expect(current.details['trace:1']?.detail).toEqual(detail(1));
});

it('detail retention is finite and never evicts the selected record', () => {
  let cache = replaceTrace({
    records: Array.from({ length: 20 }, (_, index) => entry(index)),
    next_cursor: null,
  });
  cache = selectTrace(cache, 'trace:0');
  for (let index = 0; index < 20; index += 1) {
    cache = completeTraceDetail(beginTraceDetail(cache, `trace:${index}`), `trace:${index}`, cache.epoch, detail(index));
  }
  expect(Object.keys(cache.details).length).toBeLessThanOrEqual(TRACE_DETAIL_LIMIT);
  expect(cache.details['trace:0']).toBeDefined();
});

it('a detail read is issued once per record and fetches on demand only', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: null } });
  await server.attached('A');
  server.traceDetails.set('trace:10', detail(10));
  expect(server.requests.filter(item => item.request.method === 'session/traceHistoryDetail')).toHaveLength(0);
  await server.client.loadTraceDetail('A', 'trace:10');
  await server.client.loadTraceDetail('A', 'trace:10');
  expect(server.requests.filter(item => item.request.method === 'session/traceHistoryDetail')).toHaveLength(1);
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']?.detail).toBeDefined();
});

it('a detail reply cannot attach to a different attachment target', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: null } });
  await server.attached('A');
  server.held.add('session/traceHistoryDetail');
  const pending = server.client.loadTraceDetail('A', 'trace:10');
  const request = await server.waitFor('session/traceHistoryDetail', 1);
  await server.client.release('A');
  await server.client.attach('A');
  server.socket.success(request, { type: 'session_trace_history_detail', conversation_id: 'conversation-A', page: traceReceipt(detail(10)).page });
  await pending;
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']?.detail).toBeUndefined();
});

it('a lifecycle-only repair preserves cached detail and its pending original read', async () => {
  server = new Server();
  const running = entry(1, { state: 'running' });
  server.snapshots.set('A', { ...snapshot(), trace: { records: [running] } });
  await server.attached('A');
  server.held.add('session/traceHistoryDetail');
  const pending = server.client.loadTraceDetail('A', running.id);
  const request = await server.waitFor('session/traceHistoryDetail', 1);
  await server.update('A', { ...snapshot(), trace: { records: [entry(1)] } });
  server.socket.success(request, { type: 'session_trace_history_detail', conversation_id: 'conversation-A', page: traceReceipt(detail(1)).page });
  await pending;
  expect(server.client.getSnapshot().views.A.trace?.details[running.id]?.detail).toEqual(detail(1));
  const cached = completeTraceDetail(replaceTrace({ records: [running] }), running.id, 1, detail(1));
  expect(refreshTrace(cached, { records: [entry(1)] }).details[running.id]).toBe(cached.details[running.id]);
});

it('a body update retains readable detail and coalesces changes while the replacement is in flight', () => {
  const original = entry(1), first = { ...original, preview: { text: 'New content', truncated: false } };
  const cached = completeTraceDetail(replaceTrace({ records: [original], read_cut: rootCut() }), original.id, 1, detail(1));
  const updated = refreshTrace(cached, { records: [first], read_cut: { ...rootCut(), through: '2' } });
  expect(updated.details[original.id]).toMatchObject({ stale: true, detail: detail(1) });
  const reading = beginTraceDetail(updated, original.id);
  expect(reading.details[original.id]).toMatchObject({ loading: true, stale: false, detail: detail(1) });
  const newer = refreshTrace(reading, { records: [{ ...first, preview: { text: 'Newest content', truncated: false } }] });
  expect(newer.details[original.id].read).toBe(reading.details[original.id].read);
  const completed = completeTraceDetail(newer, original.id, newer.epoch, detail(1, { truncated: true }));
  expect(completed.details[original.id]).toMatchObject({ stale: true, detail: { truncated: true } });
  const failed = completeTraceDetail(beginTraceDetail(completed, original.id), original.id, newer.epoch, undefined, 'Read failed');
  expect(failed.details[original.id]).toMatchObject({ loading: false, stale: false, error: 'Read failed', detail: { truncated: true } });
});

it('an advanced Journal cut refreshes a Compaction Call page with an unchanged record', () => {
  const record = entry(1, { kind: 'compaction', request: null, state: 'running',
    compaction: { mode: 'proactive', status: null, outcome: null } });
  const before = { ...rootCut(), through: '10' };
  const after = { ...before, through: '11' };
  const page = { ...traceReceipt(detail(1)).page, read_cut: before };
  const cache = completeTraceDetail(replaceTrace({ records: [record], read_cut: before }), record.id, 1,
    undefined, undefined, undefined, undefined, page);
  const updated = refreshTrace(cache, { records: [record], read_cut: after });
  expect(updated.readCuts?.[record.id]).toEqual(after);
  expect(updated.details[record.id]).toMatchObject({ stale: true, page });
  const loading = beginTraceDetail(updated, record.id);
  expect(loading.details[record.id]).toMatchObject({ loading: true, stale: false, page });
  const newer = { ...after, through: '12' };
  const advanced = refreshTrace(loading, { records: [record], read_cut: newer });
  const late = completeTraceDetail(advanced, record.id, advanced.epoch, undefined, undefined, undefined, undefined, { ...page, read_cut: after });
  expect(late.details[record.id]).toMatchObject({ stale: true, page: { read_cut: after } });
  expect(late.readCuts?.[record.id]).toEqual(newer);
});

it('Session-only enrichment preserves pending Trace page and detail reads and their authority', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: 'trace:10' } });
  await server.attached('A');
  server.held.add('session/trace'); server.held.add('session/traceHistoryDetail');
  const older = server.client.loadEarlierTrace('A');
  const page = await server.waitFor('session/trace', 1);
  const pendingDetail = server.client.loadTraceDetail('A', 'trace:10');
  const selected = await server.waitFor('session/traceHistoryDetail', 1);
  const before = server.client.getSnapshot().views.A;
  const published = checkpoint(before.snapshot!, '1');
  published.read_cut = before.checkpoint!.read_cut;
  server.socket.view(server.target('A'), published);
  const after = server.client.getSnapshot().views.A;
  expect(after.snapshot!.trace).toEqual(before.snapshot!.trace);
  expect(after.trace).toBe(before.trace);
  expect(after.cursor).toBe('1');
  server.socket.success(selected, { type: 'session_trace_history_detail', conversation_id: 'conversation-A', page: traceReceipt(detail(10)).page });
  await pendingDetail;
  server.socket.success(page, {refreshed:traceRefreshed(page), type: 'trace', page: {read_cut:rootCut(), records:[entry(9),entry(10)]} });
  const repair = await server.waitFor('session/trace', 2);
  server.socket.success(repair, {refreshed:traceRefreshed(repair), type: 'trace', page: {read_cut:rootCut(), records:[entry(10)]} });
  await older;
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']?.detail).toEqual(detail(10));
  expect(server.client.getSnapshot().views.A.trace?.page.records.map(row=>row.id)).toEqual(['trace:9','trace:10']);
  expect(server.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(1);
});

it('a replacement carrying an older Trace cut repairs it without cancelling pending detail', async () => {
  server = new Server();
  server.snapshots.set('A',{...snapshot(),trace:{records:[entry(10)],read_cut:rootCut()}});
  await server.attached('A');
  server.held.add('session/traceHistoryDetail');server.held.add('session/trace');
  const pending=server.client.loadTraceDetail('A','trace:10');
  const detailRequest=await server.waitFor('session/traceHistoryDetail',1);
  const before=server.client.getSnapshot().views.A;
  await server.update('A',before.snapshot!);
  const repair=await server.waitFor('session/trace',1);
  const work=server.client['traces']['traceReads'].get('A')!.work;
  expect(server.client.getSnapshot().views.A.trace).toBe(before.trace);
  server.socket.success(detailRequest,{type:'session_trace_history_detail',conversation_id:'conversation-A',page:traceReceipt(detail(10)).page});await pending;
  server.socket.success(repair,{refreshed:traceRefreshed(repair),type:'trace',page:{read_cut:{...rootCut(),through: '1'},records:[entry(10),entry(11)]}});
  await work;
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']?.detail).toEqual(detail(10));
  expect(server.client.getSnapshot().views.A.trace?.page.records.map(row=>row.id)).toEqual(['trace:10','trace:11']);
  expect(server.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(1);
});

it('coalesces 100 journal advances during a Trace read without fetching on Session enrichment', async () => {
  server = new Server(); await server.attached('A');
  server.held.add('session/trace');
  let cursor = 0;
  server.durableUpdate('A', snapshot());
  expect(server.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(0);
  const initial = server.client.loadInitialTrace('A');
  const first = await server.waitFor('session/trace', 1);
  for (let i = 0; i < 100; i++) server.advanceJournal(String(++cursor+1));
  expect(server.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(1);
  server.socket.success(first, {refreshed:traceRefreshed(first), type: 'trace', page: {read_cut:rootCut(), records: [entry(1)] } });
  const second = await server.waitFor('session/trace', 2);
  const observed = new Promise<void>(resolve => { const stop = server.client.subscribe(() => {
    if (server.client.getSnapshot().views.A.trace?.page.records.some(row => row.id === 'trace:2')) { stop(); resolve(); }
  }); });
  server.socket.success(second, {refreshed:traceRefreshed(second), type: 'trace', page: {read_cut:rootCut(), records: [entry(1), entry(2)] } });
  await initial;
  await observed;
  expect(server.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(2);
  expect(server.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(1);
});

it('a delayed summary cannot roll back a newer native head while retained detail stays readable', async () => {
  server = new Server();
  const generating = { mode: 'proactive', status: { operation_id: 'op-1', admission_generation: '1', triggering_attempt_id: null,
    waiting_attempt_id: null, phase: 'generating', accepted_fragments: 0, diagnostic: null }, outcome: null } as const;
  const committed = { ...generating, status: { ...generating.status, phase: 'committed' as const }, outcome: 'committed' as const };
  const running = entry(1, { kind: 'compaction', request: null, state: 'running', compaction: generating });
  server.snapshots.set('A', { ...snapshot(), trace: { records: [running], next_cursor: null } });
  await server.attached('A'); server.held.add('session/trace');
  server.advanceJournal('1');
  const stale = await server.waitFor('session/trace', 1);
  await server.update('A', { ...snapshot(), trace: { records: [entry(1, { kind: 'compaction', request: null, compaction: committed })], next_cursor: null } });
  server.socket.success(stale, {refreshed:traceRefreshed(stale), type: 'trace', page: { read_cut: rootCut(), records: [running], next_cursor: null } });
  await server.waitFor('session/trace', 2);
  expect(server.client.getSnapshot().views.A.trace!.page.records[0].state).toBe('completed');
  expect(server.client.getSnapshot().views.A.trace!.page.records[0].compaction).toEqual(committed);
});

it('overlapping snapshot supersedes paging and unchanged pending detail without stranding loading', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: 'trace:10' } });
  await server.attached('A');
  const epoch = server.client.getSnapshot().views.A.trace!.epoch;
  server.held.add('session/trace'); server.held.add('session/traceHistoryDetail');
  const older = server.client.loadEarlierTrace('A');
  const heavy = server.client.loadTraceDetail('A', 'trace:10');
  const page = await server.waitFor('session/trace', 1);
  const pending = await server.waitFor('session/traceHistoryDetail', 1);
  await server.client.refresh('A');
  const authoritative = server.client.getSnapshot().views.A.trace!;
  expect(authoritative.epoch).toBe(epoch);
  expect(authoritative.loading).toBe(false);
  expect(authoritative.details['trace:10']).toBeUndefined();
  server.socket.success(page, {refreshed:traceRefreshed(page), type: 'trace', page: {read_cut:rootCut(), records: [entry(9)] } });
  server.socket.success(pending, { type: 'session_trace_history_detail', conversation_id: 'conversation-A', page: traceReceipt(detail(10)).page });
  await Promise.all([older, heavy]);
  expect(server.client.getSnapshot().views.A.trace).toBe(authoritative);
  expect(server.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(1);
  server.traceDetails.set('trace:10', detail(10));
  server.held.delete('session/traceHistoryDetail');
  await server.client.loadTraceDetail('A', 'trace:10');
  expect(server.client.getSnapshot().views.A.trace!.details['trace:10'].detail).toEqual(detail(10));
});

it('421: Web consumes the generated bounded Tool vocabulary through the actual client', async () => {
  const { fixtures } = await import('../../protocol/app-server/test-support/fixtures');
  const fixture = fixtures.find(value => 'id' in value && value.id === 'trace-tool-summary');
  if (!fixture || !('result' in fixture) || !fixture.result || fixture.result.type !== 'trace') throw new Error('missing native Tool fixture');
  const page = JSON.parse(JSON.stringify(fixture.result.page));
  server = new Server(); server.snapshots.set('A', { ...snapshot(), trace: page });
  await server.attached('A');
  const tool = server.client.getSnapshot().views.A.trace!.page.records[0]!.tool!;
  expect(tool.arguments).toEqual({ text: '{"command":"bounded input', truncated: true });
  expect(server.requests.filter(item => item.request.method === 'session/traceHistoryDetail')).toHaveLength(0);
});

it('cold trace supports paging and details without runtime attachment, and retires late reads', async () => {
  server = new Server(); await server.connect(); server.held.add('thread/resume');
  server.handlers.set('session/traceHistory', request => ({ type: 'session_trace_history', conversation_id: 'conversation-A', page: request.method === 'session/traceHistory' && request.params.before ? {read_cut:rootCut(), records: [entry(9)], next_cursor: null } : {read_cut:rootCut(), records: [entry(10)], next_cursor: 'trace:10' } }));
  server.handlers.set('session/traceHistoryDetail', request => {if(request.method!=='session/traceHistoryDetail')throw Error('method');return {type:'session_trace_history_detail',conversation_id:'conversation-A',page:traceReceipt(detail(Number(request.params.record_id.slice(6)))).page};});
  const attach = server.client.attach('A');
  const opening = await server.waitFor('thread/resume', 1);
  await server.client.loadInitialTrace('A');
  expect(server.client.getSnapshot().views.A.target).toBeUndefined();
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.page.records).toEqual([entry(9), entry(10)]);
  await server.client.loadTraceDetail('A', 'trace:9');
  expect(server.client.getSnapshot().views.A.tracePreview?.cache.details['trace:9']?.detail).toEqual(detail(9));
  server.client.selectTrace('A', 'trace:10');
  server.held.add('session/traceHistoryDetail');
  const read = server.client.loadTraceDetail('A', 'trace:10');
  const request = await server.waitFor('session/traceHistoryDetail', 2);
  server.reply(opening); await attach;
  server.reply(request); await read;
  expect(server.client.getSnapshot().views.A.tracePreview).toBeUndefined();
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']).toBeUndefined();
});

it('bounds encoded detail bytes while preserving selection and native interval', () => {
  let cache=selectTrace(replaceTrace({records:[entry(1),entry(2),entry(3)]}),'trace:1');
  const huge='🙂'.repeat(1_800_000);
  for(let id=1;id<=3;id++){
    const value=detail(id);
    value.request!.effective_system_prompt={text:huge,truncated:false};
    cache=completeTraceDetail(cache,`trace:${id}`,cache.epoch,value);
  }
  expect(new TextEncoder().encode(JSON.stringify(cache.details)).length).toBeLessThanOrEqual(TRACE_DETAIL_MAX_BYTES);
  expect(cache.details['trace:1']?.detail).toBeDefined();
  expect(cache.selection?.id).toBe('trace:1');
  expect(cache.page.records.map(row=>row.id)).toEqual(['trace:1','trace:2','trace:3']);
});

it('fills disjoint history in bounded pages while retaining newer events and row cuts', () => {
  const old = entry(1), second = entry(2), oldCut = { ...rootCut(), revision:'1' };
  let cache = selectTrace(replaceTrace({ records:[old,second], read_cut:oldCut, next_cursor:'oldest' }), old.id);
  cache = completeTraceDetail(beginTraceDetail(cache, old.id), old.id, cache.epoch, detail(1));
  const evidence = cache.details[old.id];
  cache = refreshTrace(cache, { records:[entry(8),entry(9)], next_cursor:'before-eight', read_cut:rootCut() });
  cache = fillTraceGap(cache, cache.gaps![0]!, { records:[entry(6),entry(7)], next_cursor:'before-six', read_cut:rootCut() });
  expect(cache.gaps).toEqual([{ after:'trace:2', before:'trace:6', cursor:'before-six' }]);
  cache = refreshTrace(cache, { records:[entry(9),entry(10)], next_cursor:'before-nine', read_cut:rootCut() });
  cache = fillTraceGap(cache, cache.gaps![0]!, { records:[entry(2,{preview:{text:'Older paging body',truncated:false}}),entry(3),entry(4),entry(5)], next_cursor:'before-two', read_cut:rootCut() });
  expect(cache.page.records.map(row=>row.id)).toEqual(Array.from({length:10},(_,i)=>`trace:${i+1}`));
  expect(cache.gaps).toEqual([]); expect(cache.page.next_cursor).toBe('oldest');
  expect(cache.details[old.id]).toBe(evidence); expect(cache.readCuts![old.id]).toBe(oldCut);
  expect(cache.page.records[1]).toBe(second); expect(cache.readCuts![second.id]).toBe(oldCut);
});
it('native overlap closes gaps and empty live pages preserve the reading window', () => {
  const old = replaceTrace({records:[entry(1),entry(2)],next_cursor:'oldest'});
  const live = refreshTrace(old,{records:[entry(5)],next_cursor:'before-five'});
  const bridged = refreshTrace(live,{records:[entry(2),entry(3),entry(4),entry(5),entry(6)],next_cursor:'before-two'});
  expect(bridged.gaps).toEqual([]);
  expect(bridged.page.records.map(row=>row.id)).toEqual(Array.from({length:6},(_,i)=>`trace:${i+1}`));
  expect(refreshTrace(bridged,{records:[]}).page.records).toEqual(bridged.page.records);
});
it.each(['history', 'live'] as const)('a %s page crossing another gap advances its boundary until all history is connected', source => {
  const rows = (first: number, last: number) => Array.from({ length: last - first + 1 }, (_, index) => entry(first + index));
  const oldCut = { ...rootCut(), revision: '1' }, middleCut = { ...rootCut(), revision: '2' };
  const pagingCut = { ...rootCut(), revision: '3' };
  let cache = replaceTrace({ records: rows(1, 2), next_cursor: 'oldest', read_cut: oldCut });
  cache = refreshTrace(cache, { records: rows(50, 51), next_cursor: 'before-fifty', read_cut: middleCut });
  const resident = cache.page.records.find(record => record.id === 'trace:50');
  const last = source === 'history' ? 106 : 74;
  cache = refreshTrace(cache, { records: rows(source === 'history' ? 75 : 65, last), next_cursor: 'newest-gap' });
  const oldGap = cache.gaps![0]!;
  const page = { records: rows(43, 74), next_cursor: 'before-forty-three', read_cut: pagingCut };
  expect(page.records).toHaveLength(32);
  cache = source === 'history' ? fillTraceGap(cache, cache.gaps![1]!, page) : refreshTrace(cache, page);
  expect(cache.gaps).toEqual([{ after: 'trace:2', before: 'trace:43', cursor: 'before-forty-three' }]);
  expect(cache.readCuts!['trace:50']).toBe(middleCut);
  if (source === 'history') expect(cache.page.records.find(record => record.id === 'trace:50')).toBe(resident);
  // An older in-flight read cannot use the obsolete boundary to close the gap.
  expect(fillTraceGap(cache, oldGap, { records: rows(18, 49), next_cursor: 'stale-boundary' })).toBe(cache);
  cache = fillTraceGap(cache, cache.gaps![0]!, { records: rows(11, 42), next_cursor: 'before-eleven', read_cut: pagingCut });
  expect(cache.gaps).toEqual([{ after: 'trace:2', before: 'trace:11', cursor: 'before-eleven' }]);
  cache = fillTraceGap(cache, cache.gaps![0]!, { records: rows(1, 10), next_cursor: null, read_cut: pagingCut });
  cache = refreshTrace(cache, { records: rows(last - 31, last), next_cursor: 'latest-page' });
  expect(cache.gaps).toEqual([]);
  expect(cache.page.records.map(record => record.id)).toEqual(rows(1, last).map(record => record.id));
  expect(cache.page.next_cursor).toBe('oldest');
  expect(cache.readCuts!['trace:1']).toBe(oldCut);
  expect(cache.readCuts!['trace:50']).toBe(middleCut);
});
it('a disjoint append keeps an in-flight detail read valid', () => {
  const pending = beginTraceDetail(selectTrace(replaceTrace({records:[entry(1)]}),'trace:1'),'trace:1');
  const live = refreshTrace(pending,{records:[entry(50)],next_cursor:'before-fifty'});
  expect(completeTraceDetail(live,'trace:1',pending.epoch,detail(1)).details['trace:1']?.detail).toEqual(detail(1));
});

it('loadLineageTrace retires pending reads across reattachment and skips leading local-only pages', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [], next_cursor: null } });
  await server.attached('A');
  server.held.add('session/traceHistory');
  const staleCount = server.requests.filter(row => row.request.method === 'session/traceHistory').length;
  const staleLoad = server.client.loadLineageTrace('A');
  const staleRequest = await server.waitFor('session/traceHistory', staleCount + 1);
  server.held.delete('session/traceHistory');
  await server.client.release('A');
  await server.client.attach('A');
  server.held.add('session/traceHistory');
  const freshCount = server.requests.filter(row => row.request.method === 'session/traceHistory').length;
  const freshLoad = server.client.loadLineageTrace('A');
  const localPageRequest = await server.waitFor('session/traceHistory', freshCount + 1);
  const staleComposedId = `trace:${(1n << 64n) + 99n}`;
  const freshComposedId = `trace:${(1n << 64n) + 1n}`;
  const nextSlotCursor = `trace:${(2n << 64n) + 1n}`;
  server.socket.success(staleRequest, {
    type: 'session_trace_history', conversation_id: 'conversation-A',
    page: { read_cut: { ...rootCut(), through: '0' }, records: [entry(99, { id: staleComposedId, position: staleComposedId })], next_cursor: null },
  });
  await staleLoad;
  expect(server.client.getSnapshot().views.A.trace?.lineageRecords).toBeUndefined();
  server.socket.success(localPageRequest, {
    type: 'session_trace_history', conversation_id: 'conversation-A',
    page: { read_cut: { ...rootCut(), through: '0' }, records: [entry(1)], next_cursor: nextSlotCursor },
  });
  const ancestorPageRequest = await server.waitFor('session/traceHistory', freshCount + 2);
  expect(ancestorPageRequest.params).toMatchObject({ before: nextSlotCursor });
  const emptyBoundary = `trace:${2n << 64n}`;
  server.socket.success(ancestorPageRequest, {
    type: 'session_trace_history', conversation_id: 'conversation-A',
    page: { read_cut: { ...rootCut(), through: '0' }, records: [], next_cursor: emptyBoundary },
  });
  const deepPage = await server.waitFor('session/traceHistory', freshCount + 3);
  expect(deepPage.params).toMatchObject({ before: emptyBoundary });
  server.socket.success(deepPage, {
    type: 'session_trace_history', conversation_id: 'conversation-A',
    page: { read_cut: { ...rootCut(), through: '0' }, records: [entry(1, { id: freshComposedId, position: freshComposedId })], next_cursor: null },
  });
  await freshLoad;
  const trace = server.client.getSnapshot().views.A.trace!;
  expect(trace.lineageRecords?.map(record => record.id)).toEqual([freshComposedId]);
  expect(trace.lineageCursor).toBeNull();
  expect(trace.loading).toBe(false);
});

it('loadLineageDetail releases its pending loading marker when admission declines', async () => {
  server = new Server();
  const composedId = `trace:${(1n << 64n) + 4n}`;
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(5)], next_cursor: null } });
  await server.attached('A');
  let allow = false;
  server.client.setSessionAdmission(async () => allow ? { current: () => true, validate: async () => true } : false);
  await server.client.loadTraceDetail('A', composedId);
  expect(server.client.getSnapshot().views.A.trace?.details[composedId]).toBeUndefined();
  expect(server.requests.filter(row => row.request.method === 'session/traceHistoryDetail')).toHaveLength(0);
  allow = true;
  server.handlers.set('session/traceHistoryDetail', () => ({
    type: 'session_trace_history_detail', conversation_id: 'conversation-A',
    page: {
      read_cut: { ...rootCut(), revision: '0' }, domain: 'trace.records.4.detail',
      total: '1', next_offset: null, collections: [],
      items: [{ offset: '0', identity: 'trace:4', key: null, value: detail(4), deferred: false, body_complete: true, content: [] }],
    },
  }));
  await server.client.loadTraceDetail('A', composedId);
  expect(server.client.getSnapshot().views.A.trace?.details[composedId]?.detail).toEqual(detail(4));
  expect(server.requests.filter(row => row.request.method === 'session/traceHistoryDetail')).toHaveLength(1);
});

it('preserves the lineage and surfaces an expired detail without reloading ancestors', async () => {
  server = new Server();
  const composedId = `trace:${(1n << 64n) + 4n}`;
  server.snapshots.set('A', { ...snapshot(), trace: { records: [], next_cursor: null } });
  server.handlers.set('session/traceHistory', () => ({
    type: 'session_trace_history', conversation_id: 'conversation-A',
    page: { read_cut: { ...rootCut(), revision: '0' }, records: [], next_cursor: null },
  }));
  let attempts = 0;
  server.handlers.set('session/traceHistoryDetail', () => {
    if (++attempts === 1) throw new RpcFailure({ code: -32000, message: 'Read cut expired', data: { kind: 'read_cut_expired' } });
    return {
      type: 'session_trace_history_detail', conversation_id: 'conversation-A',
      page: {
        read_cut: { ...rootCut(), revision: '0' }, domain: 'trace.records.4.detail',
        total: '1', next_offset: null, collections: [],
        items: [{ offset: '0', identity: 'trace:4', key: null, value: detail(4), deferred: false, body_complete: true, content: [] }],
      },
    };
  });
  await server.attached('A');
  const before = server.requests.filter(row => row.request.method === 'session/traceHistory').length;
  await server.client.loadTraceDetail('A', composedId);
  expect(attempts).toBe(1);
  expect(server.client.getSnapshot().views.A.trace?.details[composedId]?.errorKind).toBe('read_cut_expired');
  await server.client.loadTraceDetail('A', composedId, { force: true });
  expect(attempts).toBe(2);
  expect(server.requests.filter(row => row.request.method === 'session/traceHistory').length).toBe(before);
  expect(server.client.getSnapshot().views.A.trace?.details[composedId]?.detail).toEqual(detail(4));
});

it.each([false, true])('keeps a concurrently published live head when a lineage detail expires (native history available: %s)', async nativeHistory => {
  server = new Server();
  const composedId = `trace:${(1n << 64n) + 4n}`;
  const cut = checkpoint(snapshot()).read_cut;
  const ancestor = entry(4, { id: composedId, position: composedId });
  const lineagePage = { type: 'session_trace_history' as const, conversation_id: 'conversation-A', page: { read_cut: cut, records: [ancestor], next_cursor: null } };
  server.snapshots.set('A', { ...snapshot(), trace: { read_cut: cut, records: [entry(5)], next_cursor: null } });
  server.handlers.set('session/traceHistory', () => lineagePage);
  let attempts = 0;
  server.handlers.set('session/traceHistoryDetail', () => {
    if (++attempts === 1) throw new RpcFailure({ code: -32000, message: 'Read cut expired', data: { kind: 'read_cut_expired' } });
    return {
      type: 'session_trace_history_detail', conversation_id: 'conversation-A',
      page: {
        read_cut: cut, domain: 'trace.records.4.detail',
        total: '1', next_offset: null, collections: [],
        items: [{ offset: '0', identity: 'trace:4', key: null, value: detail(4), deferred: false, body_complete: true, content: [] }],
      },
    };
  });
  await server.attached('A');
  const head = () => server.client.getSnapshot().views.A.trace!.page.records.map(row => row.id);
  server.held.add('session/traceHistory');
  const lineageCount = server.requests.filter(row => row.request.method === 'session/traceHistory').length;
  const prefix = server.client.loadLineageTrace('A');
  const prefixRequest = await server.waitFor('session/traceHistory', lineageCount + 1);
  server.held.add('session/traceHistoryDetail');
  const detailCount = server.requests.filter(row => row.request.method === 'session/traceHistoryDetail').length;
  const detailLoad = server.client.loadTraceDetail('A', composedId);
  const detailRequest = await server.waitFor('session/traceHistoryDetail', detailCount + 1);
  const expired = server.commit(detailRequest);
  server.held.delete('session/traceHistoryDetail');
  server.socket.deliver(expired);
  server.held.add('session/trace');
  const traceCount = server.requests.filter(row => row.request.method === 'session/trace').length;
  server.advanceJournal('1');
  const repair = await server.waitFor('session/trace', traceCount + 1);
  const records = nativeHistory ? [entry(3), entry(5), entry(6)] : [entry(5), entry(6)];
  const next_cursor = nativeHistory ? 'trace:3' : null;
  server.socket.success(repair, { type: 'trace', refreshed: traceRefreshed(repair), page: { read_cut: cut, records, next_cursor } });
  await server.client['traces']['traceReads'].get('A')!.work;
  expect(head()).toEqual(records.map(row => row.id));
  server.held.delete('session/traceHistory');
  server.socket.success(prefixRequest, lineagePage);
  await Promise.all([prefix, detailLoad]);
  const trace = server.client.getSnapshot().views.A.trace!;
  expect(head()).toEqual(records.map(row => row.id));
  expect(trace.page.next_cursor).toBe(next_cursor);
  expect(trace.loading).toBe(false);
  expect(trace.lineageRecords?.map(record => record.id)).toEqual([composedId]);
  expect(trace.details[composedId]?.errorKind).toBe('read_cut_expired');
  expect(attempts).toBe(1);
  await server.client.loadTraceDetail('A', composedId, { force: true });
  expect(server.client.getSnapshot().views.A.trace?.details[composedId]?.detail).toEqual(detail(4));
  expect(head()).toEqual(records.map(row => row.id));
  expect(server.requests.filter(row => row.request.method === 'session/traceHistory').length).toBe(lineageCount + 1);
  expect(attempts).toBe(2);
});

it('classifies and formats typed trace errors without regex matching on strings', async () => {
  const { classifyTraceError, formatTraceError, isOfflineTraceError, isReadCutExpiredError } = await import('../src/client/trace-errors');
  const { ConnectionClosedError, OutcomeUncertain, RequestAdmissionDeferred, RequestNotDispatched, TraceOfflineError, TraceScopeReplacedError } = await import('../src/client/errors');
  const { translator } = await import('../src/locale/translation');
  const en = translator('en');
  const zh = translator('zh');

  const expired = new RpcFailure({ code: -32000, message: 'Read cut expired', data: { kind: 'read_cut_expired' } });
  expect(classifyTraceError(expired)).toBe('read_cut_expired');
  expect(isReadCutExpiredError(expired)).toBe(true);
  expect(formatTraceError(expired, en).summary).not.toContain('-32000');
  expect(formatTraceError(expired, en).retryable).toBe(true);
  expect(formatTraceError(expired, zh).summary).toContain('过期');

  expect(isOfflineTraceError(new TraceOfflineError())).toBe(true);
  expect(isOfflineTraceError(new ConnectionClosedError())).toBe(true);
  expect(isOfflineTraceError(new OutcomeUncertain())).toBe(true);
  expect(isOfflineTraceError(new RequestNotDispatched('offline', 'offline'))).toBe(true);
  expect(isOfflineTraceError(new RpcFailure({ code: -32000, message: 'closed', data: { kind: 'connection_closed' } }))).toBe(true);

  expect(classifyTraceError(new TraceScopeReplacedError())).toBe('stale_scope');
  expect(classifyTraceError(new RequestNotDispatched('revoked', 'stale_scope'))).toBe('stale_scope');
  expect(classifyTraceError(new RpcFailure({ code: -32000, message: 'cancelled', data: { kind: 'observation_cancelled' } }))).toBe('stale_scope');

  expect(classifyTraceError(new RequestAdmissionDeferred(1))).toBe('capacity');
  expect(classifyTraceError(new RpcFailure({ code: -32000, message: 'missing', data: { kind: 'unknown_session', session_id: 'S' } }))).toBe('not_found');
  expect(formatTraceError(new RpcFailure({ code: -32000, message: 'missing', data: { kind: 'unknown_session', session_id: 'S' } }), en).retryable).toBe(false);
});

it('loadTraceDetail records explicit offline error when disconnected and auto-resumes on reconnect', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: null } });
  server.traceDetails.set('trace:10', detail(10));
  await server.attached('A');
  server.socket.close();
  await server.client.loadTraceDetail('A', 'trace:10');
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']).toMatchObject({
    loading: false,
    errorKind: 'offline',
  });
  await server.connect();
  await server.client.attach('A');
  await new Promise(resolve => setTimeout(resolve, 20));
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']?.detail).toEqual(detail(10));
  expect(server.client.getSnapshot().views.A.trace?.details['trace:10']?.errorKind).toBeUndefined();
});

it('loadTraceDetail with force: true invalidates a cached detail and fetches a fresh header', async () => {
  server = new Server();
  server.snapshots.set('A', { ...snapshot(), trace: { records: [entry(10)], next_cursor: null } });
  server.traceDetails.set('trace:10', detail(10));
  await server.attached('A');
  await server.client.loadTraceDetail('A', 'trace:10');
  expect(server.requests.filter(r => r.request.method === 'session/traceHistoryDetail')).toHaveLength(1);
  await server.client.loadTraceDetail('A', 'trace:10');
  expect(server.requests.filter(r => r.request.method === 'session/traceHistoryDetail')).toHaveLength(1);
  await server.client.loadTraceDetail('A', 'trace:10', { force: true });
  expect(server.requests.filter(r => r.request.method === 'session/traceHistoryDetail')).toHaveLength(2);
});

it('marks the evicted boundary if a live append overtakes an earlier page', async () => {
  const records = Array.from({ length: 512 }, (_, index) => entry(index + 1));
  const cache = replaceTrace({ records, next_cursor: 'trace:1' });
  const loading = readTraceWindow(cache, false, async before => {
    expect(before).toBe('trace:1');
    return { records: [entry(0)], next_cursor: null };
  });
  const live = refreshTrace(cache, { records: [entry(512), entry(513)], next_cursor: 'trace:512' });
  const install = await loading;
  const merged = install(live);
  const boundary = merged.gaps?.find(gap => gap.before === 'trace:2');
  expect(boundary).toEqual({ after: 'trace:0', before: 'trace:2', cursor: 'trace:2' });
  const filled = fillTraceGap(merged, boundary!, { records: [entry(0), entry(1)], next_cursor: null });
  expect(filled.page.records[0]?.id).toBe('trace:1');
  expect(filled.page.next_cursor).toBe('trace:1');
  expect(filled.gaps?.some(gap => gap.before === 'trace:2')).toBe(false);
});
