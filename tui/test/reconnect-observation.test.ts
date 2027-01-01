import assert from 'node:assert/strict';
import {test} from 'node:test';
import {AppServerClient, APP_SERVER_PROTOCOL_VERSION} from '../src/app-server/client.ts';
import {AppServerHost} from '../src/app-server/host.ts';
import {FakeTransport} from './support/app-server-peer.ts';
import {harness, nextRequest, SERVER_CAPABILITIES} from './support/app-server-harness.ts';
import {threadFor} from '../../protocol/app-server/testing.ts';
import {checkpoint, snapshot, sessionView} from './support/fixtures.ts';

async function connection(authority='fixture-app-server-authority') {
 const transport=new FakeTransport();
 const initializing=AppServerClient.initialize({transport});
 const initialize=await nextRequest({transport},'initialize');
 transport.respond(initialize.id,{type:'initialized',authority_id:authority,protocol_version:APP_SERVER_PROTOCOL_VERSION,capabilities:SERVER_CAPABILITIES});
 const client=await initializing;
 return {transport,client,host:new AppServerHost({client,ownership:'external'})};
}

function readDomains(cursor:string,conversation_id:string) {
 return checkpoint(snapshot({conversation_id}),cursor);
}

test('T17 reconnect installs a fresh view before following the same Runtime',async t=>{
 const old=await harness();t.after(()=>old.client.close());
 old.transport.emit(old.target,readDomains('1',old.target.conversation_id));
 assert.equal(old.session.state.cursor,'1');assert.equal(old.session.checkpoint?.cursor,'1');
 old.client.close();
 const current=await connection();t.after(()=>current.client.close());
 const attaching=current.host.attach(old.session.sessionId,old.session.nodeId,old.session);
 const attach=await nextRequest(current,'thread/resume');
 const target={...old.target,attachment_id:'new-attachment'};
 current.transport.respond(attach.id,{type:'attached',target,attachment_kind:'writable',observation_source:'live',configuration_revision:'0'});
 const read=await nextRequest(current,'session/checkpoint');
 assert.equal(current.transport.transportCount('session/subscribe'),0);
 current.transport.respond(read.id,{type:'checkpoint',checkpoint:readDomains('8',target.conversation_id)});
 const subscribe=await nextRequest(current,'session/subscribe');
 assert.equal((subscribe.params as {after_cursor:string}).after_cursor,'8');
 current.transport.respond(subscribe.id,{type:'subscribed',target,registration_id:'new-registration',after_cursor:'8'});
 current.transport.emit(target,readDomains('82',target.conversation_id));
 const configuration=await nextRequest(current,'session/configuration');
 current.transport.respond(configuration.id,{type:'session_configuration',projection:null});
 const session=await attaching;
 assert.equal(session.state.cursor,'82');
 assert.equal(current.transport.transportCount('session/checkpoint'),1);
});

test('T18 changed Runtime incarnation requires a fresh checkpoint before following',async t=>{
 const old=await harness();t.after(()=>old.client.close());old.client.close();
 const current=await connection();t.after(()=>current.client.close());
 const attaching=current.host.attach(old.session.sessionId,old.session.nodeId,old.session);
 const attach=await nextRequest(current,'thread/resume');
 const target={...old.target,attachment_id:'new-incarnation',runtime_incarnation:'2'};
 current.transport.respond(attach.id,{type:'attached',target,attachment_kind:'writable',observation_source:'live',configuration_revision:'0'});
 const read=await nextRequest(current,'session/checkpoint');
 assert.equal(current.transport.transportCount('session/subscribe'),0);
 current.transport.respond(read.id,{type:'checkpoint',checkpoint:checkpoint(snapshot(),'9')});
 const subscribe=await nextRequest(current,'session/subscribe');
 assert.equal((subscribe.params as {after_cursor:string}).after_cursor,'9');
 current.transport.respond(subscribe.id,{type:'subscribed',target,registration_id:'fresh-registration',after_cursor:'9'});
 const configuration=await nextRequest(current,'session/configuration');
 current.transport.respond(configuration.id,{type:'session_configuration',projection:null});
 assert.equal((await attaching).state.cursor,'9');
});

test('T18 a restarted server cannot reuse a prior Applied cursor even when Runtime incarnation numbers coincide',async t=>{
 const old=await harness();t.after(()=>old.client.close());
 old.transport.emit(old.target,readDomains('1',old.target.conversation_id));
 assert.equal(old.session.state.cursor,'1');old.client.close();
 const current=await connection('restarted-server-authority');t.after(()=>current.client.close());
 const attaching=current.host.attach(old.session.sessionId,old.session.nodeId,old.session);
 const attach=await nextRequest(current,'thread/resume');
 const target={...old.target,attachment_id:'new-process-same-counter'};
 current.transport.respond(attach.id,{type:'attached',target,attachment_kind:'writable',observation_source:'live',configuration_revision:'0'});
 const read=await nextRequest(current,'session/checkpoint');
 assert.equal(current.transport.transportCount('session/subscribe'),0);
 current.transport.respond(read.id,{type:'checkpoint',checkpoint:checkpoint(snapshot(),'0')});
 const subscribe=await nextRequest(current,'session/subscribe');
 assert.equal((subscribe.params as {after_cursor:string}).after_cursor,'0');
 current.transport.respond(subscribe.id,{type:'subscribed',target,registration_id:'restarted-registration',after_cursor:'0'});
 const configuration=await nextRequest(current,'session/configuration');
 current.transport.respond(configuration.id,{type:'session_configuration',projection:null});
 assert.equal((await attaching).state.cursor,'0');
 assert.notEqual(current.client.authorityId,old.client.authorityId);
});

