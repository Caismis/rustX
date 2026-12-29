import {traceRefreshed} from './fixture';
import{traceReceipt}from'./fixture';
import { afterEach, expect, it } from 'vitest';
import { Server, snapshot, checkpoint } from './fixture';
import { AgentTraceReader } from '../src/client/agent-trace';
import { traceRecord, requestDetail } from './trace-fixture';
const scope=(agent_id='child')=>({agent_id,child_conversation_id:`conversation-${agent_id}`,activation_id:`activation-${agent_id}`,state:'active' as const});
const childCut=(agent_id='child')=>({conversation_id:`conversation-${agent_id}`,activation_id:`activation-${agent_id}`,revision:'1',through:'1',domain_revisions:{},collection_cuts:{}});
let server: Server;
afterEach(() => server?.client.disconnect());
async function setup() {
  server = new Server(); await server.attached('A');
  return server.client.getSnapshot().views.A.attachmentObservation!;
}
it('child identities own independent trace rows and details even when record ids coincide', async () => {
  const proof = await setup();
  server.handlers.set('agent/trace', request => {
    if (request.method !== 'agent/trace') throw Error('Wrong method');
    return {refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(request.params.agent_id),records: [traceRecord(1, { preview: { text: request.params.agent_id, truncated: false } })], next_cursor: null } };
  });
  server.handlers.set('agent/traceDetail', request => {
    if (request.method !== 'agent/traceDetail') throw Error('Wrong method');
    const response = traceReceipt(requestDetail(1, { messages: [{ message_id: request.params.agent_id, role: 'assistant', blocks: [], truncated: false }] }));
    response.page.read_cut = childCut(request.params.agent_id);
    return response;
  });
  const a = new AgentTraceReader(server.client, 'A', proof, scope('child-a')), b = new AgentTraceReader(server.client, 'A', proof, scope('child-b'));
  await Promise.all([a.refresh(), b.refresh()]);
  await Promise.all([a.detail('trace:1'), b.detail('trace:1')]);
  expect(a.snapshot().page.records[0].preview?.text).toBe('child-a');
  expect(b.snapshot().page.records[0].preview?.text).toBe('child-b');
  expect(a.snapshot().details['trace:1'].detail?.messages[0].message_id).toBe('child-a');
  expect(b.snapshot().details['trace:1'].detail?.messages[0].message_id).toBe('child-b');
  expect(server.requests.filter(row => row.request.method === 'session/traceDetail')).toHaveLength(0);
});
it('older child records survive live refresh and use only the child cursor', async () => {
  const proof = await setup();
  server.handlers.set('agent/trace', request => {
    if (request.method !== 'agent/trace') throw Error('Wrong method');
    return {refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: request.params.before ? [traceRecord(1)] : [traceRecord(2)], next_cursor: request.params.before ? null : 'trace:2' } };
  });
  const reader = new AgentTraceReader(server.client, 'A', proof, scope('child'));
  await reader.refresh(); await reader.earlier();
  expect(reader.snapshot().page.records.map(record => record.id)).toEqual(['trace:1', 'trace:2']);
  expect(reader.snapshot().page.next_cursor).toBeNull();
  expect(server.requests.filter(row => row.request.method === 'agent/trace').map(row => row.request.params)).toMatchObject([
    { agent_id: 'child', records: [] }, { agent_id: 'child', before: 'trace:2' }, { agent_id: 'child', records: ['trace:1', 'trace:2'] },
  ]);
});
it('refresh coalesces child activity and retired domains reject late replies', async () => {
  const proof = await setup();
  server.held.add('agent/trace');
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: [traceRecord(1)], next_cursor: null } }));
  const reader = new AgentTraceReader(server.client, 'A', proof, scope('child'));
  const first = reader.refresh(); await server.waitFor('agent/trace', 1);
  await Promise.all([reader.refresh(), reader.refresh(), reader.refresh()]);
  server.reply(server.requests.find(row => row.request.method === 'agent/trace')!.request);
  const second = await server.waitFor('agent/trace', 2); reader.retire(); server.reply(second);
  await first;
  expect(server.requests.filter(row => row.request.method === 'agent/trace')).toHaveLength(2);
  expect(reader.snapshot().page.records).toHaveLength(1);
});
it('attachment replacement cannot adopt a late child detail', async () => {
  const proof = await setup();
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: [traceRecord(1)], next_cursor: null } }));
  server.handlers.set('agent/traceDetail', () => { const reply = traceReceipt(requestDetail(1)); reply.page.read_cut = childCut(); return reply; });
  const reader = new AgentTraceReader(server.client, 'A', proof, scope('child')); await reader.refresh();
  server.held.add('agent/traceDetail'); const work = reader.detail('trace:1');
  const request = await server.waitFor('agent/traceDetail', 1), old = server.socket;
  server.client.disconnect(); server.reply(request, old); await work;
  expect(reader.snapshot().details['trace:1'].detail).toBeUndefined();
});
it('disjoint child appends keep an older read active and allow filling its separate middle gap', async () => {
  const proof = await setup();
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: [traceRecord(10)], next_cursor: 'trace:10' } }));
  const reader = new AgentTraceReader(server.client, 'A', proof, scope('child')); await reader.refresh();
  server.held.add('agent/trace'); const older = reader.earlier();
  const oldRequest = await server.waitFor('agent/trace', 2);
  const live = reader.refresh(); const liveRequest = await server.waitFor('agent/trace', 3);
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: [traceRecord(20)], next_cursor: 'trace:20' } }));
  server.reply(liveRequest); await live;
  expect(reader.snapshot().loading).toBe(true);
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: [traceRecord(9)], next_cursor: null } }));
  server.reply(oldRequest);
  const repair = await server.waitFor('agent/trace', 4);
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: [traceRecord(20)], next_cursor: 'trace:20' } }));
  server.reply(repair); await older;
  expect(reader.snapshot().loading).toBe(false);
  expect(reader.snapshot().page.records.map(record => record.id)).toEqual(['trace:9', 'trace:10', 'trace:20']);
  const middle = reader.earlier(false, 'trace:20'); const middleRequest = await server.waitFor('agent/trace', 5);
  expect(middleRequest.params).toMatchObject({before:'trace:20'});
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: Array.from({length:10},(_,n)=>traceRecord(n+10)), next_cursor: 'trace:10' } }));
  server.reply(middleRequest);
  const middleRepair = await server.waitFor('agent/trace', 6);
  reader.retire(); server.reply(middleRepair); await middle;
  expect(reader.snapshot().gaps).toEqual([]);
  expect(reader.snapshot().page.records.map(record => record.id)).toEqual(Array.from({length:12},(_,n)=>`trace:${n+9}`));
});
it('returning to latest still refreshes when the superseded request fails', async () => {
  const proof = await setup();
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut:childCut(),records: [traceRecord(10)], next_cursor: null } }));
  const reader = new AgentTraceReader(server.client, 'A', proof, scope('child'));
  await reader.refresh();
  server.held.add('agent/trace');
  const refreshing = reader.refresh();
  const oldRequest = await server.waitFor('agent/trace', 2);
  await reader.latest();
  server.held.delete('agent/trace');
  server.socket.deliver({ jsonrpc: '2.0', id: oldRequest.id, error: { code: -32000, message: 'Read failed', data: { kind: 'operation_failed' } } });
  await refreshing;
  expect(reader.snapshot().page.records.map(record => record.id)).toEqual(['trace:10']);
  expect(reader.snapshot().error).toBeUndefined();
});

