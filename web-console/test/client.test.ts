import { threadFor } from '../../protocol/app-server/testing.ts';
import {applicationReceipt} from './fixture';
import {readCut} from './fixture';
import { checkpoint } from "./fixture";
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { RuntimeClientSnapshot } from '../../protocol/app-server/v90';
import { interactionKey } from '../src/client/contracts';
import { OutcomeUncertain, RequestNotDispatched, RpcFailure } from '../src/client/errors';
import { conversation } from '../src/bindings/projection';
import { deriveSessionProductState } from '../src/bindings/session-product';
import { translator } from '../src/locale/translation';
import { capabilities, endpoint, interaction, Server, snapshot, TOKEN } from './fixture';
const servers: Server[] = [];
const server = () => { const value = new Server(); servers.push(value); return value; };
afterEach(() => { for (const s of servers.splice(0)) s.client.disconnect(); vi.useRealTimers(); });
/** Observe the exact publication; initialized transport readiness does not
 * imply that a Session's independent restoration has settled. */
function publication(s: Server, matches: () => boolean): Promise<void> {
  if (matches()) return Promise.resolve();
  return new Promise(resolve => {
    const stop = s.client.subscribe(() => { if (matches()) { stop(); resolve(); } });
  });
}

describe('native App Server connection', () => {
  it('T20 queues same-target Child reopen until the original Observe terminates while controls progress', async () => {
    const s = server(); await s.attached('A', 'B'); s.held.add('agent/observe');
    const controller = new AbortController();
    const operation = {method: 'agent/observe' as const, params: {target: s.target('A'), agent_id: 'child', after: null}};
    const old = s.client.request(operation, 'agent_observe', undefined, undefined, controller.signal);
    const original = await s.waitFor('agent/observe', 1);
    controller.abort();
    await s.waitFor('agent/observeCancel', 1);
    const replacement = s.client.request(operation, 'agent_observe');
    const cancelled = new AbortController();
    const retired = s.client.request(operation, 'agent_observe', undefined, undefined, cancelled.signal);
    const retirement = expect(retired).rejects.toBeInstanceOf(RequestNotDispatched);
    cancelled.abort(); await retirement;
    const unrelated = s.client.request({...operation, params: {...operation.params, target: s.target('B')}}, 'agent_observe');
    const other = await s.waitFor('agent/observe', 2);
    expect(other.params).toMatchObject({target: s.target('B')});
    expect(s.requests.filter(row => row.request.method === 'agent/observe' && row.request.params.target.session_id === 'A')).toHaveLength(1);
    s.reply(other); await unrelated;
    // The cancel receipt alone cannot release the old request association.
    expect(s.requests.filter(row => row.request.method === 'agent/observe' && row.request.params.target.session_id === 'A')).toHaveLength(1);
    s.reply(original); await old;
    const successor = await s.waitFor('agent/observe', 3);
    expect(successor.params).toMatchObject(operation.params);
    s.reply(successor); await replacement;
    expect(s.requests.filter(row => row.request.method === 'agent/observeCancel')).toHaveLength(1);
  });

  it('initializes with browser admission and generated protocol capabilities', async () => {
    const s = server(); await s.connect();
    expect(s.client.getSnapshot().connection).toBe('connected');
    expect(s.client.getSnapshot().capabilities).toEqual(s.capabilities);
    expect(s.requests[0].request).toMatchObject({ method: 'initialize', params: { protocol_version: 90 } });
    expect(JSON.stringify(s.client.getSnapshot())).not.toContain(TOKEN);
  });
  it('rejects incompatible versions and missing native capabilities', async () => {
    const s = server(); s.version = 28;
    await expect(s.connect()).rejects.toThrow('Incompatible');
    expect(s.client.getSnapshot().connection).toBe('incompatible');
    expect(s.requests.map(item => item.request.method)).toEqual(['initialize']);
    const t = server(); t.capabilities = { ...capabilities, headless_interactions: false };
    await expect(t.connect()).rejects.toThrow('Incompatible');
  });
  it('rejects a v56 App Server before attachment or completed-source reads', async () => {
    const s = server(); s.version = 56;
    await expect(s.connect()).rejects.toThrow('Incompatible');
    expect(s.client.getSnapshot().connection).toBe('incompatible');
    expect(s.requests.map(item => item.request.method)).toEqual(['initialize']);
  });
  it('correlates pipelined responses in reverse order', async () => {
    const s = server(); await s.connect(); s.held.add('session/settings');
    const a = s.client.request({ method: 'session/settings', params: { session_id: 'A' } }, 'settings');
    const b = s.client.request({ method: 'session/settings', params: { session_id: 'B' } }, 'settings');
    const requests = s.requests.filter(item => item.request.method === 'session/settings');
    s.reply(requests[1].request); s.reply(requests[0].request);
    expect((await a).projection.cwd).toBe('/workspace/A'); expect((await b).projection.cwd).toBe('/workspace/B');
  });
  it('routes A/B notifications independently and replaces streaming with canonical messages once', async () => {
    const s = server(); await s.attached('A', 'B');
    const originalB = s.client.getSnapshot().views.B.snapshot;
    const streaming: RuntimeClientSnapshot = { ...snapshot(), attempt: { attempt_id: 'attempt-A', phase: { type: 'running' }, turn: 1,
      in_flight: { message_id: 'answer', blocks: [{ type: 'text', block_index: 0, text: 'Hello' }] } } };
    await s.update('A', streaming);
    expect(s.client.getSnapshot().views.B.snapshot).toBe(originalB);
    expect(conversation(s.client.getSnapshot().views.A.snapshot!).streaming?.message_id).toBe('answer');
    await s.update('A', { ...streaming, messages: [{ id: 'answer', role: 'assistant', content: [{ type: 'text', text: 'Hello world' }] }],
      attempt: { ...streaming.attempt!, phase: { type: 'settled', outcome: { type: 'completed', finish_reason: { type: 'stop' } } }, in_flight: null } });
    expect(conversation(s.client.getSnapshot().views.A.snapshot!)).toMatchObject({ messages: [{ id: 'answer' }], streaming: undefined });
    expect(s.client.getSnapshot().views.B.snapshot).toBe(originalB);
  });
  it('disconnect leaves runtime facts stale without cancellation and manual disconnect stays disconnected', async () => {
    const s = server(); await s.attached('A');
    await s.update('A', { ...snapshot(), attempt: { attempt_id: 'attempt-A', phase: { type: 'running' }, turn: 1 } });
    const requests = s.requests.length; const before = s.client.getSnapshot().views.A.snapshot;
    vi.useFakeTimers(); s.client.disconnect(); await vi.advanceTimersByTimeAsync(120_000);
    expect(s.client.getSnapshot().connection).toBe('disconnected');
    expect(s.client.getSnapshot().views.A.snapshot).toBe(before);
    expect(s.client.getSnapshot().views.A.attachment).toBe('stale'); expect(s.requests).toHaveLength(requests);
  });
  it('reconnect replaces stale projections and fences obsolete connection callbacks and responses', async () => {
    const s = server(); await s.attached('A');
    const old = s.socket; const oldTarget = s.client.target('A');
    s.held.add('session/checkpoint'); const staleRead = s.client.refresh('A').catch(() => {});
    const oldRequest = s.requests.at(-1)!.request;
    old.close(); s.held.delete('session/checkpoint');
    s.snapshots.set('A', { ...snapshot(), messages: [{ id: 'fresh', role: 'assistant', content: [{ type: 'text', text: 'Recovered' }] }] });
    await s.connect(); await s.client.waitForAttachment('A', () => true); await staleRead;
    const current = s.client.getSnapshot().views.A;
    old.success(oldRequest, {type:'checkpoint', checkpoint:checkpoint(snapshot(),'999')});
    old.deliver({ jsonrpc: '2.0', method: 'session/closed', params: { target: oldTarget } });
    // Even on the current socket an obsolete attachment/incarnation cannot route.
    s.socket.deliver({ jsonrpc: '2.0', method: 'session/closed', params: { target: oldTarget } });
    expect(s.client.getSnapshot().views.A).toBe(current);
    expect(current.snapshot?.messages[0].id).toBe('fresh');
  });
  it('repairs resyncRequired with snapshot then subscribe at the authoritative cursor', async () => {
    const s = server(); await s.attached('A'); s.cursor = 9007199254740993n;
    s.socket.deliver({ jsonrpc: '2.0', method: 'session/resyncRequired', params: { target: s.target('A'), after_cursor: '0', earliest_serviceable: '1' } });
    await s.client.refresh('A');
    const subscriptions = s.requests.filter(item => item.request.method === 'session/subscribe');
    expect(subscriptions.at(-1)?.request.params).toMatchObject({ after_cursor: '9007199254740993' });
    expect(s.client.getSnapshot().views.A.attachment).toBe('attached');
  });
  it.each(['approval', 'questionnaire'] as const)('%s survives disconnect, fresh page client, and publication while absent', async type => {
    const s = server(); const item = interaction(type); s.snapshots.get('A')!.pending_interactions = [item];
    await s.attached('A'); s.client.disconnect();
    expect(s.client.getSnapshot().views.A.snapshot?.pending_interactions).toEqual([item]);
    await s.connect(); await s.client.waitForAttachment('A', () => true); expect(s.client.getSnapshot().views.A.snapshot?.pending_interactions).toEqual([item]);
    s.client.disconnect();
    const fresh = server(); fresh.snapshots = s.snapshots; fresh.client.restoreViews(['A']); await fresh.connect();
    await fresh.client.waitForAttachment('A', () => true);
    expect(fresh.client.getSnapshot().views.A.snapshot?.pending_interactions).toEqual([item]);
    fresh.client.disconnect();
    const absent = interaction(type, 'A', 'created-while-absent'); fresh.snapshots.get('A')!.pending_interactions = [absent];
    await fresh.connect(); await fresh.client.waitForAttachment('A', () => true); expect(fresh.client.getSnapshot().views.A.snapshot?.pending_interactions).toEqual([absent]);
    await fresh.client.answer('A', absent.interaction, type === 'approval' ? { type, decision: { type: 'allow' } } : { type, response: { type: 'declined' } });
    expect(fresh.client.getSnapshot().views.A.snapshot?.pending_interactions).toEqual([]);
  });
  it.each([
    { method: 'thread/start', params: { settings: { cwd: '/workspace/A' } } },
    { method: 'session/delete', params: { session_id: 'A', expected_target_revision: 'revision' } },
  ] as const)('never replays a lost $method response', async operation => {
    const s = server(); await s.connect(); s.held.add(operation.method);
    const pending = operation.method === 'thread/start' ? s.client.request(operation, 'session_transition') : s.client.deleteSession('A', 'revision');
    const rejected = expect(pending).rejects.toBeInstanceOf(OutcomeUncertain);
    await s.waitFor(operation.method, 1);
    s.handlers.set('session/deletePreview', () => ({ type: 'deletion', result: { status: 'not_found', session_id: 'A' } }));
    s.socket.close(); await rejected; await s.connect();
    expect(s.requests.filter(item => item.request.method === operation.method)).toHaveLength(1);
    expect(s.client.getSnapshot().uncertain[0].method).toBe(operation.method);
  });
  it('a timed-out turn acknowledgement closes transport, keeps uncertainty, and does not replay', async () => {
    const s = server(); await s.attached('A'); s.held.add('inbound/queue'); vi.useFakeTimers();
    const rejected = expect(s.client.send('A', 'run once')).rejects.toBeInstanceOf(OutcomeUncertain);
    await vi.advanceTimersByTimeAsync(30_000); await rejected;
    expect(s.client.getSnapshot().connection).toBe('stale');
    await s.connect(); await s.client.waitForAttachment('A', () => true); expect(s.requests.filter(item => item.request.method === 'inbound/queue')).toHaveLength(1);
    expect(s.client.getSnapshot().uncertain[0].method).toBe('inbound/queue');
  });
  it('a live callback replay permits an explicit new answer without replaying the lost decision or cross-talk', async () => {
    const s = server(); const a = interaction('approval'); const b = interaction('questionnaire', 'B');
    s.snapshots.get('A')!.pending_interactions = [a]; s.snapshots.get('B')!.pending_interactions = [b];
    await s.attached('A', 'B'); s.holdCallbackReplies=true;
    const responding = s.client.answer('A', a.interaction, { type: 'approval', decision: { type: 'allow' } }).catch(error=>expect(error).not.toBeInstanceOf(OutcomeUncertain));
    await s.waitForReply();await Promise.resolve();
    s.socket.close(); await responding; await s.connect();
    await Promise.all(['A', 'B'].map(id => s.client.waitForAttachment(id, () => true)));
    const key = interactionKey(a.interaction);
    expect(s.client.getSnapshot().interactionOperations[key]).toBeUndefined();
    expect(s.client.getSnapshot().views.A.snapshot?.pending_interactions).toEqual([a]);
    await s.client.refresh('B');
    expect(s.replies).toHaveLength(1); // reconnect did not replay a decision
    s.holdCallbackReplies=false;
    await s.client.answer('A', a.interaction, { type: 'approval', decision: { type: 'deny',reason:'Explicit replacement decision' } });
    expect(s.client.getSnapshot().interactionOperations[key]).toBeUndefined();
    expect(s.client.getSnapshot().uncertain).toEqual([]);
    expect(s.client.getSnapshot().views.B.snapshot?.pending_interactions).toEqual([b]);
    expect(s.replies).toHaveLength(2);
  });

  it('close view releases attachment and preserves runtime for reopen', async () => {
    const s = server(); await s.attached('A'); await s.client.release('A');
    expect(s.client.getSnapshot().views.A.attachment).toBe('detached');
    expect(s.loaded.has('A')).toBe(true);
    await s.client.attach('A');
    expect(s.client.getSnapshot().views.A.attachment).toBe('attached');
    expect(s.coldLoads.get('A')).toBe(1);
  });
  it('reattach to a resident runtime resumes its retained observation without a cold checkpoint read', async () => {
    const s = server(); await s.attached('A', 'B');
    await s.update('B', snapshot('B'));
    const before = s.client.getSnapshot().views.B;
    expect(before.cursor).toBeDefined();
    const checkpoints = () => s.requests.filter(row => row.request.method === 'session/checkpoint').length;
    const baseline = checkpoints();
    await s.client.release('B');
    await s.client.attach('B');
    expect(checkpoints()).toBe(baseline);
    const after = s.client.getSnapshot().views.B;
    expect(after).toMatchObject({ attachment: 'attached', observationState: 'following' });
    expect(after.snapshot).toBe(before.snapshot);
    const subscribe = s.requests.filter(row => row.request.method === 'session/subscribe').at(-1)!;
    expect(subscribe.request).toMatchObject({ method: 'session/subscribe', params: { after_cursor: before.cursor } });
    await s.update('B', { ...snapshot('B'), shutting_down: true });
    expect(s.client.getSnapshot().views.B.snapshot?.shutting_down).toBe(true);
  });
  it('reattach after the runtime was replaced still reads a fresh checkpoint', async () => {
    const s = server(); await s.attached('A', 'B');
    await s.client.release('B');
    s.loaded.delete('B');
    const baseline = s.requests.filter(row => row.request.method === 'session/checkpoint').length;
    await s.client.attach('B');
    expect(s.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(baseline + 1);
    expect(s.client.getSnapshot().views.B).toMatchObject({ attachment: 'attached', observationState: 'following' });
  });
  it('does not deliver a response continuation after its connection has been replaced', async () => {
    const s = server(); await s.connect(); s.held.add('session/settings');
    const read = s.client.request({ method: 'session/settings', params: { session_id: 'A' } }, 'settings');
    const rejected = expect(read).rejects.toThrow('Obsolete connection');
    s.reply(s.requests.at(-1)!.request); s.client.disconnect(); await rejected;
    expect(s.client.getSnapshot().uncertain).toEqual([]);
  });
  it('repairs a notification interleaved before its attach response with a fresh snapshot and subscription', async () => {
    const s = server(); await s.connect(); s.held.add('thread/resume');
    const work = s.client.attach('A'); const request = await s.waitFor('thread/resume', 1);
    const attached = s.commit(request); const target = s.target('A');
    s.socket.deliver({ jsonrpc: '2.0', method: 'session/resyncRequired', params: { target, after_cursor: '0', earliest_serviceable: '1' } });
    s.snapshots.set('A', { ...snapshot(), pending_interactions: [interaction('approval')] }); s.cursor = 1n;
    s.socket.deliver(attached); await work;
    expect(s.client.getSnapshot().views.A.snapshot?.pending_interactions).toHaveLength(1);
    expect(s.requests.filter(row => row.request.method === 'session/subscribe').at(-1)?.request).toMatchObject({ method: 'session/subscribe', params: { target, after_cursor: '1' } });
  });
  it('server replies progress independently of the ordinary RPC capacity', async () => {
    const s=server();s.snapshots.get('A')!.pending_interactions=[interaction('approval')];await s.attached('A');
    s.held.add('session/summary');
    const reads=Array.from({length:6},()=>s.client.request({method:'session/summary',params:{session_id:'A'}},'session_summary').catch(()=>{}));
    const answer=s.client.answer('A',interaction('approval').interaction,{type:'approval',decision:{type:'allow'}});
    await s.waitForReply();expect(s.replies).toHaveLength(1);
    s.socket.close();await Promise.all([...reads,answer.catch(()=>{})]);
    expect(s.client.getSnapshot().uncertain).toEqual([]);
  });

  it('lost close acknowledgement preserves released intent and never reattaches or replays', async () => {
    const s = server(); await s.attached('A', 'B'); const method = 'session/detach' as const;
    s.held.add(method); const baseline = s.requests.length;
    const release = s.client.release('A');
    expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'released', attachment: 'attached' });
    const rejected = expect(release).rejects.toBeInstanceOf(OutcomeUncertain);
    const request = await s.waitFor(method, 1); s.commit(request);
    expect(s.loaded.has('A')).toBe(true); expect(s.claims().map(item => item.session_id)).toEqual(['B']);
    s.socket.close(); await rejected;
    expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'released', attachment: 'stale' });
    await s.connect();
    await s.client.waitForAttachment('B', () => true);
    expect(s.requests.slice(baseline).filter(({ request }) => request.method === 'thread/resume').map(({ request }) => request.params)).toEqual([{ threadId: 'conversation-B' }]);
    expect(s.requests.filter(({ request }) => request.method === method)).toHaveLength(1);
    expect(s.loaded.has('A')).toBe(true); expect(s.coldLoads.get('A')).toBe(1);
    expect(s.client.getSnapshot().uncertain).toEqual([expect.objectContaining({ method, sessionId: 'A' })]);
    await s.client.attach('A');
    expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'wanted', attachment: 'attached' });
    expect(s.coldLoads.get('A')).toBe(1);
    expect(s.requests.slice(baseline).filter(({ request }) => request.method === 'thread/resume' && s.sessionForThread(request.params.threadId) === 'A')).toHaveLength(1);
    // A new explicit attachment cannot prove the old request's outcome.
    expect(s.client.getSnapshot().uncertain).toHaveLength(1);
  });
  it('more than 32 historical open/close owners retain only live external claims', async () => {
    const s = server(); await s.attached('B');
    for (let i = 0; i < 40; i++) {
      const id = `closed-${i}`; s.snapshots.set(id, snapshot(id));
      await s.client.attach(id); expect(s.claims().map(item => item.session_id)).toEqual(['B', id]);
      await s.client.release(id); expect(s.claims().map(item => item.session_id)).toEqual(['B']);
      expect(s.loaded.has(id)).toBe(true);
    }
    expect(s.maxClaims).toBe(2);
    const baseline = s.requests.length; await s.connect();
    await s.client.waitForAttachment('B', () => true);
    expect(s.requests.slice(baseline).filter(({ request }) => request.method === 'thread/resume').map(({ request }) => request.params)).toEqual([{ threadId: 'conversation-B' }]);
  });
  it('close during attach waits for its exact target, then detaches without changing runtime facts', async () => {
    const s = server(); await s.connect(); s.held.add('thread/resume');
    const opening = s.client.attach('A'); const request = await s.waitFor('thread/resume', 1);
    const closing = s.client.release('A');
    expect(s.client.getSnapshot().views.A.attachmentIntent).toBe('released');
    s.reply(request); await Promise.all([opening, closing]);
    expect(s.claims()).toEqual([]); expect(s.loaded.has('A')).toBe(true);
    expect(s.requests.filter(({ request }) => request.method === 'session/detach')).toHaveLength(1);
    await s.connect(); expect(s.claims()).toEqual([]);
  });
  it('explicit reopen waits for a pending detach and acquires one fresh authoritative attachment', async () => {
    const s = server(); await s.attached('A'); s.held.add('session/detach');
    const closing = s.client.release('A'); const request = await s.waitFor('session/detach', 1);
    const oldTarget = s.client.getSnapshot().views.A.target;
    expect(() => s.client.target('A')).toThrow('not authoritatively attached');
    const opening = s.client.attach('A'); const duplicate = s.client.attach('A');
    expect(s.client.getSnapshot().views.A.attachmentIntent).toBe('wanted');
    expect(s.requests.filter(({ request }) => request.method === 'thread/resume')).toHaveLength(1);
    s.snapshots.get('A')!.pending_interactions = [interaction('questionnaire')];
    s.reply(request); await Promise.all([closing, opening, duplicate]);
    expect(s.requests.filter(({ request }) => request.method === 'thread/resume')).toHaveLength(2);
    expect(s.claims()).toHaveLength(1); expect(s.client.target('A')).not.toEqual(oldTarget);
    expect(s.client.getSnapshot().views.A.snapshot?.pending_interactions).toHaveLength(1);
  });
  it('reconnect reads intent after each await instead of restoring a captured historical intent', async () => {
    const s = server(); s.client.restoreViews(['A', 'B']); s.held.add('thread/resume');
    const entered = deferred<void>(), gate = deferred<void>();
    s.client.setSessionAdmission(async id => {
      if (id === 'B') { entered.resolve(); await gate.promise; }
      return { current: () => true, validate: async () => true };
    });
    const connecting = s.connect(); const request = await s.waitFor('thread/resume', 1);
    await entered.promise;
    const releasing = s.client.release('B'); gate.resolve(); await releasing;
    s.reply(request); await connecting; await s.client.waitForAttachment('A', () => true);
    expect(s.requests.filter(({ request }) => request.method === 'thread/resume').map(({ request }) => request.params)).toEqual([{ threadId: 'conversation-A' }]);
    expect(s.client.getSnapshot().views.B.attachmentIntent).toBe('released');
  });
  it('a rejected release does not restore attachment intent or claim successful detach', async () => {
    const s = server(); await s.attached('A'); s.held.add('session/detach');
    const rejected = expect(s.client.release('A')).rejects.toThrow('Invalid state');
    const request = await s.waitFor('session/detach', 1);
    s.socket.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32000, message: 'Invalid state', data: { kind: 'invalid_state' } } });
    await rejected; expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'released', attachment: 'attached' });
    await s.connect(); expect(s.claims()).toEqual([]);
  });
  it('rejects unsafe endpoint credential paths before opening a socket', async () => {
    const s = server(); await expect(s.client.connect(`${endpoint}?token=secret`, TOKEN)).rejects.toThrow('no credentials');
    expect(s.sockets).toEqual([]);
  });
  it('uses an explicit dial URL only for the socket while retaining endpoint authority', async () => {
    const s = server();
    await s.client.connect('wss://authority.example/', TOKEN, 'replace-authority', undefined, 'ws://127.0.0.1:7217/');
    expect(s.dials).toEqual(['ws://127.0.0.1:7217/']);
    expect(s.client.getSnapshot().endpoint).toBe('wss://authority.example/');
    expect(s.client.getSnapshot().dialOrigin).toBe('ws://127.0.0.1:7217');
    expect(s.client.isSameAuthority('wss://authority.example/')).toBe(true);
    expect(s.client.isSameAuthority('ws://127.0.0.1:7217/')).toBe(false);
  });
});

