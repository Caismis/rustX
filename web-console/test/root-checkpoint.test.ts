import { afterEach, expect, it, vi } from 'vitest';
import type { RuntimeClientCheckpoint } from '../../protocol/app-server/v108';
import { checkpoint, Server, snapshot } from './fixture';

const servers: Server[] = [];
afterEach(() => { for (const server of servers) server.client.disconnect(); vi.useRealTimers(); });
function withSource(value: RuntimeClientCheckpoint): RuntimeClientCheckpoint {
  value.read_cut.source_cut = {
    read: { conversation_id: value.snapshot.conversation_id, through: value.read_cut.through, journal: value.read_cut.through,
      transcript: '0', mutation_revision: '0', ledger_through: '0', surface_revision: '0',
      transcript_total: '0', pending_through: '0', pending_total: '0' },
    ledger_through: '0', transcript_total: '0', surface_revision: '0', inherited_through: '0',
  };
  return value;
}
const corruptions: [string, (value: RuntimeClientCheckpoint) => void][] = [
  ['snapshot CID', value => { value.snapshot.conversation_id = 'foreign'; }],
  ['cut CID', value => { value.read_cut.conversation_id = 'foreign'; }],
  ['Child activation', value => { value.read_cut.activation_id = 'child-activation'; }],
  ['malformed cursor', value => { value.cursor = '3.0'; }],
  ['source CID', value => { value.read_cut.source_cut!.read.conversation_id = 'foreign'; }],
  ['source Journal', value => { value.read_cut.source_cut!.read.journal = '3'; }],
  ['source Ledger', value => { value.read_cut.source_cut!.read.ledger_through = '1'; }],
];
it.each(corruptions)('T13/T17 Root repair rejects %s before replacing state or Applied', async (_name, corrupt) => {
  const s = new Server(); servers.push(s); await s.attached('A');
  const baseline = s.client.getSnapshot().views.A;
  const subscriptions = () => s.requests.filter(row => row.request.method === 'session/subscribe').length;
  s.handlers.set('session/checkpoint', () => {
    const invalid = withSource(checkpoint(snapshot(), '2')); corrupt(invalid);
    return { type: 'checkpoint', checkpoint: invalid };
  });
  await expect(s.client.refresh('A')).rejects.toThrow(/checkpoint/i);
  const refused = s.client.getSnapshot().views.A;
  expect(refused.snapshot).toBe(baseline.snapshot); expect(refused.checkpoint).toBe(baseline.checkpoint);
  expect(refused.cursor).toBe('0'); expect(subscriptions()).toBe(1);
  const valid = withSource(checkpoint(snapshot(), '2'));
  s.handlers.set('session/checkpoint', () => ({ type: 'checkpoint', checkpoint: valid }));
  await s.client.refresh('A');
  expect(s.client.getSnapshot().views.A.cursor).toBe('2'); expect(s.client.getSnapshot().views.A.checkpoint).toEqual(valid);
  expect(subscriptions()).toBe(2);
  s.handlers.set('session/checkpoint', () => ({ type: 'checkpoint', checkpoint: checkpoint(snapshot(), '1') }));
  await expect(s.client.refresh('A')).rejects.toThrow(/predates.*applied/i);
  expect(s.client.getSnapshot().views.A.cursor).toBe('2'); expect(s.client.getSnapshot().views.A.checkpoint).toEqual(valid);
  expect(subscriptions()).toBe(2);
});

it('T13 Root initial attach rejects a foreign cut before Subscribe', async () => {
  const s = new Server(); servers.push(s); await s.connect();
  s.handlers.set('session/checkpoint', () => {
    const invalid = checkpoint(snapshot()); invalid.read_cut.conversation_id = 'foreign';
    return { type: 'checkpoint', checkpoint: invalid };
  });
  await expect(s.client.attach('A')).rejects.toThrow(/checkpoint identity/);
  expect(s.client.getSnapshot().views.A.snapshot).toBeUndefined();
  expect(s.client.getSnapshot().views.A.cursor).toBeUndefined();
  expect(s.requests.filter(row => row.request.method === 'session/subscribe')).toHaveLength(0);
});

it.each(corruptions)('T14/T17 matching Root target cannot install a view with invalid %s', async (_name, corrupt) => {
  const s = new Server(); servers.push(s); await s.attached('A'); s.held.add('session/checkpoint');
  const before = s.client.getSnapshot().views.A, target = s.target('A');
 const invalid = withSource(checkpoint(snapshot(), '1'));
 corrupt(invalid);
 s.socket.view(target,invalid);
  const refused = s.client.getSnapshot().views.A;
  expect(refused.snapshot).toBe(before.snapshot); expect(refused.checkpoint).toBe(before.checkpoint); expect(refused.cursor).toBe('0');
 expect(refused.observationState).toBe('unavailable');
 const refresh = s.client.refresh('A');
 const read = await s.waitFor('session/checkpoint', 2);
  expect(s.requests.filter(row => row.request.method === 'session/subscribe')).toHaveLength(1);
  const repaired = checkpoint(snapshot(), '2');

  s.socket.success(read, { type: 'checkpoint', checkpoint: repaired });
 await refresh; expect(s.client.getSnapshot().views.A.cursor).toBe('2');
  expect(s.requests.filter(row => row.request.method === 'session/subscribe')).toHaveLength(2);
  const next = checkpoint(snapshot(), '3');
 s.socket.view(target,next);
  expect(s.client.getSnapshot().views.A.cursor).toBe('3'); expect(s.client.getSnapshot().views.A.checkpoint).toEqual(next);
});

