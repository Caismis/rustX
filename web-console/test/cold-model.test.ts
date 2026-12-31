import { afterEach, beforeEach, expect, it } from 'vitest';
import { Server, domainReceipt } from './fixture';
import { cfg3Effective } from './cfg3-data';
import { RpcFailure } from '../src/client/errors';
let server: Server;
beforeEach(async () => {
  server = new Server(); await server.connect();
  for (const id of ['A', 'B']) server.snapshots.get(id)!.model = cfg3Effective().effective_model;
  server.handlers.set('session/setModel', request => {
    if (request.method !== 'session/setModel') throw Error('Wrong method');
    const snapshot = server.snapshots.get(request.params.target.session_id)!;
    snapshot.model = { ...snapshot.model!, configured: request.params.config, effective: { ...snapshot.model!.effective!, model: request.params.config.model, profile: request.params.config.profile } };
    return {type:'model_set',settings_revision:'1'};
  });
  server.held.add('thread/resume');
});
afterEach(() => server.client.disconnect());

it('coalesces model and reasoning choices, and holds send until native acknowledgement and reread', async () => {
  const attach = server.client.attach('A'); const opening = await server.waitFor('thread/resume', 1);
  const first = server.client.prepareAgentModel('A', { model: 'first', profile: 'low' });
  const last = server.client.prepareAgentModel('A', { model: 'last', profile: 'high' });
  expect(last).toBe(first);
  server.held.add('session/setModel');
  const send = server.client.send('A', 'after selection');
  server.reply(opening); await attach;
  const mutation = await server.waitFor('session/setModel', 1);
  expect(mutation.params).toMatchObject({ config: { model: 'last', profile: 'high' } });
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
  server.reply(mutation); await first; await send;
  expect(server.client.getSnapshot().views.A.snapshot?.model?.configured).toEqual({ model: 'last', profile: 'high' });
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(1);
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(1);
});

it('confirms a deferred model body after attachment before sending with the selected model', async () => {
 const apply = server.handlers.get('session/setModel')!;
 let full = cfg3Effective().effective_model;
 server.handlers.set('session/setModel', request => {
   const result = apply(request), snapshot = server.snapshots.get('A')!;
   full = structuredClone(snapshot.model!);
   snapshot.model = undefined; snapshot.model_status = { available: true, body_deferred: true, binding_revision: '2' };
   return result;
 });
 server.handlers.set('session/model', () => domainReceipt('model', [full])); server.held.add('session/model');
 const attach = server.client.attach('A'), opening = await server.waitFor('thread/resume', 1);
 const chosen = server.client.prepareAgentModel('A', { model: 'chosen', profile: 'high' });
 const send = server.client.send('A', 'after the deferred confirmation');
 server.reply(opening); await attach;
 const read = await server.waitFor('session/model', 1);
 expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
 server.reply(read); await chosen; await send;
 expect(server.client.getSnapshot().views.A.modelIntent).toBeUndefined();
 expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(1);
 expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(1);
});

it('ordinary queued and attached selections preserve explicit auxiliary intent without recovery authorization', async () => {
  const attach = server.client.attach('A');
  const opening = await server.waitFor('thread/resume', 1);
  const config = { model: 'replacement', auxiliary: { mode: 'explicit' as const, model: 'old-summary' } };
  const chosen = server.client.prepareAgentModel('A', config);
  server.reply(opening);
  await attach;
  const picker = await server.waitFor('session/setModel', 1);
  expect(picker.params).toMatchObject({ config });
  expect(picker.params).not.toHaveProperty('recover_unavailable_auxiliary');
  await chosen;

  await server.client.setAgentModel('A', config);
  const strict = await server.waitFor('session/setModel', 2);
  expect(strict.params).not.toHaveProperty('recover_unavailable_auxiliary');
});

it('a rejected selection preserves failure and never sends with the old model', async () => {
  const attach = server.client.attach('A'); const opening = await server.waitFor('thread/resume', 1);
  server.handlers.set('session/setModel', () => { throw new RpcFailure({ code: -32000, message: 'Model removed' }); });
  const chosen = server.client.prepareAgentModel('A', { model: 'removed' });
  const rejected = expect(chosen).rejects.toThrow('Model removed');
  const send = expect(server.client.send('A', 'must not use old model')).rejects.toThrow('Model removed');
  server.reply(opening); await attach; await rejected; await send;
  expect(server.client.getSnapshot().views.A.modelIntent?.phase).toBe('failed');
  await expect(server.client.send('A', 'still blocked')).rejects.toThrow('Model removed');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
});

