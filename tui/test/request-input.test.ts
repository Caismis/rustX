import assert from 'node:assert/strict';
import { it } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import type { CheckpointPageItem, TraceRecord, TraceRequestMessage, TraceRequestSummary } from '../../protocol/app-server/v107.ts';
import { requestSelections } from '../src/app-server/request-input.ts';
import { inputBoundaries, boundarySeats } from '../src/presentation/input-boundaries.ts';
import { RequestInputView } from '../src/ui/components/request-input.ts';
import { plainText } from '../src/ui/theme.ts';
import { harness, nextRequest } from './support/app-server-harness.ts';
import { paramsOf } from './support/app-server-peer.ts';
import { assistantMessage, checkpoint, snapshot, userMessage } from './support/fixtures.ts';
import { stateOf } from './support/render.ts';

const initial: TraceRequestSummary = {
  request_id: 'req-1', retry_number: 0, system_prompt: { state: 'initial' }, predecessor: { availability: 'not_applicable' },
  input_relation: { action: 'independent', reason: 'first' }, tool_catalog: 'initial', context_additions: [],
  context_truncated: false, context_total: '0', context_domain: 'context',
};
function record(id: number, kind: TraceRecord['kind'], request?: TraceRequestSummary): TraceRecord {
  return { id: `trace:${id}`, position: String(id), kind, request, location: { attempt_id: 'attempt-one', step_id: '1' },
    state: 'completed', timing: { started_at: '2026-12-11T09:00:00Z' }, calls: [], fields: [], collections: [], attachments: [], has_detail: true, truncated: false };
}
function item(identity: string, ordinal: number, value: unknown): CheckpointPageItem {
  return { offset: String(ordinal), identity, value, content: [], deferred: false };
}
const cut = checkpoint(snapshot(), '12').read_cut;

it('seats adoption at the owning request and leaves readiness and unconfirmed relations quiet', () => {
  const rows = [record(1, 'compaction'), { ...record(2, 'user'), message_id: 'u' }, record(3, 'request', initial),
    record(4, 'request', { ...initial, input_relation: { action: 'independent', reason: 'unconfirmed' } }),
    record(5, 'request', { ...initial, compaction_adoption: { checkpoint_id: 'actual', summary_ordinal: 0 }, assistant_message_id: 'a' }),
    { ...record(6, 'assistant'), message_id: 'a' }];
  const boundaries = inputBoundaries(rows);
  assert.equal(boundaries.length, 1);
  assert.equal(boundaries[0]?.id, 'trace:5');
  assert.equal(boundaries[0]?.owner, 'attempt-one');
  const { transcript } = stateOf({ messages: [userMessage('u', 'old'), assistantMessage('a', 'reply')] });
  assert.equal(boundarySeats(transcript, boundaries).get(1)?.[0]?.label, 'Using compacted context');
  assert.deepEqual(inputBoundaries(rows.slice(0, 4)), []);
});

it('opens the exact boundary cut without choosing a newer same-second request or fetching the picker', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const adoption = { checkpoint_id: 'cp', summary_ordinal: 0 };
  const records = [record(7, 'request', { ...initial, compaction_adoption: adoption }),
    record(8, 'request', { ...initial, request_id: 'newer' })];
  const page = { records, read_cut: { ...cut, revision: '14', through: '14' }, record_cuts: { 'trace:7': cut } };
  const [boundary] = inputBoundaries(records, requestSelections(page));
  assert.equal(boundary?.selection?.request.request_id, 'req-1');
  const outcome = await h.dispatcher.submit(`/context input ${boundary!.id}`);
  assert.deepEqual(outcome, { kind: 'request_input', history: false, traceId: 'trace:7' });
  assert.ok(outcome.kind === 'request_input' && outcome.traceId);
  const view = new RequestInputView(h.session, () => {}, () => view.retire());
  view.setBodyHeight(15);
  const screen = () => view.render(100).map(plainText).join('\n');
  view.openBoundary(outcome.traceId, boundary!.selection);
  const read = await nextRequest(h, 'conversation/checkpointPage');
  const params = paramsOf(read, 'conversation/checkpointPage');
  assert.equal(params.domain, 'trace.records.7.detail.request.messages');
  assert.deepEqual(params.cut, cut);
  assert.equal(h.transport.log.count('session/trace'), 0);
  const contents = ['private summary', 'previous tool', 'fresh input'];
  h.transport.respond(read.id, { type: 'checkpoint_page', page: { domain: params.domain, read_cut: cut, cursor: cut.revision, total: '3', items:
    contents.map((text, ordinal) => item('messages.' + ordinal, ordinal, {
      role: ordinal === 1 ? 'tool' : 'user', provenance: { type: 'request_only' }, compaction_summary: ordinal === 0,
      ...(ordinal === 0 ? { retained_count: 1 } : {}),
      request_occurrence: { request_id: 'req-1', item_index: ordinal },
      blocks: [{ type: 'text', text: { text, truncated: false } }], truncated: false,
    })),
  } });
  await setImmediate();
  assert.match(screen(), /Context · After compaction · Enter to expand.*Retained history · 1.*User · fresh input/s);
  assert.doesNotMatch(screen(), /private summary|previous tool/);
  view.handleInput('h');
  h.transport.respond((await nextRequest(h, 'session/trace')).id, { type: 'trace', refreshed: 0, page });
  await setImmediate();
  assert.equal(view.popupTitle(), 'Choose request');
  assert.equal(h.transport.log.count('conversation/checkpointPage'), 1);
});