describe('exact inbound mutation transport repair', () => {
  const expected = { sequence: '4', message_id: 'pending-4', revision: '0' };
  const pending = (text: string, revision = '0'): RuntimeClientSnapshot => ({ ...snapshot('A'), inbound: { pending: [{ sequence: '4', revision, message: { id: 'pending-4', source: 'human', content: [{ type: 'text', text }] } }] } });
  it('waits for a post-response snapshot rather than projecting success', async () => {
    const s = server(); s.snapshots.set('A', pending('old')); await s.attached('A');
    s.handlers.set('inbound/edit', () => { s.snapshots.set('A', pending('edited', '1')); return { type: 'inbound_mutation', outcome: { status: 'applied' ,read_cut:readCut()} }; });
    s.held.add('session/checkpoint');
    const work = s.client.editInbound('A', expected, 'edited');
    const read = await s.waitFor('session/checkpoint');
    expect(s.client.getSnapshot().views.A.snapshot?.inbound.pending?.[0].revision).toBe('0');
    s.reply(read); expect(await work).toEqual({ status: 'known', outcome: { status: 'applied' ,read_cut:readCut()}, observed: true });
    expect(s.client.getSnapshot().views.A.snapshot?.inbound.pending?.[0].revision).toBe('1');
  });
  it('lost committed remove is uncertain, never replayed, and repaired on reconnect', async () => {
    const s = server(); s.snapshots.set('A', pending('remove')); await s.attached('A');
    s.handlers.set('inbound/remove', () => { s.snapshots.set('A', snapshot('A')); return { type: 'inbound_mutation', outcome: { status: 'applied' ,read_cut:readCut()} }; });
    s.held.add('inbound/remove');
    const work = s.client.removeInbound('A', expected);
    const request = await s.waitFor('inbound/remove', 1); s.commit(request);
    s.socket.close(); expect(await work).toEqual({ status: 'uncertain' });
    await s.connect();
    await s.client.waitForAttachment('A', () => true);
    expect(s.client.getSnapshot().views.A.snapshot?.inbound.pending ?? []).toEqual([]);
    expect(s.requests.filter(item => item.request.method === 'inbound/remove')).toHaveLength(1);
  });
  it('late mutation response cannot update a newly attached Session', async () => {
    const s = server(); s.snapshots.set('A', pending('old')); await s.attached('A', 'B');
    s.held.add('inbound/edit');
    const work = s.client.editInbound('A', expected, 'old connection draft');
    const request = await s.waitFor('inbound/edit', 1); const old = s.socket;
    old.close(); expect(await work).toEqual({ status: 'uncertain' });
    await s.connect();
    await Promise.all(['A', 'B'].map(id => s.client.waitForAttachment(id, () => true)));
    old.success(request, { type: 'inbound_mutation', outcome: { status: 'applied' ,read_cut:readCut()} });
    expect(s.client.getSnapshot().views.B.snapshot?.conversation_id).toBe('conversation-B');
    expect(s.client.getSnapshot().views.A.snapshot?.inbound.pending?.[0].revision).toBe('0');
    expect(s.requests.filter(item => item.request.method === 'inbound/edit')).toHaveLength(1);
  });
});