async function rejectRestoredModel() {
  const attach = server.client.attach('A'), opening = await server.waitFor('thread/resume', 1);
  server.handlers.set('session/setModel', () => { throw new RpcFailure({ code: -32000, message: 'Unavailable' }); });
  const config = { model: 'restored', profile: 'high' };
  const choice = expect(server.client.prepareAgentModel('A', config)).rejects.toThrow('Unavailable');
  server.reply(opening); await attach; await choice;
  return config;
}

it.each([false, true])('a confirmed model and profile restore send after rejection with prior reread %s', async reread => {
  const config = await rejectRestoredModel();
  if (reread) await server.client.repairAgentModel('A');
  const snapshot = server.snapshots.get('A')!;
  const publish = async (profile: string, available: boolean, revision: string) => {
    snapshot.model = { ...snapshot.model!, configured: { model: config.model, profile },
      effective: { ...snapshot.model!.effective!, model: config.model, profile },
      unavailable: available ? undefined : 'Unavailable' };
    snapshot.model_status = { available, binding_revision: revision, body_deferred: false };
    await server.client.refresh('A');
  };
  await publish('low', true, '2');
  await expect(server.client.send('A', 'wrong profile')).rejects.toThrow('Unavailable');
  await publish('high', false, '3');
  expect(server.client.getSnapshot().views.A.modelIntent?.phase).toBe('failed');
  await publish('high', true, '4');
  expect(server.client.getSnapshot().views.A.modelIntent).toBeUndefined();
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
  await server.client.send('A', 'continue');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(1);
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(1);
});

it('a superseded checkpoint cannot release a send with the wrong model', async () => {
  const config = await rejectRestoredModel();
  await server.client.repairAgentModel('A');
  const snapshot = server.snapshots.get('A')!, old = snapshot.model!;
  snapshot.model = { ...old, configured: config, effective: { ...old.effective!, ...config } };
  snapshot.model_status = { available: true, binding_revision: '2', body_deferred: false };
  const unsubscribe = server.client.subscribe(() => {
    const view = server.client.getSnapshot().views.A;
    if (view.observationState !== 'following' || view.snapshot?.model_status?.binding_revision !== '2') return;
    unsubscribe();
    snapshot.model = old;
    snapshot.model_status = { available: true, binding_revision: '3', body_deferred: false };
    void server.client.refresh('A');
  });
  await server.client.refresh('A');
  const view = server.client.getSnapshot().views.A;
  expect(view.snapshot?.model_status?.binding_revision).toBe('3');
  expect(view.observationState).toBe('following');
  await expect(server.client.send('A', 'wrong model')).rejects.toThrow('Unavailable');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
});

it('a refresh requested as resynchronization starts shares the pending checkpoint read', async () => {
  const config = await rejectRestoredModel();
  await server.client.repairAgentModel('A');
  const snapshot = server.snapshots.get('A')!, old = snapshot.model!;
  snapshot.model = { ...old, configured: config, effective: { ...old.effective!, ...config } };
  snapshot.model_status = { available: true, binding_revision: '2', body_deferred: false };
  const checkpoints = () => server.requests.filter(row => row.request.method === 'session/checkpoint').length;
  const before = checkpoints();
  server.held.add('session/checkpoint');
  let another: Promise<void> | undefined;
  const unsubscribe = server.client.subscribe(() => {
    if (server.client.getSnapshot().views.A.attachment !== 'resynchronizing') return;
    unsubscribe();
    another = server.client.refresh('A');
  });
  const first = server.client.refresh('A');
  const checkpoint = await server.waitFor('session/checkpoint', before + 1);
  expect(checkpoints()).toBe(before + 1);
  server.reply(checkpoint);
  snapshot.model = old;
  snapshot.model_status = { available: true, binding_revision: '3', body_deferred: false };
  server.reply(await server.waitFor('session/checkpoint', before + 2));
  await Promise.all([first, another]);
  expect(server.client.getSnapshot().views.A.observationState).toBe('following');
  await expect(server.client.send('A', 'wrong model')).rejects.toThrow('Unavailable');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
});

it('confirmation of an earlier rejected choice cannot release a later rejected replacement', async () => {
  const old = await rejectRestoredModel();
  await server.client.repairAgentModel('A');
  server.handlers.set('session/setModel', () => { throw new RpcFailure({ code: -32000, message: 'Profile archived' }); });
  await expect(server.client.setAgentModel('A', { model: 'different', profile: 'high' })).rejects.toThrow('Profile archived');
  const snapshot = server.snapshots.get('A')!;
  snapshot.model = { ...snapshot.model!, configured: old, effective: { ...snapshot.model!.effective!, ...old } };
  snapshot.model_status = { available: true, binding_revision: '2', body_deferred: false };
  await server.client.refresh('A');
  await expect(server.client.send('A', 'wrong model')).rejects.toThrow('Profile archived');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
});