it('Source failure keeps the native snapshot and Applied without an automatic resync loop', async () => {
  const s=new Server();servers.push(s);await s.attached('A');
  const target=s.target('A'),before=s.client.getSnapshot().views.A;
  const registration=s.registrations.get(JSON.stringify(target))!;
  const count=(method:string)=>s.requests.filter(row=>row.request.method===method).length;
  const unavailable=(registration_id:string)=>s.socket.deliver({jsonrpc:'2.0',method:'session/observationUnavailable',params:{target,registration_id,message:'Original source preparation failed'}});
  unavailable('old-registration');expect(s.client.isAttachmentControlCurrent('A',before.attachmentObservation)).toBe(true);
  unavailable(registration);
  const failed=s.client.getSnapshot().views.A;
  expect(failed.snapshot).toBe(before.snapshot);expect(failed.checkpoint).toBe(before.checkpoint);expect(failed.cursor).toBe(before.cursor);
  expect(failed.observationState).toBe('unavailable');expect(failed.error).toContain('Original source preparation failed');
  expect(s.client.isAttachmentControlCurrent('A',before.attachmentObservation)).toBe(false);
  expect(()=>s.client.target('A')).toThrow();
 s.socket.view(target,checkpoint({...snapshot(),messages:[{id:'old',role:'assistant',content:[]}]}, '1'),registration);
  await Promise.resolve();
  expect(s.client.getSnapshot().views.A.snapshot).toBe(before.snapshot);expect(s.client.getSnapshot().views.A.cursor).toBe(before.cursor);
  expect(count('session/checkpoint')).toBe(1);expect(count('session/subscribe')).toBe(1);expect(count('turn/start')).toBe(0);expect(count('turn/interrupt')).toBe(0);
  s.handlers.set('session/checkpoint',()=>({type:'checkpoint',checkpoint:checkpoint(snapshot(),'2')}));
  await s.client.refresh('A');expect(s.client.getSnapshot().views.A.cursor).toBe('2');
  expect(s.client.isAttachmentControlCurrent('A',before.attachmentObservation)).toBe(true);
  unavailable(registration);expect(s.client.getSnapshot().views.A.observationState).toBe('following');
  const current=s.registrations.get(JSON.stringify(target))!;
 s.socket.view(target,checkpoint({...snapshot(),messages:[{id:'current',role:'assistant',content:[]}]}, '3'),current);
  expect(s.client.getSnapshot().views.A.cursor).toBe('3');expect(count('session/checkpoint')).toBe(2);expect(count('session/subscribe')).toBe(2);
});

it('unavailable before the Subscribe receipt continuation remains a source failure without resync',async()=>{
 const s=new Server();servers.push(s);await s.attached('A');const target=s.target('A');
 s.held.add('session/subscribe');s.handlers.set('session/checkpoint',()=>({type:'checkpoint',checkpoint:checkpoint(snapshot(),'2')}));
 const work=s.client.refresh('A'),refused=expect(work).rejects.toThrow(/pending source fault/);
 const subscribing=await s.waitFor('session/subscribe',2),before=s.client.getSnapshot().views.A;
 s.socket.success(subscribing,{type:'subscribed',target,registration_id:'pending-unavailable',after_cursor:'2'});
 s.socket.deliver({jsonrpc:'2.0',method:'session/observationUnavailable',params:{target,registration_id:'pending-unavailable',message:'pending source fault'}});
 expect(s.client.getSnapshot().views.A.observationState).toBe('unavailable');await refused;
 const failed=s.client.getSnapshot().views.A;
 expect(failed.observationState).toBe('unavailable');expect(failed.snapshot).toBe(before.snapshot);expect(failed.checkpoint).toBe(before.checkpoint);expect(failed.cursor).toBe('2');
 expect(s.client.isAttachmentControlCurrent('A',before.attachmentObservation)).toBe(false);
 await Promise.resolve();expect(s.requests.filter(row=>row.request.method==='session/checkpoint')).toHaveLength(2);expect(s.requests.filter(row=>row.request.method==='session/subscribe')).toHaveLength(2);expect(s.requests.filter(row=>row.request.method==='turn/start')).toHaveLength(0);
});

