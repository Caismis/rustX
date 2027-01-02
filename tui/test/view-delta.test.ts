import assert from 'node:assert/strict';
import { it } from 'node:test';
import type { ContentBinding, MessageBlock, ViewCheckpoint, ViewDelta, ViewMessageDescriptor, ViewTranscriptEntry } from '../../protocol/app-server/v110.ts';
import { applyViewDelta, ViewSubscription } from '../../protocol/app-server/observation.ts';
import { harness, nextRequest } from './support/app-server-harness.ts';
import { checkpoint, snapshot } from './support/fixtures.ts';

function makeMessage(id: string, role: 'user' | 'assistant', text: string): MessageBlock {
  return role === 'user'
    ? { id, role: 'user', source: 'human', content: [{ type: 'text', text }] }
    : { id, role: 'assistant', content: [{ type: 'text', text }] };
}

function makeEntry(cursor: string, message: MessageBlock): ViewTranscriptEntry {
  return { cursor, item: { type: 'message', message }, tool_calls: [] };
}

function makeDescriptor(cursor: string, message: MessageBlock, conv: string): ViewMessageDescriptor {
  const binding: ContentBinding = {
    source_path: null,
    path: ['message', 'content', '0', 'text'],
    content_ref: {
      conversation_id: conv,
      source: { type: 'configuration_instructions', journal_sequence: Number(cursor) },
      representation: 'utf8_text',
      content_revision: 1,
      readable_end: 16,
    },
    deferred: false,
  };
  return {
    identity: message.id,
    transcript_cursor: cursor,
    locator: { type: 'by_ledger_position', position: Number(cursor) },
    role: message.role,
    kind: 'message',
    block_count: '1',
    tool_call_count: '0',
    tool_calls: [],
    content: [binding],
    collections: [],
  };
}

function makeBaseCheckpoint(conv: string, cursor: string): ViewCheckpoint {
  const m1 = makeMessage('u-1', 'user', 'one');
  const m2 = makeMessage('a-1', 'assistant', 'two');
  const d1 = makeDescriptor('1', m1, conv);
  const d2 = makeDescriptor('2', m2, conv);
  const snap = snapshot({
    conversation_id: conv,
    messages: [m1, m2],
    message_descriptors: [d1, d2],
    transcript: {
      entries: [makeEntry('1', m1), makeEntry('2', m2)],
      content: [
        { source_path: null, path: ['entries', '0', 'item', 'message', 'content', '0', 'text'], content_ref: d1.content[0]!.content_ref, deferred: false },
        { source_path: null, path: ['entries', '1', 'item', 'message', 'content', '0', 'text'], content_ref: d2.content[0]!.content_ref, deferred: false },
      ],
      collections: [{ domain: 'transcript.entries', revision: '1', total: '2', loaded: '2', next_offset: null }],
      source_cut: null,
    },
    attempt: {
      attempt_id: 'attempt-1',
      phase: { type: 'running' },
      turn: 1,
      in_flight: {
        request_id: 'req-1',
        message_id: 'a-live',
        blocks: [
          { type: 'text', block_index: 0, text: 'Hello ' },
          { type: 'tool_call', block_index: 1, name: 'bash', arguments: '{"cmd":"' },
        ],
      },
      foreground: [],
    },
  });
  return {
    ...checkpoint(snap, cursor),
    collections: [{ domain: 'messages', revision: '1', total: '2', loaded: '2', next_offset: '2' }],
    content: [],
  };
}

it('applyViewDelta matches Rust semantics for streaming, shifts, derived refs, and unchanged identity', () => {
  const conv = 'conv_01900000-0000-7000-8000-000000000002';
  const base = makeBaseCheckpoint(conv, '10');
  const m3 = makeMessage('u-2', 'user', 'three');
  const d3 = makeDescriptor('3', m3, conv);
  const delta: ViewDelta = {
    base_cursor: '10',
    cursor: '11',
    collections: {
      type: 'patch',
      upsert: [{ domain: 'messages', revision: '2', total: '3', loaded: '2', next_offset: { type: 'clear' } }],
    },
    snapshot: {
      message_descriptors: { type: 'shift', drop: 1, append: [d3] },
      transcript: {
        entries: { type: 'shift', drop: 1, append: [makeEntry('3', m3)] },
        content: { type: 'shift_from_descriptors', drop: 1, start: 1 },
      },
      messages: { type: 'shift_from_transcript', drop: 1, take: 1 },
      attempt: {
        type: 'patch',
        in_flight: {
          type: 'patch',
          blocks: {
            type: 'patch',
            keep: 2,
            updates: [
              { index: 0, patch: { type: 'text_append', block_index: 0, append: 'world!' } },
              { index: 1, patch: { type: 'arguments_append', block_index: 1, append: 'pwd"}' } },
            ],
          },
        },
      },
    },
  };
  const next = applyViewDelta(base, delta);
  assert.equal(next.cursor, '11');
  assert.equal(next.read_cut, base.read_cut);
  assert.equal(next.content, base.content);
  assert.equal(next.snapshot.capabilities, base.snapshot.capabilities);
  assert.deepEqual(next.snapshot.messages.map(m => m.id), ['a-1', 'u-2']);
  assert.deepEqual(next.snapshot.transcript.entries?.map(e => e.cursor), ['2', '3']);
  assert.deepEqual(next.snapshot.attempt?.in_flight?.blocks, [
    { type: 'text', block_index: 0, text: 'Hello world!' },
    { type: 'tool_call', block_index: 1, name: 'bash', arguments: '{"cmd":"pwd"}' },
  ]);
  assert.equal(next.snapshot.transcript.content?.[1]?.path[1], '1');
  assert.deepEqual(next.collections, [{ domain: 'messages', revision: '2', total: '3', loaded: '2', next_offset: null }]);
});