it.each(['not_found', 'committed_cleanup_pending', 'committed_durability_uncertain', 'preview'] as const)('lost delete response is read on reconnect without mutation replay: %s', async status => {
  const s = server(); await s.attached('A');
  s.held.add('session/delete');
  const result = s.client.deleteSession('A', 'confirmed');
  const rejected = expect(result).rejects.toBeInstanceOf(OutcomeUncertain);
  await s.waitFor('session/delete', 1);
  await expect(s.client.send('A', 'must not enter', [], 'send')).rejects.toThrow();
  s.socket.close(); await rejected;
  s.handlers.set('session/deletePreview', () => ({ type: 'deletion', result: status === 'preview'
    ? { status: 'preview', preview: { session_id: 'A', name: null, target_revision: 'fresh', owned_node_count: 1, owned_conversation_count: 1, owned_child_count: 0 } }
    : { status, session_id: 'A' } }));
  const before = s.requests.length;
  await s.connect();
  await publication(s, () => status === 'not_found' ? !s.client.getSnapshot().views.A
    : status === 'preview' ? s.client.getSnapshot().views.A?.deleting === false
    : s.client.getSnapshot().views.A?.deletionRecovery === status);
  expect(s.requests.filter(row => row.request.method === 'session/delete')).toHaveLength(1);
  expect(s.requests.slice(before).filter(row => row.request.method === 'session/deletePreview')).toHaveLength(1);
  expect(s.requests.slice(before).filter(row => row.request.method === 'thread/resume')).toHaveLength(0); // Unknown deletion never creates another attachment mutation.
  if (status === 'not_found') expect(s.client.getSnapshot().views.A).toBeUndefined();
  if (status === 'committed_cleanup_pending' || status === 'committed_durability_uncertain') expect(s.client.getSnapshot().views.A.deletionRecovery).toBe(status);
  if (status === 'committed_durability_uncertain') expect(s.client.getSnapshot().views.A.deleting).toBe(true);
});


