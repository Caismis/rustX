import { contentAdvance, utf8Length } from './support/fixtures.ts';
/**
 * One logical tool call is one visual entity.
 *
 * The contract under test: every fact rustX publishes about a call —
 * the assistant's `tool_call` block, the attempt's foreground execution
 * lifecycle, and the committed canonical result message — lands on the same
 * card, keyed by the runtime's own `ToolCallId` and by nothing else.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { reduce, replaceFromSnapshot } from "../src/presentation/projection.ts";
import { correlateTools } from "../src/presentation/tools.ts";
import { renderTranscript } from "../src/ui/components/transcript.ts";
import {
  assistantBlocks,
  attemptModel,
  attemptView,
  foreground,
  snapshot,
  runtimeCursor,
  toolCallBlock,
  toolMessage,
  toolResult,
  userMessage,
  nextCursor,
} from "./support/fixtures.ts";
import { blockText, prefs, stateOf, transcriptString } from "./support/render.ts";

import { checkpointSnapshot } from '../../protocol/app-server/projection.ts';
import { checkpoint } from './support/fixtures.ts';

it('advertises the next live block and foreground page in the transcript', () => {
  const calls = Array.from({length:33}, (_,index) => toolCallBlock(`call-${index}`, 'test', `test_${index}`, {}));
  const head = calls.slice(0,32);
  const live = checkpoint(snapshot({attempt:attemptView({
    in_flight:{message_id:'assistant-1',blocks:head.map(({id,name,tool_id},block_index) => ({
      type:'tool_call',call_id:id,tool_id,name,block_index,arguments:'{}',
    }))},
    foreground:head.map(({id,name,tool_id},block_index) => ({
      ...foreground(id,tool_id,name,{type:'running',arguments:'{}'}),block_index,
      occurrence:{locator:{type:'by_message_id',message_id:'assistant-1'},block_index},
    })),
  })}));
  live.collections = ['attempt.in_flight.blocks','attempt.foreground'].map(domain=>({domain,revision:'0',loaded:'32',total:'33',next_offset:'32'}));
  const running = replaceFromSnapshot(checkpointSnapshot(live),live.cursor);
  const text = transcriptString(running);
  assert.equal(correlateTools(running).byCallId.size,32);
  assert.match(text,/32 of 33 live blocks.*\/live blocks 32/);
  assert.match(text,/32 of 33 foreground calls.*\/live calls 32/);
  const committed = checkpoint(snapshot({messages:[assistantBlocks('assistant-1',calls)]}),'1');
  const settled = replaceFromSnapshot(checkpointSnapshot(committed),committed.cursor,running);
  const reconnected = replaceFromSnapshot(checkpointSnapshot(structuredClone(committed)),committed.cursor,settled);
  for (const state of [settled,reconnected]) {
    assert.doesNotMatch(transcriptString(state),/\/live /);
    assert.deepEqual([...correlateTools(state).byCallId.keys()],calls.map(call => call.id));
  }
});

describe("correlation identity", () => {
  it("joins call block, execution, and canonical result into one entity", () => {
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-1", "tool-bash", "bash", { command: "ls" }),
        ]),
        toolMessage("m2", "call-1", "tool-bash"),
      ],
      attempt: attemptView({
        foreground: [
          foreground("call-1", "tool-bash", "bash", {
            type: "settled",
            arguments: "{\"command\":\"ls\"}",
            result: toolResult(),
          }),
        ],
      }),
    });
    state.attempt!.foreground[0]={...state.attempt!.foreground[0]!,message_id:'m1',occurrence:{locator:{type:'by_message_id',message_id:'m1'},block_index:0}};
    const correlation = correlateTools(state);

    assert.equal(correlation.byCallId.size, 1, "three facts, one entity");
    const tool = correlation.byCallId.get("call-1");
    assert.equal(tool?.name, "bash");
    assert.equal(tool?.lifecycle.type, "settled");
    assert.equal(correlation.orphans.length, 0);
  });

  it("renders one card, not a call block plus a running card plus a result", () => {
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-1", "tool-bash", "bash", { command: "ls" }),
        ]),
        toolMessage("m2", "call-1", "tool-bash"),
      ],
      attempt: attemptView({
        foreground: [
          foreground("call-1", "tool-bash", "bash", {
            type: "settled",
            arguments: "{\"command\":\"ls\"}",
            result: toolResult(),
          }),
        ],
      }),
    });
    const blocks = renderTranscript(state, prefs());

    assert.equal(blocks.length, 1, "the committed result folds into the card");
    const card = blockText(blocks[0]!);
    assert.match(card, /Bash/);
    assert.match(card, /\$ ls/);
    assert.match(card, /ok/);
    // The raw argument object is gone from the default presentation.
    assert.ok(!card.includes('"command"'));
  });

  it("keeps two concurrent identical calls apart", () => {
    // Same tool, same arguments, same turn. Only the call id differs, which
    // is exactly why correlation may use nothing else.
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-a", "tool-bash", "bash", { command: "ls" }),
          toolCallBlock("call-b", "tool-bash", "bash", { command: "ls" }),
        ]),
      ],
      attempt: attemptView({
        foreground: [
          foreground("call-a", "tool-bash", "bash", {
            type: "running",
            arguments: "{\"command\":\"ls\"}",
          }),
          foreground("call-b", "tool-bash", "bash", {
            type: "settled",
            arguments: "{\"command\":\"ls\"}",
            result: toolResult({ status: { type: "failed", error: "boom" } }),
          }),
        ],
      }),
    });
    const correlation = correlateTools(state);

    assert.equal(correlation.byCallId.size, 2);
    assert.equal(correlation.byCallId.get("call-a")?.lifecycle.type, "running");
    assert.equal(correlation.byCallId.get("call-b")?.lifecycle.type, "settled");

    const cards = renderTranscript(state, prefs()).map(blockText);
    assert.equal(cards.length, 2);
    assert.match(cards[0] ?? "", /running/);
    assert.match(cards[1] ?? "", /failed/);
  });

  it("never regresses a settled entity to running", () => {
    // A stale foreground slot must not undo a loaded native J settlement.
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-1", "tool-read", "read", { path: "/workspace/a.rs" }),
        ]),
        toolMessage("m2", "call-1", "tool-read"),
      ],
      attempt: attemptView({
        foreground: [
          foreground("call-1", "tool-read", "read", {
            type: "running",
            arguments: "{\"path\":\"/workspace/a.rs\"}",
          }),
        ],
      }),
    });
    const committed=state.transcript.find(row=>row.kind==='committed' && row.message.id==='m1');
    assert.ok(committed?.kind==='committed');
    committed.toolCalls=[{...foreground('call-1','tool-read','read',{type:'settled',arguments:"{\"path\":\"/workspace/a.rs\"}",result:toolResult()}),message_id:'m1',occurrence:{locator:{type:'by_message_id',message_id:'m1'},block_index:0}}];
    assert.equal(
      correlateTools(state).byCallId.get("call-1")?.lifecycle.type,
      "settled",
    );
  });

  it("keeps an execution visible when its stream was dropped", () => {
    // The attempt settled without committing, so the streaming message is
    // gone. The execution the runtime still reports is not.
    const state = stateOf({
      attempt: attemptView({
        phase: { type: "settled", outcome: { type: "timed_out" } },
        foreground: [
          foreground("call-1", "tool-bash", "bash", {
            type: "settled",
            arguments: "{\"command\":\"ls\"}",
            result: toolResult(),
          }),
        ],
      }),
    });
    const correlation = correlateTools(state);

    assert.equal(correlation.orphans.length, 1);
    assert.equal(correlation.orphans[0]?.callId, "call-1");
  });
});

describe("tool-result chronology", () => {
  /**
   * The fold invariant, proven at the level a reader sees.
   *
   * > A committed tool result is folded into its call's card only when
   * > folding cannot move it across unrelated canonical content.
   *
   * rustX's canonical model permits `text, tool_call, text` — an
   * `AssistantMessageBlock` is a plain block vector, and `StructuralIndex`
   * rejects only duplicate calls, duplicate results, and orphan results — so
   * this is a shape the TUI must render, not a shape it may assume away.
   */
  it("keeps a later result after intervening text, as one split card", () => {
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          { type: "text", text: "A" },
          toolCallBlock("call-1", "tool-bash", "bash", { command: "cargo test" }),
          { type: "text", text: "B" },
        ]),
        toolMessage("m2", "call-1", "tool-bash", toolResult({
          content: [{ type: "text", text: "842 passed" }],
          exit_code: 0,
        })),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    // Canonical order: A, the call, B, the result. Exactly what is drawn.
    assert.equal(rendered.length, 4);
    assert.equal(rendered[0], "A");
    assert.match(rendered[1] ?? "", /Bash/);
    assert.match(rendered[1] ?? "", /\$ cargo test/);
    assert.match(rendered[1] ?? "", /result below/);
    assert.equal(rendered[2], "B");
    assert.match(rendered[3] ?? "", /↳/, "the result is the same card continuing");
    assert.match(rendered[3] ?? "", /Bash/);
    assert.match(rendered[3] ?? "", /842 passed/);

    // One identity, two fragments — never the pre-#79 duplication of a raw
    // call block, a separate running card, and a separate result block.
    assert.ok(!(rendered[1] ?? "").includes("842 passed"), "no reordering");
    assert.ok(!(rendered[3] ?? "").includes("result below"));
    assert.ok(!rendered.some((block) => block.includes('"command"')));
  });

  it("still folds when the call is the last block of its message", () => {
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          { type: "text", text: "A" },
          toolCallBlock("call-1", "tool-bash", "bash", { command: "cargo test" }),
        ]),
        toolMessage("m2", "call-1", "tool-bash"),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 2, "one text block and one whole card");
    assert.equal(rendered[0], "A");
    assert.match(rendered[1] ?? "", /ok/);
    assert.ok(!(rendered[1] ?? "").includes("result below"));
    assert.ok(!(rendered[1] ?? "").includes("↳"));
  });

  it("folds a whole trailing batch of parallel calls", () => {
    // Calls and results of one batch are related content, so folding moves
    // nothing across anything unrelated and each call stays one card.
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          { type: "text", text: "A" },
          toolCallBlock("call-a", "tool-bash", "bash", { command: "one" }),
          toolCallBlock("call-b", "tool-bash", "bash", { command: "two" }),
        ]),
        toolMessage("m2", "call-a", "tool-bash"),
        toolMessage("m3", "call-b", "tool-bash"),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 3);
    assert.match(rendered[1] ?? "", /\$ one/);
    assert.match(rendered[1] ?? "", /ok/);
    assert.match(rendered[2] ?? "", /\$ two/);
    assert.match(rendered[2] ?? "", /ok/);
    assert.ok(!rendered.some((block) => block.includes("↳")));
  });

  it("splits every call of a mixed message, never only the trailing ones", () => {
    // Folding just `call-b` would draw its result before `call-a`'s, which
    // canonical order puts first. The decision is per message for that reason.
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-a", "tool-bash", "bash", { command: "one" }),
          { type: "text", text: "B" },
          toolCallBlock("call-b", "tool-bash", "bash", { command: "two" }),
        ]),
        toolMessage("m2", "call-a", "tool-bash", toolResult({
          content: [{ type: "text", text: "first result" }],
        })),
        toolMessage("m3", "call-b", "tool-bash", toolResult({
          content: [{ type: "text", text: "second result" }],
        })),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 5);
    assert.match(rendered[0] ?? "", /\$ one/);
    assert.equal(rendered[1], "B");
    assert.match(rendered[2] ?? "", /\$ two/);
    assert.match(rendered[3] ?? "", /first result/);
    assert.match(rendered[4] ?? "", /second result/);
  });

  /**
   * The interval half of the invariant.
   *
   * `StructuralIndex::build` rejects orphan results, duplicate calls, and
   * duplicate results — and nothing else. It never requires a tool result to
   * immediately follow the assistant message that requested it, so the
   * canonical domain can hold a `User` or unrelated `Assistant` message in between, and a
   * fold rule that reads only the owning message's block tail would move the
   * result across it.
   */
  it("does not fold a result across an intervening user message", () => {
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-1", "tool-bash", "bash", { command: "cargo test" }),
        ]),
        userMessage("m2", "wait, stop"),
        toolMessage("m3", "call-1", "tool-bash", toolResult({
          content: [{ type: "text", text: "842 passed" }],
        })),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 3, "call, user turn, continuation");
    assert.match(rendered[0] ?? "", /\$ cargo test/);
    assert.match(rendered[0] ?? "", /result below/);
    assert.ok(
      !(rendered[0] ?? "").includes("842 passed"),
      "the result body may not appear in the earlier call fragment",
    );
    assert.match(rendered[1] ?? "", /wait, stop/);
    assert.match(rendered[2] ?? "", /↳/);
    assert.match(rendered[2] ?? "", /842 passed/);
  });

  it("does not fold a result across an unrelated assistant message", () => {
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-1", "tool-bash", "bash", { command: "cargo test" }),
        ]),
        assistantBlocks("m2", [{ type: "text", text: "meanwhile" }]),
        toolMessage("m3", "call-1", "tool-bash", toolResult({
          content: [{ type: "text", text: "842 passed" }],
        })),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 3);
    assert.ok(!(rendered[0] ?? "").includes("842 passed"));
    assert.equal(rendered[1], "meanwhile");
    assert.match(rendered[2] ?? "", /↳/);
  });

  it("never partially folds a parallel batch interrupted mid-results", () => {
    // Folding `call-a` alone would draw its result at the anchor while
    // `call-b`'s stays below the user turn. The batch is the unit, so both
    // split and no result crosses `U`.
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-a", "tool-bash", "bash", { command: "one" }),
          toolCallBlock("call-b", "tool-bash", "bash", { command: "two" }),
        ]),
        toolMessage("m2", "call-a", "tool-bash", toolResult({
          content: [{ type: "text", text: "first result" }],
        })),
        userMessage("m3", "U"),
        toolMessage("m4", "call-b", "tool-bash", toolResult({
          content: [{ type: "text", text: "second result" }],
        })),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 5);
    assert.match(rendered[0] ?? "", /\$ one/);
    assert.match(rendered[0] ?? "", /result below/);
    assert.match(rendered[1] ?? "", /\$ two/);
    assert.match(rendered[1] ?? "", /result below/);
    assert.match(rendered[2] ?? "", /first result/);
    assert.match(rendered[3] ?? "", /U/);
    assert.match(rendered[4] ?? "", /second result/);
    // The canonical positions of both results are preserved, so neither one
    // was moved across the user turn.
    assert.ok(!(rendered[0] ?? "").includes("first result"));
    assert.ok(!(rendered[1] ?? "").includes("second result"));
    assert.ok(!(rendered[4] ?? "").includes("first result"));
  });

  it("still folds an uninterrupted batch, without split fragments", () => {
    // The control for the case above: same batch, nothing in the interval.
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-a", "tool-bash", "bash", { command: "one" }),
          toolCallBlock("call-b", "tool-bash", "bash", { command: "two" }),
        ]),
        toolMessage("m2", "call-a", "tool-bash", toolResult({
          content: [{ type: "text", text: "first result" }],
        })),
        toolMessage("m3", "call-b", "tool-bash", toolResult({
          content: [{ type: "text", text: "second result" }],
        })),
      ],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 2, "one whole card per call, no continuations");
    assert.match(rendered[0] ?? "", /first result/);
    assert.match(rendered[1] ?? "", /second result/);
    assert.ok(!rendered.some((block) => block.includes("↳")));
    assert.ok(!rendered.some((block) => block.includes("result below")));
  });

  it("derives the same fold decision from a fresh snapshot", () => {
    // The fold plan is a pure derivation of the ordered transcript: no
    // `alreadyFolded` memory, so a resync cannot disagree with itself.
    const messages = [
      assistantBlocks("m1", [
        toolCallBlock("call-a", "tool-bash", "bash", { command: "one" }),
        toolCallBlock("call-b", "tool-bash", "bash", { command: "two" }),
      ]),
      toolMessage("m2", "call-a", "tool-bash"),
      userMessage("m3", "U"),
      toolMessage("m4", "call-b", "tool-bash"),
    ];
    const left = stateOf({ messages });
    const right = replaceFromSnapshot(snapshot({ messages }), runtimeCursor(7));

    assert.deepEqual(
      [...correlateTools(left).foldedResults].sort(),
      [...correlateTools(right).foldedResults].sort(),
    );
    assert.equal(correlateTools(right).foldedResults.size, 0);
    assert.equal(transcriptString(left), transcriptString(right));
  });

  it("draws a whole card when the result has no call anchor at all", () => {
    // The assistant message was never committed, so the result is the only
    // place this call is visible and it may not render as a fragment.
    const state = stateOf({
      messages: [toolMessage("m1", "call-1", "tool-bash")],
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    assert.equal(rendered.length, 1);
    assert.ok(!(rendered[0] ?? "").includes("↳"));
    assert.match(rendered[0] ?? "", /ok/);
  });

  it("expands both fragments of a split card as one entity", () => {
    const body = Array.from({ length: 30 }, (_, i) => `line ${i}`).join("\n");
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-1", "tool-bash", "bash", {
            command: Array.from({ length: 30 }, (_, i) => `echo ${i}`).join("\n"),
          }),
          { type: "text", text: "B" },
        ]),
        toolMessage("m2", "call-1", "tool-bash", toolResult({
          content: [{ type: "text", text: body }],
        })),
      ],
    });
    const collapsed = renderTranscript(state, prefs()).map(blockText);
    assert.ok(!collapsed.some((block) => block.includes("echo 29")));
    assert.ok(!collapsed.some((block) => block.includes("line 29")));

    const opened = renderTranscript(
      state,
      prefs({ expandedToolCalls: new Set(["call-1"]) }),
    ).map(blockText);
    assert.ok(opened.some((block) => block.includes("echo 29")));
    assert.ok(opened.some((block) => block.includes("line 29")));
  });

  it("splits a streaming call the same way once its result commits", () => {
    const state = stateOf({
      messages: [
        assistantBlocks("m1", [
          toolCallBlock("call-1", "tool-bash", "bash", { command: "ls" }),
          { type: "text", text: "B" },
        ]),
        toolMessage("m2", "call-1", "tool-bash"),
      ],
      attempt: attemptView({
        foreground: [
          foreground("call-1", "tool-bash", "bash", {
            type: "settled",
            arguments: "{\"command\":\"ls\"}",
            result: toolResult(),
          }),
        ],
      }),
    });
    const rendered = renderTranscript(state, prefs()).map(blockText);

    // The foreground projection agrees the call settled; that does not move
    // the result's canonical position.
    assert.equal(rendered.length, 3);
    assert.match(rendered[0] ?? "", /result below/);
    assert.ok(!(rendered[0] ?? "").includes("ok"));
    assert.equal(rendered[1], "B");
    assert.match(rendered[2] ?? "", /↳/);
  });
});

