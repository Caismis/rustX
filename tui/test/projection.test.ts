import { compactionNotice } from '../src/ui/components/status.ts';
import { checkpointSnapshot, foldRuntimeEvent } from '../../protocol/app-server/projection.ts';
import { checkpoint } from './support/fixtures.ts';
import { nativeInteraction } from './support/fixtures.ts';
import { contentAdvance, utf8Length } from './support/fixtures.ts';
/**
 * The presentation reducer over scripted runtime facts.
 *
 * Every case drives exact protocol events. The reducer is pure, so each
 * assertion is about a value, never about timing.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  historyPresentation,
  mergeTranscriptPage,
  presentationCheckpoint,
  reduce,
  replaceFromSnapshot,
} from "../src/presentation/projection.ts";
import type { PresentationState, StreamingMessage } from "../src/presentation/state.ts";
import type { RuntimeClientEvent } from "../src/protocol/app-server.ts";
import type { ProjectedEvent } from "../src/presentation/projection.ts";
import { agentStatusAnchor } from "../src/presentation/selectors.ts";
import {
  agentStatus,
  assistantMessage,
  approvalInteraction,
  attemptModel,
  attemptView,
  backgroundExecution,
  contextUserMessage,
  capabilities,
  temporalSection,
  todoSection,
  runtimeInbound,
  sessionModel,
  questionnaireInteraction,
  runtimeCursor,
  snapshot,
  transcriptCursor,
  foreground,
  toolMessage,
  toolResult,
  userMessage,
  nextCursor,
} from "./support/fixtures.ts";

/** Folds a scripted event sequence, allocating cursors in order. */
function fold(
  state: PresentationState,
  events: RuntimeClientEvent[],
  startCursor = state.cursor,
): PresentationState {
  let current = state;
  let cursor = startCursor;
  for (const event of events) {
    cursor = nextCursor(cursor);
    const protocolEvent: ProjectedEvent = { cursor, event };
    current = reduce(current, protocolEvent);
  }
  return current;
}

function streamingOf(state: PresentationState): StreamingMessage | undefined {
  return state.transcript.find(
    (entry): entry is StreamingMessage => entry.kind === "streaming",
  );
}

const initial = () => replaceFromSnapshot(snapshot(), runtimeCursor(0));