it('lost recovery reply removes recovery authority until fresh committed observation and never replays', async () => {
  const s = server(); await s.attached('A');
  s.handlers.set('session/delete', () => ({ type: 'deletion', result: { status: 'committed_durability_uncertain', session_id: 'A' } }));
  await s.client.deleteSession('A', 'confirmed');
  s.held.add('session/recoverDeletion');
  const pending = s.client.recoverSessionDeletion('A');
  const lost = expect(pending).rejects.toBeInstanceOf(OutcomeUncertain);
  await s.waitFor('session/recoverDeletion', 1);
  s.socket.close(); await lost;
  expect(s.client.getSnapshot().views.A.deletionRecovery).toBeUndefined();
  await expect(s.client.recoverSessionDeletion('A')).rejects.toThrow('Observe committed');
  s.handlers.set('session/deletePreview', () => ({ type: 'deletion', result: { status: 'committed_cleanup_pending', session_id: 'A' } }));
  await s.connect();
  await publication(s, () => s.client.getSnapshot().views.A?.deletionRecovery === 'committed_cleanup_pending');
  expect(s.client.getSnapshot().views.A.deletionRecovery).toBe('committed_cleanup_pending');
  expect(s.requests.filter(r => r.request.method === 'session/recoverDeletion')).toHaveLength(1);
  expect(s.requests.filter(r => r.request.method === 'session/delete')).toHaveLength(1);
});

it.each(['preview', 'blocked', 'stale', 'not_found'] as const)('recovery settles authoritative %s without retaining committed authority', async status => {
  const s = server(); await s.attached('A');
  s.handlers.set('session/delete', () => ({ type: 'deletion', result: { status: 'committed_cleanup_pending', session_id: 'A' } }));
  await s.client.deleteSession('A', 'confirmed');
  s.handlers.set('session/recoverDeletion', () => ({ type: 'deletion', result: status === 'preview'
    ? { status, preview: { session_id: 'A', target_revision: 'fresh', owned_node_count: 1, owned_conversation_count: 1, owned_child_count: 0 } }
    : status === 'blocked' ? { status, session_id: 'A', reason: { kind: 'invalid_ownership' } }
    : { status, session_id: 'A' } }));
  expect((await s.client.recoverSessionDeletion('A'))?.status).toBe(status);
  expect(s.client.getSnapshot().views.A?.deletionRecovery).toBeUndefined();
  if (status === 'not_found') expect(s.client.getSnapshot().views.A).toBeUndefined();
  else expect(s.client.getSnapshot().views.A.deleting).toBe(false);
});

it('T12 native configuration notifications reject stale versions independently per Session', async () => {
  const s = server(); await s.attached('A', 'B');
  const desired = { input_revision: 'input', attempt: '9007199254740993' };
  const application = { eligibility: { status: 'unavailable' as const }, scope: 'A', sources: [{ kind: 'user' as const }], version: '9007199254740993', desired, units: { execution_policy: { status: 'applied' as const } } };
  s.socket.deliver({ jsonrpc: '2.0', method: 'configuration/changed', params: { application:applicationReceipt(application) } });
  s.socket.deliver({ jsonrpc: '2.0', method: 'configuration/changed', params: { application: (applicationReceipt(({ ...application, version: '9007199254740992', units: { execution_policy: { status: 'preparing' } } }))) } });
  s.socket.deliver({ jsonrpc: '2.0', method: 'configuration/changed', params: { application: (applicationReceipt(({ ...application, scope: 'B', version: '2' }))) } });
  expect(s.client.getSnapshot().configuration?.A).toEqual(application);
  expect(s.client.getSnapshot().configuration?.B?.version).toBe('2');
  expect(s.requests.filter(({ request }) => ['configuration/sourceWrite', 'configuration/reconcile'].includes(request.method))).toHaveLength(0);
});

it('first-submit authority retirement drops a capacity-queued admission before dispatch', async () => {
  const s = server(); await s.attached('A'); s.held.add('session/summary');
  const reads = Array.from({ length: 6 }, () => s.client.request({ method: 'session/summary', params: { session_id: 'A' } }, 'session_summary'));
  let current = true;
  const admission = s.client.send('A', 'retained', [], 'send', undefined, () => current);
  const rejected = expect(admission).rejects.toThrow('before dispatch');
  expect(s.requests.filter(item => item.request.method === 'inbound/queue')).toEqual([]);
  current = false;
  for (const item of s.requests.filter(item => item.request.method === 'session/summary').slice(-6)) s.reply(item.request);
  await Promise.all([...reads, rejected]);
  expect(s.requests.filter(item => item.request.method === 'inbound/queue')).toEqual([]);
  expect(s.client.getSnapshot().uncertain).toEqual([]);
  expect(s.client.getSnapshot().views.A.inboundRequests).toBe(0);
});


it('ACK observer exceptions cannot strand a mutation or block queued request dispatch', async () => {
  const s = server(); await s.connect();
  s.held.add('thread/start'); s.held.add('session/settings');
  const diagnostic = vi.spyOn(console, 'error').mockImplementation(() => {});
  const facts: string[] = [];
  const created = s.client.request({ method: 'thread/start', params: { settings: { cwd: '/workspace/A' } } }, 'session_transition', result => {
    facts.push(result.session.id);
    throw new Error('broken presentation subscriber');
  });
  const reads = Array.from({ length: 2 }, () => s.client.request({ method: 'session/settings', params: { session_id: 'A' } }, 'settings'));
  expect(s.requests.filter(row => row.request.method === 'session/settings')).toHaveLength(1);
  const mutation = s.requests.find(row => row.request.method === 'thread/start')!.request;
  const result = { thread: threadFor({ id: 'created', active_node: 'node', active_conversation_id: 'conversation', node_count: 1, created_at: '0', updated_at: '0' }), type: 'session_transition' as const, session: { id: 'created', active_node: 'node', active_conversation_id: 'conversation', node_count: 1, created_at: '0', updated_at: '0' }, editor: null, durability_diagnostic: null };
  s.socket.success(mutation, result);
  expect((await created).session.id).toBe(facts[0]);
  expect(facts).toHaveLength(1);
  expect(s.requests.filter(row => row.request.method === 'session/settings')).toHaveLength(2);
  s.socket.success(mutation, result); // Duplicate wire delivery cannot notify or dispatch again.
  expect(facts).toHaveLength(1);
  for (const row of s.requests.filter(row => row.request.method === 'session/settings')) s.reply(row.request);
  await Promise.all(reads);
  expect(s.client.getSnapshot().uncertain).toEqual([]);
  expect(s.requests.filter(row => row.request.method === 'thread/start')).toHaveLength(1);
  expect(diagnostic).toHaveBeenCalledOnce();
  diagnostic.mockRestore();
});