describe("lifecycle progression", () => {
  /** Drives the reducer through one call's full event sequence. */
  function driveToRunning() {
    let state = replaceFromSnapshot(snapshot(), runtimeCursor(0));
    const events = [
      {
        type: "attempt_started" as const,
        attempt_id: "a1",
        execution_settings: null,
        model: attemptModel("alpha/model-a"),
      },
      {
        type: "assistant_message_started" as const,
        attempt_id: "a1",
        message_id: "m1",
        request_id: "r1",
      },
      {
        type: "tool_call_started" as const, position: 0, foreground_position: 0,
        attempt_id: "a1",
        message_id: "m1",
        block_index: 0,
        call: { id: "call-1", tool_id: "tool-bash", name: "bash" },
      },
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'tool_call_arguments',delta:'{"command":'}, 0, 1),
      contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'tool_call_arguments',delta:'"cargo test"}'}, utf8Length(['{"command":'].join('')), 2),
      {
        type: "tool_call_assembled" as const, position:0,foreground_position:0,
        arguments_json: '{"command":"cargo test"}',
        attempt_id: "a1",
        message_id: "m1",
        block_index: 0,
        call: {
          id: "call-1",
          tool_id: "tool-bash",
          name: "bash",
          arguments: { command: "cargo test" },
        },
      },
      {
        type: "tool_execution_started" as const,
        attempt_id: "a1",
        tool_call_id: "call-1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:0},
        tool_id: "tool-bash",
      },
    ];
    for (const event of events) {
      state = reduce(state, {
        cursor: nextCursor(state.cursor),
        event,
      });
    }
    return state;
  }

  it("moves assembled -> running -> settled as the same entity", () => {
    let state = replaceFromSnapshot(snapshot(), runtimeCursor(0));
    const push = (event: Parameters<typeof reduce>[1]["event"]) => {
      state = reduce(state, {
        cursor: nextCursor(state.cursor),
        event,
      });
    };

    push({
      type: "attempt_started", execution_settings: null,
      attempt_id: "a1",
      model: attemptModel("alpha/model-a"),
    });
    push({ type: "assistant_message_started", attempt_id: "a1", message_id: "m1", request_id: "r1" });
    push({
      type: "tool_call_started", position: 0, foreground_position: 0,
      attempt_id: "a1",
      message_id: "m1",
      block_index: 0,
      call: { id: "call-1", tool_id: "tool-bash", name: "bash" },
    });
    assert.equal(
      correlateTools(state).byCallId.get("call-1")?.lifecycle.type,
      "assembled",
    );

    push({
      type: "tool_execution_started",
      attempt_id: "a1",
      tool_call_id: "call-1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:0},
      tool_id: "tool-bash",
    });
    assert.equal(
      correlateTools(state).byCallId.get("call-1")?.lifecycle.type,
      "running",
    );

    push({
      type: "tool_execution_progress",
      attempt_id: "a1",
      tool_call_id: "call-1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:0},
      tool_id: "tool-bash",
      progress: { message: "compiling", completed: 3, total: 9 },
    });
    const progressing = correlateTools(state).byCallId.get("call-1");
    assert.equal(progressing?.lifecycle.type, "running");
    assert.deepEqual(
      progressing?.lifecycle.type === "running"
        ? progressing.lifecycle.progress
        : undefined,
      { message: "compiling", completed: 3, total: 9 },
    );
    // A progress update changes the same entity, never adds a second one.
    assert.equal(correlateTools(state).byCallId.size, 1);

    push({
      type: "tool_execution_settled",
      attempt_id: "a1",
      tool_call_id: "call-1", occurrence:{locator:{type:"by_message_id" as const,message_id:"m1"},block_index:0},
      tool_id: "tool-bash",
      result: toolResult(),
    });
    assert.equal(
      correlateTools(state).byCallId.get("call-1")?.lifecycle.type,
      "settled",
    );
    assert.equal(correlateTools(state).byCallId.size, 1);
  });

  it("carries the runtime-published name and arguments into the execution", () => {
    // `tool_execution_started` repeats neither, so the reducer must have
    // created the slot at `tool_call_started`, exactly as Rust does.
    const state = driveToRunning();
    const slot = state.attempt?.foreground[0];

    assert.equal(slot?.name, "bash");
    assert.equal(slot?.state.arguments, '{"command":"cargo test"}');
  });

  it("folds incrementally to the same state a fresh snapshot rebuilds", () => {
    const incremental = driveToRunning();
    const resynced = replaceFromSnapshot(
      snapshot({
        messages: [],
        attempt: attemptView({
          in_flight: {
            message_id: "m1",
            blocks: [
              {
                type: "tool_call",
                block_index: 0,
                call_id: "call-1",
                tool_id: "tool-bash",
                name: "bash",
                arguments: "{\"command\":\"cargo test\"}",
              },
            ],
          },
          foreground: [
            foreground("call-1", "tool-bash", "bash", {
              type: "running",
              arguments: "{\"command\":\"cargo test\"}",
            }),
          ],
        }),
      }),
      incremental.cursor,
    );

    const left = correlateTools(incremental).byCallId.get("call-1");
    const right = correlateTools(resynced).byCallId.get("call-1");
    assert.deepEqual(left, right);
    assert.equal(
      transcriptString(incremental),
      transcriptString(resynced),
      "a resync reconstructs the identical card",
    );
  });
});