it('shows omitted hook context and cost on the selected request without reloading the handler', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const view = new RequestInputView(h.session, () => {}, () => view.retire());
  const screen = () => view.render(100).map(plainText).join('\n');
  view.setBodyHeight(15);
  view.openBoundary('trace:7', requestSelections({ records: [record(7, 'request', initial)] }, cut)[0]);
  const messages = await nextRequest(h, 'conversation/checkpointPage');
  h.transport.respond(messages.id, { type: 'checkpoint_page', page: { domain: paramsOf(messages, 'conversation/checkpointPage').domain, read_cut: cut, cursor: cut.revision, total: '0', items: [] } });
  await setImmediate();
  assert.match(screen(), /Hook context/);
  view.handleInput('\x1b[B'); view.handleInput('\x1b[B'); view.handleInput('\r');
  const hooks = await nextRequest(h, 'conversation/checkpointPage', 1);
  const params = paramsOf(hooks, 'conversation/checkpointPage');
  assert.equal(params.domain, 'trace.records.7.detail.request.hook_context');
  assert.deepEqual(params.cut, cut);
  const value = { run_id: 'lookup-7', rendered_bytes: 4000, tokens: '2501', reason: 'contribution_limit' };
  h.transport.respond(hooks.id, { type: 'checkpoint_page', page: { domain: params.domain, read_cut: cut, cursor: cut.revision, total: '1', items: [item('hook_context.0', 0, value)] } });
  await setImmediate();
  assert.match(screen(), /contribution_limit · lookup-7/);
  view.handleInput('\r');
  assert.match(screen(), /4000.*2501/s);
  assert.equal(h.transport.log.count('conversation/checkpointValueRead'), 0);
});

it('rejects stale or unbound boundary links without substituting the latest request', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const view = new RequestInputView(h.session, () => {}, () => view.retire());
  const [choice] = requestSelections({ records: [record(7, 'request', initial)] }, cut);
  assert.equal(choice?.cut, cut);
  for (const source of [undefined, choice]) {
    view.openBoundary('trace:8', source);
    assert.match(view.render(80).map(plainText).join('\n'), /Request source unavailable/);
  }
  assert.equal(h.transport.log.count('session/trace'), 0);
  assert.equal(h.transport.log.count('conversation/checkpointPage'), 0);
});

it('selects same-second requests by Trace identity across pages without requests', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const view = new RequestInputView(h.session, () => {}, () => view.retire());
  const screen = () => view.render(100).map(plainText).join('\n');
  const answer = async (index: number, records: TraceRecord[], next_cursor?: string) => {
    const read = await nextRequest(h, 'session/trace', index);
    assert.equal(paramsOf(read, 'session/trace').before, index ? String(10 - index) : undefined);
    h.transport.respond(read.id, { type: 'trace', refreshed: 0, page: { read_cut: cut, records, next_cursor } });
    await setImmediate();
  };
  const outcome = await h.dispatcher.submit('/context input history');
  assert.deepEqual(outcome, { kind: 'request_input', history: true });
  view.start(true);
  await answer(0, [record(10, 'request', { ...initial, request_id: 'other' })], '9');
  assert.match(screen(), /Older requests/);
  view.handleInput('\x1b[B'); view.handleInput('\r');
  await answer(1, [record(9, 'tool')], '8');
  await answer(2, [record(7, 'request', initial), record(8, 'request', { ...initial, request_id: 'another', compaction_adoption: { checkpoint_id: 'cp', summary_ordinal: 0 } })]);
  assert.match(screen(), /Using compacted context/);
  assert.equal(h.transport.log.count('conversation/checkpointPage'), 0);
  view.handleInput('\x1b[B'); view.handleInput('\r');
  const messages = await nextRequest(h, 'conversation/checkpointPage');
  const { domain } = paramsOf(messages, 'conversation/checkpointPage');
  assert.equal(domain, 'trace.records.7.detail.request.messages');
  h.transport.respond(messages.id, { type: 'checkpoint_page', page: {
    domain, read_cut: cut, cursor: cut.revision, total: '0', items: [], next_offset: null,
  } });
  await setImmediate();
  assert.match(screen(), /System/);
  view.handleInput('h');
  assert.match(screen(), /Using compacted context/);
  assert.doesNotMatch(screen(), /Older requests/);
  assert.equal(h.transport.log.count('session/trace'), 3);
});