it('explicit catalog scope controls rereads even for a Session absent from local state', async () => {
  const s = server(); await s.attached('A');
  const lists = s.requests.filter(row => row.request.method === 'session/list').length;
  s.invalidateSummary('not-cached', s.socket, false);
  await s.client.request({ method: 'session/settings', params: { session_id: 'A' } }, 'settings');
  expect(s.requests.filter(row => row.request.method === 'session/list')).toHaveLength(lists);
  s.held.add('session/list');
  s.invalidateSummary('not-cached', s.socket, true);
  const read = await s.waitFor('session/list', lists + 1);
  s.reply(read);
  await s.client.request({ method: 'session/settings', params: { session_id: 'A' } }, 'settings');
  expect(s.requests.filter(row => row.request.method === 'session/list')).toHaveLength(lists + 1);
  expect(s.client.getSnapshot().connection).toBe('connected');
});


it('durable preview arrives while attachment is held and cannot overwrite the live snapshot', async () => {
  const s = server(); await s.connect();
  s.held.add('thread/resume'); s.held.add('session/history');
  const work = s.client.attach('A');
  const history = await s.waitFor('session/history', 1), attach = await s.waitFor('thread/resume', 1);
  s.reply(history); await Promise.resolve(); await Promise.resolve();
  await vi.waitFor(() => expect(s.client.getSnapshot().views.A.preview?.conversationId).toBe('conversation-A'));
  expect(s.client.getSnapshot().views.A.target).toBeUndefined();
  s.reply(attach); await work;
  expect(s.client.getSnapshot().views.A.preview).toBeUndefined();
  expect(s.client.getSnapshot().views.A.snapshot).toBeTruthy();
});
it('late history cannot replace an attached conversation or a retired navigation', async () => {
  for (const obsolete of [false, true]) {
    const s = server(); await s.connect(); let current = true;
    s.held.add('session/history');
    await s.client.attach('A', undefined, () => current);
    if (obsolete) current = false;
    s.reply(await s.waitFor('session/history', 1));
    await Promise.resolve(); await Promise.resolve();
    expect(s.client.getSnapshot().views.A.preview).toBeUndefined();
  }
});

