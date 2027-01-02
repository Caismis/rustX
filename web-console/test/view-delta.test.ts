import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
  ContentBinding,
  ContentRef,
  MessageBlock,
  ViewCheckpoint,
  ViewDelta,
  ViewMessageDescriptor,
  ViewSnapshot,
  ViewTranscriptEntry,
} from '../../protocol/app-server/v110';
import { applyViewDelta, ViewSubscription } from '../../protocol/app-server/observation';
import { checkpoint, Server, snapshot } from './fixture';

const servers: Server[] = [];
const server = () => { const value = new Server(); servers.push(value); return value; };
afterEach(() => { for (const s of servers.splice(0)) s.client.disconnect(); vi.useRealTimers(); });

function contentRef(conv: string, ordinal: number): ContentRef {
  return {
    conversation_id: conv,
    source: { type: 'configuration_instructions', journal_sequence: ordinal },
    representation: 'utf8_text',
    content_revision: 1,
    readable_end: 16,
  };
}

function message(id: string, role: 'user' | 'assistant', text: string): MessageBlock {
  if (role === 'user') {
    return { id, role: 'user', source: 'human', content: [{ type: 'text', text }] };
  }
  return { id, role: 'assistant', content: [{ type: 'text', text }] };
}

function entry(cursor: string, msg: MessageBlock): ViewTranscriptEntry {
  return { cursor, item: { type: 'message', message: msg }, tool_calls: [] };
}

function descriptor(cursor: string, msg: MessageBlock, conv: string): ViewMessageDescriptor {
  const binding: ContentBinding = {
    source_path: null,
    path: ['message', 'content', '0', 'text'],
    content_ref: contentRef(conv, Number(cursor)),
    deferred: false,
  };
  return {
    identity: msg.id,
    transcript_cursor: cursor,
    locator: { type: 'by_ledger_position', position: Number(cursor) },
    role: msg.role,
    kind: 'message',
    block_count: '1',
    tool_call_count: '0',
    tool_calls: [],
    content: [binding],
    collections: [],
  };
}

function baseCheckpoint(conv = 'conv-A', cursor = '10'): ViewCheckpoint {
  const snap: ViewSnapshot = { ...snapshot('A'), conversation_id: conv };
  const m1 = message('u-1', 'user', 'one');
  const m2 = message('a-1', 'assistant', 'two');
  const d1 = descriptor('1', m1, conv);
  const d2 = descriptor('2', m2, conv);
  const sourceCut = {
    read: {
      conversation_id: conv,
      through: '10',
      journal: '10',
      transcript: '2',
      mutation_revision: '0',
      ledger_through: '2',
      surface_revision: '1',
      transcript_total: '2',
      pending_through: '0',
      pending_total: '0',
    },
    ledger_through: '2',
    transcript_total: '2',
    surface_revision: '1',
    inherited_through: '0',
  };
  snap.messages = [m1, m2];
  snap.message_descriptors = [d1, d2];
  snap.transcript = {
    entries: [entry('1', m1), entry('2', m2)],
    content: [
      { source_path: null, path: ['entries', '0', 'item', 'message', 'content', '0', 'text'], content_ref: d1.content[0]!.content_ref, deferred: false },
      { source_path: null, path: ['entries', '1', 'item', 'message', 'content', '0', 'text'], content_ref: d2.content[0]!.content_ref, deferred: false },
    ],
    collections: [{ domain: 'transcript.entries', revision: '1', total: '2', loaded: '2', next_offset: null }],
    source_cut: sourceCut,
  };
  snap.attempt = {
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
  };
  const base = checkpoint(snap, cursor);
  return {
    ...base,
    read_cut: { ...base.read_cut, source_cut: sourceCut },
    collections: [
      { domain: 'agents', revision: '1', total: '0', loaded: '0', next_offset: null },
      { domain: 'messages', revision: '1', total: '2', loaded: '2', next_offset: '2' },
    ],
    content: [],
  };
}

