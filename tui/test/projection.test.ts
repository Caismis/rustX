import { compactionNotice } from '../src/ui/components/status.ts';
import { checkpointSnapshot } from '../../protocol/app-server/projection.ts';
import { checkpoint } from './support/fixtures.ts';

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  mergeTranscriptPage,
  presentationCheckpoint,
  replaceFromSnapshot,
} from "../src/presentation/projection.ts";
import type { PresentationState, StreamingMessage } from "../src/presentation/state.ts";

import {
  assistantMessage,
  approvalInteraction,
  attemptModel,
  attemptView,
  backgroundExecution,
  capabilities,
  sessionModel,
  questionnaireInteraction,
  runtimeCursor,
  snapshot,
  transcriptCursor,
  userMessage,
  foreground,
  toolResult,
} from "./support/fixtures.ts";

function streamingOf(state: PresentationState): StreamingMessage | undefined {
  return state.transcript.find(
    (entry): entry is StreamingMessage => entry.kind === "streaming",
  );
}

const initial = () => replaceFromSnapshot(snapshot(), runtimeCursor(0));

describe("presentation projection", () => {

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

  it("orders current and paged facts by durable cursor", () => {
    const state = replaceFromSnapshot(snapshot({transcript:{entries:[
      {cursor:"11",item:{type:"message",message:assistantMessage("message-b","B")}},
      {cursor:"10",item:{type:"message",message:userMessage("message-a","A")}},
    ]}}),"41",initial());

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

  });

  it("installs a pending edit and background job from the same view", () => {
    const seed = snapshot();
    const state = replaceFromSnapshot(seed, runtimeCursor(0));
    const message = { id: "queued", content: [{ type: "text" as const, text: "first" }], source: "human" as const, kind: "message" as const };
    const job=backgroundExecution("job-1","running");
    const view=snapshot({jobs:[job],inbound:{pending:[{sequence:"1",revision:"1",message:{...message,content:[{type:"text",text:"edited"}]}}]}});
    const next=replaceFromSnapshot(view,"7",state);
    assert.deepEqual(next.jobs,[job]);
    assert.deepEqual(state.jobs,[]);
    assert.deepEqual(next.inbound.pending?.map(item => item.revision), ["1"]);
    assert.deepEqual(next.transcript, []);
    assert.deepEqual(next.inbound.pending?.[0]?.message.content, [{ type: "text", text: "edited" }]);
    const removed=replaceFromSnapshot(snapshot({jobs:[job]}),"12",next);
    assert.deepEqual(removed.inbound.pending,[]);
    assert.deepEqual(removed.transcript, []);
  });

  for (const interaction of [approvalInteraction(),questionnaireInteraction()]) {
    it("shows and retires a current "+interaction.request.kind.type+" without changing approval mode",()=>{
      const pending=replaceFromSnapshot(snapshot({pending_interactions:[interaction]}),"9",initial());
      assert.deepEqual(pending.pendingInteractions,[interaction]);
      assert.equal(pending.effectiveApprovalMode,"plan");
      const settled=replaceFromSnapshot(snapshot(),"27",pending);
      assert.deepEqual(settled.pendingInteractions,[]);
      assert.deepEqual(pending.pendingInteractions,[interaction]);
    });
  }

  it("preserves committed compaction diagnostics across a fresh attachment", () => {
    const state = replaceFromSnapshot(snapshot({
        context: {
          compaction_in_progress: false,
          compaction_count: 2,
          compaction_operations: [{ live: false, status: { operation_id: 'previous-failure', admission_generation: '1', phase: 'failed',
            accepted_fragments: 0, diagnostic: 'previous failure', triggering_attempt_id: null, waiting_attempt_id: 'blocked-attempt' } }],
          latest_compaction: {
            operation_id: "compaction-operation-2",
            generation: "2",
            checkpoint_id: "conv_be682c07-c8cf-7a0f-9f06-17a4288267dd",
            activation_id: "7",
            tokens_before: { input_tokens: "4700", source: "estimated" },
            estimated_tokens_after: "1800",
          },
        },
    }),"71",initial());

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

  it('preserves a failure first seen with a checkpoint of unknown relative order', () => {
    const context = { compaction_in_progress: false, compaction_count: 1, latest_compaction: {
      operation_id: 'manual', generation: '1', checkpoint_id: 'new-checkpoint', activation_id: '1',
      tokens_before: { input_tokens: '50', source: 'estimated' as const }, estimated_tokens_after: '10',
    }, compaction_operations: [{ live: false, status: { operation_id: 'unseen', admission_generation: '2', phase: 'failed' as const,
      accepted_fragments: 0, diagnostic: 'unseen summary failure', triggering_attempt_id: null, waiting_attempt_id: 'blocked-attempt' } }] };
    const cursor = runtimeCursor(1);
    const next=replaceFromSnapshot(snapshot({context}),cursor,initial());
    assert.match(compactionNotice(next)!, /unseen summary failure/);
  });

  it('preserves a first-seen failure on replacement and cold attach', () => {
    const failed = { live: false, status: { operation_id: 'old', admission_generation: '1', phase: 'failed' as const,
      accepted_fragments: 0, diagnostic: 'unknown order', triggering_attempt_id: null, waiting_attempt_id: 'blocked-attempt' } };
    const context = { compaction_in_progress: false, compaction_count: 1, latest_compaction: {
      operation_id: 'manual', generation: '1', checkpoint_id: 'new-checkpoint', activation_id: '1',
      tokens_before: { input_tokens: '50', source: 'estimated' as const }, estimated_tokens_after: '10',
    }, compaction_operations: [failed] };
    assert.match(compactionNotice(replaceFromSnapshot(snapshot({ context }), runtimeCursor(1)))!, /unknown order/);
    assert.match(compactionNotice(replaceFromSnapshot(snapshot({context}),"1",initial()))!,/unknown order/);
  });

  it('retains dismissals across checkpoint repairs and preserves newer and unknown failures', () => {
    const operation = (id: string, generation: string, phase: 'failed' | 'committed' = 'failed') => ({
      live: false, status: { operation_id: id, admission_generation: generation, phase, accepted_fragments: 0,
        diagnostic: phase === 'failed' ? `${id} failure` : null, triggering_attempt_id: null, waiting_attempt_id: 'blocked-attempt' },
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
    state = replaceFromSnapshot(snapshot({context:second}),cursor,state);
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

  it("retires streaming output when the committed occurrence replaces it",()=>{
    const streaming=replaceFromSnapshot(snapshot({attempt:attemptView({
      in_flight:{message_id:"m1",blocks:[
        {type:"reasoning",block_index:7,text:"thinking"},
        {type:"refusal",block_index:4,text:"refusal"},
        {type:"text",block_index:8,text:"answer"},
      ]},
    })}),"1");
    assert.deepEqual(streamingOf(streaming)?.blocks.map(row=>[row.kind,row.blockIndex]),[
      ["reasoning",7],["refusal",4],["text",8],
    ]);
    const committed=snapshot({messages:[assistantMessage("m1","answer")]});
    const final=replaceFromSnapshot(committed,"33",streaming);
    assert.deepEqual(final.transcript.map(row=>row.key),["committed:m1"]);
    assert.deepEqual(final.transcript,replaceFromSnapshot(committed,"33").transcript);
  });

  it("keeps the tool result and the execution settlement independently observable",()=>{
    const canonical=toolResult();
    const execution=toolResult({status:{type:"timed_out"}});
    const tool={...foreground("call","tool","read",{type:"running",arguments:"{}"}),committed_result:canonical};
    const before=replaceFromSnapshot(snapshot({attempt:attemptView({foreground:[tool]})}),"9");
    const next=replaceFromSnapshot(snapshot({attempt:attemptView({
      foreground:[{...tool,state:{type:"settled",arguments:"{}",result:execution}}],
    })}),"14",before);
    assert.equal(before.attempt?.foreground[0]?.state.type,"running");
    assert.deepEqual(before.attempt?.foreground[0]?.committed_result,canonical);
    assert.deepEqual(next.attempt?.foreground[0]?.committed_result,canonical);
    assert.deepEqual(next.attempt?.foreground[0]?.state,{type:"settled",arguments:"{}",result:execution});
  });

  it("adopts queued human input at its durable position after intervening output",()=>{
    const message=userMessage("queued","next");
    const pending=replaceFromSnapshot(snapshot({inbound:{pending:[{sequence:"1",revision:"0",message}]}}),"10");
    assert.deepEqual(pending.transcript,[]);
    const adopted=replaceFromSnapshot(snapshot({transcript:{entries:[
      {cursor:"13",item:{type:"message",message:assistantMessage("first","answer")}},
      {cursor:"49",item:{type:"message",message}},
    ]}}),"20",pending);
    assert.deepEqual(adopted.transcript.map(item=>item.key),["committed:first","committed:queued"]);
    assert.deepEqual(adopted.inbound.pending,[]);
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
      const state = replaceFromSnapshot(snapshot({attempt:attemptView({phase:{type:"settled",outcome}})}),"200",initial());
      assert.deepEqual(
        state.attempt?.phase,
        { type: "settled", outcome },
        `outcome ${outcome.type}`,
      );
    }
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

});

it("retains Goal identity and version through activation and pause", () => {
  const goal: import("../src/protocol/app-server.ts").RuntimeClientGoalSnapshot = {
    reference: { id: "goal-1", revision: "1" }, objective: "Deliver", phase: "active", activation: "armed",
    blocked_reason: null, autonomous_round_budget: 2, autonomous_rounds_consumed: 0,
    origin: { kind: "runtime_control" }, last_round_message_id: null,
    objective_deferred:false,blocked_reason_deferred:false,last_round_message_id_deferred:false,fields:[],
  };
  const paused = { ...goal, reference: { id: "goal-1", revision: "2" }, phase: "paused" as const, activation: "disarmed" as const };
  const seed = snapshot({ goal: { current: null } });
  const initialState = replaceFromSnapshot(seed, runtimeCursor(0));
  const created=replaceFromSnapshot(snapshot({goal:{current:goal}}),"1",initialState);
  const stopped=replaceFromSnapshot(snapshot({goal:{current:paused}}),"2",created);
  assert.equal(initialState.goal?.current, null);
  assert.equal(created.goal?.current?.phase, "active");
  assert.equal(created.goal?.current?.activation, "armed");
  assert.equal(stopped.goal?.current?.phase, "paused");
  assert.equal(stopped.goal?.current?.activation, "disarmed");
  assert.ok(stopped.cursor > created.cursor);
  assert.deepEqual(replaceFromSnapshot(snapshot({ goal: stopped.goal }), stopped.cursor).goal, stopped.goal);
});

it('T14 T17 native Trace read-domain head remains in the locally Applied checkpoint', () => {
  const initial = snapshot();
  const state = replaceFromSnapshot(checkpointSnapshot(checkpoint(initial)), '0');
  const trace: import('../../protocol/app-server/v108.ts').TracePage = {records: [{
    id: 'request:J1', position: 'native-trace-1', kind: 'request', state: 'running', fields: [], collections: [],
    location: {attempt_id: 'attempt-1', step_id: 'turn-1'}, timing: {started_at: '2026-01-01T00:00:00Z'},
    calls: [], attachments: [], has_detail: true, truncated: false,
  }]};
  const next = replaceFromSnapshot(checkpointSnapshot(checkpoint({...initial,trace},"1")),"1",state);
  assert.deepEqual(presentationCheckpoint(next)?.snapshot.trace, trace);
  assert.equal(next.cursor, '1');
  assert.deepEqual(next.attempt, state.attempt);
});
