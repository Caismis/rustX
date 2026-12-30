import {traceRefreshed} from './fixture';
import { streamingText, snapshot } from './fixture';
import { checkpoint } from "./fixture";
import { incrementalAgent } from './incremental-agent-fixture';
import { afterEach, expect, it, vi } from 'vitest';
import { Server } from './fixture';
import { tracePage, traceRecord } from './trace-fixture';
import type { RuntimeClientTranscriptEntry } from '../../protocol/app-server/v108';
import { deliveryHead, deliveryItemKey } from '../../protocol/app-server/delivery-observation';
import { sameCanonicalLocator } from '../../protocol/app-server/projection';
const servers: Server[] = [];
const create = async () => { const s = new Server(); servers.push(s); await s.attached('A'); expect(s.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(1);expect(s.requests.filter(row=>row.request.method==='session/subscribe')).toHaveLength(1);s.requests.splice(0,s.requests.length,...s.requests.filter(row=>!['session/checkpoint','session/subscribe'].includes(row.request.method))); return s; };
afterEach(() => { for (const s of servers) s.client.disconnect(); servers.length = 0; });
function stream(s: Server, cursor: string, text: string, registration?: string) {
  s.socket.view(s.target('A'),checkpoint(streamingText(snapshot(),text),cursor),registration);
}

it('publishes a scheduled workflow delivery once through the live transcript without an attempt', async () => {
  const s = await create();
  const locator = { type: 'by_workflow_delivery', sequence: 7 } as const;
  const domain = 'workflow.journal:7.deliveries';
  const item = { index: 0, locator, metadata_deferred: true, encoded_bytes: '2048', metadata_domain: `${domain}.0.metadata` };
  const entry = {
    cursor: '4',
    item: {
      type: 'workflow_delivery', sequence: 7, after_nodes: 3,
      invocation: { caller: 'workflow', retry: 1, node: { node: 'present', visit: 0, block: {
        definition: { workflow_id: 'delivery', blocks: [] }, invocations: [0],
        run: { conversation_id: s.target('A').conversation_id, invocation: '1', origin: { type: 'scheduled', start_id: `swf_${'a'.repeat(64)}` } },
      } } },
      head: { domain, total: '1', items: [item] },
    },
  } satisfies RuntimeClientTranscriptEntry;
  const view = checkpoint({...snapshot(), transcript:{entries:[entry]}},'1');
  view.read_cut.through = '7';
  s.socket.view(s.target('A'), view);
  s.socket.view(s.target('A'), view);
  expect(s.client.getSnapshot().views.A.snapshot?.transcript.entries).toEqual([entry]);
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(0);
  expect(deliveryHead(entry.item.head)).toEqual(entry.item.head);
  expect(sameCanonicalLocator(locator, { ...locator })).toBe(true);
  for (const other of [{ ...locator, sequence: 8 }, { type: 'by_ledger_position', position: 7 }] as const) {
    expect(sameCanonicalLocator(locator, other)).toBe(false);
    expect(deliveryItemKey(item)).not.toBe(deliveryItemKey({ ...item, locator: other }));
  }
  expect(() => deliveryHead({ ...entry.item.head, items: [{ ...item, locator: { ...locator, sequence: 0 } }] })).toThrow();
});
it('skipped and duplicate versions install the newest complete text without a checkpoint request', async () => {
  const s = await create();
  for (let i = 1; i <= 100; i++) {
    stream(s, String(i*5), 'x'.repeat(i));
    stream(s, String(i*5), 'duplicate');
    stream(s, String(i*5-1), 'stale');
  }
  expect(s.client.getSnapshot().views.A.snapshot?.attempt?.in_flight?.blocks?.[0]).toMatchObject({text:'x'.repeat(100)});
  expect(s.client.getSnapshot().views.A.cursor).toBe('500');
  expect(s.requests.some(row => ['session/checkpoint','session/subscribe'].includes(row.request.method))).toBe(false);
});

it.each([31,32,33,1000])('a burst of %i obsolete registrations cannot displace the only quiet update', async count => {
  const s = await create();
  stream(s,'1','first');
  const old = s.registrations.get(JSON.stringify(s.target('A')))!;
  s.held.add('session/subscribe');
  s.cursor = 2n;
  const refreshing = s.client.refresh('A');
  const request = await s.waitFor('session/subscribe', 1);
  for(let n=0; n<count; n++) stream(s,String(1000+n),'stale',old);
  expect(s.client.getSnapshot().views.A.cursor).toBe('2');
  s.socket.success(request,{type:'subscribed', after_cursor:'2',registration_id:'current'});
  stream(s,'79','only quiet update','current');
  stream(s,'99999','late',old);
  await refreshing;
  const view = s.client.getSnapshot().views.A;
  expect(view.snapshot?.attempt?.in_flight?.blocks?.[0]).toMatchObject({text:'only quiet update'});
  expect(view.cursor).toBe('79');
  expect(s.requests.filter(row=>row.request.method==='session/subscribe')).toHaveLength(1);
  expect(s.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(1);
});

it('a refresh requested during subscription preserves the handoff and obtains a newer checkpoint', async () => {
  const s = await create();
  s.held.add('session/checkpoint'); s.held.add('session/subscribe');
  const first = s.client.refresh('A');
  const checkpointA = await s.waitFor('session/checkpoint', 1);
  s.socket.success(checkpointA, { type: 'checkpoint', checkpoint: checkpoint(s.snapshots.get('A')!, '1') });
  const subscriptionA = await s.waitFor('session/subscribe', 1);

  expect(s.client.refresh('A')).toBe(first);
  s.socket.success(subscriptionA, { type: 'subscribed', after_cursor: '1' });
  const checkpointB = await Promise.race([
    s.waitFor('session/checkpoint', 2),
    first.then(() => { throw new Error('Refresh settled before acquiring the requested checkpoint.'); }),
  ]);
  expect(s.client.getSnapshot().views.A).toMatchObject({ cursor: '1', attachment: 'resynchronizing' });
  s.socket.success(checkpointB, { type: 'checkpoint', checkpoint: checkpoint(s.snapshots.get('A')!, '2') });
  const subscriptionB = await s.waitFor('session/subscribe', 2);
  expect(subscriptionB.params).toMatchObject({ after_cursor: '2' });
  s.socket.success(subscriptionB, { type: 'subscribed', after_cursor: '2' });
  await first;
  expect(s.client.getSnapshot().views.A).toMatchObject({ cursor: '2', attachment: 'attached', observationState: 'following' });
});
it('canonical commitment retires streaming and late suffixes cannot reopen it', async () => {
  const s = await create(); stream(s, '3', 'partial');
  const window = s.client.getSnapshot().views.A.snapshot!.transcript;
  const message = { role: 'assistant' as const, id: 'message', content: [{ type: 'text' as const, text: 'canonical differs' }] };
  s.socket.view(s.target('A'),checkpoint({...s.snapshots.get('A')!,messages:[message]},'4'));
  const snapshot = s.client.getSnapshot().views.A.snapshot!;
  expect(snapshot.attempt?.in_flight).toBeUndefined(); expect(snapshot.messages).toEqual([message]);
  expect(snapshot.transcript).toBe(window);
  expect(snapshot.transcript.entries).toHaveLength(0);
  const refreshed = {...window, entries:[{cursor:'1',item:{type:'message' as const,message},response_pending:false,tool_calls:[]}]};
  s.socket.view(s.target('A'),checkpoint({...snapshot,transcript:refreshed},'5'));
  const installedWindow = s.client.getSnapshot().views.A.snapshot!.transcript;
  expect(installedWindow).toStrictEqual(refreshed);
  expect(installedWindow.entries).toHaveLength(1);
  stream(s, '3', 'late'); stream(s,'4','obsolete');
  const afterLate = s.client.getSnapshot().views.A.snapshot!;
  expect(afterLate.attempt?.in_flight).toBeUndefined();
  expect(afterLate.messages).toEqual([message]);
  expect(afterLate.transcript).toBe(installedWindow);
});
it('failed snapshot remains stale until explicit recovery and never replays a mutation', async () => {
  const s = await create(); stream(s,'1','first');
  s.held.add('session/checkpoint');
  const failed = s.client.refresh('A').catch(error => error);
  const request = await s.waitFor('session/checkpoint', 1);
  s.socket.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32000, message: 'read failed', data: { kind: 'invalid_state' } } });
  expect(await failed).toBeInstanceOf(Error);
  expect(s.client.getSnapshot().views.A.attachment).toBe('stale');
  expect(s.client.getSnapshot().views.A.cursor).toBe('1');
  s.held.delete('session/checkpoint'); s.cursor = 4n;
  await s.client.refresh('A');
  expect(s.client.getSnapshot().views.A.cursor).toBe('4');
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(2);
  expect(s.requests.some(row => ['turn/start', 'turn/steer', 'session/uploadPrepare', 'thread/start'].includes(row.request.method))).toBe(false);
});
it('same Session replacement fences the old snapshot and late views by exact attachment', async () => {
  const s = await create(); const oldTarget = s.target('A');
  s.held.add('session/checkpoint'); const oldRead = s.client.refresh('A');
  const request = await s.waitFor('session/checkpoint', 1);
  await s.client.release('A'); const latest=s.client.attach('A');const initial=await s.waitFor('session/checkpoint',2);s.reply(initial);await latest;
  const current = s.client.getSnapshot().views.A.snapshot;
  expect(s.target('A').attachment_id).not.toBe(oldTarget.attachment_id);
  s.socket.success(request, {type:'checkpoint', checkpoint:checkpoint({ ...current!, shutting_down: true },'99')}); await oldRead;
  s.socket.view(oldTarget,checkpoint({...snapshot(),shutting_down:true}, '100'));
  expect(s.client.getSnapshot().views.A.snapshot).toBe(current);
  expect(s.client.getSnapshot().views.A.cursor).toBe('0');
});
it('a view preceding attachment cannot displace the initial capture', async () => {
  const s = new Server(); servers.push(s); await s.connect(); s.held.add('thread/resume');
  const attaching = s.client.attach('A'); const request = await s.waitFor('thread/resume', 1);
  const ack = s.commit(request);
  stream(s,'912','stale','obsolete');
  s.socket.deliver(ack); await attaching;
  const subscribe = await s.waitFor('session/subscribe', 1);
  expect(subscribe.params).toMatchObject({ after_cursor: '0' });
  stream(s,'13','x');
  expect(s.client.getSnapshot().views.A.snapshot?.attempt?.in_flight?.blocks?.[0]).toMatchObject({ text: 'x' });
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(1);
});

