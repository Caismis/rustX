import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  reduce,
  replaceFromSnapshot,
} from "../src/presentation/projection.ts";
import {
  agentStatusAnchor,
  latestAgentStatus,
} from "../src/presentation/selectors.ts";
import type { PresentationState } from "../src/presentation/state.ts";
import type {
  AgentStatusView,
  RuntimeClientEvent,
} from "../src/protocol/app-server.ts";
import {
  agentStatusFacets,
  agentStatusSummary,
  formatStatusTime,
  renderAgentStatusDetail,
} from "../src/ui/components/agent-status.ts";
import {
  agentStatus,
  assistantBlocks,
  assistantMessage,
  backgroundExecution,
  backgroundSection,
  contextUserMessage,
  runtimeCursor,
  snapshot,
  temporalSection,
  todoSection,
  toolCallBlock,
  toolMessage,
  transcriptCursor,
  userMessage,
  nextCursor,
} from "./support/fixtures.ts";
import { stateOf, transcriptText } from "./support/render.ts";
import { renderTranscript } from "../src/ui/components/transcript.ts";
import { defaultPreferences } from "../src/ui/preferences.ts";

function renderBlocks(state: PresentationState) {
  return renderTranscript(state, defaultPreferences());
}

function fold(
  state: PresentationState,
  events: RuntimeClientEvent[],
): PresentationState {
  let current = state;
  let cursor = current.cursor;
  for (const event of events) {
    cursor = nextCursor(cursor);
    current = reduce(current, { cursor, event });
  }
  return current;
}

function annotationIndexes(lines: string[]): number[] {
  return lines
    .map((line, index) => (line.startsWith("◇ status") ? index : -1))
    .filter((index) => index >= 0);
}