describe('applyViewDelta', () => {
  it('applies streaming text_append and arguments_append while preserving === for unchanged domains', () => {
    const base = baseCheckpoint();
    const delta: ViewDelta = {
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
              updates: [
                { index: 0, patch: { type: 'text_append', block_index: 0, append: 'world!' } },
                { index: 1, patch: { type: 'arguments_append', block_index: 1, append: 'ls"}' } },
              ],
            },
          },
        },
      },
    };
    const next = applyViewDelta(base, delta);
    expect(next.cursor).toBe('11');
    expect(next.snapshot.attempt?.in_flight?.blocks).toEqual([
      { type: 'text', block_index: 0, text: 'Hello world!' },
      { type: 'tool_call', block_index: 1, name: 'bash', arguments: '{"cmd":"ls"}' },
    ]);
    // Unchanged domains keep exact reference identity for O(1) dequal skips.
    expect(next.read_cut).toBe(base.read_cut);
    expect(next.collections).toBe(base.collections);
    expect(next.content).toBe(base.content);
    expect(next.snapshot.messages).toBe(base.snapshot.messages);
    expect(next.snapshot.message_descriptors).toBe(base.snapshot.message_descriptors);
    expect(next.snapshot.transcript).toBe(base.snapshot.transcript);
    expect(next.snapshot.capabilities).toBe(base.snapshot.capabilities);
    expect(next.snapshot.resources).toBe(base.snapshot.resources);
    // Original checkpoint is unmutated.
    expect(base.snapshot.attempt?.in_flight?.blocks?.[0]).toEqual({ type: 'text', block_index: 0, text: 'Hello ' });
  });

  it('applies window shift, shift_from_transcript, shift_from_descriptors, same_as_read_cut, collections and read_cut patches', () => {
    const base = baseCheckpoint('conv-A', '10');
    const m3 = message('u-2', 'user', 'three');
    const d3 = descriptor('3', m3, 'conv-A');
    const nextSourceCut = {
      ...base.read_cut.source_cut!,
      read: { ...base.read_cut.source_cut!.read, through: '12', journal: '12', transcript: '3', ledger_through: '3', transcript_total: '3', surface_revision: '2' },
      ledger_through: '3',
      transcript_total: '3',
      surface_revision: '2',
    };
    const delta: ViewDelta = {
      base_cursor: '10',
      cursor: '12',
      collections: {
        type: 'patch',
        remove: ['agents'],
        upsert: [
          { domain: 'messages', revision: '2', total: '3', loaded: '2', next_offset: { type: 'clear' } },
          { domain: 'jobs', revision: '1', total: '1', loaded: '1', next_offset: { type: 'set', value: '1' } },
        ],
      },
      read_cut: {
        type: 'patch',
        through: '12',
        source_cut: { type: 'set', value: nextSourceCut },
        domain_revisions_upsert: { messages: '2' },
        collection_cuts_remove: ['unused'],
      },
      snapshot: {
        message_descriptors: { type: 'shift', drop: 1, append: [d3] },
        transcript: {
          source_cut: { type: 'same_as_read_cut' },
          entries: { type: 'shift', drop: 1, append: [entry('3', m3)] },
          content: { type: 'shift_from_descriptors', drop: 1, start: 1 },
          collections: {
            type: 'patch',
            upsert: [{ domain: 'transcript.entries', total: '3' }],
          },
        },
        messages: { type: 'shift_from_transcript', drop: 1, take: 1 },
      },
    };
    const next = applyViewDelta(base, delta);
    expect(next.collections).toEqual([
      { domain: 'jobs', revision: '1', total: '1', loaded: '1', next_offset: '1' },
      { domain: 'messages', revision: '2', total: '3', loaded: '2', next_offset: null },
    ]);
    expect(next.read_cut.through).toBe('12');
    expect(next.read_cut.domain_revisions.messages).toBe('2');
    expect(next.snapshot.transcript.source_cut).toEqual(nextSourceCut);
    expect(next.snapshot.messages.map(m => m.id)).toEqual(['a-1', 'u-2']);
    expect(next.snapshot.message_descriptors.map(d => d.identity)).toEqual(['a-1', 'u-2']);
    expect(next.snapshot.transcript.entries?.map(e => e.cursor)).toEqual(['2', '3']);
    expect(next.snapshot.transcript.content).toEqual([
      { source_path: null, path: ['entries', '0', 'item', 'message', 'content', '0', 'text'], content_ref: base.snapshot.message_descriptors[1]!.content[0]!.content_ref, deferred: false },
      { source_path: null, path: ['entries', '1', 'item', 'message', 'content', '0', 'text'], content_ref: d3.content[0]!.content_ref, deferred: false },
    ]);
    expect(next.snapshot.transcript.collections).toEqual([
      { domain: 'transcript.entries', revision: '1', total: '3', loaded: '2', next_offset: null },
    ]);
    // Unchanged domain still keeps reference identity.
    expect(next.snapshot.capabilities).toBe(base.snapshot.capabilities);
    expect(next.snapshot.attempt).toBe(base.snapshot.attempt);
  });

  it('applies shift_rebase and rare domain option patches (set & clear)', () => {
    const base = baseCheckpoint('conv-A', '10');
    const extraBinding: ContentBinding = {
      source_path: null,
      path: ['entries', '1', 'item', 'message', 'content', '0', 'text'],
      content_ref: contentRef('conv-A', 99),
      deferred: true,
    };
    const delta: ViewDelta = {
      base_cursor: '10',
      cursor: '11',
      snapshot: {
        shutting_down: true,
        todos: { type: 'set', value: { todos: [], counts: { pending: 0, inProgress: 0, completed: 0 } } },
        goal: { type: 'clear' },
        transcript: {
          content: { type: 'shift_rebase', drop: 1, append: [extraBinding] },
        },
        attempt: {
          type: 'patch',
          in_flight: { type: 'replace', value: null },
          phase: { type: 'settled', outcome: { type: 'completed', finish_reason: { type: 'stop' } } },
        },
      },
    };
    const next = applyViewDelta(base, delta);
    expect(next.snapshot.shutting_down).toBe(true);
    expect(next.snapshot.todos).toEqual({ todos: [], counts: { pending: 0, inProgress: 0, completed: 0 } });
    expect(next.snapshot.goal).toBeNull();
    expect(next.snapshot.attempt?.in_flight).toBeNull();
    expect(next.snapshot.attempt?.phase.type).toBe('settled');
    expect(next.snapshot.transcript.content).toEqual([
      { source_path: null, path: ['entries', '0', 'item', 'message', 'content', '0', 'text'], content_ref: base.snapshot.message_descriptors[1]!.content[0]!.content_ref, deferred: false },
      extraBinding,
    ]);
  });
});