it.each(['inactive', 'unavailable'] as const)('cold %s Child Trace retains the captured Registry Activation for original selected reads', async state => {
  const proof = await setup();
  const cut = { ...childCut(), revision: '0' };
  const field = { type: 'value' as const, field: 'model' as const, domain: 'trace.records.1.detail.request.model', item_offset: 0, path: [], encoded_bytes: '8' };
  const record = traceRecord(1);
  record.request!.model = null;
  record.request!.model_source = field;
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut: cut, records: [record], next_cursor: null } }));
  server.handlers.set('conversation/checkpointValueRead', request => {
    if (request.method !== 'conversation/checkpointValueRead') throw Error('method');
    expect(request.params.target).toEqual(proof.target);
    expect(request.params.agent_id).toBe('child');
    expect(request.params.cut).toEqual(cut);
    expect(request.params.domain).toBe(field.domain);
    return { type: 'checkpoint_value_chunk', chunk: { cut, domain: field.domain, item_offset: 0, path: [], offset: 0, readable_end: 8, next_offset: null, representation: 'utf8_text', bytes_base64: btoa('original') } };
  });
  const reader = new AgentTraceReader(server.client, 'A', proof, { ...scope(), state });
  await reader.refresh();
  const cache = reader.snapshot();
  expect(cache.error).toBeUndefined();
  expect(cache.readCuts?.[record.id]).toEqual(cut);
  const original = await cache.fields!.value(cut, field, 0, () => true);
  expect(atob(original.bytes_base64)).toBe('original');
  expect(original.cut).toEqual(cut);
  const requests = () => server.requests.filter(row => row.request.method === 'conversation/checkpointValueRead');
  expect(requests()).toHaveLength(1);
  await expect(cache.fields!.value({ ...cut, activation_id: 'old-activation' }, field, 0, () => true)).rejects.toThrow('scope was replaced');
  await expect(cache.fields!.value({ ...cut, activation_id: null }, field, 0, () => true)).rejects.toThrow('scope was replaced');
  expect(requests()).toHaveLength(1);
  server.handlers.set('agent/trace', (request) => ({refreshed:traceRefreshed(request), type: 'trace', page: { read_cut: { ...cut, activation_id: 'foreign-activation' }, records: [traceRecord(2)], next_cursor: null } }));
  await reader.refresh();
  expect(reader.snapshot().page).toBe(cache.page);
  expect(reader.snapshot().error).toContain('Original Trace page cut is unavailable');
  reader.retire();
});