it('ViewSubscription.deliverDelta handles adversarial frames safely', () => {
  const target = { session_id: 's', node_id: 'n', conversation_id: 'conv_01900000-0000-7000-8000-000000000002', runtime_incarnation: '1', attachment_id: 'a' };
  const base = makeBaseCheckpoint(target.conversation_id, '10');
  const sub = new ViewSubscription(target, '10');
  sub.accept({ type: 'subscribed', target, registration_id: 'r1', after_cursor: '10' });
  let installed = 0;
  let gaps = 0;
  sub.deliverDelta('wrong', { base_cursor: '10', cursor: '11' }, base, () => { installed++; }, () => { gaps++; });
  sub.deliverDelta('r1', { base_cursor: '9', cursor: '10' }, base, () => { installed++; }, () => { gaps++; });
  assert.equal(installed, 0);
  assert.equal(gaps, 0);
  assert.equal(sub.phase, 'following');
  sub.deliverDelta('r1', { base_cursor: '11', cursor: '12' }, base, () => { installed++; }, () => { gaps++; });
  assert.equal(installed, 0);
  assert.equal(gaps, 1);
  assert.equal(sub.phase, 'unavailable');
});

it('TUI AppServerSession applies session/delta and recovers from a gap via resync', async () => {
  const h = await harness();
  try {
    const conv = h.target.conversation_id;
    const base = makeBaseCheckpoint(conv, '10');
    h.transport.emit(h.target, base);
    assert.equal(h.session.state.cursor, '10');

    // Wrong registration is ignored.
    h.transport.notify({
      jsonrpc: '2.0',
      method: 'session/delta',
      params: { target: h.target, registration_id: 'obsolete', delta: { base_cursor: '10', cursor: '11', snapshot: { shutting_down: true } } },
    });
    assert.equal(h.session.state.cursor, '10');

    // Valid streaming delta updates live text cleanly.
    h.transport.notify({
      jsonrpc: '2.0',
      method: 'session/delta',
      params: {
        target: h.target,
        registration_id: 'harness-registration-1',
        delta: {
          base_cursor: '10',
          cursor: '11',
          snapshot: {
            attempt: {
              type: 'patch',
              in_flight: {
                type: 'patch',
                blocks: {
                  type: 'patch',
                  keep: 2,
                  updates: [{ index: 0, patch: { type: 'text_append', block_index: 0, append: 'TUI!' } }],
                },
              },
            },
          },
        },
      },
    });
    assert.equal(h.session.state.cursor, '11');
    const streaming = h.session.state.transcript.find(row => row.kind === 'streaming');
    assert.ok(streaming);
    const block = streaming.blocks[0];
    assert.ok(block && block.kind === 'text');
    assert.equal(block.text, 'Hello TUI!');

    // Gap triggers single-flight resync without corrupting current state.
    const beforeGap = h.session.state;
    const beforeCount = h.transport.log.count('session/checkpoint');
    h.transport.notify({
      jsonrpc: '2.0',
      method: 'session/delta',
      params: { target: h.target, registration_id: 'harness-registration-1', delta: { base_cursor: '12', cursor: '13' } },
    });
    assert.equal(h.session.state, beforeGap);
    const read = await nextRequest(h, 'session/checkpoint');
    assert.equal(h.transport.log.count('session/checkpoint'), beforeCount + 1);
    const recovered = makeBaseCheckpoint(conv, '13');
    h.transport.respond(read.id, { type: 'checkpoint', checkpoint: recovered });
    const sub = await nextRequest(h, 'session/subscribe');
    assert.equal(sub.method, 'session/subscribe');
    if (sub.method !== 'session/subscribe') assert.fail('subscribe');
    assert.equal(sub.params.after_cursor, '13');
    h.transport.respond(sub.id, { type: 'subscribed', target: h.target, registration_id: 'resynced-reg', after_cursor: '13' });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(h.session.state.cursor, '13');
    assert.equal(h.session.observationPhase, 'following');
    assert.equal(h.session.resyncCount, 1);
  } finally {
    h.client.close();
  }
});