it('explicit refresh replaces Trace authority while an older read is outstanding', async () => {
  const s = new Server(); servers.push(s);
  const running = traceRecord(1, { state: 'running', timing: { started_at: '2026-09-15T00:00:00Z' }, message_id: null });
  const completed = traceRecord(1, { message_id: 'terminal-message' });
  s.snapshots.set('A', { ...s.snapshots.get('A')!, trace: { records: [running] } });
  await s.attached('A');s.requests.splice(0,s.requests.length,...s.requests.filter(row=>!['session/checkpoint','session/subscribe'].includes(row.request.method)));
  const target = s.target('A'), epoch = s.client.getSnapshot().views.A.trace!.epoch;
  s.held.add('session/trace'); s.held.add('session/checkpoint');
  s.advanceJournal('1');
  const old = await s.waitFor('session/trace', 1);
  const oldWork = s.client['traces']['traceReads'].get('A')!.work;
  const refreshed = s.client.refresh('A');
  const request = await s.waitFor('session/checkpoint', 1);
  s.socket.success(request, {type:'checkpoint', checkpoint:checkpoint({ ...s.snapshots.get('A')!, trace: { records: [completed] } },'7')});
  await refreshed;
  const authoritative = s.client.getSnapshot().views.A;
  expect(authoritative.trace!.epoch).toBe(epoch);
  expect(authoritative.trace!.page.records[0]).toEqual(completed);
  s.socket.success(old, {refreshed:traceRefreshed(old), type: 'trace', page: tracePage(old, [running], '1') });
  await oldWork;
  expect(s.client.getSnapshot().views.A.trace!.page.records[0].state).toBe('completed');
  expect(s.client.getSnapshot().views.A.trace!.page.records[0].timing).toEqual(completed.timing);
  expect(s.client.getSnapshot().views.A).toBe(authoritative);
  expect(authoritative).toMatchObject({ target, cursor: '7', attachment: 'attached' });
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(1);

  s.advanceJournal('8');
  const fresh = await s.waitFor('session/trace', 2);
  const freshWork = s.client['traces']['traceReads'].get('A')!.work;
  s.socket.success(fresh, {refreshed:traceRefreshed(fresh), type: 'trace', page: tracePage(fresh, [completed, traceRecord(2)], '8') });
  await freshWork;
  expect(s.client.getSnapshot().views.A.trace!.page.records).toEqual([completed, traceRecord(2)]);
  expect(s.client.getSnapshot().views.A).toMatchObject({ target, cursor: '8', attachment: 'attached' });
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(1);
});