describe("presentation projection", () => {
  it("appends a committed configuration change from its live event and its durable row alike", () => {
    const change = {
      reason: "source" as const, previous_binding_revision: "1", binding_revision: "2",
      domains: ["tools" as const, "instructions" as const],
      tools: { added: { names: ["fetch"], total: 1 }, removed: { names: [], total: 0 }, changed: { names: [], total: 0 } },
      skills: { added: { names: [], total: 0 }, removed: { names: [], total: 0 }, changed: { names: [], total: 0 } },
      instructions_bytes: "14", catalog_bytes: "2",
    };
    const instructions = { conversation_id: "conv", source: { type: "configuration_instructions" as const, journal_sequence: 7 }, representation: "utf8_text" as const, content_revision: 1, readable_end: 14 };
    const catalog = { ...instructions, source: { type: "configuration_catalog" as const, journal_sequence: 7 }, readable_end: 2 };
    const item = { type: "configuration_applied" as const, event_id: "evt_1", timestamp: "2026-01-01T00:00:00Z", change, instructions, catalog };
    const live = reduce(initial(), { cursor: runtimeCursor(1), event: { type: "configuration_applied", item, transcript_cursor: "7" } });
    const entry = live.transcript.at(-1);
    assert.deepEqual(entry, { kind: "configuration_applied", key: "configuration:evt_1", cursor: "7", change });
    const paged = mergeTranscriptPage(initial(), { entries: [{ cursor: "7", item }] } as never);
    assert.deepEqual(paged.transcript.at(-1), entry);
  });

  it("derives the initial state from an authoritative snapshot", () => {
    const state = replaceFromSnapshot(
      snapshot({
        conversation_id: "conv_36524fd8-f674-7fc2-b125-06d01fee0e18",
        messages: [userMessage("m1", "hello"), assistantMessage("m2", "hi")],
        capabilities: capabilities(4),
      }),
      runtimeCursor(9),
    );

    assert.equal(state.conversationId, "conv_36524fd8-f674-7fc2-b125-06d01fee0e18");
    assert.equal(state.cursor, "9");
    assert.equal(state.transcript.length, 2);
    assert.equal(state.capabilities.revision, "4");
    assert.equal(
      state.capabilities.skills?.[0]?.location,
      ".agents/skills/review/SKILL.md",
    );
    assert.equal(state.sessionModel!.configured.model, "alpha/model-a");
    assert.equal(state.attempt, undefined);
  });

  it("boots from the bounded transcript page, not the current Surface messages", () => {
    const state = replaceFromSnapshot(
      snapshot({
        messages: [assistantMessage("surface-only", "current Surface")],
        transcript: {
          entries: [
            {
              cursor: transcriptCursor(4),
              item: {
                type: "message",
                message: userMessage("historical", "retained history"),
              },
            },
          ],
          next_cursor: transcriptCursor(3),
        },
      }),
      runtimeCursor(12),
    );

    assert.deepEqual(
      state.transcript.map((entry) => entry.kind === "committed" && entry.messageId),
      ["historical"],
    );
    assert.equal(state.transcriptNextCursor, "3");
  });

  it("prepends an older page once, without moving the live event cursor", () => {
    const state = replaceFromSnapshot(
      snapshot({
        transcript: {
          entries: [
            {
              cursor: transcriptCursor(3),
              item: {
                type: "message",
                message: userMessage("middle", "middle"),
              },
            },
            {
              cursor: transcriptCursor(4),
              item: {
                type: "message",
                message: assistantMessage("newest", "newest"),
              },
            },
          ],
          next_cursor: transcriptCursor(2),
        },
      }),
      runtimeCursor(19),
    );
    const merged = mergeTranscriptPage(state, {
      entries: [
        {
          cursor: transcriptCursor(2),
          item: {
            type: "message",
            message: userMessage("oldest", "oldest"),
          },
        },
        {
          cursor: transcriptCursor(3),
          item: {
            type: "message",
            message: userMessage("middle", "duplicate"),
          },
        },
      ],
      next_cursor: undefined,
    });

    assert.deepEqual(
      merged.transcript.map((entry) => entry.kind === "committed" && entry.messageId),
      ["oldest", "middle", "newest"],
    );
    assert.equal(merged.cursor, "19");
    assert.equal(merged.transcriptNextCursor, undefined);
  });

  it("orders live and paged facts by durable cursor, not observation arrival", () => {
    let state = initial();
    state = reduce(state, {
      cursor: runtimeCursor(40),
      event: {
        type: "message_committed",
        message: assistantMessage("message-b", "B"),
        transcript_cursor: transcriptCursor(11),
      },
    });
    state = reduce(state, {
      cursor: runtimeCursor(41),
      event: {
        type: "message_committed",
        message: userMessage("message-a", "A"),
        transcript_cursor: transcriptCursor(10),
      },
    });

    assert.deepEqual(
      state.transcript.map((entry) => entry.kind === "committed" && entry.messageId),
      ["message-a", "message-b"],
      "reverse observation order is repaired by the durable cursor",
    );
    assert.deepEqual(
      state.transcript.map((entry) => entry.kind === "committed" && entry.cursor),
      ["10", "11"],
    );
    assert.equal(state.cursor, "41", "live event cursor remains its own domain");

    const merged = mergeTranscriptPage(state, {
      entries: [
        {
          cursor: transcriptCursor(9),
          item: { type: "message", message: userMessage("message-old", "old") },
        },
        {
          cursor: transcriptCursor(11),
          item: { type: "message", message: assistantMessage("message-b", "duplicate") },
        },
      ],
      next_cursor: transcriptCursor(8),
    });
    assert.deepEqual(
      merged.transcript.map((entry) => entry.kind === "committed" && entry.messageId),
      ["message-old", "message-a", "message-b"],
    );
    assert.equal(merged.cursor, "41", "paging never advances the live cursor");

    const resynced = replaceFromSnapshot(
      snapshot({
        transcript: {
          entries: [
            {
              cursor: transcriptCursor(11),
              item: {
                type: "message",
                message: assistantMessage("message-b", "B"),
              },
            },
            {
              cursor: transcriptCursor(10),
              item: { type: "message", message: userMessage("message-a", "A") },
            },
            {
              cursor: transcriptCursor(9),
              item: { type: "message", message: userMessage("message-old", "old") },
            },
          ],
          next_cursor: transcriptCursor(8),
        },
      }),
      runtimeCursor(41),
    );
    assert.deepEqual(
      resynced.transcript.map((entry) => entry.kind === "committed" && entry.messageId),
      ["message-old", "message-a", "message-b"],
      "snapshot/resync keeps the durable relative order",
    );

    state = reduce(merged, {
      cursor: runtimeCursor(42),
      event: {
        type: "assistant_publication_settled",
        settlement_head: [],
        attempt_id: "attempt-1",
        transcript_cursor: transcriptCursor(12),
        audit: {
          stream_id: "stream-audit",
          attempt_id: "attempt-1",
          turn_id: "turn-1",
          request_id: "request-1",
          message_id: "message-provisional",
          kind: "incomplete",
          content: [
            {
              kind: "proposed_tool_call",
              block_index: 0,
              call_id: "call-proposed",
              tool_id: "tool-read",
              name: "Read",
              arguments: '{"arguments":{}}',
              complete: true,
            },
          ],
          settled_at: "2026-08-24T12:00:00Z",
        },
      },
    });
    const publication = state.transcript.at(-1);
    assert.equal(publication?.kind, "publication_audit");
    assert.equal(
      publication?.kind === "publication_audit"
        ? publication.cursor
        : undefined,
      "12",
    );
    assert.equal(state.attempt?.foreground.length ?? 0, 0);

    state = reduce(state, {
      cursor: runtimeCursor(43),
      event: {
        type: "interaction_audit_requested",
        transcript_cursor: transcriptCursor(13),
        audit: {
          event_id: "interaction-requested-event-1",
          timestamp: "2026-08-24T12:00:00Z",
          attempt_id: "attempt-1",
          turn_id: "turn-1",
          interaction_id: "interaction-1",
          subject: {
            type: "questionnaire",
            requester: { tool_id: "tool-ask-user", tool_name: "ask_user", origin: "builtin" },
            invocation_id: { caller: "agent", call_id: "questionnaire-call" },
            questionnaire: {
              questions: [
                {
                  question: "Which environment?",
                  header: "Environment",
                  answer: {
                    type: "single_choice",
                    options: [
                    { label: "staging", description: "A safe test environment." },
                    { label: "production", description: "The live environment." },
                  ],
                    allow_custom: true,
                  },
                },
              ],
            },
          },
        },
      },
    });
    const requested = state.transcript.at(-1);
    assert.equal(requested?.kind, "interaction_requested");
    assert.equal(
      requested?.kind === "interaction_requested"
        ? requested.cursor
        : undefined,
      "13",
    );
    assert.equal(state.pendingInteractions.length, 0, "historical audit is not a waiter");
  });

  it("reads every native-owned fact of a batch from one shared fold, not a second terminal fold", () => {
    const seed = snapshot();
    const state = replaceFromSnapshot(seed, runtimeCursor(0));
    const message = { id: "queued", content: [{ type: "text" as const, text: "first" }], source: "human" as const, kind: "message" as const };
    const transition: RuntimeClientEvent = {
      type: "projection_transition",
      metadata: { read_cut: checkpoint(seed).read_cut, content: [], collections: [] },
      events: [
        { type: "inbound_enqueued", sequence: "1", message },
        { type: "pending_inbound_changed", pending: [{ sequence: "1", revision: "1", message: { ...message, content: [{ type: "text", text: "edited" }] } }] },
        { type: "job_updated", position: 0, job: backgroundExecution("job-1", "running") },
      ],
    };
    const next = reduce(state, { cursor: runtimeCursor(1), event: transition });
    // The authoritative repair from the same native fold agrees on every
    // native-owned fact; only the terminal transcript adaptation differs.
    const repaired = replaceFromSnapshot(foldRuntimeEvent(checkpointSnapshot(checkpoint(seed)), transition), runtimeCursor(1));
    const { transcript: _t, transcriptNextCursor: _n, statistics: _s, deferredTranscriptEntries: _d, ...owned } = next;
    const { transcript: _rt, transcriptNextCursor: _rn, statistics: _rs, deferredTranscriptEntries: _rd, ...repairedOwned } = repaired;
    assert.deepEqual(owned, repairedOwned);
    assert.deepEqual(next.inbound.pending?.map(item => item.revision), ["1"]);
    assert.deepEqual(next.transcript, []);
    assert.deepEqual(next.inbound.pending?.[0]?.message.content, [{ type: "text", text: "edited" }]);
    const removed = reduce(next, { cursor: runtimeCursor(2), event: { type: "pending_inbound_changed", pending: [] } });
    assert.deepEqual(removed.transcript, []);
  });

  it("refuses an observation that has no native checkpoint to fold into", () => {
    assert.throws(
      () => reduce(historyPresentation("conversation", { entries: [], statistics: undefined } as never), { cursor: runtimeCursor(1), event: { type: "runtime_shutdown" } }),
      /No authoritative checkpoint/,
    );
  });

  it("keeps Agent Status context out of the normal transcript", () => {
    const state = reduce(initial(), {
      cursor: runtimeCursor(1),
      event: {
        type: "inbound_enqueued",
        sequence: "1",
        message: {
          id: "status",
          content: [{ type: "text", text: "internal" }],
          source: "runtime",
          kind: {
            context: {
              agent_status: {
                generated_at: "1970-01-01T00:00:00Z",
                modules: ["time"],
              },
            },
          },
        },
        transcript_cursor: undefined,
      },
    });
    assert.equal(state.transcript.length, 0);
    assert.equal(state.inbound.pending?.length, 1);
  });

  it("folds live approvals and repairs them from snapshot/resync state", () => {
    const interaction = approvalInteraction();
    const pending = fold(initial(), [
      { type: "interaction_pending", interaction: nativeInteraction(interaction) },
    ]);

    assert.deepEqual(pending.pendingInteractions, [interaction]);

    const settled = fold(pending, [
      {
        type: "interaction_settled",
        interaction: interaction.interaction,
        outcome: {
          type: "responded",
          response: { type: "approval", decision: { type: "allow" } },
        },
      },
    ]);
    assert.deepEqual(settled.pendingInteractions, []);

    const repaired = replaceFromSnapshot(
      snapshot({ pending_interactions: [interaction] }),
      runtimeCursor(8),
    );
    assert.deepEqual(repaired.pendingInteractions, [interaction]);
    assert.equal(repaired.cursor, "8");
  });

  it("folds Questionnaires without changing published approval policy", () => {
    const question = questionnaireInteraction();
    const state = fold(initial(), [
      { type: "interaction_pending", interaction: nativeInteraction(question) },
    ]);

    assert.deepEqual(state.pendingInteractions, [question]);
    assert.equal(state.effectiveApprovalMode, "plan");
  });

  it("folds committed compaction diagnostics and rebuilds them from a snapshot", () => {
    const state = fold(initial(), [
      {
        type: "context_compacted",
        attempt_id: "a1",
        context: {
          compaction_in_progress: false,
          compaction_count: 2,
          compaction_operations: [{ live: false, status: { operation_id: 'previous-failure', admission_generation: '1', phase: 'failed',
            accepted_fragments: 0, diagnostic: 'previous failure', triggering_attempt_id: null, waiting_attempt_id: null } }],
          latest_compaction: {
            operation_id: "compaction-operation-2",
            generation: "2",
            checkpoint_id: "conv_be682c07-c8cf-7a0f-9f06-17a4288267dd",
            activation_id: "7",
            tokens_before: { input_tokens: "4700", source: "estimated" },
            estimated_tokens_after: "1800",
          },
        },
      },
    ]);

    assert.match(compactionNotice(state)!, /previous failure/);
    const reopened = replaceFromSnapshot(snapshot({ context: state.context }), state.cursor);
    assert.match(compactionNotice(reopened)!, /previous failure/);
    assert.equal(state.context.compaction_count, 2);
    assert.equal(state.context.latest_compaction?.generation, "2");
    assert.equal(
      replaceFromSnapshot(
        snapshot({ context: state.context }),
        state.cursor,
      ).context.latest_compaction?.tokens_before.source,
      "estimated",
    );
  });

  for (const type of ['context_compacted', 'checkpoint_advanced'] as const) {
    it(`dismisses a previously observed inactive summary on ${type}`, () => {
      const inactive = { live: false, status: { operation_id: 'inactive', admission_generation: '1', phase: 'generating' as const,
        accepted_fragments: 0, diagnostic: null, triggering_attempt_id: null, waiting_attempt_id: null } };
      const before = { compaction_in_progress: false, compaction_count: 0, compaction_operations: [inactive] };
      const state = replaceFromSnapshot(snapshot({ context: before }), runtimeCursor(1));
      assert.match(compactionNotice(state)!, /no longer active/);
      const context = { ...before, compaction_count: 1, latest_compaction: {
        operation_id: 'manual', generation: '1', checkpoint_id: 'new-checkpoint', activation_id: '1',
        tokens_before: { input_tokens: '50', source: 'estimated' as const }, estimated_tokens_after: '10',
      } };
      const cursor = runtimeCursor(2);
      const event: RuntimeClientEvent = type === 'context_compacted' ? { type, context }
        : { type, transition: 'checkpoint', checkpoint: checkpoint(snapshot({ context }), cursor) };
      const next = reduce(state, { cursor, event });
      assert.equal(compactionNotice(next), undefined);
      assert.deepEqual(next.context.compaction_operations, [inactive]);
    });
  }

  it('preserves a failure first seen with a checkpoint of unknown relative order', () => {
    const context = { compaction_in_progress: false, compaction_count: 1, latest_compaction: {
      operation_id: 'manual', generation: '1', checkpoint_id: 'new-checkpoint', activation_id: '1',
      tokens_before: { input_tokens: '50', source: 'estimated' as const }, estimated_tokens_after: '10',
    }, compaction_operations: [{ live: false, status: { operation_id: 'unseen', admission_generation: '2', phase: 'failed' as const,
      accepted_fragments: 0, diagnostic: 'unseen summary failure', triggering_attempt_id: null, waiting_attempt_id: null } }] };
    const cursor = runtimeCursor(1);
    const next = reduce(initial(), { cursor, event: { type: 'checkpoint_advanced', transition: 'checkpoint', checkpoint: checkpoint(snapshot({ context }), cursor) } });
    assert.match(compactionNotice(next)!, /unseen summary failure/);
  });

  it('preserves a first-seen failure for either checkpoint event and on cold attach', () => {
    const failed = { live: false, status: { operation_id: 'old', admission_generation: '1', phase: 'failed' as const,
      accepted_fragments: 0, diagnostic: 'unknown order', triggering_attempt_id: null, waiting_attempt_id: null } };
    const context = { compaction_in_progress: false, compaction_count: 1, latest_compaction: {
      operation_id: 'manual', generation: '1', checkpoint_id: 'new-checkpoint', activation_id: '1',
      tokens_before: { input_tokens: '50', source: 'estimated' as const }, estimated_tokens_after: '10',
    }, compaction_operations: [failed] };
    assert.match(compactionNotice(replaceFromSnapshot(snapshot({ context }), runtimeCursor(1)))!, /unknown order/);
    for (const type of ['context_compacted', 'checkpoint_advanced'] as const) {
      const cursor = runtimeCursor(1);
      const event: RuntimeClientEvent = type === 'context_compacted' ? { type, context }
        : { type, transition: 'checkpoint', checkpoint: checkpoint(snapshot({ context }), cursor) };
      assert.match(compactionNotice(reduce(initial(), { cursor, event }))!, /unknown order/);
    }
  });

  it('retains dismissals across checkpoint repairs and preserves newer and unknown failures', () => {
    const operation = (id: string, generation: string, phase: 'failed' | 'committed' = 'failed') => ({
      live: false, status: { operation_id: id, admission_generation: generation, phase, accepted_fragments: 0,
        diagnostic: phase === 'failed' ? `${id} failure` : null, triggering_attempt_id: null, waiting_attempt_id: null },
    });
    const head = (activation: string) => ({ operation_id: `manual-${activation}`, generation: activation,
      checkpoint_id: `checkpoint-${activation}`, activation_id: activation,
      tokens_before: { input_tokens: '50', source: 'estimated' as const }, estimated_tokens_after: '10' });
    const old = operation('old', '1'), unknown = operation('unknown', '2'), newer = operation('newer', '3');
    const base = { compaction_in_progress: false, compaction_count: 0, compaction_operations: [old] };
    let state = replaceFromSnapshot(snapshot({ context: base }), runtimeCursor(1));
    const first = { ...base, compaction_count: 1, latest_compaction: head('1'), compaction_operations: [old, unknown] };
    state = replaceFromSnapshot(snapshot({ context: first }), runtimeCursor(2), state);
    assert.match(compactionNotice(state)!, /unknown failure/);
    const second = { ...first, compaction_count: 2, latest_compaction: head('2'), compaction_operations: [old, unknown, newer] };
    const cursor = runtimeCursor(3);
    state = reduce(state, { cursor, event: { type: 'checkpoint_advanced', transition: 'checkpoint', checkpoint: checkpoint(snapshot({ context: second }), cursor) } });
    assert.match(compactionNotice(state)!, /newer failure/);
    state = replaceFromSnapshot(snapshot({ context: second }), runtimeCursor(4), state);
    assert.match(compactionNotice(state)!, /newer failure/);
    const afterCommit = { ...second, compaction_operations: [old, unknown, operation('committed', '3', 'committed'), operation('latest', '4')] };
    const cold = replaceFromSnapshot(snapshot({ context: afterCommit }), runtimeCursor(5));
    assert.match(compactionNotice(cold)!, /latest failure/);
    const onlyOld = replaceFromSnapshot(snapshot({ context: { ...afterCommit, compaction_operations: afterCommit.compaction_operations.slice(0, 3) } }), runtimeCursor(5));
    assert.equal(compactionNotice(onlyOld), undefined);
  });

  it("rebuilds a mid-stream assistant message from the snapshot alone", () => {
    const state = replaceFromSnapshot(
      snapshot({
        attempt: {
          attempt_id: "a1",
          phase: { type: "running" },
          turn: 1,
          execution_settings: null,
          model: attemptModel("alpha/model-a"),
          in_flight: {
            message_id: "m9",
            blocks: [
              { type: "reasoning", block_index: 0, text: "thinking" },
              { type: "text", block_index: 1, text: "partial" },
              {
                type: "tool_call",
                block_index: 2,
                call_id: "c1",
                tool_id: "tool-bash",
                name: "bash",
                arguments: '{"cmd":',
              },
            ],
          },
        },
      }),
      runtimeCursor(5),
    );

    const streaming = streamingOf(state);
    assert.ok(streaming);
    assert.deepEqual(
      streaming.blocks.map((block) => block.kind),
      ["reasoning", "text", "tool_call"],
    );
  });

  it("carries the frozen attempt model straight off attempt_started", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
    ]);

    assert.equal(state.attempt?.attemptId, "a1");
    assert.equal(state.attempt?.model!.primary.model, "alpha/model-a");
    assert.equal(state.attempt?.phase.type, "running");
  });

  it("updates turn and normalized usage incrementally and reconstructs the same values", () => {
    const usage = {
      input_tokens: "10",
      output_tokens: "4",
      total_tokens: "14",
      details: { cached_input_tokens: "2" },
    };
    const incremental = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "attempt_turn_updated", attempt_id: "a1", turn: 1 },
      { type: "attempt_turn_updated", attempt_id: "a1", turn: 2 },
      { type: "attempt_usage_updated", attempt_id: "a1", usage },
    ]);

    assert.equal(incremental.attempt?.turn, 2);
    assert.deepEqual(incremental.attempt?.lastUsage, usage);

    const repaired = replaceFromSnapshot(
      snapshot({
        attempt: {
          attempt_id: "a1",
          phase: { type: "running" },
          turn: 2,
          last_usage: usage,
          execution_settings: null,
          model: attemptModel("alpha/model-a"),
        },
      }),
      incremental.cursor,
    );
    assert.equal(repaired.attempt?.turn, incremental.attempt?.turn);
    assert.deepEqual(repaired.attempt?.lastUsage, incremental.attempt?.lastUsage);
  });

  it("accumulates streaming text, reasoning, and refusal as distinct kinds", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "assistant_message_started", attempt_id: "a1", message_id: "m1" },
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'reasoning',delta:"let me "}, 0, 1),
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'reasoning',delta:"think"}, utf8Length(["let me "].join('')), 2),
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:1,kind:'text',delta:"Hello"}, 0, 1),
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:1,kind:'text',delta:" world"}, utf8Length(["Hello"].join('')), 2),
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:2,kind:'refusal',delta:"I cannot"}, 0, 1),
    ]);

    const streaming = streamingOf(state);
    assert.ok(streaming);
    assert.deepEqual(streaming.blocks, [
      { kind: "reasoning", blockIndex: 0, text: "let me think" },
      { kind: "text", blockIndex: 1, text: "Hello world" },
      { kind: "refusal", blockIndex: 2, text: "I cannot" },
    ]);
    // Reasoning and refusal are never flattened into assistant text.
    assert.equal(
      streaming.blocks.filter((block) => block.kind === "text").length,
      1,
    );
  });

  it("keeps block identity from block_index, not from arrival order", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "assistant_message_started", attempt_id: "a1", message_id: "m1" },
      // Interleaved blocks: index 1 opens before index 0 finishes.
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'text',delta:"A"}, 0, 1),
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:1,kind:'text',delta:"B"}, 0, 1),
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'text',delta:"A2"}, utf8Length(["A"].join('')), 2),
    ]);

    const streaming = streamingOf(state);
    assert.deepEqual(
      streaming?.blocks.map((block) =>
        block.kind === "tool_call" ? block.name : block.text,
      ),
      ["AA2", "B"],
    );
  });

  it("replaces the streaming message with the committed one", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "assistant_message_started", attempt_id: "a1", message_id: "m1" },
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'text',delta:"hi"}, 0, 1),
      {
        type: "message_committed",
        attempt_id: "a1",
        message: assistantMessage("m1", "hi"),
        transcript_cursor: transcriptCursor(1),
      },
    ]);

    assert.equal(streamingOf(state), undefined);
    assert.equal(state.transcript.length, 1);
    assert.equal(state.transcript[0]?.kind, "committed");
  });

  it("renders committed human and runtime-originated inbound distinctly", () => {
    const state = fold(initial(), [
      {
        type: "message_committed",
        message: userMessage("m1", "from a human"),
        transcript_cursor: transcriptCursor(1),
      },
      {
        type: "message_committed",
        message: runtimeInbound("m2", "background work finished"),
        transcript_cursor: transcriptCursor(2),
      },
    ]);

    const sources = state.transcript.map((entry) =>
      entry.kind === "committed" && entry.message.role === "user"
        ? entry.message.source
        : undefined,
    );
    assert.deepEqual(sources, ["human", "runtime"]);
  });

  it("execution observations cannot manufacture an unknown Tool occurrence", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "tool_execution_started", attempt_id: "a1", tool_call_id: "c1", tool_id: "tool-bash" },
      { type: "tool_execution_progress", attempt_id: "a1", tool_call_id: "c1", tool_id: "tool-bash", progress: { message: "running" } },
    ]);
    assert.deepEqual(state.attempt?.foreground, []);
  });

  it("tracks foreground tool lifecycle by logical call identity", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      {type:"assistant_message_started",attempt_id:"a1",message_id:"m1"},
      { type: "tool_call_started", position: 0, foreground_position: 0, attempt_id: "a1", message_id: "m1", block_index: 2, call: { id: "c1", tool_id: "tool-bash", name: "bash" } },
      {
        type: "tool_execution_started",
        attempt_id: "a1",
        tool_call_id: "c1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:2},
        tool_id: "tool-bash",
      },
      {
        type: "tool_execution_progress",
        attempt_id: "a1",
        tool_call_id: "c1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:2},
        tool_id: "tool-bash",
        progress: { message: "halfway", completed: 1, total: 2 },
      },
      {
        type: "tool_execution_settled",
        attempt_id: "a1",
        tool_call_id: "c1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:2},
        tool_id: "tool-bash",
        result: toolResult(),
      },
    ]);

    assert.equal(state.attempt?.foreground.length, 1);
    const execution = state.attempt?.foreground[0];
    assert.equal(execution?.call_id, "c1");
    assert.equal(execution?.message_id, "m1");
    assert.equal(execution?.block_index, 2);
    assert.equal(execution?.state.type, "settled");
  });

  it("keeps parallel foreground calls on their own identities", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      {type:"assistant_message_started",attempt_id:"a1",message_id:"m1"},
      { type: "tool_call_started", position: 0, foreground_position: 0, attempt_id: "a1", message_id: "m1", block_index: 0, call: { id: "c1", tool_id: "t1", name: "one" } },
      { type: "tool_call_started", position: 1, foreground_position: 1, attempt_id: "a1", message_id: "m1", block_index: 1, call: { id: "c2", tool_id: "t2", name: "two" } },
      { type: "tool_execution_started", attempt_id: "a1", tool_call_id: "c1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:0}, tool_id: "t1" },
      { type: "tool_execution_started", attempt_id: "a1", tool_call_id: "c2", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:1}, tool_id: "t2" },
      // The second call settles first; the first must not be corrupted.
      {
        type: "tool_execution_settled",
        attempt_id: "a1",
        tool_call_id: "c2", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:1},
        tool_id: "t2",
        result: toolResult(),
      },
    ]);

    const byId = new Map(
      state.attempt?.foreground.map((entry) => [entry.call_id, entry.state.type]),
    );
    assert.deepEqual([...byId], [
      ["c1", "running"],
      ["c2", "settled"],
    ]);
  });

  it("routes detached progress to background, not to the foreground list", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      {
        type: "tool_execution_progress",
        attempt_id: "a1",
        tool_call_id: "c1",
        tool_id: "tool-background",
        execution_id: "exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb",
        progress: { message: "detached" },
      },
    ]);

    assert.deepEqual(state.attempt?.foreground, []);
  });

  it("keeps background executions alive independently of the transcript", () => {
    let state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      {
        type: "job_updated", position:0,
        job: backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running"),
      },
      {
        type: "attempt_settled",
        attempt_id: "a1",
        outcome: { type: "completed", finish_reason: { type: "stop" } },
      },
    ]);

    // The attempt settled; the conversation-owned execution did not.
    assert.equal(state.jobs.length, 1);
    assert.equal(state.jobs[0]?.state, "running");

    state = fold(state, [
      {
        type: "job_updated", position:0,
        job: backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "succeeded", {
          result: toolResult(),
        }),
      },
      {
        type: "message_committed",
        message: runtimeInbound("m9", "bash finished"),
        transcript_cursor: transcriptCursor(1),
      },
    ]);

    assert.equal(state.jobs.length, 1, "updates replace, never duplicate");
    assert.equal(state.jobs[0]?.state, "succeeded");
    assert.equal(state.transcript.length, 1);
  });

  it("folds the native terminal receipt for a never-started call beside its canonical ToolMessage", () => {
    const result = toolResult({
      status: {
        type: "cancelled",
        reason: "runtime_shutdown",
        phase: "before_start",
      },
    });
    const message = toolMessage("m2", "c1", "tool-bash", result);
    const assembled = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      {type:"assistant_message_started",attempt_id:"a1",message_id:"m1"},
      {
        type: "tool_call_started", position: 0, foreground_position: 0,
        attempt_id: "a1",
        message_id: "m1",
        block_index: 0,
        call: { id: "c1", tool_id: "tool-bash", name: "bash" },
      },
    ]);
    const incremental = fold(assembled, [
      {type:"tool_execution_settled",attempt_id:"a1",tool_call_id:"c1",tool_id:"tool-bash",occurrence:{locator:{type:"by_message_id",message_id:"m1"},block_index:0},result},
      {
        type: "message_committed",
        attempt_id: "a1",
        message,
        transcript_cursor: transcriptCursor(1),
      },
      {
        type: "attempt_settled",
        attempt_id: "a1",
        outcome: { type: "cancelled", reason: "runtime_shutdown" },
      },
    ]);

    const fresh = replaceFromSnapshot(
      snapshot({
        messages: [message],
        attempt: attemptView({
          turn: 0,
          phase: {
            type: "settled",
            outcome: { type: "cancelled", reason: "runtime_shutdown" },
          },
          foreground: [
            {...foreground("c1", "tool-bash", "bash", {
              type: "settled",
              arguments: "",
              result,
            }), message_id: "m1", occurrence:{locator:{type:"by_message_id",message_id:"m1"},block_index:0},assembly_complete:false,metadata_ref:undefined },
          ],
        }),
      }),
      incremental.cursor,
    );

    // A live commit carries its committing attempt for streaming cleanup;
    // the durable transcript page intentionally does not. Compare the
    // canonical transcript facts that both views expose.
    const canonicalTranscript = (state: PresentationState) =>
      state.transcript.map((entry) => {
        if (entry.kind !== "committed") {
          return entry;
        }
        const { attemptId: _attemptId, ...canonical } = entry;
        return canonical;
      });
    assert.deepEqual(canonicalTranscript(incremental), canonicalTranscript(fresh));
    // Optional wire fields may be absent in a live fold but materialize as
    // `undefined` while rebuilding the same view from a snapshot.
    const comparableAttempt = (state: PresentationState) => {
      const attempt = state.attempt;
      if (attempt === undefined) {
        return undefined;
      }
      return {
        attemptId: attempt.attemptId,
        phase: attempt.phase,
        turn: attempt.turn,
        ...(attempt.lastUsage === undefined
          ? {}
          : { lastUsage: attempt.lastUsage }),
        model: attempt.model,
        foreground: attempt.foreground,
      };
    };
    assert.deepEqual(comparableAttempt(incremental), comparableAttempt(fresh));
    assert.equal(incremental.attempt?.foreground.length, 1);
    assert.deepEqual(incremental.attempt?.foreground[0]?.state, {
      type: "settled",
      arguments: "",
      result,
    });

    // A late live lifecycle settlement cannot replace the canonical result,
    // so the reducer's at-most-once rule also holds for an out-of-order
    // stream. The TUI copies the typed phase; it never derives one.
    const afterLateEvent = fold(incremental, [
      {
        type: "tool_execution_settled",
        attempt_id: "a1",
        tool_call_id: "c1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:0},
        tool_id: "tool-bash",
        result: toolResult(),
      },
    ]);
    assert.deepEqual(afterLateEvent.attempt, incremental.attempt);
  });

  it("folds inbound enqueue and finite drain from runtime facts", () => {
    let state = fold(initial(), [
      {
        type: "inbound_enqueued",
        sequence: "1",
        message: userMessage("m1", "first"),
      },
      {
        type: "inbound_enqueued",
        sequence: "2",
        message: userMessage("m2", "second"),
      },
    ]);
    assert.equal(state.inbound.pending?.length, 2);

    state = fold(state, [
      {
        type: "inbound_drained",
        watermark: "1",
        count: 1,
        message_ids: ["m1"],
      },
    ]);

    // The drain is finite: post-watermark arrivals wait for the next one.
    assert.deepEqual(
      state.inbound.pending?.map((item) => item.sequence),
      ["2"],
    );
    assert.deepEqual(state.inbound.last_drain, { watermark: "1", count: 1 });
  });

  it("folds Agent Status without composing one", () => {
    const status = agentStatus({
      status_message_id: "status-1",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
      sections: [temporalSection("2026-08-14T00:00:00Z")],
      rendered: "## Status\ncurrent time: 2026-08-14",
    });
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status },
    ]);

    // The rendered form comes from the runtime's own composition and is
    // carried, never parsed.
    assert.deepEqual(state.statuses, [status]);
    assert.equal(state.statuses[0]?.rendered, status.rendered);
  });

  it("folds an Agent Status opportunity set without FreshInbound", () => {
    const status = agentStatus({
      status_message_id: "status-1",
      opportunities: {
        post_tool_batch: { transcript_anchor: transcriptCursor(4) },
      },
    });
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status },
    ]);

    assert.equal(state.statuses[0]?.opportunities.fresh_inbound, undefined);
    assert.deepEqual(agentStatusAnchor(status), {
      kind: "transcript_position",
      cursor: transcriptCursor(4),
    });
  });

  it("gives a doubly-eligible composition the FreshInbound anchor only", () => {
    const status = agentStatus({
      status_message_id: "status-combined",
      opportunities: {
        fresh_inbound: { target_message_id: "m1" },
        post_tool_batch: { transcript_anchor: transcriptCursor(6) },
      },
    });
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status },
    ]);

    assert.deepEqual(state.statuses[0]?.opportunities, status.opportunities);
    assert.equal(state.statuses[0]?.status_message_id, "status-combined");
    // One composition, one anchor: the explicit message identity wins over
    // the position, so nothing can draw it twice.
    assert.deepEqual(agentStatusAnchor(status), {
      kind: "inbound_message",
      messageId: "m1",
    });
  });

  it("folds the bounded Todo Agent Status section", () => {
    const status = agentStatus({
      status_message_id: "status-todo",
      turn: 2,
      opportunities: { post_tool_batch: { transcript_anchor: transcriptCursor(2) } },
      sections: [
        todoSection({
          current: {
            id: "7",
            subject: "Review the boundary",
            active_form: "Reviewing the boundary",
            status: "in_progress" as const,
            blocked: false,
          },
          active_count: 1,
          completed_count: 3,
          deleted_count: 1,
        }),
      ],
      rendered: "## Todo\n- Review the boundary",
    });
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a1", turn: 2, status },
    ]);

    assert.deepEqual(state.statuses[0]?.sections, status.sections);
    assert.deepEqual(state.statuses[0]?.opportunities, status.opportunities);
  });

  it("keeps an earlier Agent Status when a later attempt starts", () => {
    const first = agentStatus({
      status_message_id: "status-1",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
    });
    const second = agentStatus({
      status_message_id: "status-2",
      attempt_id: "a2",
      opportunities: { fresh_inbound: { target_message_id: "m2" } },
    });
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status: first },
      {
        type: "attempt_settled",
        attempt_id: "a1",
        outcome: { type: "completed", finish_reason: { type: "stop" } },
      },
      { type: "attempt_started", execution_settings: null, attempt_id: "a2", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a2", turn: 1, status: second },
    ]);

    // A composed status is a historical fact of the conversation: a later
    // attempt neither retracts nor relocates it.
    assert.deepEqual(state.statuses, [first, second]);
    assert.deepEqual(agentStatusAnchor(first), {
      kind: "inbound_message",
      messageId: "m1",
    });
  });

  it("keeps one presentation item when a composition is replayed", () => {
    const status = agentStatus({
      status_message_id: "status-1",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
    });
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status },
    ]);

    assert.equal(state.statuses.length, 1);
  });

  it("rebuilds the Agent Status window from a snapshot alone", () => {
    const first = agentStatus({
      status_message_id: "status-1",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
    });
    const second = agentStatus({
      status_message_id: "status-2",
    });
    const folded = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status: first },
      { type: "agent_status_composed", attempt_id: "a1", turn: 2, status: second },
    ]);

    // A repair derives the window from the snapshot only: the state being
    // replaced contributes nothing, so a fresh client and a live one agree.
    const repaired = replaceFromSnapshot(
      snapshot({ statuses: [first, second] }),
      runtimeCursor(9),
    );
    assert.deepEqual(repaired.statuses, folded.statuses);

    const fromPopulated = replaceFromSnapshot(
      snapshot({ statuses: [second] }),
      runtimeCursor(10),
    );
    assert.deepEqual(fromPopulated.statuses, [second]);
  });

  it("folds a capability revision swap", () => {
    const state = fold(initial(), [
      { type: "capability_updated", capabilities: capabilities(7) },
    ]);
    assert.equal(state.capabilities.revision, "7");
    assert.equal(state.capabilities.tools?.length, 2);
  });

  it("marks runtime drain without inventing a settlement event", () => {
    const state = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "runtime_shutdown" },
    ]);

    assert.equal(state.runtimeShutdown, true);
    // The projection event marks admission closure; the runtime owns the
    // later cancellation and terminal settlement facts.
    assert.equal(state.attempt?.phase.type, "running");
  });

  it("derives the shutdown marker directly from an authoritative snapshot", () => {
    const state = replaceFromSnapshot(
      snapshot({ shutting_down: true }),
      runtimeCursor(8),
    );
    assert.equal(state.runtimeShutdown, true);
  });

  it("records every attempt settlement kind faithfully", () => {
    const outcomes = [
      { type: "completed" as const, finish_reason: { type: "stop" as const } },
      { type: "cancelled" as const, reason: "user_requested" as const },
      { type: "timed_out" as const },
      { type: "limit_exceeded" as const, limit: "max_turns" as const },
      {
        type: "failed" as const,
        error: {
          type: "model" as const,
          kind: "rate_limit" as const,
          message: "slow down",
          retry_after_ms: "1000",
        },
      },
    ];

    for (const outcome of outcomes) {
      const state = fold(initial(), [
        { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
        { type: "attempt_settled", attempt_id: "a1", outcome },
      ]);
      assert.deepEqual(
        state.attempt?.phase,
        { type: "settled", outcome },
        `outcome ${outcome.type}`,
      );
    }
  });

  it("fails closed if a caller bypasses protocol event validation", () => {
    assert.throws(
      () =>
        reduce(initial(), {
          cursor: runtimeCursor(42),
          event: { type: "future_variant" } as unknown as RuntimeClientEvent,
        }),
      // The shared native fold is the first authority to see the variant.
      /Unknown Runtime Client event/,
    );
  });

  it("fails closed for a visible Assistant commit without a transcript cursor", () => {
    const accepted = fold(initial(), [
      {
        type: "message_committed",
        message: assistantMessage("accepted", "kept"),
        transcript_cursor: transcriptCursor(1),
      },
    ]);
    const before = accepted.transcript.map((entry) => ({ ...entry }));

    assert.throws(
      () =>
        reduce(accepted, {
          cursor: runtimeCursor(42),
          event: {
            type: "message_committed",
            message: assistantMessage("missing-assistant-cursor", "bad"),
          },
        }),
      /visible transcript message is missing/,
    );
    assert.equal(accepted.cursor, "1", "the failed event never advances the cursor");
    assert.deepEqual(accepted.transcript, before, "the accepted state is unchanged");
  });

  it("fails closed for a visible Tool commit without a transcript cursor", () => {
    assert.throws(
      () =>
        reduce(initial(), {
          cursor: runtimeCursor(42),
          event: {
            type: "message_committed",
            message: toolMessage("missing-tool-cursor", "call-1", "tool-read"),
          },
        }),
      /visible transcript message is missing/,
    );
  });

  it("fails closed for an ordinary User commit without a transcript cursor", () => {
    assert.throws(
      () =>
        reduce(initial(), {
          cursor: runtimeCursor(42),
          event: {
            type: "message_committed",
            message: userMessage("missing-user-cursor", "bad"),
          },
        }),
      /visible transcript message is missing/,
    );
  });

  it("keeps a hidden Context commit out of the transcript without a cursor", () => {
    const state = reduce(initial(), {
      cursor: runtimeCursor(7),
      event: {
        type: "message_committed",
        message: contextUserMessage("hidden-context", "runtime status"),
      },
    });

    assert.equal(state.cursor, "7");
    assert.equal(state.transcript.length, 0);
  });

  it("rejects a hidden Context commit carrying a contradictory cursor", () => {
    const state = initial();
    assert.throws(
      () =>
        reduce(state, {
          cursor: runtimeCursor(42),
          event: {
            type: "message_committed",
            message: contextUserMessage("hidden-context", "runtime status"),
            transcript_cursor: transcriptCursor(8),
          },
        }),
      /hidden Context message must not carry/,
    );
    assert.equal(state.cursor, "0");
    assert.equal(state.transcript.length, 0);
  });

  it("displays the user message at adoption after intervening assistant output", () => {
    const message = userMessage("queued", "follow-up");
    const pending = fold(initial(), [{ type: "inbound_enqueued", sequence: "1", message }]);
    assert.deepEqual(pending.transcript, []);
    assert.equal(pending.inbound.pending?.[0]?.message.id, message.id);
    const adopted = fold(pending, [
      { type: "message_committed", message: assistantMessage("reply", "first reply"), transcript_cursor: transcriptCursor(1) },
      { type: "inbound_drained", watermark: "1", count: 1, message_ids: [message.id] },
      { type: "message_committed", message, transcript_cursor: transcriptCursor(2) },
    ]);
    assert.deepEqual(adopted.transcript.map(row => row.kind === "committed" && row.messageId), ["reply", "queued"]);
  });

  it("does not carry local semantic state through an authoritative repair", () => {
    const repaired = replaceFromSnapshot(
      snapshot({
        messages: [userMessage("m1", "queued")],
        model: sessionModel("beta/model-b"),
      }),
      runtimeCursor(100),
    );

    assert.equal(repaired.cursor, "100");
    assert.equal(repaired.transcript.length, 1);
    assert.equal(repaired.attempt, undefined, "the snapshot is authoritative");
    assert.equal("notices" in repaired, false);
  });

  it("is reconstructable from a snapshot alone", () => {
    // Drive a rich incremental sequence, then prove the same authoritative
    // snapshot yields the same meaningful state without any of that history.
    const streamed = fold(initial(), [
      { type: "attempt_started", execution_settings: null, attempt_id: "a1", model: attemptModel("alpha/model-a") },
      { type: "assistant_message_started", attempt_id: "a1", message_id: "m2" },
      contentAdvance({attempt_id:"a1",message_id:"m2",block_index:0,kind:'text',delta:"hi"}, 0, 1),
      {
        type: "message_committed",
        attempt_id: "a1",
        message: assistantMessage("m2", "hi"),
        transcript_cursor: transcriptCursor(1),
      },
      {
        type: "attempt_settled",
        attempt_id: "a1",
        outcome: { type: "completed", finish_reason: { type: "stop" } },
      },
    ]);

    const repaired = replaceFromSnapshot(
      snapshot({
        messages: [assistantMessage("m2", "hi")],
        attempt: {
          attempt_id: "a1",
          phase: {
            type: "settled",
            outcome: { type: "completed", finish_reason: { type: "stop" } },
          },
          turn: 1,
          execution_settings: null,
          model: attemptModel("alpha/model-a"),
        },
      }),
      streamed.cursor,
    );

    assert.equal(repaired.transcript.length, streamed.transcript.length);
    assert.deepEqual(repaired.attempt?.phase, streamed.attempt?.phase);
    assert.equal(repaired.attempt?.model!.primary.model, "alpha/model-a");
  });
});