describe("Agent Status placement", () => {
  it("renders a FreshInbound status once, beneath the referenced turn", () => {
    const state = stateOf({
      messages: [userMessage("m1", "Help me analyze this issue")],
      statuses: [
        agentStatus({
          status_message_id: "status-1",
          opportunities: { fresh_inbound: { target_message_id: "m1" } },
          sections: [temporalSection("2026-08-14T15:42:00Z"), todoSection({ active_count: 3 })],
        }),
      ],
    });

    const lines = transcriptText(state);
    const anchors = annotationIndexes(lines);
    assert.equal(anchors.length, 1, "one composition renders once");
    const [annotation] = anchors;
    assert.ok(annotation !== undefined);
    assert.match(lines[annotation - 1] ?? "", /Help me analyze this issue/);
    assert.equal(lines[annotation], "◇ status · 15:42 UTC · todo 3");
  });

  it("does not give the annotation the user turn's background band", () => {
    const state = stateOf({
      messages: [userMessage("m1", "hello")],
      statuses: [
        agentStatus({
          status_message_id: "status-1",
          opportunities: { fresh_inbound: { target_message_id: "m1" } },
        }),
      ],
    });

    const blocks = renderBlocks(state);
    const user = blocks.find((block) => block.background === "user");
    assert.ok(user !== undefined, "the human turn keeps its band");
    const annotation = blocks.find((block) =>
      block.key.startsWith("agent-status:"),
    );
    assert.ok(annotation !== undefined);
    assert.equal(
      annotation.background,
      undefined,
      "the annotation is runtime metadata, not part of what the human said",
    );
  });

  it("anchors a PostToolBatch-only status to its published transcript position", () => {
    const state = stateOf({
      messages: [
        userMessage("m1", "go"),
        assistantBlocks("m2", [
          { type: "text", text: "I will inspect the implementation." },
          toolCallBlock("call-1", "tool-read", "read", { path: "src/foo.rs" }),
        ]),
        toolMessage("m3", "call-1", "tool-read"),
        assistantMessage("m4", "The boundary behaves as follows."),
      ],
      statuses: [
        agentStatus({
          status_message_id: "status-batch",
          turn: 2,
          opportunities: { post_tool_batch: { transcript_anchor: transcriptCursor(3) } },
          sections: [todoSection({ active_count: 2 }), backgroundSection([
            backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running"),
          ])],
        }),
      ],
    });

    const lines = transcriptText(state);
    const anchors = annotationIndexes(lines);
    assert.deepEqual(
      anchors.map((index) => lines[index]),
      ["◇ status update · todo 2 · background 1"],
    );
    const [annotation] = anchors;
    assert.ok(annotation !== undefined);
    assert.match(lines[annotation + 1] ?? "", /The boundary behaves as follows/);
  });

  it("keeps a PostToolBatch status above an unrelated inbound accepted after it", () => {
    const state = stateOf({
      messages: [
        userMessage("m1", "go"),
        assistantBlocks("m2", [
          { type: "text", text: "I will inspect the implementation." },
          toolCallBlock("call-1", "tool-read", "read", { path: "src/foo.rs" }),
        ]),
        toolMessage("m3", "call-1", "tool-read"),
        userMessage("m4", "and another thing"),
      ],
      statuses: [
        agentStatus({
          status_message_id: "status-batch",
          turn: 2,
          opportunities: {
            post_tool_batch: { transcript_anchor: transcriptCursor(3) },
          },
          sections: [todoSection({ active_count: 2 })],
        }),
      ],
    });

    const lines = transcriptText(state);
    const annotation = annotationIndexes(lines)[0];
    assert.ok(annotation !== undefined, "the composition is drawn once");
    const unrelated = lines.findIndex((line) =>
      line.includes("and another thing"),
    );
    assert.ok(unrelated >= 0, "the unrelated inbound turn is on screen");
    assert.ok(
      annotation < unrelated,
      "the annotation belongs to the tool batch, not to the later inbound turn",
    );
  });

  it("renders a doubly-eligible composition once, at the FreshInbound anchor", () => {
    const status = agentStatus({
      status_message_id: "status-both",
      opportunities: {
        fresh_inbound: { target_message_id: "m1" },
        post_tool_batch: { transcript_anchor: transcriptCursor(3) },
      },
      sections: [todoSection({ active_count: 1 })],
    });
    const state = stateOf({
      messages: [
        userMessage("m1", "first"),
        assistantMessage("m2", "answer"),
        userMessage("m3", "second"),
      ],
      statuses: [status],
    });

    const lines = transcriptText(state);
    const anchors = annotationIndexes(lines);
    assert.equal(anchors.length, 1, "one composition, one annotation");
    const [annotation] = anchors;
    assert.ok(annotation !== undefined);
    assert.match(lines[annotation - 1] ?? "", /first/);
    assert.deepEqual(agentStatusAnchor(status), {
      kind: "inbound_message",
      messageId: "m1",
    });
  });

  it("keeps an earlier annotation where it was when a later attempt starts", () => {
    const first = agentStatus({
      status_message_id: "status-1",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
      sections: [todoSection({ active_count: 1 })],
    });
    const base = stateOf({
      messages: [userMessage("m1", "first"), userMessage("m2", "second")],
      statuses: [first],
    });
    const before = transcriptText(base);

    const after = fold(base, [
      {
        type: "attempt_started", execution_settings: null,
        attempt_id: "a2",
        model: base.sessionModel!.effective as never,
      },
    ]);
    assert.deepEqual(transcriptText(after), before);
    assert.deepEqual(after.statuses, [first]);
  });

  it("adds a later status at its own anchor without moving the earlier one", () => {
    const first = agentStatus({
      status_message_id: "status-1",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
      sections: [todoSection({ active_count: 1 })],
    });
    const second = agentStatus({
      status_message_id: "status-2",
      attempt_id: "a2",
      opportunities: { fresh_inbound: { target_message_id: "m2" } },
      sections: [todoSection({ active_count: 4 })],
    });
    const state = fold(
      stateOf({
        messages: [userMessage("m1", "first"), userMessage("m2", "second")],
        statuses: [first],
      }),
      [{ type: "agent_status_composed", attempt_id: "a2", turn: 1, status: second }],
    );

    const lines = transcriptText(state);
    const anchors = annotationIndexes(lines);
    assert.deepEqual(
      anchors.map((index) => lines[index]),
      ["◇ status · todo 1", "◇ status · todo 4"],
    );
    assert.match(lines[anchors[0]! - 1] ?? "", /first/);
    assert.match(lines[anchors[1]! - 1] ?? "", /second/);
  });

  it("draws nothing for a status whose anchor is not in the loaded transcript", () => {
    const state = stateOf({
      messages: [userMessage("m2", "second")],
      statuses: [
        agentStatus({
          status_message_id: "status-old",
          opportunities: { fresh_inbound: { target_message_id: "m1" } },
          sections: [todoSection({ active_count: 1 })],
        }),
      ],
    });

    assert.deepEqual(annotationIndexes(transcriptText(state)), []);
  });

  it("does not duplicate a replayed composition", () => {
    const status = agentStatus({
      status_message_id: "status-1",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
      sections: [todoSection({ active_count: 1 })],
    });
    const state = fold(stateOf({ messages: [userMessage("m1", "hi")] }), [
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status },
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status },
    ]);

    assert.equal(state.statuses.length, 1);
    assert.equal(annotationIndexes(transcriptText(state)).length, 1);
  });

  it("keeps the canonical Context(AgentStatus) message out of ordinary rows", () => {
    const hidden = contextUserMessage(
      "status-1",
      "<system-reminder>\nTimezone: UTC\n</system-reminder>",
    );
    const state = stateOf({
      messages: [userMessage("m1", "hello"), hidden],
      transcript: {
        entries: [
          {
            cursor: transcriptCursor(1),
            item: { type: "message", message: userMessage("m1", "hello") },
          },
        ],
      },
      statuses: [
        agentStatus({
          status_message_id: "status-1",
          opportunities: { fresh_inbound: { target_message_id: "m1" } },
          sections: [temporalSection("2026-08-14T15:42:00Z")],
        }),
      ],
    });

    const live = fold(state, [
      { type: "message_committed", attempt_id: "a1", message: hidden },
    ]);

    for (const lines of [transcriptText(state), transcriptText(live)]) {
      assert.ok(
        !lines.some((line) => line.includes("system-reminder")),
        "the model-facing Context body never becomes a transcript row",
      );
      assert.equal(annotationIndexes(lines).length, 1);
    }
  });
});