it("every native lifecycle uses the same neutral transcript surface, including split continuation", () => {
  const statuses = [
    { type: "success" }, { type: "failed", error: "failure" }, { type: "denied", reason: "denial" },
    { type: "cancelled", reason: "user_requested", phase: "during_execution" }, { type: "timed_out" },
    { type: "outcome_unknown", detail: "uncertain" },
  ] as const;
  for (const toolId of ["tool-bash", "tool-read"]) {
    for (const split of [false, true]) {
      for (const status of statuses) {
        const result = toolResult({ status, content: [{ type: "text", text: "ok" }] });
        const state = stateOf({ messages: [
          assistantBlocks("m1", [toolCallBlock("call-1", toolId, toolId, { command: "echo ok", path: "a.txt" })]),
          ...(split ? [userMessage("between", "canonical separator")] : []),
          toolMessage("m2", "call-1", toolId, result),
        ], attempt: attemptView({ foreground: [foreground("call-1", toolId, toolId, {
          type: "settled", arguments: "{}", result,
        })] }) });
        const blocks = renderTranscript(state, prefs()).filter((block) => block.background === "tool");
        assert.equal(blocks.length, split ? 2 : 1);
        assert.ok(blocks.every((block) => block.background === "tool"));
        const text = blocks.map(blockText).join("\n");
        assert.match(text, status.type === "success" ? /· ok/ : new RegExp(status.type.replaceAll("_", " ")));
      }
    }
    for (const type of ["assembled", "running"] as const) {
      const state = stateOf({ messages: [assistantBlocks("m1", [toolCallBlock("call-1", toolId, toolId, {})])],
        attempt: attemptView({ foreground: [foreground("call-1", toolId, toolId, { type, arguments: "{}" })] }),
      });
      const block = renderTranscript(state, prefs()).find((block) => block.background === "tool")!;
      assert.ok(block);
      assert.match(blockText(block), type === "running" ? /running/ : /◇/);
    }
  }
});