it('retries unavailable observation on the same attachment with backoff and no duplicate subscription', async () => {
  const s = new Server(); servers.push(s); await s.attached('A');
  vi.useFakeTimers();
  const target = s.target('A'), registration_id = s.registrations.get(JSON.stringify(target))!;
  const count = (method: string) => s.requests.filter(row => row.request.method === method).length;
  s.held.add('session/checkpoint');
  for (let i = 0; i < 2; i++) s.socket.deliver({ jsonrpc: '2.0', method: 'session/observationUnavailable', params: { target, registration_id, message: 'source unavailable' } });
  await vi.advanceTimersByTimeAsync(999);
  expect(count('session/checkpoint')).toBe(1);
  await vi.advanceTimersByTimeAsync(1);
  const request = await s.waitFor('session/checkpoint', 2);
  s.socket.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32000, message: 'unavailable', data: { kind: 'observation_unavailable', diagnostic: 'source unavailable' } } });
  s.held.delete('session/checkpoint');
  await vi.advanceTimersByTimeAsync(1999);
  expect(count('session/checkpoint')).toBe(2);
  await vi.advanceTimersByTimeAsync(1);
  expect(s.client.getSnapshot().views.A.observationState).toBe('following');
  expect(s.client.target('A')).toEqual(target);
  expect(s.sockets).toHaveLength(1);
  expect(count('session/subscribe')).toBe(2);
  expect(count('turn/start')).toBe(0);
});

it('recovers an unavailable first checkpoint without opening a second attachment', async () => {
  const s = new Server(); servers.push(s); await s.connect();
  vi.useFakeTimers();
  s.held.add('session/checkpoint');
  const opening = expect(s.client.attach('A')).rejects.toThrow(/unavailable/i);
  const first = await s.waitFor('session/checkpoint');
  s.socket.deliver({ jsonrpc: '2.0', id: first.id, error: { code: -32000, message: 'unavailable', data: { kind: 'observation_unavailable', diagnostic: 'source unavailable' } } });
  await opening;
  expect(s.client.getSnapshot().views.A.observationState).toBe('unavailable');
  s.held.delete('session/checkpoint');
  await vi.advanceTimersByTimeAsync(1000);
  expect(s.client.getSnapshot().views.A.observationState).toBe('following');
  expect(s.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  expect(s.requests.filter(row => row.request.method === 'session/subscribe')).toHaveLength(1);
});

it.each(['session/checkpoint', 'session/subscribe'] as const)('repairs a quiet view after %s hits request capacity', async method => {
  const s = new Server(); servers.push(s); await s.attached('A');
  vi.useFakeTimers();
  const target = s.target('A');
  const registration = s.registrations.get(JSON.stringify(target))!;
  const count = (name: string) => s.requests.filter(row => row.request.method === name).length;
  const settingsReads = count('session/settings');
  s.socket.view(target, checkpoint(snapshot(), '51'), registration);
  s.held.add(method);
  s.cursor = 58n;
  const rejected = expect(s.client.refresh('A')).rejects.toThrow();
  const pending = await s.waitFor(method, 2);
  s.socket.deliver({ jsonrpc: '2.0', id: pending.id, error: { code: -32000, message: 'Operation rejected', data: { kind: 'request_capacity' } } });
  await rejected;
  s.held.delete(method);
  s.socket.view(target, checkpoint(snapshot(), '65'), registration);
  s.cursor = 66n;
  expect(s.client.getSnapshot().views.A.cursor).toBe(method === 'session/checkpoint' ? '51' : '58');
  await vi.advanceTimersByTimeAsync(999);
  expect(count('session/checkpoint')).toBe(2);
  await vi.advanceTimersByTimeAsync(1);
  expect(s.client.getSnapshot().views.A.cursor).toBe('66');
  expect(s.client.getSnapshot().views.A.observationState).toBe('following');
  s.socket.view(target, checkpoint(snapshot(), '67'), registration);
  expect(s.client.getSnapshot().views.A.cursor).toBe('66');
  await vi.advanceTimersByTimeAsync(60_000);
  expect(count('session/checkpoint')).toBe(3);
  expect(count('session/subscribe')).toBe(method === 'session/checkpoint' ? 2 : 3);
  expect(count('session/settings')).toBe(settingsReads);
  expect(count('thread/resume')).toBe(1);
  expect(count('turn/start')).toBe(0);
});

it.each(['session/checkpoint', 'session/subscribe'] as const)('restores missing settings when the initial %s is refused', async method => {
  const s = new Server(); servers.push(s); await s.connect();
  vi.useFakeTimers();
  s.held.add('session/settings');
  s.held.add(method);
  const opening = expect(s.client.attach('A')).rejects.toThrow();
  for (const request of ['session/settings', method] as const) {
    const first = await s.waitFor(request);
    s.socket.deliver({ jsonrpc: '2.0', id: first.id, error: { code: -32000, message: 'Operation rejected', data: { kind: 'request_capacity' } } });
    s.held.delete(request);
  }
  await opening;
  await vi.advanceTimersByTimeAsync(60_000);
  const view = s.client.getSnapshot().views.A;
  expect(view.observationState).toBe('following');
  expect(view.settings?.cwd).toBe('/workspace/A');
  expect(s.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  expect(s.requests.filter(row => row.request.method === 'session/settings')).toHaveLength(2);
  expect(s.requests.some(row => row.request.method === 'turn/start')).toBe(false);
});
