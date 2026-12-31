import {traceRefreshed} from './fixture';
import { afterEach, expect, it } from 'vitest';
import { Server, checkpoint } from './fixture';
import { AgentTraceReader } from '../src/client/agent-trace';
import { traceTool } from './trace-fixture';
import type {CheckpointPage,TraceInspectionHead,TraceFieldSource} from '../../protocol/app-server/v108';
import {traceInspectionHead} from '../../protocol/app-server/trace-inspection';
import {readTraceFieldWindow} from '../../protocol/app-server/trace-field';
import { refreshTrace, replaceTrace, selectTrace } from '../src/client/trace';
const locator = { occurrence: { locator: { type: 'by_message_id' as const, message_id: 'historical-assistant' }, block_index: 2 }, call_id: 'reused-call', tool_id: 'tool-bash' };
const child = {agent_id:'child',child_conversation_id:'conversation-child',activation_id:'activation-child',state:'active' as const};
const childCut = {conversation_id:child.child_conversation_id,activation_id:child.activation_id,through:'1',domain_revisions:{},collection_cuts:{}};
let server: Server;
const rootCut = () => checkpoint(server.client.getSnapshot().views.A.snapshot!).read_cut;
afterEach(() => server?.client.disconnect());
async function setup() { server = new Server(); await server.attached('A'); return server.client.getSnapshot().views.A.attachmentObservation!; }
it('native root location selects an unloaded record, retains its interval through refresh, and reads exact detail', async () => {
  await setup();
  server.handlers.set('session/traceLocateTool', request => {
    expect(request.params).toMatchObject({ locator });
    return { type: 'trace_tool_location', location: { record_id: 'trace:7', page: { read_cut: rootCut(), records: [traceTool(7)], next_cursor: 'trace:7' } } };
  });
  const cut={...rootCut(),revision:'7',through:'7'},original='{"name":"original-tool","opaque":18446744073709551615}';
  const field:Extract<TraceFieldSource,{type:'value'}>={type:'value',field:'definition',domain:'trace.records.2.detail.request.tools',item_offset:3,path:[],encoded_bytes:String(new TextEncoder().encode(original).length)};
  const head:TraceInspectionHead={id:'trace:7',kind:'tool',record:traceTool(7),content:{type:'tool',definition:{type:'available',field}}};
  const page:CheckpointPage={domain:'trace.records.7.detail',read_cut:cut,total:'1',next_offset:null,collections:[],items:[{offset:'0',identity:'trace:7',key:null,value:JSON.parse(JSON.stringify(head)),content:[],deferred:true,body_complete:false}]};
  server.handlers.set('session/traceHistoryDetail', request => {expect(request.params).toMatchObject({session_id:'A',record_id:'trace:7'});return {type:'session_trace_history_detail',conversation_id:cut.conversation_id,page};});
  server.handlers.set('session/traceValueRead',request=>{expect(request.params).toMatchObject({session_id:'A',cut,domain:field.domain,item_offset:field.item_offset,path:[],offset:0,max_bytes:65536});return {type:'checkpoint_value_chunk',chunk:{cut,domain:field.domain,item_offset:field.item_offset,path:[],offset:0,readable_end:new TextEncoder().encode(original).length,next_offset:null,representation:'canonical_json_v1',bytes_base64:btoa(original)}};});
  expect(await server.client.locateToolTrace('A', locator)).toBe(true);
  const landed = server.client.getSnapshot().views.A.trace!;
  expect(landed.selection?.id).toBe('trace:7');
  expect(landed.located).toBe(true);
  await server.client.loadTraceDetail('A', 'trace:7');
  const detail=server.client.getSnapshot().views.A.trace!.details['trace:7'];
  expect(detail.detail).toBeUndefined();expect(detail.error).toBeUndefined();expect(detail.page).toEqual(page);expect(detail.reader).toBeTruthy();
  const inspection=traceInspectionHead(detail.page!,'trace:7');expect(inspection?.id).toBe('trace:7');expect(inspection?.content).toEqual({type:'tool',definition:{type:'available',field}});
  expect(server.requests.filter(row=>row.request.method==='session/traceValueRead')).toHaveLength(0);
  const range=await readTraceFieldWindow(field,cut,0,offset=>detail.reader!.value(cut,field,offset,()=>true),()=>true);
  expect(new TextDecoder().decode(range.bytes)).toBe(original);expect(range.next).toBeUndefined();
  expect(server.requests.filter(row=>row.request.method==='session/traceValueRead')).toHaveLength(1);
  const refreshed = refreshTrace(landed, { records: [traceTool(999)], next_cursor: 'trace:999' });
  expect(refreshed.page.records.map(record => record.id)).toEqual(['trace:7', 'trace:999']);
  expect(refreshed.selection?.id).toBe('trace:7');
  server.handlers.set('session/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut: rootCut(), records: [traceTool(999)] } }));
  await server.client.returnToLatestTrace('A');
  expect(server.client.getSnapshot().views.A.trace?.located).toBeUndefined();
});
it('later root navigation supersedes a delayed historical location', async () => {
  await setup(); server.held.add('session/traceLocateTool');
  const first = server.client.locateToolTrace('A', locator);
  const firstRequest = await server.waitFor('session/traceLocateTool', 1);
  const second = server.client.locateToolTrace('A', { ...locator, call_id: 'second' });
  const secondRequest = await server.waitFor('session/traceLocateTool', 2);
  server.handlers.set('session/traceLocateTool', () => ({ type: 'trace_tool_location', location: { record_id: 'trace:8', page: { read_cut: rootCut(), records: [traceTool(8)], next_cursor: null } } }));
  server.reply(secondRequest); expect(await second).toBe(true);
  server.handlers.set('session/traceLocateTool', () => ({ type: 'trace_tool_location', location: { record_id: 'trace:7', page: { read_cut: rootCut(), records: [traceTool(7)], next_cursor: null } } }));
  server.reply(firstRequest); expect(await first).toBe(false);
  expect(server.client.getSnapshot().views.A.trace?.selection?.id).toBe('trace:8');
});
it('child location uses only the registered child authority and survives live updates and latest recovery', async () => {
  const proof = await setup(); const reader = new AgentTraceReader(server.client, 'A', proof, child);
  server.handlers.set('agent/traceLocateTool', request => {
    expect(request.params).toMatchObject({ agent_id: 'child', locator, target: proof.target });
    return { type: 'trace_tool_location', location: { record_id: 'trace:7', page: { read_cut: childCut, records: [traceTool(7)], next_cursor: 'trace:7' } } };
  });
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut: childCut, records: [traceTool(999)], next_cursor: null } }));
  expect(await reader.locate(locator)).toBe(true); await reader.refresh();
  expect(reader.snapshot().selection?.id).toBe('trace:7');
  expect(reader.snapshot().page.records.map(record => record.id)).toEqual(['trace:7', 'trace:999']);
  await reader.latest();
  expect(reader.snapshot().located).toBeUndefined();
  expect(reader.snapshot().page.records.map(record => record.id)).toEqual(['trace:999']);
  expect(server.requests.some(row => row.request.method === 'session/traceLocateTool')).toBe(false);
  reader.retire();
});
it('retired attachments reject late root and child locations', async () => {
  const proof = await setup(), reader = new AgentTraceReader(server.client, 'A', proof, child);
  for (const method of ['session/traceLocateTool', 'agent/traceLocateTool'] as const) {
    server.held.add(method); server.handlers.set(method, () => ({ type: 'trace_tool_location', location: { record_id: 'trace:7', page: { read_cut: method === 'agent/traceLocateTool' ? childCut : rootCut(), records: [traceTool(7)] } } }));
  }
  const work = Promise.allSettled([server.client.locateToolTrace('A', locator), reader.locate(locator)]);
  const r = await server.waitFor('session/traceLocateTool', 1), c = await server.waitFor('agent/traceLocateTool', 1), socket = server.socket;
  server.client.disconnect(); reader.retire(); server.reply(r, socket); server.reply(c, socket);
  expect((await work).every(result => result.status === 'rejected')).toBe(true);
  expect(server.client.getSnapshot().uncertain).toEqual([]);
  expect(reader.snapshot().selection).toBeUndefined();
});
it('no execution evidence does not select a neighbouring or proposed call', async () => {
  await setup(); server.handlers.set('session/traceLocateTool', () => ({ type: 'trace_tool_location', location: null }));
  await expect(server.client.locateToolTrace('A', locator)).rejects.toThrow('no native execution record');
  expect(server.client.getSnapshot().views.A.trace?.selection).toBeUndefined();
});
it('located records receive native lifecycle repairs while disjoint live events append', () => {
  const record = traceTool(7, { state: 'running' });
  const cache = selectTrace({ ...replaceTrace({ records: [record] }), located: true as const }, record.id);
  const next = refreshTrace(cache, { records: [traceTool(999)] }, [{ ...record, state: 'completed' }]);
  expect(next.selection?.state).toBe('completed');
  expect(next.page.records.map(row => row.id)).toEqual(['trace:7', 'trace:999']);
});
it('a root tool landing resumes live updates when the latest page overlaps its interval', async () => {
  await setup();
  const running = traceTool(7, { state: 'running' });
  let records = [running];
  server.handlers.set('session/traceLocateTool', () => ({ type: 'trace_tool_location', location: { record_id: running.id, page: { read_cut: rootCut(), records: [running], next_cursor: null } } }));
  server.handlers.set('session/trace', request => ({ refreshed: traceRefreshed(request), type: 'trace', page: { read_cut: rootCut(), records, next_cursor: null } }));
  await server.client.locateToolTrace('A', locator);
  const epoch = server.client.getSnapshot().views.A.trace!.epoch;
  const publish = async () => {
    server.advanceJournal(String(server.cursor+1n));
    await server.client['traces']['traceReads'].get('A')!.work;
  };
  records = [traceTool(7), traceTool(8)];
  await publish();
  const next = server.client.getSnapshot().views.A.trace!;
  expect(next.page.records.map(row => row.id)).toEqual(['trace:7', 'trace:8']);
  expect(next.selection).toMatchObject({ id: running.id, state: 'completed' });
  expect(next.epoch).toBe(epoch); expect(next.located).toBe(true);
  records = [traceTool(99)];
  await publish();
  expect(server.client.getSnapshot().views.A.trace!.page.records.map(row => row.id)).toEqual(['trace:7', 'trace:8', 'trace:99']);
  expect(server.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(1);
});
it('a child tool landing resumes live updates through the same native overlap', async () => {
  const proof = await setup(), reader = new AgentTraceReader(server.client, 'A', proof, child);
  server.handlers.set('agent/traceLocateTool', () => ({ type: 'trace_tool_location', location: { record_id: 'trace:7', page: { read_cut: childCut, records: [traceTool(7)], next_cursor: null } } }));
  server.handlers.set('agent/trace', request => ({ refreshed: traceRefreshed(request), type: 'trace', page: { read_cut: childCut, records: [traceTool(7), traceTool(8)], next_cursor: null } }));
  try {
    await reader.locate(locator);
    expect(reader.snapshot().located).toBe(true);
    await reader.refresh();
    expect(reader.snapshot().page.records.map(row => row.id)).toEqual(['trace:7', 'trace:8']);
    expect(reader.snapshot().selection?.id).toBe('trace:7');
    expect(reader.snapshot().located).toBe(true);
  } finally { reader.retire(); }
});
it('lifecycle-only interest pages cannot resume or extend a historical landing', () => {
  const record = traceTool(7, { state: 'running' });
  const cache = selectTrace({ ...replaceTrace({ records: [record] }), located: true as const }, record.id);
  const next = refreshTrace(cache, { records: [traceTool(7), traceTool(8)] }, [{ ...record, state: 'completed' }], undefined, true);
  expect(next.page.records.map(row => row.id)).toEqual(['trace:7']);
  expect(next.selection?.state).toBe('completed'); expect(next.located).toBe(true);
});

async function browse() {
  server = new Server();
  await server.connect();
  server.idleHistory.add('A');
  expect(await server.client.browseHistory('A', () => true)).toBe(true);
  const cut = checkpoint(server.snapshots.get('A')!).read_cut;
  const preview = () => server.client.getSnapshot().views.A.tracePreview?.cache;
  return { cut, preview };
}

it('locates an inherited Tool with its original cut, pages back and returns to latest without attachment', async () => {
  const { cut, preview } = await browse();
  const id = 'trace:18446744073709551623';
  const source = { ...cut, through: '7' };
  server.handlers.set('session/traceHistoryLocateTool', request => {
    expect(request.params).toEqual({ session_id: 'A', node_id: 'node-A', locator });
    return { type: 'trace_tool_location', location: { record_id: id, page: {
      read_cut: cut, records: [traceTool(7, { id, position: id })], record_cuts: { [id]: source }, next_cursor: id,
    } } };
  });
  server.handlers.set('session/traceHistory', request => {
    if (request.method !== 'session/traceHistory') throw Error('history');
    const older = request.params.before === id;
    return { type: 'session_trace_history', conversation_id: 'conversation-A',
      page: { read_cut: cut, records: [traceTool(older ? 6 : 999)], next_cursor: null } };
  });
  expect(await server.client.locateToolTrace('A', locator)).toBe(true);
  await server.client.loadInitialTrace('A');
  expect(preview()?.selection?.id).toBe(id);
  expect(preview()?.readCuts?.[id]).toEqual(source);
  expect(preview()?.fields).toBeTruthy();
  expect(server.requests.filter(r => r.request.method === 'session/traceHistory')).toHaveLength(0);
  await server.client.loadEarlierTrace('A');
  expect(preview()?.page.records.map(row => row.id)).toEqual(['trace:6', id]);
  expect(preview()?.selection?.id).toBe(id);
  server.held.add('session/traceHistory');
  const latest = server.client.returnToLatestTrace('A');
  const request = await server.waitFor('session/traceHistory', 2);
  expect(preview()?.selection?.id).toBe(id);
  server.reply(request);
  await latest;
  expect(preview()?.located).toBeUndefined();
  expect(preview()?.page.records.map(row => row.id)).toEqual(['trace:999']);
  expect(server.requests.filter(r => ['thread/resume', 'session/trace', 'session/traceLocateTool'].includes(r.request.method))).toHaveLength(0);
});

it('rejects a cold Tool location with foreign evidence and drops a revoked reply', async () => {
  const { cut, preview } = await browse();
  await server.client.loadInitialTrace('A');
  const before = preview();
  server.handlers.set('session/traceHistoryLocateTool', () => ({ type: 'trace_tool_location', location: {
    record_id: 'trace:7', page: { read_cut: { ...cut, conversation_id: 'foreign' }, records: [traceTool(7)] },
  } }));
  await expect(server.client.locateToolTrace('A', locator)).rejects.toThrow('cut');
  expect(preview()).toBe(before);
  let authorized = true;
  server.client.setSessionAdmission(async (_id, current) => ({ current: () => authorized && current(), validate: async () => authorized }));
  server.held.add('session/traceHistoryLocateTool');
  const pending = server.client.locateToolTrace('A', locator);
  const request = await server.waitFor('session/traceHistoryLocateTool', 2);
  authorized = false;
  server.reply(request);
  expect(await pending).toBe(false);
  expect(preview()).toBe(before);
});

it('fences a delayed cold Trace head and older Tool lookup after a newer landing', async () => {
  const { cut, preview } = await browse();
  server.held.add('session/traceHistory');
  server.held.add('session/traceHistoryLocateTool');
  const head = server.client.loadInitialTrace('A');
  const oldHead = await server.waitFor('session/traceHistory', 1);
  const first = server.client.locateToolTrace('A', locator);
  const oldTool = await server.waitFor('session/traceHistoryLocateTool', 1);
  const second = server.client.locateToolTrace('A', { ...locator, call_id: 'second' });
  const freshTool = await server.waitFor('session/traceHistoryLocateTool', 2);
  server.handlers.set('session/traceHistoryLocateTool', () => ({ type: 'trace_tool_location', location: {
    record_id: 'trace:8', page: { read_cut: cut, records: [traceTool(8)] },
  } }));
  server.reply(freshTool);
  expect(await second).toBe(true);
  server.reply(oldTool);
  expect(await first).toBe(false);
  server.reply(oldHead);
  await head;
  expect(preview()?.selection?.id).toBe('trace:8');
  expect(preview()?.located).toBe(true);
});