async function openTrace() {
  const s = await create();
  s.handlers.set('session/trace', request => ({ type: 'trace', refreshed: 0, page: tracePage(request, [], '0') }));
  await s.client.loadInitialTrace('A');
  s.requests.splice(s.requests.findIndex(row => row.request.method === 'session/trace'), 1);
  return s;
}

it('same Session attachment replacement rejects a held Trace response', async () => {
  const s = await openTrace(); const target = s.target('A');
  s.held.add('session/trace'); s.advanceJournal('1');
  const old = await s.waitFor('session/trace', 1);
  const oldWork = s.client['traces']['traceReads'].get('A')!.work;
  s.held.add('session/settings');s.held.add('thread/status/read');s.held.add('session/summary');
  await s.client.release('A'); await s.client.attach('A');
  const replacement = s.client.getSnapshot().views.A;
  expect(replacement.target).not.toEqual(target);
  s.socket.success(old, {refreshed:traceRefreshed(old), type: 'trace', page: tracePage(old, [traceRecord(1)], '1') });
  await oldWork;
  expect(s.client.getSnapshot().views.A).toBe(replacement);
});

it('snapshot supersession keeps a burst bounded to one active tail read and one follow-up', async () => {
  const s = await openTrace(); s.held.add('session/trace');
  s.advanceJournal('1');
  const old = await s.waitFor('session/trace', 1);
  const work = s.client['traces']['traceReads'].get('A')!.work;
  s.cursor = 1n; await s.client.refresh('A');
  const trace = s.client.getSnapshot().views.A.trace;
  for (let cursor = 2; cursor <= 101; cursor++) s.advanceJournal(String(cursor));
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(1);
  s.socket.success(old, {refreshed:traceRefreshed(old), type: 'trace', page: tracePage(old, [traceRecord(1, { state: 'running' })], '1') });
  const fresh = await s.waitFor('session/trace', 2);
  expect(s.client.getSnapshot().views.A.trace).toBe(trace);
  s.socket.success(fresh, {refreshed:traceRefreshed(fresh), type: 'trace', page: tracePage(fresh, [traceRecord(1)], '101') });
  await work;
  expect(s.client.getSnapshot().views.A.trace!.page.records).toEqual([traceRecord(1)]);
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(2);
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(1);
});