it.each(['before attachment', 'after attachment', 'after release'] as const)('a cold history stale_runtime %s cannot fail or replay the attachment', async timing => {
  const s = server(); await s.connect();
  s.held.add('thread/resume'); s.held.add('session/history');
  const requests = vi.spyOn(s.client, 'request');
  const work = s.client.attach('A');
  const history = await s.waitFor('session/history', 1), attach = await s.waitFor('thread/resume', 1);
  const historyCall = requests.mock.calls.findIndex(([operation]) => operation.method === 'session/history');
  expect(historyCall).toBeGreaterThanOrEqual(0);
  // Observe the real request's settlement, rather than waiting a fixed number
  // of microtasks after delivering the native Loading-boundary refusal.
  const rejected = expect(requests.mock.results[historyCall].value).rejects.toMatchObject({
    error: { data: { kind: 'stale_runtime' } },
  });
  const rejectHistory = () => s.socket.deliver({ jsonrpc: '2.0', id: history.id,
    error: { code: -32000, message: 'Runtime is loading', data: { kind: 'stale_runtime' } },
  });
  if (timing === 'before attachment') {
    rejectHistory(); await rejected;
    const waiting = s.client.getSnapshot().views.A;
    expect(waiting).toMatchObject({ attachment: 'attaching', attachmentIntent: 'wanted' });
    expect(waiting.preview).toBeUndefined(); expect(waiting.error).toBeUndefined();
    expect(waiting.target).toBeUndefined();
    expect(s.client.isAttachmentControlCurrent('A', waiting.attachmentObservation)).toBe(false);
  }
  s.reply(attach); await work;
  const live = s.client.getSnapshot().views.A;
  expect(live.snapshot).toBeTruthy();
  expect(s.client.isAttachmentControlCurrent('A', live.attachmentObservation)).toBe(true);
  expect(s.client.target('A')).toEqual(s.target('A'));
  if (timing === 'after release') await s.client.release('A');
  if (timing !== 'before attachment') { rejectHistory(); await rejected; }
  const state = s.client.getSnapshot(), view = state.views.A;
  expect(view.preview).toBeUndefined(); expect(view.error).toBeUndefined();
  expect(state.error).toBeUndefined(); expect(state.uncertain).toEqual([]);
  expect(view.snapshot).toBe(live.snapshot);
  if (timing === 'after release') {
    expect(view).toMatchObject({ attachment: 'detached', attachmentIntent: 'released' });
    expect(view.target).toBeUndefined(); expect(s.claims()).toEqual([]);
    expect(s.client.isAttachmentControlCurrent('A', view.attachmentObservation)).toBe(false);
  } else {
    expect(view).toMatchObject({ attachment: 'attached', attachmentIntent: 'wanted' });
    expect(view.target).toBe(live.target);
    expect(s.client.isAttachmentControlCurrent('A', view.attachmentObservation)).toBe(true);
    expect(deriveSessionProductState(translator('en'), state, view)).toMatchObject({ status: 'idle', severity: 'quiet' });
  }
  expect(s.requests.filter(row => row.request.method === 'session/history')).toHaveLength(1);
  expect(s.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  expect(s.requests.filter(row => row.request.method === 'session/detach')).toHaveLength(timing === 'after release' ? 1 : 0);
  expect(s.requests.filter(row => ['thread/start', 'thread/fork', 'session/switchNode', 'inbound/queue', 'turn/interrupt'].includes(row.request.method))).toEqual([]);
  requests.mockRestore();
});

it('pages durable preview while connecting without starting another attachment', async () => {
  const s = server(); await s.connect(); s.held.add('thread/resume');
  const entry = (cursor: string) => ({ cursor, item: { type: 'message' as const, message: { id: `message-${cursor}`, role: 'user' as const, source: 'human' as const, content: [{ type: 'text' as const, text: cursor }] } } });
  s.handlers.set('session/history', request => ({ type: 'session_history', conversation_id: 'conversation-A', window: { cut: { conversation_id: 'conversation-A', through: '1000', journal: '1000', transcript: '1000', mutation_revision: '0' ,ledger_through:'0',surface_revision:'0',transcript_total:'0',pending_through:'0',pending_total:'0'}, page: request.method === 'session/history' && request.params.at.type === 'latest' ? { entries: [entry('2')], next_cursor: '2' } : { entries: [entry('1')], next_cursor: null } } }));
  const work = s.client.attach('A');
  await vi.waitFor(() => expect(s.client.getSnapshot().views.A.preview).toBeTruthy());
  await s.client.loadEarlierPreview('A');
  expect(s.client.getSnapshot().views.A.preview?.history.page.entries?.map(entry => entry.cursor)).toEqual(['1', '2']);
  expect(s.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  s.reply(await s.waitFor('thread/resume', 1)); await work;
});

it('late cold statistics cannot replace the attached live reading', async () => {
  const s = server(); await s.connect();
  s.held.add('session/statistics'); s.held.add('thread/resume');
  const work = s.client.attach('A');
  const statistics = await s.waitFor('session/statistics', 1);
  s.reply(await s.waitFor('thread/resume', 1)); await work;
  const snapshot = s.client.getSnapshot().views.A.snapshot;
  s.reply(statistics); await Promise.resolve(); await Promise.resolve();
  expect(s.client.getSnapshot().views.A.statisticsPreview).toBeUndefined();
  expect(s.client.getSnapshot().views.A.snapshot).toBe(snapshot);
});

it('native attach acknowledgement after Release and queued Open retains detach identity without restoring observation authority', async () => {
  const s = server(); await s.connect(); s.held.add('thread/resume'); s.held.add('session/detach');
  const first = s.client.attach('A'), request = await s.waitFor('thread/resume', 1);
  const closing = s.client.release('A'), reopening = s.client.attach('A');
  s.reply(request); await first;
  const retained = s.client.getSnapshot().views.A.target;
  expect(() => s.client.target('A')).toThrow('not authoritatively attached');
  expect(s.client.getSnapshot().views.A.attachmentObservation).toBeUndefined();
  expect(s.client.getSnapshot().views.A.attachmentIntent).toBe('wanted');
  const detach = await s.waitFor('session/detach', 1);
  expect(detach).toMatchObject({ params: { target: retained } });
  expect(s.claims()).toEqual([retained]);
  s.reply(detach); await closing; expect(s.claims()).toEqual([]);
  const second = await s.waitFor('thread/resume', 2);
  expect(s.client.getSnapshot().views.A.attachmentObservation).toBeUndefined();
  s.reply(second); await reopening;
  const admission = s.client.getSnapshot().views.A.attachmentObservation;
  expect(admission?.target).not.toEqual(retained);
  expect(s.client.isAttachmentObservationCurrent('A', admission)).toBe(true);
  s.reply(request); // Duplicate old acknowledgement cannot overwrite the new claim.
  expect(s.client.target('A')).toEqual(admission?.target);
  expect(s.claims()).toEqual([admission?.target]); expect(s.maxClaims).toBe(1);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume', 'session/detach', 'thread/resume']);
});


function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

const attachmentRequests = (s: Server) => s.requests.map(({ request }) => request)
  .filter(request => request.method === 'thread/resume' || request.method === 'session/detach');

it('an Open revoked while still queued starts no native attachment', async () => {
  const s = server(); await s.attached('A'); const initial = s.target('A');
  s.held.add('session/detach');
  const refreshed = vi.fn();
  const firstRelease = s.client.release('A'), firstOpen = s.client.attach('A', undefined, undefined, refreshed);
  const secondRelease = s.client.release('A'), secondOpen = s.client.attach('A');
  const detach = await s.waitFor('session/detach', 1);
  s.held.delete('session/detach'); s.reply(detach);
  await Promise.all([firstRelease, firstOpen, secondRelease, secondOpen]);
  expect(refreshed).not.toHaveBeenCalled();
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume', 'session/detach', 'thread/resume']);
  const admission = s.client.getSnapshot().views.A.attachmentObservation;
  expect(admission?.target).not.toEqual(initial);
  expect(s.client.isAttachmentObservationCurrent('A', admission)).toBe(true);
  expect(s.claims()).toEqual([admission?.target]); expect(s.maxClaims).toBe(1);
});

it('Release permanently revokes an Open suspended in Product Host admission', async () => {
  const s = server(); await s.connect();
  const entered = deferred<() => boolean>(), gate = deferred<void>();
  let admissions = 0;
  s.client.setSessionAdmission(async (_id, current) => {
    if (++admissions === 1) { entered.resolve(current); await gate.promise; }
    return { current: () => true, validate: async () => true };
  });
  const old = s.client.attach('A'); const oldCurrent = await entered.promise;
  expect(oldCurrent()).toBe(true);
  const release = s.client.release('A'), latest = s.client.attach('A');
  expect(s.client.getSnapshot().views.A.attachmentIntent).toBe('wanted');
  expect(oldCurrent()).toBe(false);
  gate.resolve(); await Promise.all([old, release, latest]);
  expect(oldCurrent()).toBe(false); expect(admissions).toBe(2);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume']);
  expect(s.claims()).toEqual([s.client.target('A')]); expect(s.maxClaims).toBe(1);
});

it('Release revokes an Open waiting for RPC capacity before final dispatch', async () => {
  const s = server(); await s.connect(); await s.client.attach('A'); await s.client.release('A'); s.requests.length = 0; s.held.add('session/summary');
  const reads = Array.from({ length: 6 }, () => s.client.request({ method: 'session/summary', params: { session_id: 'A' } }, 'session_summary'));
  await s.waitFor('session/summary', 6);
  const entered = deferred<void>();
  const request = s.client.request.bind(s.client);
  vi.spyOn(s.client, 'request').mockImplementation(((...args: Parameters<typeof request>) => {
    const work = request(...args);
    if (args[0].method === 'thread/resume') entered.resolve();
    return work;
  }) as typeof request);
  const old = s.client.attach('A');
  const refused = expect(old).rejects.toThrow('before dispatch');
  await entered.promise; expect(attachmentRequests(s)).toEqual([]);
  const release = s.client.release('A'), latest = s.client.attach('A');
  s.held.delete('session/summary');
  for (const { request } of s.requests.filter(({ request }) => request.method === 'session/summary')) s.reply(request);
  await Promise.all([...reads, refused, release, latest]);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume']);
  expect(s.claims()).toEqual([s.client.target('A')]); expect(s.maxClaims).toBe(1);
  expect(s.client.getSnapshot().uncertain).toEqual([]);
  // Every original RPC slot is reusable after refusal and settlement.
  s.held.add('session/summary');
  const count = s.requests.filter(({ request }) => request.method === 'session/summary').length;
  const reused = Array.from({ length: 6 }, () => s.client.request({ method: 'session/summary', params: { session_id: 'A' } }, 'session_summary'));
  expect(s.requests.filter(({ request }) => request.method === 'session/summary')).toHaveLength(count + 6);
  for (const { request } of s.requests.filter(({ request }) => request.method === 'session/summary').slice(count)) s.reply(request);
  await Promise.all(reused);
});

it('Release revokes an Open during final asynchronous validation', async () => {
  const s = server(); await s.connect();
  const entered = deferred<void>(), gate = deferred<boolean>();
  let admissions = 0;
  s.client.setSessionAdmission(async () => {
    const first = ++admissions === 1;
    return { current: () => true, validate: async () => {
      if (first) { entered.resolve(); return gate.promise; }
      return true;
    } };
  });
  const old = s.client.attach('A'), refused = expect(old).rejects.toThrow('before dispatch');
  await entered.promise;
  const release = s.client.release('A'), latest = s.client.attach('A');
  gate.resolve(true); await Promise.all([refused, release, latest]);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume']);
  expect(s.claims()).toEqual([s.client.target('A')]); expect(s.maxClaims).toBe(1);
});

it.each([true, false])('alternating queued gestures leave only the final Open claim: %s', async finalOpen => {
  const s = server(); await s.attached('A');
  // More than one queue capacity over successive settled batches proves reuse.
  for (let batch = 0; batch < 3; batch++) {
    s.held.add('session/detach');
    const work = [s.client.release('A')];
    for (let i = 0; i < 20; i++) work.push(s.client.attach('A'), s.client.release('A'));
    const wantsOpen = batch < 2 || finalOpen;
    if (wantsOpen) work.push(s.client.attach('A'));
    const detach = await s.waitFor('session/detach', batch + 1);
    s.held.delete('session/detach'); s.reply(detach);
    await Promise.all(work);
    expect(s.claims()).toEqual(wantsOpen ? [s.client.target('A')] : []);
    expect(attachmentRequests(s).filter(request => request.method === 'thread/resume')).toHaveLength(batch + 1 + Number(wantsOpen));
    expect(attachmentRequests(s).filter(request => request.method === 'session/detach')).toHaveLength(batch + 1);
  }
  expect(attachmentRequests(s).map(request => request.method)).toEqual([
    'thread/resume', 'session/detach', 'thread/resume', 'session/detach', 'thread/resume', 'session/detach',
    ...(finalOpen ? ['thread/resume'] : []),
  ]);
  expect(s.maxClaims).toBe(1); expect(s.client.getSnapshot().uncertain).toEqual([]);
});

const expectReleased = (s: Server) => {
  const state = s.client.getSnapshot(), view = state.views.A;
  expect(view).toMatchObject({ attachmentIntent: 'released', attachment: 'detached' });
  expect(view.target).toBeUndefined(); expect(view.attachmentObservation).toBeUndefined(); expect(view.error).toBeUndefined();
  expect(state.uncertain).toEqual([]); expect(s.claims()).toEqual([]);
  expect(deriveSessionProductState(translator('en'), state, view)).toMatchObject({ status: 'reconnect', recovery: { action: 'open' } });
};

it('terminal Release after held Host admission settles proven absence and restores Open recovery', async () => {
  const s = server(); await s.connect();
  const entered = deferred<void>(), gate = deferred<void>();
  s.client.setSessionAdmission(async () => { entered.resolve(); await gate.promise; return { current: () => true, validate: async () => true }; });
  const baseline = s.requests.length;
  const opening = s.client.attach('A'); await entered.promise;
  expect(s.client.getSnapshot().views.A.attachment).toBe('attaching'); expect(attachmentRequests(s)).toEqual([]);
  const closing = s.client.release('A'); gate.resolve(); await Promise.all([opening, closing]);
  expectReleased(s); expect(s.requests.slice(baseline).map(({ request }) => request.method).sort()).toEqual(['session/history', 'session/read', 'session/settings', 'session/statistics', 'session/traceHistory']); // Identity and cold reads are native evidence; no mutation was sent.
});

it('terminal local Release permits a later explicit Open through normal native admission', async () => {
  const s = server(); await s.connect();
  const entered = deferred<void>(), gate = deferred<void>(); let admissions = 0;
  s.client.setSessionAdmission(async () => {
    if (++admissions === 1) { entered.resolve(); await gate.promise; }
    return { current: () => true, validate: async () => true };
  });
  const opening = s.client.attach('A'); await entered.promise;
  const closing = s.client.release('A'); gate.resolve(); await Promise.all([opening, closing]);
  expectReleased(s); expect(attachmentRequests(s)).toEqual([]);
  await s.client.attach('A'); expect(admissions).toBe(2);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume']);
  expect(s.claims()).toEqual([s.client.target('A')]);
  expect(s.client.isAttachmentObservationCurrent('A', s.client.getSnapshot().views.A.attachmentObservation)).toBe(true);
});

it('terminal Release after RPC backpressure settles an unsent Open without publishing an obsolete error', async () => {
  const s = server(); await s.connect(); await s.client.attach('A'); await s.client.release('A'); s.requests.length = 0; s.held.add('session/summary');
  const reads = Array.from({ length: 6 }, () => s.client.request({ method: 'session/summary', params: { session_id: 'A' } }, 'session_summary'));
  await s.waitFor('session/summary', 6);
  const entered = deferred<void>(), request = s.client.request.bind(s.client);
  vi.spyOn(s.client, 'request').mockImplementation(((...args: Parameters<typeof request>) => {
    const work = request(...args); if (args[0].method === 'thread/resume') entered.resolve(); return work;
  }) as typeof request);
  const states: string[] = []; s.client.subscribe(() => { if (s.client.getSnapshot().views.A) states.push(s.client.getSnapshot().views.A.attachment); });
  const opening = s.client.attach('A'), refused = expect(opening).rejects.toBeInstanceOf(RequestNotDispatched);
  await entered.promise; const closing = s.client.release('A');
  for (const { request } of s.requests.filter(({ request }) => request.method === 'session/summary')) s.reply(request);
  await Promise.all([...reads, refused, closing]);
  expectReleased(s); expect(states).not.toContain('error'); expect(attachmentRequests(s)).toEqual([]);
  const count = s.requests.filter(({ request }) => request.method === 'session/summary').length;
  const reused = Array.from({ length: 6 }, () => s.client.request({ method: 'session/summary', params: { session_id: 'A' } }, 'session_summary'));
  expect(s.requests.filter(({ request }) => request.method === 'session/summary')).toHaveLength(count + 6);
  for (const { request } of s.requests.filter(({ request }) => request.method === 'session/summary').slice(count)) s.reply(request);
  await Promise.all(reused); expectReleased(s);
});

it('terminal Release during final validation aborts the reservation and settles without native work', async () => {
  const s = server(); await s.connect();
  const entered = deferred<AbortSignal>(), gate = deferred<boolean>();
  s.client.setSessionAdmission(async () => ({ current: () => true, validate: async signal => { entered.resolve(signal); return gate.promise; } }));
  const baseline = s.requests.length;
  const states: string[] = []; s.client.subscribe(() => { if (s.client.getSnapshot().views.A) states.push(s.client.getSnapshot().views.A.attachment); });
  const opening = s.client.attach('A'), refused = expect(opening).rejects.toBeInstanceOf(RequestNotDispatched);
  const signal = await entered.promise; expect(signal.aborted).toBe(false);
  const closing = s.client.release('A'); gate.resolve(true); await Promise.all([refused, closing]);
  expect(signal.aborted).toBe(true); expectReleased(s); expect(states).not.toContain('error');
  expect(s.requests.slice(baseline).map(({ request }) => request.method).sort()).toEqual(['session/history', 'session/read', 'session/settings', 'session/statistics', 'session/traceHistory']);
  const afterIdentity = s.requests.length;
  s.held.add('session/summary');
  const reads = Array.from({ length: 6 }, () => s.client.request({ method: 'session/summary', params: { session_id: 'A' } }, 'session_summary'));
  expect(s.requests.slice(afterIdentity)).toHaveLength(6);
  for (const { request } of s.requests.slice(afterIdentity)) s.reply(request);
  await Promise.all(reads);
});

it('terminal Release across repeated unsent Opens preserves native snapshot and never strands attaching', async () => {
  const s = server(); await s.attached('A'); await s.client.release('A');
  const retained = s.client.getSnapshot().views.A.snapshot, baseline = s.requests.length;
  for (let i = 0; i < 70; i++) {
    const entered = deferred<void>(), gate = deferred<void>();
    s.client.setSessionAdmission(async () => { entered.resolve(); await gate.promise; return { current: () => true, validate: async () => true }; });
    const opening = s.client.attach('A'); await entered.promise;
    const closing = s.client.release('A'); gate.resolve(); await Promise.all([opening, closing]);
    expectReleased(s); expect(s.client.getSnapshot().views.A.snapshot).toBe(retained);
  }
  expect(s.requests.slice(baseline).filter(({ request }) => ['thread/resume', 'session/detach', 'session/switchNode'].includes(request.method))).toEqual([]); expect(s.loaded.has('A')).toBe(true); expect(s.maxClaims).toBe(1);
});

it('terminal cleanup from an old generation cannot overwrite a new Open after reconnect', async () => {
  const s = server(); await s.connect();
  const entered = deferred<void>(), gate = deferred<void>(); let first = true;
  s.client.setSessionAdmission(async () => {
    if (first) { first = false; entered.resolve(); await gate.promise; }
    return { current: () => true, validate: async () => true };
  });
  const old = s.client.attach('A'); await entered.promise; const closing = s.client.release('A');
  s.socket.close(); await s.connect(); await s.client.attach('A');
  const target = s.client.target('A'), observation = s.client.getSnapshot().views.A.attachmentObservation;
  gate.resolve(); await Promise.all([old, closing]);
  expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'wanted', attachment: 'attached', target, attachmentObservation: observation });
  expect(s.client.isAttachmentObservationCurrent('A', observation)).toBe(true);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume']); expect(s.claims()).toEqual([target]);
});