it('connection loss retires the choice and never replays it after reconnect', async () => {
  const attach = server.client.attach('A').catch(() => {}); await server.waitFor('thread/resume', 1);
  const chosen = server.client.prepareAgentModel('A', { model: 'old-connection' });
  const rejected = expect(chosen).rejects.toThrow();
  server.socket.close(); await attach; await rejected;
  expect(server.client.getSnapshot().views.A.modelIntent).toBeUndefined();
  server.held.delete('thread/resume');
  await server.connect();
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(0);
});

it('other conversation attachment cannot redirect a pending choice', async () => {
  const a = server.client.attach('A'); const openingA = await server.waitFor('thread/resume', 1);
  const chosen = server.client.prepareAgentModel('A', { model: 'only-A' });
  const b = server.client.attach('B'); const openingB = await server.waitFor('thread/resume', 2);
  server.reply(openingB); await b;
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(0);
  server.reply(openingA); await a; await chosen;
  const request = await server.waitFor('session/setModel', 1);
  expect(request.params).toMatchObject({ target: { session_id: 'A' } });
  expect(server.client.getSnapshot().views.B.snapshot?.model?.configured.model).not.toBe('only-A');
});

it('initialization failure retires the pending send without applying any model', async () => {
  server.handlers.set('thread/resume', () => { throw new RpcFailure({ code: -32000, message: 'Initialization failed' }); });
  const attach = expect(server.client.attach('A')).rejects.toThrow();
  const opening = await server.waitFor('thread/resume', 1);
  const choice = expect(server.client.prepareAgentModel('A', { model: 'chosen' })).rejects.toThrow();
  const send = expect(server.client.send('A', 'hello')).rejects.toThrow();
  server.reply(opening); await attach; await choice; await send;
  expect(server.requests.filter(row => ['session/setModel', 'turn/start'].includes(row.request.method))).toHaveLength(0);
});

it('closing before initialization finishes retires the pending model choice', async () => {
  const attach = server.client.attach('A').catch(() => {});
  const opening = await server.waitFor('thread/resume', 1);
  const choice = expect(server.client.prepareAgentModel('A', { model: 'retired' })).rejects.toThrow();
  const release = server.client.release('A');
  server.reply(opening); await attach; await release; await choice;
  expect(server.client.getSnapshot().views.A.modelIntent).toBeUndefined();
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(0);
});

it('a failed confirmation can recover through reread without replaying the mutation', async () => {
  const attach = server.client.attach('A'); const opening = await server.waitFor('thread/resume', 1);
  const apply = server.handlers.get('session/setModel')!;
  server.handlers.set('session/setModel', request => {
    const result = apply(request);
    server.handlers.set('session/checkpoint', () => { throw new RpcFailure({ code: -32000, message: 'Read failed' }); });
    return result;
  });
  const choice = expect(server.client.prepareAgentModel('A', { model: 'chosen' })).rejects.toThrow();
  server.reply(opening); await attach; await choice;
  server.handlers.delete('session/checkpoint');
  await server.client.refresh('A');
  await server.client.repairAgentModel('A');
  expect(server.client.getSnapshot().views.A.modelIntent).toBeUndefined();
  await server.client.send('A', 'after confirmation');
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(1);
});

it('a rejected cold choice allows an explicit replacement after rereading', async () => {
  const apply = server.handlers.get('session/setModel')!;
  server.handlers.set('session/setModel', () => { throw new RpcFailure({ code: -32000, message: 'Removed' }); });
  const attach = server.client.attach('A'); const opening = await server.waitFor('thread/resume', 1);
  const choice = expect(server.client.prepareAgentModel('A', { model: 'removed' })).rejects.toThrow();
  server.reply(opening); await attach; await choice;
  await server.client.repairAgentModel('A');
  server.handlers.set('session/setModel', apply);
  await server.client.setAgentModel('A', { model: 'replacement' });
  await server.client.repairAgentModel('A');
  await server.client.send('A', 'retry');
  expect(server.client.getSnapshot().views.A.modelIntent).toBeUndefined();
  expect(server.client.getSnapshot().views.A.snapshot?.model?.configured.model).toBe('replacement');
});