it.each([
  { owner: 'snapshot', invalidations: 1 },
  { owner: 'existing authority', invalidations: 100 },
])('failed Trace iteration preserves the owed read for $owner ($invalidations invalidations)', async ({ owner, invalidations }) => {
  const s = await openTrace(); s.held.add('session/trace');
  s.advanceJournal('1');
  const old = await s.waitFor('session/trace', 1);
  const work = s.client['traces']['traceReads'].get('A')!.work;
  const authority = s.client['traces']['traceAuthorities'].get('A');
  if (owner === 'snapshot') {
    s.cursor = 1n;
    s.snapshots.set('A', { ...s.snapshots.get('A')!, trace: { records: [traceRecord(1)] } });
    await s.client.refresh('A');
  }
  if (owner !== 'existing authority') expect(s.client['traces']['traceAuthorities'].get('A')).not.toBe(authority);
  for (let cursor = 2; cursor <= invalidations + 1; cursor++) s.advanceJournal(String(cursor));
  const beforeFailure = s.client.getSnapshot().views.A;
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(1);
  const next = Promise.race([
    s.waitFor('session/trace', 2),
    work.then(() => { throw new Error('Trace owner exited with a read still owed'); }),
  ]);
  s.socket.deliver({ jsonrpc: '2.0', id: old.id, error: { code: -32000, message: 'older Trace read failed', data: { kind: 'invalid_state' } } });
  const fresh = await next;
  expect(s.client.getSnapshot().views.A).toBe(beforeFailure);
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(2);
  s.socket.success(fresh, {refreshed:traceRefreshed(fresh), type: 'trace', page: tracePage(fresh, [traceRecord(1), traceRecord(2)], String(invalidations + 1)) });
  await work;
  const view = s.client.getSnapshot().views.A;
  expect(view.trace!.page.records).toEqual([traceRecord(1), traceRecord(2)]);
  expect(view.trace!.error).toBeUndefined();
  expect(view).toMatchObject({ target: beforeFailure.target, cursor: beforeFailure.cursor, attachment: 'attached' });
  expect(s.client['traces']['traceReads'].has('A')).toBe(false);
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(2);
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(owner === 'snapshot' ? 1 : 0);
});