it('terminal Release waits for a transmitted attach and the exact native detach acknowledgement', async () => {
  const s = server(); await s.connect(); s.held.add('thread/resume'); s.held.add('session/detach');
  const opening = s.client.attach('A'), attach = await s.waitFor('thread/resume', 1);
  let released = false; const closing = s.client.release('A').then(() => { released = true; });
  expect(released).toBe(false); expect(s.client.getSnapshot().views.A.attachment).toBe('attaching');
  expect(s.client.getSnapshot().views.A.target).toBeUndefined();
  const ack = s.commit(attach), target = s.target('A'); expect(s.claims()).toEqual([target]);
  expect(s.client.getSnapshot().views.A.attachment).not.toBe('detached'); s.socket.deliver(ack); await opening;
  const detach = await s.waitFor('session/detach', 1);
  expect(detach).toMatchObject({ params: { target } }); expect(released).toBe(false);
  expect(s.client.getSnapshot().views.A).toMatchObject({ attachment: 'attached', target });
  expect(s.client.getSnapshot().views.A.attachmentObservation).toBeUndefined();
  s.reply(detach); await closing; expectReleased(s);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume', 'session/detach']);
});

it.each([false, true])('terminal native attach rejection preserves only current errors; Release=%s', async release => {
  const s = server(); await s.connect(); s.held.add('thread/resume');
  s.handlers.set('thread/resume', () => { throw new RpcFailure({ code: -32000, message: 'Native attach rejected', data: { kind: 'invalid_state' } }); });
  const opening = s.client.attach('A'), rejected = expect(opening).rejects.toBeInstanceOf(RpcFailure);
  const attach = await s.waitFor('thread/resume', 1);
  const closing = release ? s.client.release('A') : Promise.resolve();
  expect(s.client.getSnapshot().views.A.attachment).toBe('attaching');
  s.reply(attach); await Promise.all([rejected, closing]);
  if (release) expectReleased(s);
  else {
    expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'wanted', attachment: 'error' });
    expect(s.client.getSnapshot().views.A.error).toContain('Native attach rejected');
  }
  expect(s.claims()).toEqual([]); expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume']);
});

it('terminal Release cannot turn a lost transmitted attach outcome into local absence or replay', async () => {
  const s = server(); await s.connect(); s.held.add('thread/resume');
  const opening = s.client.attach('A'), uncertain = expect(opening).rejects.toBeInstanceOf(OutcomeUncertain);
  const attach = await s.waitFor('thread/resume', 1), closing = s.client.release('A');
  s.commit(attach); expect(s.claims()).toHaveLength(1); // Native success, deliberately lost ACK.
  expect(s.client.getSnapshot().views.A.target).toBeUndefined(); expect(s.client.getSnapshot().views.A.attachment).toBe('attaching');
  s.socket.close(); await Promise.all([uncertain, closing]);
  expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'released', attachment: 'stale' });
  expect(s.client.getSnapshot().uncertain).toEqual([expect.objectContaining({ method: 'thread/resume', sessionId: 'A' })]);
  expect(s.claims()).toEqual([]); // The fixture's native connection-close path released its claim.
  await s.connect(); await s.client.release('A');
  expect(s.client.getSnapshot().views.A.attachment).toBe('stale');
  expect(s.client.getSnapshot().uncertain).toHaveLength(1);
  // A new unsent Open proves nothing about the preceding connection's outcome.
  const entered = deferred<void>(), gate = deferred<void>();
  s.client.setSessionAdmission(async () => { entered.resolve(); await gate.promise; return { current: () => true, validate: async () => true }; });
  const next = s.client.attach('A'); await entered.promise;
  const release = s.client.release('A'); gate.resolve(); await Promise.all([next, release]);
  expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'released', attachment: 'stale' });
  expect(s.client.getSnapshot().uncertain).toHaveLength(1); expect(s.claims()).toEqual([]);
  expect(attachmentRequests(s).map(request => request.method)).toEqual(['thread/resume']);
  expect(deriveSessionProductState(translator('en'), s.client.getSnapshot(), s.client.getSnapshot().views.A).status).toBe('uncertain');
});