describe('ViewSubscription.deliverDelta', () => {
  const target = {
    session_id: 'ses-1',
    node_id: 'node-1',
    conversation_id: 'conv-A',
    runtime_incarnation: '1',
    attachment_id: 'att-1',
  };

  function sub(cursor = '10') {
    const value = new ViewSubscription(target, cursor);
    value.accept({ type: 'subscribed', target, registration_id: 'reg-1', after_cursor: cursor });
    return value;
  }

  it('ignores wrong registration and stale/duplicate cursors without gap', () => {
    const s = sub('10');
    const base = baseCheckpoint('conv-A', '10');
    let installed = 0;
    let gaps = 0;
    s.deliverDelta('other', { base_cursor: '10', cursor: '11' }, base, () => { installed++; }, () => { gaps++; });
    s.deliverDelta('reg-1', { base_cursor: '9', cursor: '10' }, base, () => { installed++; }, () => { gaps++; });
    s.deliverDelta('reg-1', { base_cursor: '8', cursor: '9' }, base, () => { installed++; }, () => { gaps++; });
    expect(installed).toBe(0);
    expect(gaps).toBe(0);
    expect(s.phase).toBe('following');
  });

  it('rejects gap and corrupted delta without mutating current checkpoint and triggers onGap', () => {
    const s = sub('10');
    const base = baseCheckpoint('conv-A', '10');
    const before = structuredClone(base);
    let gaps = 0;
    let installed = 0;
    // Gap: base_cursor 11 != applied 10.
    s.deliverDelta('reg-1', { base_cursor: '11', cursor: '12' }, base, () => { installed++; }, () => { gaps++; });
    expect(gaps).toBe(1);
    expect(installed).toBe(0);
    expect(s.phase).toBe('unavailable');
    expect(base).toEqual(before);

    // Corrupted delta payload (text_append on wrong block index).
    const s2 = sub('10');
    let gaps2 = 0;
    s2.deliverDelta('reg-1', {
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
              updates: [{ index: 0, patch: { type: 'text_append', block_index: 9, append: 'bad' } }],
            },
          },
        },
      },
    }, base, () => { installed++; }, () => { gaps2++; });
    expect(gaps2).toBe(1);
    expect(installed).toBe(0);
    expect(s2.phase).toBe('unavailable');
    expect(base).toEqual(before);

    // Wrong conversation identity after read_cut replacement.
    const s3 = sub('10');
    let gaps3 = 0;
    s3.deliverDelta('reg-1', {
      base_cursor: '10',
      cursor: '11',
      snapshot: { conversation_id: 'conv-WRONG' },
    }, base, () => { installed++; }, () => { gaps3++; });
    expect(gaps3).toBe(1);
    expect(installed).toBe(0);
    expect(s3.phase).toBe('unavailable');
  });
});