it("goal351 folds every durable Goal phase change at its stream cursor", () => {
  const goal: import("../src/protocol/app-server.ts").RuntimeClientGoalSnapshot = {
    reference: { id: "goal-1", revision: "1" }, objective: "Deliver", phase: "active",
    blocked_reason: null, autonomous_round_budget: 2, autonomous_rounds_consumed: 0,
    origin: { kind: "runtime_control" }, last_round_message_id: null,
    objective_deferred:false,blocked_reason_deferred:false,last_round_message_id_deferred:false,fields:[],
  };
  const paused = { ...goal, reference: { id: "goal-1", revision: "2" }, phase: "paused" as const };
  const seed = snapshot({ goal: { current: null } });
  const initialState = replaceFromSnapshot(seed, runtimeCursor(0));
  const created = fold(initialState, [{ type: "goal_changed", view: { current: goal } }]);
  const stopped = fold(created, [{ type: "goal_changed", view: { current: paused } }]);
  assert.equal(initialState.goal?.current, null);
  // Issue #351: every folded Goal change is a durable phase/revision change.
  // The view has no activation member, so no cut can describe an Active Goal
  // that is not actually active.
  assert.equal(created.goal?.current?.phase, "active");
  assert.equal(stopped.goal?.current?.phase, "paused");
  assert.ok(!Object.hasOwn(stopped.goal!, "armed"));
  assert.ok(stopped.cursor > created.cursor);
  assert.deepEqual(replaceFromSnapshot(snapshot({ goal: stopped.goal }), stopped.cursor).goal, stopped.goal);
});