it.each(['session/detach', 'session/switchNode'] as const)('terminal unsent Open cannot settle an earlier unknown %s', async method => {
  const s = server(); await s.attached('A'); s.held.add(method);
  const changing = method === 'session/detach' ? s.client.release('A') : s.client.switchNode('A', 'next-node');
  const uncertain = expect(changing).rejects.toBeInstanceOf(OutcomeUncertain);
  await s.waitFor(method, 1);
  const closing = method === 'session/switchNode' ? s.client.release('A') : Promise.resolve();
  expect(s.claims()).toHaveLength(1); s.socket.close(); await Promise.all([uncertain, closing]);
  await s.connect();
  const entered = deferred<void>(), gate = deferred<void>();
  s.client.setSessionAdmission(async () => { entered.resolve(); await gate.promise; return { current: () => true, validate: async () => true }; });
  const opening = s.client.attach('A'); await entered.promise;
  const release = s.client.release('A'); gate.resolve(); await Promise.all([opening, release]);
  expect(s.client.getSnapshot().views.A).toMatchObject({ attachmentIntent: 'released', attachment: 'stale' });
  expect(s.client.getSnapshot().views.A.target).toBeUndefined(); expect(s.client.getSnapshot().views.A.error).toBeUndefined();
  expect(s.client.getSnapshot().uncertain).toEqual([expect.objectContaining({ method, sessionId: 'A' })]);
  expect(s.requests.filter(({ request }) => request.method === 'thread/resume')).toHaveLength(1);
  expect(s.requests.filter(({ request }) => request.method === method)).toHaveLength(1);
  expect(s.claims()).toEqual([]);
});

it('MCP diagnostic settlement does not expire the shared RPC transport',async()=>{
  const s=server();await s.connect();s.held.add('mcp/probe');
  vi.useFakeTimers();
  const check=s.client.request({method:'mcp/probe',params:{target:{kind:'user'},id:'exa',expected_revision:'mcp-1'}},'mcp_probe');
  await vi.advanceTimersByTimeAsync(120_000);
  expect(s.client.getSnapshot().connection).toBe('connected');
  const requests=s.requests.filter(row=>row.request.method==='mcp/probe');
  expect(requests).toHaveLength(1);
  s.socket.success(requests[0].request,{type:'mcp_probe',result:{id:'exa',revision:'mcp-1',outcome:'timed_out'}});
  await expect(check).resolves.toMatchObject({result:{outcome:'timed_out'}});
});

it.each(['delivery/read','delivery/locate','server/diagnostics','mcp/probe'] as const)('T13 lost read-only %s response never consumes mutation uncertainty or replays',async method=>{
 const s=server();await s.attached('A');s.held.add(method);
 const target=s.target('A'),locator={type:'by_ledger_position' as const,position:2};
 const pending=method==='delivery/read'?s.client.request({method,params:{target,locator,delivery_index:8}},'session_file_bytes')
  :method==='delivery/locate'?s.client.request({method,params:{target,locator,delivery_index:8}},'session_file_location')
  :method==='server/diagnostics'?s.client.request({method,params:{}},'diagnostics')
  :s.client.request({method,params:{target:{kind:'user'},id:'exa',expected_revision:'mcp-1'}},'mcp_probe');
 const failure=pending.catch((error:unknown)=>error);
 await s.waitFor(method,1);s.socket.close();
 expect(await failure).not.toBeInstanceOf(OutcomeUncertain);expect(s.client.getSnapshot().uncertain).toEqual([]);
 await s.connect();expect(s.requests.filter(row=>row.request.method===method)).toHaveLength(1);expect(s.client.getSnapshot().uncertain).toEqual([]);
});

it('lost input receipts repair by exact native correlation without retransmitting input',async()=>{
  const s=server();await s.attached('A');s.held.add('inbound/queue');
  const sending=s.client.send('A','accepted once'),uncertain=expect(sending).rejects.toBeInstanceOf(OutcomeUncertain);
  const request=await s.waitFor('inbound/queue',1);
  if(request.method!=='inbound/queue')throw Error('Expected explicit queue');
  expect(request.params.inputId).toMatch(/^[a-f0-9-]{36}$/);
  s.commit(request);s.socket.close();await uncertain;
  expect(s.client.getSnapshot().uncertain[0]).toMatchObject({inputId:request.params.inputId,conversationId:request.params.target.conversation_id});
  await s.connect();await s.client.waitForAttachment('A',()=>true);
  await vi.waitFor(()=>expect(s.client.getSnapshot().uncertain).toEqual([]));
  expect(s.requests.filter(row=>row.request.method==='inbound/queue')).toHaveLength(1);
  const lookup=s.requests.find(row=>row.request.method==='inbound/submissionLookup')!.request;
  expect(lookup.params).toMatchObject({inputId:request.params.inputId,target:{conversation_id:request.params.target.conversation_id}});
});

it('sendContent selects inbound/queue before dispatch when no active Turn is present', async () => {
  const s = server(); await s.attached('A');
  await s.update('A', { ...snapshot(), attempt: { attempt_id: 'settled-attempt', turn: 1, phase: { type: 'settled', outcome: { type: 'completed', finish_reason: { type: 'stop' } } } } });
  const acknowledged = vi.fn();
  const result = await s.client.sendContent('A', [{ type: 'text', text: 'after settle' }], 'steer', acknowledged);
  expect(result.type).toBe('inbound_accepted');
  expect(acknowledged).toHaveBeenCalledExactlyOnceWith(result);
  expect(s.requests.filter(row => row.request.method === 'turn/steer')).toEqual([]);
  expect(s.requests.filter(row => row.request.method === 'inbound/queue')).toHaveLength(1);
});

it('sendContent catches exact steer_unavailable refusal and falls back to inbound/queue with same inputId, target, and dispatchCurrent', async () => {
  const s = server(); await s.attached('A');
  await s.update('A', { ...snapshot(), attempt: { attempt_id: 'attempt-A', turn: 1, phase: { type: 'running' } } });
  const expectedTarget = s.client.target('A');
  s.handlers.set('turn/steer', () => { throw new RpcFailure({ code: -32000, message: 'not steerable', data: { kind: 'steer_unavailable' } }); });
  let allowed = true;
  const dispatchCurrent = vi.fn(() => allowed);
  const acknowledged = vi.fn();
  const result = await s.client.sendContent('A', [{ type: 'text', text: 'steer fallback' }], 'steer', acknowledged, dispatchCurrent);
  expect(result.type).toBe('inbound_accepted');
  expect(acknowledged).toHaveBeenCalledExactlyOnceWith(result);
  const steer = s.requests.find(row => row.request.method === 'turn/steer')!.request;
  const queued = s.requests.find(row => row.request.method === 'inbound/queue')!.request;
  if (steer.method !== 'turn/steer' || queued.method !== 'inbound/queue') throw new Error('Expected steer and queue');
  expect(queued.params.inputId).toBe(steer.params.inputId);
  expect(queued.params.target).toEqual(expectedTarget);
  expect(dispatchCurrent.mock.calls.length).toBeGreaterThanOrEqual(2);

  // If dispatchCurrent turns false before queue dispatch, fallback does not send.
  allowed = true;
  s.handlers.set('turn/steer', () => {
    allowed = false;
    throw new RpcFailure({ code: -32000, message: 'not steerable', data: { kind: 'steer_unavailable' } });
  });
  await expect(s.client.sendContent('A', [{ type: 'text', text: 'gated fallback' }], 'steer', undefined, dispatchCurrent)).rejects.toBeInstanceOf(RequestNotDispatched);
  expect(s.requests.filter(row => row.request.method === 'inbound/queue')).toHaveLength(1);
});

it('sendContent never retries uncertain outcomes or non-steer_unavailable refusals', async () => {
  const s = server(); await s.attached('A');
  await s.update('A', { ...snapshot(), attempt: { attempt_id: 'attempt-A', turn: 1, phase: { type: 'running' } } });

  // 1. outcome_unknown RPC failure is never retried.
  s.handlers.set('turn/steer', () => { throw new RpcFailure({ code: -32000, message: 'uncertain', data: { kind: 'outcome_unknown' } }); });
  await expect(s.client.sendContent('A', [{ type: 'text', text: 'uncertain rpc' }], 'steer')).rejects.toBeInstanceOf(RpcFailure);
  expect(s.requests.filter(row => row.request.method === 'inbound/queue')).toEqual([]);
  expect(s.client.getSnapshot().uncertain).toHaveLength(1);

  // 2. Other typed refusals (e.g. invalid_state) are never retried.
  s.handlers.set('turn/steer', () => { throw new RpcFailure({ code: -32000, message: 'invalid state', data: { kind: 'invalid_state' } }); });
  await expect(s.client.sendContent('A', [{ type: 'text', text: 'invalid state' }], 'steer')).rejects.toBeInstanceOf(RpcFailure);
  expect(s.requests.filter(row => row.request.method === 'inbound/queue')).toEqual([]);

  // 3. Socket close before reply (OutcomeUncertain) is never retried.
  s.handlers.delete('turn/steer');
  s.held.add('turn/steer');
  const pending = s.client.sendContent('A', [{ type: 'text', text: 'lost socket' }], 'steer');
  const rejected = expect(pending).rejects.toBeInstanceOf(OutcomeUncertain);
  await s.waitFor('turn/steer', 2);
  s.socket.close();
  await rejected;
  expect(s.requests.filter(row => row.request.method === 'inbound/queue')).toEqual([]);
});