for(const proof of ['accepted','rpc-unknown','absent','failed','other-authority','other-conversation'] as const)test(`lost input recovery keeps exact correlation: ${proof}`,async t=>{
 const old=await harness();t.after(()=>old.client.close());
 const submitting=old.session.submitInbound([{type:'text',text:'one exact operation'}]);
 const sent=await nextRequest(old,'inbound/queue');
 const input=(sent.params as {inputId:string}).inputId;
 const record=[...old.client.inputReceipts.records.values()][0]!;
 assert.equal(record.inputId,input);
 const rejected=assert.rejects(submitting,/unknown|lost|closed|EOF/i);
 if(proof==='rpc-unknown') {
   old.transport.respondError(sent.id,{code:-32000,message:'acceptance unknown',data:{kind:'outcome_unknown'}});
   const lookup=await nextRequest(old,'inbound/submissionLookup');
   assert.equal((lookup.params as {inputId:string}).inputId,input);
   old.transport.respond(lookup.id,{type:'inbound_submission',acceptance:null});
 }
 else old.client.close();
 await rejected;old.client.close();
 const current=await connection(proof==='other-authority'?'different-authority':undefined);t.after(()=>current.client.close());
 const repairing=current.host.inheritInputUncertainty(old.host);
 const {session_id,node_id,conversation_id}=old.session.target;
 const target={session_id,node_id,conversation_id};
 if(proof==='other-authority') {
   await repairing;assert.equal(current.transport.transportCount('inbound/submissionLookup'),0);
 } else {
   const lookup=await nextRequest(current,'inbound/submissionLookup');
   assert.deepEqual(lookup.params,{target,inputId:input});
   if(proof==='failed')current.transport.respondError(lookup.id,{code:-32000,message:'read unavailable'});
   else current.transport.respond(lookup.id,{type:'inbound_submission',acceptance:(proof==='accepted'||proof==='rpc-unknown')?{message_id:'durable-original',inbound_sequence:'17'}:null});
   await repairing;
 }
 assert.equal(record.acceptance?.message_id,(proof==='accepted'||proof==='rpc-unknown')?'durable-original':undefined);
 assert.equal(current.client.inputReceipts.records.size,(proof==='accepted'||proof==='rpc-unknown')?0:1);
 assert.equal(current.transport.transportCount('inbound/queue'),0);
 assert.equal(current.transport.transportCount('turn/steer'),0);
});

test('a tool provider reconnects independently and stops at a new authority or runtime', async t => {
 const old = await harness();
 t.after(() => old.client.close());
 const enable = old.client.provideHostTools(old.target, true);
 const first = await nextRequest(old, 'thread/tools/provide');
 assert.deepEqual(first.params, { threadId: old.target.conversation_id, runtimeIncarnation: old.target.runtime_incarnation, enabled: true });
 old.transport.respond(first.id, { type: 'thread_tools_provided' });
 await enable;
 old.client.close();
 const restarted = await connection('different-process');
 t.after(() => restarted.client.close());
 await restarted.client.restoreProviders(old.client);
 assert.equal(restarted.transport.transportCount('thread/tools/provide'), 0);
 const same = await connection();
 t.after(() => same.client.close());
 const restoring = same.client.restoreProviders(old.client);
 const restored = await nextRequest(same, 'thread/tools/provide');
 assert.deepEqual(restored.params, first.params);
 same.transport.respondError(restored.id, { code: -32000, message: 'retired', data: { kind: 'stale_attachment' } });
 await restoring;
 assert.equal(same.transport.transportCount('thread/resume'), 0);
 same.client.close();
 const next = await connection();
 t.after(() => next.client.close());
 await next.client.restoreProviders(same.client);
 assert.equal(next.transport.transportCount('thread/tools/provide'), 0);
});

for (const result of ['committed', 'missing', 'other-authority'] as const) {
  test('lost fork response resolves only on its original authority, ' + result, async t => {
    const prior = await harness();
    const pending = prior.host.forkSession(prior.session.sessionId, '1',
      {type: 'by_message_id', message_id: 'original'}, prior.session.nodeId);
    const sent = await nextRequest(prior, 'thread/fork');
    const {session_id, correlation} = sent.params as {session_id: string, correlation: string};
    const lost = assert.rejects(pending);
    prior.client.close();
    await lost;
    const next = await connection(result === 'other-authority' ? 'different' : undefined);
    t.after(() => next.client.close());
    const resumed = next.host.inheritForkUncertainty(prior.host);
    const child = sessionView({id: 'ses_5d906140-8048-712d-8539-25aed45333a1'});
    if (result !== 'other-authority') {
      const read = await nextRequest(next, 'session/forkReceipt');
      assert.deepEqual(read.params, {session_id, correlation});
      next.transport.respond(read.id, result === 'missing' ? {type: 'fork_receipt_missing'}
        : {type: 'session_transition', thread: threadFor(child), session: child});
    }
    assert.deepEqual(await resumed, result === 'committed' ? [child.id] : []);
    assert.equal(next.transport.transportCount('session/forkReceipt'), result === 'other-authority' ? 0 : 1);
    assert.equal(next.transport.transportCount('thread/fork'), 0);
    assert.equal(next.transport.transportCount('thread/resume'), 0);
    assert.equal(next.transport.transportCount('inbound/queue'), 0);
  });
}
