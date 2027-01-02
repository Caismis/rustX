import { harness, nextRequest } from './support/app-server-harness.ts';
import { snapshot, userMessage } from './support/fixtures.ts';
import { mergeTranscriptPage } from '../src/presentation/projection.ts';
import type { ViewTranscriptPage } from '../../protocol/app-server/v110.ts';
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {nativeViews, streamCapture} from '../../protocol/app-server/test-support/native-views.ts';
import {checkpointSnapshot} from '../../protocol/app-server/projection.ts';
import {decodeProtocolMessage} from '../src/protocol/decoder.ts';
import {presentationCheckpoint, replaceFromSnapshot} from '../src/presentation/projection.ts';
import {transcriptText} from './support/render.ts';

for (const {name,initial,expected,views} of nativeViews) {
  test("native replacement and cold attach agree for "+name,()=>{
    for (const record of [initial,...views,expected]) assert.ok(decodeProtocolMessage(record));
    const cold=expected.result.checkpoint;
    const state=replaceFromSnapshot(checkpointSnapshot(cold),cold.cursor);
    for (const frames of [views,views.slice(-1)]) {
      const seed=initial.result.checkpoint;
      let current=replaceFromSnapshot(checkpointSnapshot(seed),seed.cursor);
      for (const {params:{view}} of frames) {
        assert.ok(BigInt(view.cursor)>BigInt(current.cursor));
        current=replaceFromSnapshot(checkpointSnapshot(view),view.cursor,current);
      }
      assert.deepEqual(presentationCheckpoint(current),cold);
      assert.deepEqual(transcriptText(current),transcriptText(state));
      assert.deepEqual(current.attempt,state.attempt);
      assert.deepEqual(current.pendingInteractions,state.pendingInteractions);
    }
  });
}

test("committed user, tool and assistant messages render before the transcript page catches up", () => {
  const roles = new Set<string>();
  for (const { expected } of nativeViews) {
    const checkpoint = expected.result.checkpoint;
    const snapshot = checkpointSnapshot(checkpoint);
    const through = snapshot.transcript.source_cut?.read.transcript;
    if (through == null) continue;
    const state = replaceFromSnapshot(snapshot, checkpoint.cursor);
    for (const descriptor of snapshot.message_descriptors) {
      const cursor = descriptor.transcript_cursor;
      if (cursor == null || BigInt(cursor) <= BigInt(through)) continue;
      const message = snapshot.messages.find(m => m.id === descriptor.identity);
      assert.ok(message);
      roles.add(message.role);
      const rows = state.transcript.filter(row => row.kind === "committed" && row.messageId === message.id);
      assert.equal(rows.length, 1);
      const [row] = rows;
      assert.ok(row?.kind === "committed" && row.nativeFactsPending);
      assert.equal(row.cursor, cursor);
      assert.deepEqual(row.message, message);
    }
  }
  assert.deepEqual([...roles].sort(), ["assistant", "tool", "user"]);
});

test('a committed assistant replaces its live row before history catches up', () => {
  const [live, settled] = streamCapture.views.map(frame => frame.params.view);
  assert.ok(live && settled);
  const message = settled.snapshot.messages.find(item => item.id === live.snapshot.attempt?.in_flight?.message_id);
  assert.ok(message);
  const row = settled.snapshot.transcript.entries?.find(entry => entry.item.type === 'message' && entry.item.message.id === message.id);
  assert.ok(row);
  const before = replaceFromSnapshot(checkpointSnapshot(live), live.cursor);
  const intermediate = { ...settled.snapshot, transcript: live.snapshot.transcript };
  const first = replaceFromSnapshot(intermediate, settled.cursor, before);
  for (const state of [first, replaceFromSnapshot(intermediate, settled.cursor), replaceFromSnapshot(checkpointSnapshot(settled), settled.cursor, first)]) {
    const displayed: typeof state.transcript = state.transcript.filter(entry => 'messageId' in entry && entry.messageId === message.id);
    assert.equal(displayed.length, 1);
    const committed = displayed[0];
    assert.ok(committed?.kind === 'committed');
    assert.equal(committed.cursor, row.cursor);
    assert.deepEqual(committed.message, message);
  }
});

test('paging through a full history leaves the live row visible and evicted history reachable', () => {
  const page = (first: number): ViewTranscriptPage => ({
    entries: Array.from({ length: 16 }, (_, index) => {
      const cursor = String(first + index);
      return { cursor, item: { type: 'message', message: userMessage(cursor, 'older') } };
    }),
    next_cursor: first > 1 ? String(first) : undefined,
  });
  const attempt = streamCapture.views[0]!.params.view.snapshot.attempt;
  let state = replaceFromSnapshot(snapshot({ attempt, transcript: page(497) }), '1');
  for (let first = 481; first >= 1; first -= 16) state = mergeTranscriptPage(state, page(first));
  assert.equal(state.transcript.at(-1)?.kind, 'streaming');
  assert.equal(state.transcript.filter(entry => 'cursor' in entry).length, 512);
  assert.equal(state.transcriptNextCursor, undefined);
  const next = replaceFromSnapshot(snapshot({ transcript: page(498) }), '2', state);
  assert.equal(next.transcript.length, 512);
  assert.equal(next.transcriptNextCursor, '2');
  assert.equal(mergeTranscriptPage(next, page(1)).transcript[0]?.key, 'committed:1');
});

test('a growing stream keeps the displayed prefix at the 64 KiB automatic read limit', async () => {
  const base = streamCapture.views[0]!.params.view;
  const h = await harness(base.snapshot);
  try {
    for (const size of [65_536, 65_537]) {
      const view = structuredClone(base);
      view.cursor = String(size);
      const binding = view.content[1]!;
      binding.deferred = true;
      const ref = binding.content_ref;
      ref.readable_end = ref.content_revision = size;
      const block = view.snapshot.attempt!.in_flight!.blocks![1]!;
      assert.ok('text' in block);
      block.text = 'a'.repeat(256);
      view.read_cut.live!.revision = String(size);
      h.transport.emit(h.target, view);
      if (size === 65_536) {
        const read = await nextRequest(h, 'conversation/contentRead');
        h.transport.respond(read.id, { type: 'content_chunk', chunk: {
          content_ref: ref, offset: 0, end_offset: size, readable_end: size,
          data_base64: btoa('a'.repeat(size)), complete: true,
        } });
      }
      await new Promise<void>(resolve => setImmediate(resolve));
      const row = h.session.state.transcript.at(-1);
      assert.ok(row?.kind === 'streaming');
      const shown = row.blocks[1]!;
      assert.ok('text' in shown);
      assert.equal(shown.text, 'a'.repeat(65_536));
      assert.equal(h.transport.transportCount('conversation/contentRead'), 1);
    }
  } finally { h.client.close(); }
});