it('T14 canonical Tool content never fabricates execution settlement',()=>{
 const state=stateOf({messages:[assistantBlocks('m1',[toolCallBlock('call','tool','native Tool',{})]),toolMessage('m2','call','tool')]});
 const view=correlateTools(state).byCallId.get('call');
 assert.equal(view?.lifecycle.type,'assembled');assert.equal(view?.resultCommitted,true);
 const committed=toolMessage('m2','call','tool');assert.equal(committed.role,'tool');if(committed.role==='tool')assert.deepEqual(view?.committedResult,committed.result);
 assert.match(transcriptString(state),/Result committed · execution assembled/);
});


it('T14 deferred native C metadata proves commitment without J settlement', () => {
  const execution = foreground('call', 'tool-present', 'present', {type:'assembled',arguments:"{}"});
  execution.result_metadata_ref = {
    conversation_id: snapshot().conversation_id,
    source: {type:'canonical_message_block',component:'message_metadata',locator:{type:'by_ledger_position',position:2},block_index:0},
    representation:'canonical_json_v1',content_revision:1,readable_end:300,
  };
  execution.committed_result_deferred = true;
  const state = stateOf({messages:[assistantBlocks('m1',[toolCallBlock('call','tool-present','present',{})])],
    attempt:attemptView({foreground:[execution]})});
  const view = correlateTools(state).byCallId.get('call');
  assert.equal(view?.resultCommitted, true);
  assert.equal(view?.committedResult, undefined);
  assert.equal(view?.lifecycle.type, 'assembled');
  assert.equal(view?.resultMetadataRef, execution.result_metadata_ref);
  assert.match(transcriptString(state), /Result committed · execution assembled/);
  assert.match(transcriptString(state), /Canonical result content deferred/);
});


it('T14 canonical descriptor Tool receipts survive an unrefreshed transcript cache', () => {
  const execution = foreground('call', 'tool-present', 'present', {type:'settled',arguments:"{}",result:toolResult()});
  execution.committed_result = toolResult();
  const state = stateOf({messages:[assistantBlocks('m1',[toolCallBlock('call','tool-present','present',{})])],
    message_descriptors:[{identity:'m1',locator:{type:'by_message_id',message_id:'m1'},role:'assistant',kind:'assistant',
      block_count:'1',tool_call_count:'1',tool_calls:[execution],content:[],collections:[]}],
    attempt:attemptView({foreground:[]})});
  const view = correlateTools(state).byCallId.get('call');
  assert.equal(view?.resultCommitted, true);
  assert.equal(view?.lifecycle.type, 'settled');
  assert.deepEqual(view?.committedResult, execution.committed_result);
  assert.equal(state.transcript.some(entry=>entry.kind==='committed' && entry.message.role==='tool'), false);
});