describe('AppServerClient session/delta integration', () => {
  it('applies streaming deltas, preserves unchanged domain refs, and recovers from a gap via single checkpoint resync', async () => {
    const s = server();
    await s.attached('A');
    const target = s.target('A');
    const initialSnap: ViewSnapshot = { ...snapshot('A'), conversation_id: target.conversation_id };
    initialSnap.attempt = {
      attempt_id: 'attempt-A',
      phase: { type: 'running' },
      turn: 1,
      in_flight: { message_id: 'm-1', blocks: [{ type: 'text', block_index: 0, text: 'Hi ' }] },
      foreground: [],
    };
    const cp = checkpoint(initialSnap, '10');
    s.socket.view(target, cp);
    const afterView = s.client.getSnapshot().views.A!;
    expect(afterView.cursor).toBe('10');
    const stableCaps = afterView.snapshot!.capabilities;
    const stableResources = afterView.snapshot!.resources;

    // Wrong registration is silently ignored.
    s.socket.delta(target, { base_cursor: '10', cursor: '11', snapshot: { shutting_down: true } }, 'wrong-reg');
    expect(s.client.getSnapshot().views.A!.cursor).toBe('10');
    expect(s.client.getSnapshot().views.A!.snapshot!.shutting_down).toBe(false);

    // Valid streaming delta advances cursor and keeps unchanged domain references identical.
    s.socket.delta(target, {
      base_cursor: '10',
      cursor: '11',
      snapshot: {
        attempt: {
          type: 'patch',
          in_flight: {
            type: 'patch',
            blocks: {
              type: 'patch',
              keep: 1,
              updates: [{ index: 0, patch: { type: 'text_append', block_index: 0, append: 'there!' } }],
            },
          },
        },
      },
    });
    const afterDelta = s.client.getSnapshot().views.A!;
    expect(afterDelta.cursor).toBe('11');
    expect(afterDelta.snapshot!.attempt?.in_flight?.blocks).toEqual([
      { type: 'text', block_index: 0, text: 'Hi there!' },
    ]);
    expect(afterDelta.snapshot!.capabilities).toBe(stableCaps);
    expect(afterDelta.snapshot!.resources).toBe(stableResources);

    // Duplicate/stale delta is ignored without triggering resync.
    const checkpointsBefore = s.requests.filter(r => r.request.method === 'session/checkpoint').length;
    s.socket.delta(target, { base_cursor: '10', cursor: '11', snapshot: { shutting_down: true } });
    expect(s.client.getSnapshot().views.A!.snapshot!.shutting_down).toBe(false);
    expect(s.requests.filter(r => r.request.method === 'session/checkpoint')).toHaveLength(checkpointsBefore);

    // Gap delta leaves current view untouched, marks unavailable, and triggers checkpoint resync.
    vi.useFakeTimers();
    s.socket.delta(target, { base_cursor: '12', cursor: '13', snapshot: { shutting_down: true } });
    expect(s.client.getSnapshot().views.A!.cursor).toBe('11');
    expect(s.client.getSnapshot().views.A!.snapshot!.shutting_down).toBe(false);
    expect(s.client.getSnapshot().views.A!.observationState).toBe('unavailable');

    s.cursor = 13n;
    s.snapshots.set('A', {
      ...initialSnap,
      attempt: { ...initialSnap.attempt!, in_flight: { message_id: 'm-1', blocks: [{ type: 'text', block_index: 0, text: 'Recovered' }] } },
    });
    await vi.runOnlyPendingTimersAsync();
    const afterRecovery = s.client.getSnapshot().views.A!;
    expect(s.requests.filter(r => r.request.method === 'session/checkpoint').length).toBe(checkpointsBefore + 1);
    expect(afterRecovery.cursor).toBe('13');
    expect(afterRecovery.observationState).toBe('following');
    expect(afterRecovery.snapshot!.attempt?.in_flight?.blocks).toEqual([
      { type: 'text', block_index: 0, text: 'Recovered' },
    ]);
  });
});