it('T14 T19 canonical Tool result commitment is separate from execution-terminal settlement', () => {
  const result=toolResult();
  const occurrence={locator:{type:'by_message_id' as const,message_id:'m1'},block_index:0};
  const started=fold(initial(),[
    {type:'attempt_started',attempt_id:'a1',execution_settings:null,model:attemptModel('alpha/model-a')},
    {type:'assistant_message_started',attempt_id:'a1',message_id:'m1',request_id:'r1'},
    {type:'tool_call_started',position:0,foreground_position:0,attempt_id:'a1',message_id:'m1',block_index:0,call:{id:'call',tool_id:'tool',name:'native Tool'}},
    {type:'tool_call_assembled',position:0,foreground_position:0,attempt_id:'a1',message_id:'m1',block_index:0,call:{id:'call',tool_id:'tool',name:'native Tool',arguments:{arguments:{}}},arguments_json:'{"arguments":{}}'},
    {type:'tool_execution_started',attempt_id:'a1',tool_call_id:'call',tool_id:'tool',occurrence},
  ]);
  const committed=fold(started,[{result_deferred:false,type:'tool_result_committed',attempt_id:'a1',occurrence,result,result_metadata_ref:null}]);
  assert.equal(committed.attempt?.foreground[0]?.state.type,'running');
  assert.deepEqual(committed.attempt?.foreground[0]?.committed_result,result);
  const settled=fold(committed,[{type:'tool_execution_settled',attempt_id:'a1',tool_call_id:'call',tool_id:'tool',occurrence,result}]);
  assert.equal(settled.attempt?.foreground[0]?.state.type,'settled');
  assert.deepEqual(settled.attempt?.foreground[0]?.committed_result,result);
});