it('rejects inline detail from a different activation and finishes the read', async () => {
  const proof = await setup();
  server.handlers.set('agent/trace', request => ({ refreshed: traceRefreshed(request), type: 'trace', page: { read_cut: childCut(), records: [traceRecord(1)], next_cursor: null } }));
  const response = traceReceipt(requestDetail(1));
  response.page.read_cut = { ...childCut(), activation_id: 'activation-other' };
  server.handlers.set('agent/traceDetail', () => response);
  const reader = new AgentTraceReader(server.client, 'A', proof, scope());
  await reader.refresh();
  await reader.detail('trace:1');
  const entry = reader.snapshot().details['trace:1'];
  expect(entry.detail).toBeUndefined();
  expect(entry.loading).toBe(false);
  expect(entry.errorKind).toBe('stale_scope');
  reader.retire();
});

it('rejects inline root detail from a sibling even when the envelope matches', async () => {
  server = new Server();
  const cut = checkpoint(snapshot()).read_cut;
  server.snapshots.set('A', { ...snapshot(), trace: { read_cut: cut, records: [traceRecord(1)], next_cursor: null } });
  await server.attached('A');
  const response = traceReceipt(requestDetail(1));
  response.page.read_cut = { ...cut, conversation_id: 'conversation-B' };
  server.handlers.set('session/traceHistoryDetail', () => ({ type: 'session_trace_history_detail', conversation_id: 'conversation-A', page: response.page }));
  await server.client.loadTraceDetail('A', 'trace:1');
  const entry = server.client.getSnapshot().views.A.trace!.details['trace:1'];
  expect(entry.detail).toBeUndefined();
  expect(entry.loading).toBe(false);
  expect(entry.error).toContain('source changed');
});
