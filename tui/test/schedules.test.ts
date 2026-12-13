import assert from 'node:assert/strict';
import { it } from 'node:test';
import { scheduleMutation } from '../src/commands/schedules.ts';
import { harness, nextRequest } from './support/app-server-harness.ts';
import { paramsOf } from './support/app-server-peer.ts';

const node = 'node_00000000-0000-7000-8000-000000000001';
const schedule = {
  id: 'schedule-1', revision: '9007199254740994', title: 'Native reminder', kind: 'rrule',
  rrule: 'DTSTART:20300101T090000Z\nRRULE:FREQ=DAILY', timezone: 'UTC', status: 'active',
  target: { kind: 'new' }, workflow_id: 'report', workflow_arguments: null, pinned_workflow_version: 'v7',
  scheduledAt: '2030-01-01T09:00:00Z', scheduledAtLocal: '2030-01-01 09:00:00', updatedAt: '2026-10-24T10:00:00Z',
} as const;

it('browses the ProductRoot without a Session, retaining the native offset, pin and revision', async () => {
  const h = await harness();
  h.dispatcher.setSession(undefined);
  const result = h.dispatcher.submit('/schedules list 9007199254740993');
  const request = await nextRequest(h, 'schedule/catalog');
  assert.deepEqual(paramsOf(request, 'schedule/catalog'), { after: { offset: '9007199254740993' }, limit: 20 });
  h.transport.respond(request.id, { type: 'schedule_catalog', page: { entries: [schedule], next: { offset: '9007199254740995' } } });
  const outcome = await result;
  assert.equal(outcome.kind, 'inspect');
  assert.match(outcome.body, /new Session per occurrence/);
  assert.ok(outcome.body.includes('Workflow report · v7'));
  assert.ok(outcome.body.includes('/schedules pause schedule-1 9007199254740994'));
  assert.ok(outcome.body.includes('/schedules list 9007199254740995'));
  assert.equal((await h.dispatcher.submit('/schedules delete schedule-1 2')).kind, 'transient');
  assert.equal(h.transport.log.count('schedule/command'), 0);
});

it('submits each target with an independent command ID and the exact invoking Session node', async () => {
  const h = await harness(undefined, undefined, undefined, node);
  const ids = new Set<string>();
  for (const target of ['this_session', 'new_once', 'new'] as const) {
    const fields = { title: 'Weekly review', rrule: schedule.rrule, target, prompt: 'Review changes' };
    const pending = h.dispatcher.submit(`/schedules create ${JSON.stringify(fields)}`);
    const request = await nextRequest(h, 'schedule/command');
    const params = paramsOf(request, 'schedule/command');
    assert.equal(params.session_id, h.session.sessionId);
    assert.equal(params.node_id, node);
    assert.deepEqual(params.command.mutation, { type: 'create', ...fields });
    assert.ok(params.command.command_id && !ids.has(params.command.command_id));
    ids.add(params.command.command_id);
    const binding = target === 'new' ? { kind: target } : { kind: target === 'this_session' ? 'session' as const : 'new_once' as const, sessionId: h.session.sessionId };
    const receipt = { ...schedule, target: binding };
    h.transport.respond(request.id, { type: 'schedule_command', result: { status: 'applied', receipt } });
    assert.equal((await pending).kind, 'inspect');
  }
});

it('preserves explicit null Workflow arguments and reports a stale revision without replay', async () => {
  const h = await harness(undefined, undefined, undefined, node);
  const result = h.dispatcher.submit('/schedules edit schedule-1 9007199254740993 {"workflow_arguments":null}');
  const request = await nextRequest(h, 'schedule/command');
  assert.deepEqual(paramsOf(request, 'schedule/command').command.mutation, {
    type: 'edit', action: 'update', revision: '9007199254740993', id: schedule.id, workflow_arguments: null,
  });
  h.transport.respond(request.id, { type: 'schedule_command', result: { status: 'conflict', current: schedule } });
  const outcome = await result;
  assert.equal(outcome.kind, 'inspect');
  assert.match(outcome.body, /Nothing changed[\s\S]*9007199254740994/);
  assert.equal(h.transport.log.count('schedule/command'), 1);
});

it('distinguishes pause, resume and deletion, and rejects malformed edits before admission', () => {
  for (const [command, active] of [['pause', false], ['resume', true]] as const) {
    assert.deepEqual(scheduleMutation(`${command} report 7`), { type: 'edit', action: 'update', id: 'report', revision: '7', active });
  }
  assert.deepEqual(scheduleMutation('delete report 7'), { type: 'edit', action: 'delete', id: 'report', revision: '7' });
  for (const input of ['delete report 0', 'resume report 18446744073709551616', 'edit report 7 {}',
    'edit report 7 {"prompt":"run","workflow_id":"report"}', 'edit report 7 {"workflow_arguments":9007199254740993}']) {
    assert.throws(() => scheduleMutation(input));
  }
});

it('discards a schedule page when its displayed Session is replaced', async () => {
  const h = await harness();
  const result = h.dispatcher.submit('/schedules');
  const request = await nextRequest(h, 'schedule/catalog');
  h.dispatcher.setSession(undefined);
  h.transport.respond(request.id, { type: 'schedule_catalog', page: { entries: [], next: null } });
  assert.deepEqual(await result, { kind: 'none' });
});

it('reads exact scheduled recovery with a lossless effect cursor and no activation',async()=>{
  const h=await harness(),startId='swf_'+'a'.repeat(64);
  const result=h.dispatcher.submit(`/workflow-recovery ${startId} ${node} 9007199254740993`);
  const request=await nextRequest(h,'workflow/scheduled/getRecovery');
  assert.deepEqual(paramsOf(request,'workflow/scheduled/getRecovery'),{session_id:h.session.sessionId,node_id:node,start_id:startId,after_effect_ordinal:'9007199254740993',limit:20});
  const run={conversation_id:h.target.conversation_id,origin:{type:'scheduled' as const,start_id:startId},invocation:'1'},time='2026-10-24T10:00:00Z';
  h.transport.respond(request.id,{type:'scheduled_workflow_recovery',recovery:{start:{id:startId,run_id:run,trigger_id:{schedule_id:schedule.id,admission_revision:'1',occurrence_utc:time},binding:{session_id:h.session.sessionId,node_id:node,conversation_id:h.target.conversation_id},accepted_at:time,state:{type:'claimed',owner:'native-owner',claimed_at:time,effects_started:true},native_quiescence_proven:false,recovery_blocked:'native physical proof unavailable'},effects:[],capacity_blocked:true,deletion_blocked:true,next_effect_ordinal:'9007199254740994'}});
  const output=JSON.stringify(await result);assert.match(output,/native physical proof unavailable/);assert.match(output,/9007199254740994/);
});