it('T14 T17 native Trace read-domain head remains in the locally Applied checkpoint', () => {
  const initial = snapshot();
  const state = replaceFromSnapshot(checkpointSnapshot(checkpoint(initial)), '0');
  const trace: import('../../protocol/app-server/v87.ts').TracePage = {records: [{
    id: 'request:J1', position: 'native-trace-1', kind: 'request', state: 'running', fields: [], collections: [],
    location: {attempt_id: 'attempt-1', step_id: 'turn-1'}, timing: {started_at: '2026-01-01T00:00:00Z'},
    calls: [], attachments: [], has_detail: true, truncated: false,
  }]};
  const next = reduce(state, {cursor: '1', event: {type: 'read_domains_updated', transcript: initial.transcript, trace, occupancy: null, todos: null}});
  assert.deepEqual(presentationCheckpoint(next)?.snapshot.trace, trace);
  assert.equal(next.cursor, '1');
  assert.deepEqual(next.attempt, state.attempt);
});

it('T14 T19 deferred publication settlement retains source facts without settling execution', () => {
  const initial = snapshot({attempt: attemptView({attempt_id:'attempt-1'})});
  const state = replaceFromSnapshot(checkpointSnapshot(checkpoint(initial)), '0');
  const sourceCut: import('../../protocol/app-server/v87.ts').ObservationReadCut = {
    read: {conversation_id: initial.conversation_id, journal:'0', transcript:'1', mutation_revision:'0', ledger_through:'0', surface_revision:'0', transcript_total:'1', pending_through:'0', pending_total:'0'},
    ledger_through:'0', transcript_total:'1', surface_revision:'0', inherited_through:'0',
  };
  const settlement = {stream_id:null, message_id:null, attempt_id:'attempt-1', turn_id:'turn-1', request_id:'request-1', kind:'incomplete' as const, settled_at:'2026-01-01T00:00:00Z', block_count:'100'};
  const record = {settlement, transcript_cursor:'1', read_cut:sourceCut};
  const next = reduce(state, {cursor:'1', event: {type:'assistant_publication_deferred_settled', attempt_id:'attempt-1', audit:null,
    settlement, settlement_head:[record],
    transcript_cursor:'1', read_cut:sourceCut, content:[], collections:[],
  }});
  assert.equal(next.attempt?.phase.type, state.attempt?.phase.type);
  assert.deepEqual(next.publicationSettlements, [record]);
  assert.deepEqual(presentationCheckpoint(next)?.snapshot.publication_settlements, [record]);
  assert.deepEqual(next.deferredTranscriptEntries, state.deferredTranscriptEntries);
  const repaired = replaceFromSnapshot(checkpointSnapshot(presentationCheckpoint(next)!), next.cursor);
  assert.deepEqual(repaired.publicationSettlements, next.publicationSettlements);
  assert.equal(repaired.attempt?.phase.type, next.attempt?.phase.type);
});