it('failed Trace iteration without a newer obligation propagates the error and never retries', async () => {
  const s = await openTrace(); s.held.add('session/trace');
  s.advanceJournal('1');
  const request = await s.waitFor('session/trace', 1);
  const work = s.client['traces']['traceReads'].get('A')!.work;
  const rejected = expect(work).rejects.toThrow('current Trace read failed');
  s.socket.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32000, message: 'current Trace read failed', data: { kind: 'invalid_state' } } });
  await rejected;
  expect(s.client['traces']['traceReads'].has('A')).toBe(false);
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(1);
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(0);
});

it('a failed owed follow-up stops without further invalidation and reports only its own error', async () => {
  const s = await openTrace(); s.held.add('session/trace');
  s.advanceJournal('1');
  const old = await s.waitFor('session/trace', 1);
  s.advanceJournal('2');
  const work = s.client['traces']['traceReads'].get('A')!.work;
  const rejected = expect(work).rejects.toThrow('latest read failed');
  s.socket.deliver({ jsonrpc: '2.0', id: old.id, error: { code: -32000, message: 'superseded read failed' } });
  const fresh = await s.waitFor('session/trace', 2);
  expect(s.client.getSnapshot().views.A.trace!.error).toBeUndefined();
  s.socket.deliver({ jsonrpc: '2.0', id: fresh.id, error: { code: -32000, message: 'latest read failed' } });
  await rejected;
  expect(s.client['traces']['traceReads'].has('A')).toBe(false);
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(2);
});