it('keeps duplicate input ordinals and roles in order, fetches missing pages on demand and offers a retry for a broken continuation', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const methods = h.transport.log.requests.length;
  assert.equal((await h.dispatcher.submit('/context input')).kind, 'request_input');
  const view = new RequestInputView(h.session, () => {}, () => view.retire());
  const screen = () => view.render(75).map(plainText).join('\n');
  view.setBodyHeight(20);
  screen();
  assert.equal(h.transport.log.requests.length, methods);
  view.start();
  const latest = record(6, 'request', { ...initial, request_id: 'req-6', input_relation: { action: 'append', start_ordinal: 2 } });
  const history = await nextRequest(h, 'session/trace');
  h.transport.respond(history.id, { type: 'trace', refreshed: 0, page: { read_cut: cut, records: [record(1, 'attempt'), record(3, 'request', initial), latest, record(8, 'compaction')] } });
  const read = await nextRequest(h, 'conversation/checkpointPage');
  const params = paramsOf(read, 'conversation/checkpointPage');
  assert.equal(params.domain, 'trace.records.6.detail.request.messages');
  const message = (ordinal: number, role: TraceRequestMessage['role']): TraceRequestMessage => ({ role, message_id: 'same',
    provenance: { type: 'request_only' }, request_occurrence: { request_id: 'req-6', item_index: ordinal },
    blocks: [{ type: 'text', text: { text: 'same value', truncated: false } }], truncated: false });
  const page = { domain: params.domain, read_cut: cut, cursor: cut.revision, total: '4', next_offset: '3',
    items: [item('messages.0', 0, message(0, 'user')), item('messages.1', 1, message(1, 'user')), item('messages.2', 2, message(2, 'tool'))] };
  h.transport.respond(read.id, { type: 'checkpoint_page', page });
  await setImmediate();
  assert.match(screen(), /System[\s\S]*Tools[\s\S]*Retained history · 2[\s\S]*Tool · same value[\s\S]*More input/);
  view.handleInput('\x1b[B'); view.handleInput('\x1b[B'); view.handleInput('\r');
  assert.equal(screen().match(/User · same value/g)?.length, 2);
  view.handleInput('\x1b[D'); screen(); view.handleInput('\x1b[B'); view.handleInput('\x1b[B'); view.handleInput('\r');
  const more = await nextRequest(h, 'conversation/checkpointPage', 1);
  assert.equal(paramsOf(more, 'conversation/checkpointPage').offset, 3);
  h.transport.respond(more.id, { type: 'checkpoint_page', page: { ...page, total: '5', items: [], next_offset: null } });
  await setImmediate();
  assert.equal(view.popupTitle(), 'Some input unavailable');
  assert.match(screen(), /Retry read/);
  view.handleInput('\r');
  const retry = await nextRequest(h, 'conversation/checkpointPage', 2);
  h.transport.respond(retry.id, { type: 'checkpoint_page', page: { ...page, items: [item('messages.3', 3, message(3, 'assistant'))], next_offset: null } });
  await setImmediate();
  assert.match(screen(), /Assistant · same value/);
  view.handleInput('\x1b');
  assert.deepEqual(h.transport.log.requests.slice(methods).map(r => r.method), ['session/trace', ...Array(3).fill('conversation/checkpointPage')]);
});

it('keeps readable input positions beside an unavailable occurrence and a deferred value', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const view = new RequestInputView(h.session, () => {}, () => view.retire());
  view.setBodyHeight(18);
  view.start();
  h.transport.respond((await nextRequest(h, 'session/trace')).id, {
    type: 'trace', refreshed: 0, page: { records: [record(1, 'request', initial)], read_cut: cut },
  });
  const messages = await nextRequest(h, 'conversation/checkpointPage');
  const domain = paramsOf(messages, 'conversation/checkpointPage').domain;
  const readable: TraceRequestMessage = { role: 'user', blocks: [{ type: 'text', text: { text: 'Still readable', truncated: false } }], provenance: { type: 'request_only' }, truncated: false };
  h.transport.respond(messages.id, { type: 'checkpoint_page', page: { domain, read_cut: cut, cursor: '12', total: '3', items: [
    { ...item('messages.0', 0, undefined), deferred: true },
    item('messages.1', 1, { ...readable, request_occurrence: { request_id: 'foreign', item_index: 1 } }),
    item('messages.2', 2, readable),
  ] } });
  await setImmediate();
  assert.match(view.render(70).map(plainText).join('\n'), /Input item · View content[\s\S]*Input item unavailable[\s\S]*User · Still readable/);
  assert.equal(h.transport.log.count('conversation/checkpointValueRead'), 0);
});