describe("Agent Status projection convergence", () => {
  const first = agentStatus({
    status_message_id: "status-1",
    opportunities: { fresh_inbound: { target_message_id: "m1" } },
    sections: [temporalSection("2026-08-14T15:42:00Z"), todoSection({ active_count: 2 })],
  });
  const second = agentStatus({
    status_message_id: "status-2",
    turn: 2,
    opportunities: { post_tool_batch: { transcript_anchor: transcriptCursor(2) } },
    sections: [backgroundSection([backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running")])],
  });
  const messages = [userMessage("m1", "hello"), assistantMessage("m2", "answer")];

  it("places statuses identically whether folded or repaired", () => {
    const folded = fold(stateOf({ messages }), [
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status: first },
      { type: "agent_status_composed", attempt_id: "a1", turn: 2, status: second },
    ]);
    const repaired = stateOf({ messages, statuses: [first, second] });

    assert.deepEqual(repaired.statuses, folded.statuses);
    assert.deepEqual(transcriptText(repaired), transcriptText(folded));
  });

  it("repairs from the snapshot alone, never from the state it replaces", () => {
    const populated = stateOf({ messages, statuses: [first, second] });
    assert.equal(populated.statuses.length, 2);

    const repaired = replaceFromSnapshot(
      snapshot({ messages, statuses: [second] }),
      runtimeCursor(5),
    );
    assert.deepEqual(repaired.statuses, [second]);
    assert.deepEqual(
      transcriptText(repaired),
      transcriptText(stateOf({ messages, statuses: [second] })),
    );
  });

  it("derives the latest status from composition order, not a second field", () => {
    const state = stateOf({ messages, statuses: [first, second] });
    assert.equal(latestAgentStatus(state), second);
    assert.equal(latestAgentStatus(stateOf({ messages })), undefined);
  });
});

describe("Agent Status bounded-window convergence", () => {
  function runtimeWindow(bound: number, count: number) {
    const events: RuntimeClientEvent[] = [];
    const authoritative: AgentStatusView[] = [];
    for (let index = 0; index < count; index += 1) {
      const status = agentStatus({
        status_message_id: `status-${index}`,
        turn: index + 1,
        opportunities: {
          post_tool_batch: { transcript_anchor: transcriptCursor(index + 1) },
        },
        sections: [todoSection({ active_count: index + 1 })],
      });
      let evicted: string | undefined;
      if (
        !authoritative.some(
          (existing) => existing.status_message_id === status.status_message_id,
        )
      ) {
        authoritative.push(status);
        if (authoritative.length > bound) {
          evicted = authoritative.shift()?.status_message_id ?? undefined;
        }
      }
      events.push({
        type: "agent_status_composed",
        attempt_id: "a1",
        turn: index + 1,
        status,
        ...(evicted === undefined ? {} : { evicted_status_message_id: evicted }),
      });
    }
    return { events, authoritative };
  }

  function messagesFor(count: number) {
    return Array.from({ length: count }, (_, index) =>
      userMessage(`m${index + 1}`, `turn ${index + 1}`),
    );
  }

  for (const bound of [64, 3]) {
    const overshoot = 6;
    const count = bound + overshoot;

    it(`converges past a runtime window of ${bound} (${count} compositions)`, () => {
      const messages = messagesFor(count);
      const { events, authoritative } = runtimeWindow(bound, count);

      const folded = fold(stateOf({ messages }), events);
      const repaired = stateOf({ messages, statuses: authoritative });

      assert.equal(
        folded.statuses.length,
        bound,
        "the client tracks the runtime's own retention, without knowing it",
      );
      assert.deepEqual(
        folded.statuses.map((status) => status.status_message_id),
        authoritative.map((status) => status.status_message_id),
        "retained identities and their order are identical",
      );
      assert.deepEqual(
        folded.statuses.map(agentStatusAnchor),
        authoritative.map(agentStatusAnchor),
        "placement is identical",
      );
      assert.deepEqual(
        transcriptText(folded),
        transcriptText(repaired),
        "the rendered transcript is identical",
      );
      assert.deepEqual(
        latestAgentStatus(folded),
        latestAgentStatus(repaired),
        "the newest composition agrees",
      );
      for (let index = 0; index < overshoot; index += 1) {
        const dropped = `status-${index}`;
        assert.ok(
          !folded.statuses.some(
            (status) => status.status_message_id === dropped,
          ),
          `${dropped} left the window on the live path too`,
        );
      }
    });

    it(`replays a composition without evicting another (window ${bound})`, () => {
      const messages = messagesFor(count);
      const { events, authoritative } = runtimeWindow(bound, count);
      const settled = fold(stateOf({ messages }), events);

      const replayed = fold(settled, [
        events[events.length - 1]!,
        events[events.length - 2]!,
      ]);

      assert.deepEqual(
        replayed.statuses.map((status) => status.status_message_id),
        authoritative.map((status) => status.status_message_id),
        "a replay moves no window",
      );
      assert.deepEqual(
        transcriptText(replayed),
        transcriptText(stateOf({ messages, statuses: authoritative })),
        "and changes nothing on screen",
      );
    });
  }

  it("applies the eviction the runtime published, not one it inferred", () => {
    const messages = messagesFor(3);
    const first = agentStatus({
      status_message_id: "status-1",
      opportunities: {
        post_tool_batch: { transcript_anchor: transcriptCursor(1) },
      },
      sections: [todoSection({ active_count: 1 })],
    });
    const second = agentStatus({
      status_message_id: "status-2",
      turn: 2,
      opportunities: {
        post_tool_batch: { transcript_anchor: transcriptCursor(2) },
      },
      sections: [todoSection({ active_count: 2 })],
    });

    const state = fold(stateOf({ messages }), [
      { type: "agent_status_composed", attempt_id: "a1", turn: 1, status: first },
      {
        type: "agent_status_composed",
        attempt_id: "a1",
        turn: 2,
        status: second,
        evicted_status_message_id: "status-1",
      },
    ]);

    assert.deepEqual(
      state.statuses.map((status) => status.status_message_id),
      ["status-2"],
      "the named composition left the window, and only that one",
    );
    assert.deepEqual(annotationIndexes(transcriptText(state)), [
      transcriptText(state).findIndex((line) => line.startsWith("◇ status")),
    ]);
    assert.equal(
      annotationIndexes(transcriptText(state)).length,
      1,
      "an evicted composition is no longer annotated",
    );
  });
});

describe("typed Agent Status sections", () => {
  it("renders the temporal section in the runtime's own timezone", () => {
    assert.equal(formatStatusTime("2026-08-14T15:42:00Z"), "15:42 UTC");
    assert.equal(
      formatStatusTime("2026-01-14T16:42:00Z", "America/Chicago"),
      "10:42 CST",
    );
    assert.equal(formatStatusTime("not-a-timestamp"), "not-a-timestamp");
  });

  it("renders the todo section from committed counts", () => {
    const status = agentStatus({
      status_message_id: "s",
      sections: [
        todoSection({
          current: {
            content: "Reviewing cancellation boundary",
            status: "in_progress",
          },
          active_count: 3,
          completed_count: 2,
        }),
      ],
    });

    assert.equal(agentStatusSummary(status, "status"), "◇ status · todo 3");
    assert.deepEqual(renderAgentStatusDetail(status), [
      "- **todo** — Reviewing cancellation boundary",
      "  - 3 active · 2 completed",
    ]);
  });

  it("renders the background section including the runtime's omission count", () => {
    const status = agentStatus({
      status_message_id: "s",
      sections: [
        backgroundSection(
          [
            backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running"),
            backgroundExecution("exec_5d3d6a95-5f18-7b68-afa6-8d669cc7692d", "running", { tool_name: "explore" }),
          ],
          3,
        ),
      ],
    });

    assert.equal(agentStatusSummary(status, "status"), "◇ status · background 5");
    assert.deepEqual(renderAgentStatusDetail(status), [
      "- **background** — bash · running",
      "  - explore · running",
      "  - … and 3 more",
    ]);
  });

  it("omits a section the runtime published with nothing to say", () => {
    const status = agentStatus({
      status_message_id: "s",
      sections: [todoSection(), backgroundSection([])],
    });
    assert.deepEqual(agentStatusFacets(status), []);
    assert.equal(agentStatusSummary(status, "status"), "◇ status");
  });

  it("stays one bounded line however long a published value is", () => {
    const long = "x".repeat(4_000);
    const status = agentStatus({
      status_message_id: "status-long",
      opportunities: { fresh_inbound: { target_message_id: "m1" } },
      sections: [
        todoSection({
          current: {
            content: `${long}\n${long}`,
            status: "pending",
          },
          active_count: 1,
        }),
        backgroundSection([
          backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running", { tool_name: long }),
        ]),
      ],
    });
    const state = stateOf({
      messages: [userMessage("m1", "hi"), assistantMessage("m2", "answer")],
      statuses: [status],
    });

    const lines = transcriptText(state);
    const anchors = annotationIndexes(lines);
    assert.equal(anchors.length, 1);
    const annotation = lines[anchors[0]!]!;
    assert.equal(annotation.split("\n").length, 1, "the annotation is one row");
    assert.ok(annotation.length <= 80, `annotation was ${annotation.length} wide`);
    assert.match(lines[anchors[0]! - 1] ?? "", /hi/);
    assert.match(lines[anchors[0]! + 1] ?? "", /answer/);

    for (const line of renderAgentStatusDetail(status)) {
      assert.equal(line.split("\n").length, 1);
      assert.ok(line.length <= 200, `detail line was ${line.length} wide`);
    }
  });
});

it('T14 T15 native Status locators remain distinct and FreshInbound T anchors deferred canonical rows', () => {
  const first=agentStatus({status_message_id:null,source_locator:{type:'by_ledger_position',position:17},opportunities:{fresh_inbound:{target_message_id:null,target_locator:{type:'by_ledger_position',position:12},transcript_anchor:'4'},post_tool_batch:{transcript_anchor:'9'}},sections:[temporalSection()]});
  const second=agentStatus({status_message_id:null,source_locator:{type:'by_ledger_position',position:18},opportunities:{post_tool_batch:{transcript_anchor:'9'}},sections:[temporalSection()]});
  assert.deepEqual(agentStatusAnchor(first),{kind:'transcript_position',cursor:'4'});
  const native=snapshot({statuses:[first,second],transcript:{entries:[],deferred_entries:[{offset:"4",identity:'ledger:12',value:null,content:[],deferred:true}]}});
  const initial=replaceFromSnapshot(native,runtimeCursor(7));
  assert.equal(initial.statuses.length,2);
  const blocks=renderBlocks(initial);
  assert.equal(blocks.filter(row=>row.key.startsWith('agent-status:')).length,1);
  const annotation=blocks.find(row=>row.key.startsWith('agent-status:'));
  assert.ok(annotation?.kind==='text');
  assert.match(annotation.text,/15:42 UTC/);
  const next=reduce(initial,{cursor:runtimeCursor(8),event:{type:'agent_status_composed',attempt_id:'a1',turn:1,status:second,evicted_status_locator:first.source_locator}});
  assert.equal(next.statuses.length,1);
  assert.deepEqual(next.statuses[0]?.source_locator,second.source_locator);
});

it("shows a waiting delegate even when there are no jobs", () => {
  const status = agentStatus({
    status_message_id: "delegated",
    sections: [{
      type: "background_executions",
      executions: [],
      omitted_count: 0,
      evidence: {
        jobs: [],
        delegates: [{ agent_id: "2", subagent_id: "s", agent: "Build", waiting_for: "approval" }],
      },
    }],
  });
  assert.equal(agentStatusSummary(status, "status"), "◇ status · background 1");
  assert.deepEqual(renderAgentStatusDetail(status), [
    "- **background** — Agent 2 · waiting for approval · Build",
  ]);
});

it("combines reasons under the public handle and measures silence from continuous launch", () => {
  const status = agentStatus({
    status_message_id: "job",
    sections: [{
      type: "background_executions",
      executions: [{ job_id: "private", tool_name: "bash", state: "running" }],
      omitted_count: 0,
      evidence: {
        delegates: [],
        jobs: [{
          job_id: "42", observed_at: "2026-09-14T10:42:00Z", repeat: 0,
          activity: { started_at: "2026-09-14T10:30:00Z", continuous_output: true, waiting: false, service: false },
          reasons: ["restore", "long_running", "quiet"],
        }],
      },
    }],
  });
  assert.deepEqual(renderAgentStatusDetail(status), [
    "- **background** — #42 · bash · running · active after compaction · 12 min elapsed · no output for 12 min",
  ]);
});