it.each(['attachment replacement', 'disconnect'] as const)('failed dirty Trace owner cannot continue after %s', async retirement => {
  const s = await openTrace(); s.held.add('session/trace');
  s.advanceJournal('1');
  const old = await s.waitFor('session/trace', 1);
  const work = s.client['traces']['traceReads'].get('A')!.work;
  const rejected = expect(work).rejects.toThrow();
  s.advanceJournal('2');
  s.held.add('session/settings');s.held.add('thread/status/read');s.held.add('session/summary');
  if (retirement === 'disconnect') await s.client.disconnect();
  else { await s.client.release('A'); await s.client.attach('A'); }
  const view = s.client.getSnapshot().views.A;
  s.socket.deliver({ jsonrpc: '2.0', id: old.id, error: { code: -32000, message: 'retired read failed' } });
  await rejected;
  expect(s.client.getSnapshot().views.A).toBe(view);
  expect(s.client['traces']['traceReads'].has('A')).toBe(false);
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(1);
});

it('a new child activation does not redirect a pending wait or invalidate an unrelated trace', async () => {
  const s = await create();
  const job = { handle: '1000', job_id:'job-1', tool_id:'bash', tool_name:'bash', state:'running' as const };
  s.socket.view(s.target('A'),checkpoint({...snapshot(),agents:[incrementalAgent()],jobs:[job]},'2'));
  const captured = s.client.getSnapshot().views.A.snapshot!;
  s.held.add('agent/wait');
  const waiting = s.client.request({ method: 'agent/wait', params: { target: s.target('A'), agent_id: 'durable-child' } }, 'agent_wait');
  const waitRequest = await s.waitFor('agent/wait', 1);
  expect(s.requests.filter(row => ['session/checkpoint', 'session/trace'].includes(row.request.method))).toHaveLength(0);
  s.socket.view(s.target('A'),checkpoint({...captured, agents:[incrementalAgent('activation-2')], jobs:[{...job,state:'succeeded'}]}, '4'));
  s.socket.view(s.target('A'),checkpoint(captured, '4'));
  s.socket.view(s.target('A'),checkpoint(captured, '3'));
  s.socket.success(waitRequest, { type: 'agent_wait', agent_id: 'durable-child', activation_id: 'activation-1', outcome: 'succeeded' });
  expect((await waiting).activation_id).toBe('activation-1');
  expect(s.requests.filter(row => row.request.method === 'agent/wait')).toHaveLength(1);
  const current = s.client.getSnapshot().views.A.snapshot!;
  expect(current.agents![0].activation_id).toBe('activation-2');
  expect(captured.agents![0].activation_id).toBe('activation-1');
  expect(current.jobs![0].state).toBe('succeeded');
  expect(current.messages).toBe(captured.messages); expect(current.transcript).toBe(captured.transcript);
  expect(s.client.getSnapshot().views.A.cursor).toBe('4');
  s.socket.view(s.target('A'), checkpoint(current, '5'));
  expect(s.client.getSnapshot().views.A.snapshot?.agents).toBe(current.agents);
  expect(s.client.getSnapshot().views.A.snapshot?.jobs).toBe(current.jobs);
  expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(0);
  expect(s.requests.filter(row => row.request.method === 'session/trace')).toHaveLength(0);
});

import { ViewSubscription } from '../../protocol/app-server/observation';
it('a retired subscription cannot be revived or consume another view', async () => {
  const s = await create(), target=s.target('A');
  const sub = new ViewSubscription(target,'4');
  const receipt={type:'subscribed' as const, target, after_cursor:'4', registration_id:'old',journal_through:'2'};
  sub.accept(receipt);
  sub.retire();
  sub.accept(receipt);
  const install = vi.fn();
  sub.deliver('old',checkpoint(snapshot(),'5'),install);
  expect(sub.applied).toBe('4');
  expect(sub.phase).toBe('retired');
  expect(install).not.toHaveBeenCalled();
});