it('keeps split JSON escapes and UTF-8 characters readable across keyboard range navigation', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const view = new RequestInputView(h.session, () => {}, () => view.retire());
  const screen = () => view.render(60).map(plainText).join('\n');
  view.start();
  h.transport.respond((await nextRequest(h, 'session/trace')).id, {
    type: 'trace', refreshed: 0, page: { records: [record(1, 'request', initial)], read_cut: cut },
  });
  const messages = await nextRequest(h, 'conversation/checkpointPage');
  const domain = paramsOf(messages, 'conversation/checkpointPage').domain;
  h.transport.respond(messages.id, { type: 'checkpoint_page', page: { domain, read_cut: cut, cursor: '12', items: [], total: '0' } });
  await setImmediate();
  screen(); view.handleInput('\r');
  const fields = await nextRequest(h, 'conversation/checkpointPage', 1);
  const system = paramsOf(fields, 'conversation/checkpointPage').domain;
  h.transport.respond(fields.id, { type: 'checkpoint_page', page: { domain: system, read_cut: cut, cursor: '12', items: [item('effective_system_prompt.text', 0, 'preview')], total: '1' } });
  const json = Buffer.from(JSON.stringify('prefix\n汉字\nlast'));
  const splits = [0, json.indexOf(92) + 1, json.indexOf(Buffer.from('汉')) + 2, json.length];
  for (let i = 0; i < splits.length - 1; i++) {
    if (i) view.handleInput('n');
    const request = await nextRequest(h, 'conversation/checkpointValueRead', i);
    const offset = splits[i]!, end = splits[i + 1]!;
    assert.equal(paramsOf(request, 'conversation/checkpointValueRead').offset, offset);
    h.transport.respond(request.id, { type: 'checkpoint_value_chunk', chunk: { domain: system, cut, path: [], item_offset: 0, offset,
      bytes_base64: json.subarray(offset, end).toString('base64'), representation: 'canonical_json_v1', readable_end: json.length,
      next_offset: end === json.length ? null : end } });
    await setImmediate();
    assert.doesNotMatch(screen(), /\ufffd|unavailable|\\n/);
    if (i === 0) assert.match(screen(), /prefix/);
    if (i === 2) assert.match(screen(), /汉字[\s\S]*last/);
  }
  assert.doesNotMatch(view.popupFooter().join(' '), /N more/);
  view.handleInput('\x1b[D');
  view.handleInput('n');
  await setImmediate();
  assert.match(screen(), /汉字[\s\S]*last/);
  assert.equal(h.transport.log.count('conversation/checkpointValueRead'), 3);
});

it('coalesces a fixed source range, retains it on reopen, and rejects foreign source bytes before offering a retry', async t => {
  const h = await harness();
  t.after(() => h.client.close());
  const req = record(4, 'request', initial);
  const selected = { record: req, request: initial, cut, title: 'Request' };
  const reader = h.session.frozenInput(selected);
  const reading = () => reader.range('effective_system_prompt', 0, [], 0);
  const stale = reading();
  assert.equal(stale, reading());
  const request = await nextRequest(h, 'conversation/checkpointValueRead');
  const params = paramsOf(request, 'conversation/checkpointValueRead');
  const bytes = Buffer.from('"frozen"');
  const chunk = { cut, domain: params.domain, item_offset: 0, path: [], offset: 0, bytes_base64: bytes.toString('base64'), readable_end: bytes.length, next_offset: null, representation: 'canonical_json_v1' as const };
  h.transport.respond(request.id, { type: 'checkpoint_value_chunk', chunk: { ...chunk, domain: 'live.head' } });
  await assert.rejects(stale, /identity changed/);
  const fixed = reading();
  h.transport.respond((await nextRequest(h, 'conversation/checkpointValueRead', 1)).id, { type: 'checkpoint_value_chunk', chunk });
  assert.deepEqual(Buffer.from((await fixed).bytes), bytes);
  const repair = h.session.resync();
  h.transport.respond((await nextRequest(h, 'session/checkpoint', 1)).id, { type: 'checkpoint', checkpoint: checkpoint(snapshot(), '20') });
  h.transport.respond((await nextRequest(h, 'session/subscribe', 1)).id, { type: 'subscribed', after_cursor: '20' });
  await repair;
  assert.equal(fixed, h.session.frozenInput(selected).range('effective_system_prompt', 0, [], 0));
  assert.equal(h.transport.log.count('conversation/checkpointValueRead'), 2);
});
