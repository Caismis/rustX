import assert from "node:assert/strict";
import { it } from "node:test";
import { readFileSync } from "node:fs";
import type {
  RuntimeClientEvent,
  WorkflowRunView,
  WorkflowInstanceView,
  WorkflowSnapshot,
} from "../src/protocol/app-server.ts";
import { reduce, replaceFromSnapshot } from "../src/presentation/projection.ts";
import { workflowDetails, workflowStatus } from "../src/ui/components/workflow-details.ts";
import { stateOf, transcriptString } from "./support/render.ts";
import { foreground, snapshot, runtimeCursor, assistantBlocks, toolCallBlock, toolMessage } from "./support/fixtures.ts";
import { correlateTools } from "../src/presentation/tools.ts";
import { renderToolCard } from "../src/ui/components/tool-card.ts";
import { plainText } from "../src/ui/theme.ts";

const id = {
  conversation_id: "conv_01900000-0000-7000-8000-000000000002",
  origin: {type:'tool' as const,attempt_id:"attempt"},
  invocation: "1",
};

it("canonical Workflow identity survives details retirement, snapshot/event fold, and pure rendering", () => {
  const result = JSON.parse(readFileSync(new URL("../../tests/fixtures/runtime-client/workflow-result-v22.json", import.meta.url), "utf8"));
  const messages = [assistantBlocks("assistant", [toolCallBlock("outer", "opaque", "not_a_workflow_hint", {})]),
    toolMessage("result", "outer", "opaque", result)];
  const initial = replaceFromSnapshot(snapshot({ messages }), runtimeCursor(0));
  const workflows: WorkflowSnapshot = { revision: "20", runs: [], omitted_runs: 1 };
  const folded = reduce(initial, { cursor: runtimeCursor(1), event: { type: "workflows_updated", workflows } });
  const reconnected = replaceFromSnapshot(snapshot({ messages, workflows }), runtimeCursor(1));
  assert.deepEqual(folded, reconnected);
  const frozen = JSON.stringify(folded);
  for (const state of [folded, reconnected]) {
    const tool = correlateTools(state).byCallId.get("outer")!;
    for (const expanded of [false, true]) {
      const text = plainText(renderToolCard(tool, { expanded, budget: { maxLines: 10, maxChars: 2000 } }));
      assert.match(text, /Workflow invocation/);
      assert.match(text, /Historical Workflow details unavailable/);
      assert.doesNotMatch(text, /task accepted/);
    }
  }
  assert.equal(JSON.stringify(folded), frozen);
  assert.deepEqual(folded.transcript, initial.transcript);
});
it("a replacement Workflow snapshot folds without touching canonical history", () => {
  const workflows: WorkflowSnapshot = {
    revision: "9007199254740993",
    runs: [run()],
    omitted_runs: 2,
  };
  const event: RuntimeClientEvent = { type: "workflows_updated", workflows };
  const state = reduce(replaceFromSnapshot(snapshot(), runtimeCursor(0)), {
    cursor: runtimeCursor(1),
    event,
  });
  assert.deepEqual(state.workflows, workflows);
  assert.equal(state.workflows.runs[0]!.instances[0]!.checks_passed, null);
  assert.deepEqual(state.workflows.runs[0]!.instances[0]!.block.invocations, [0, 1]);
  // The revision survives above the safe-integer range, which is the whole
  // reason it crosses the wire as text.
  assert.equal(state.workflows.revision, "9007199254740993");
});
function row(node: string, scope: string): WorkflowInstanceView {
  return { block: { run: id, definition: { workflow_id: "review", blocks: [scope, "body"] }, invocations: [0, 1] },
    node, visit: 0, kind: "review", state: { type: "waiting", reason: "review" }, child: null, invocation: null, tool_id: null,
    interaction: { conversation_id: "conv_01900000-0000-7000-8000-000000000002", interaction_id: node }, iteration: null, iterations_max: null,
    loop_exit: null, checks_passed: null };
}
function run(): WorkflowRunView {
  return { id, workflow_id: "review", program_digest: "a".repeat(64), resource_revision: "1", tool_call_id: "outer",
    state: { type: "running" }, instances: [row("human", "left"), { ...row("worker", "right"), state: { type: "running" }, child: "child-right", interaction: null }],
    omitted_instances: 0, steps_consumed: 4, steps_max: 20, agents_consumed: 1, model_calls_consumed: 0 };
}

it("native replacement event and reconnect snapshot converge without canonical writes", () => {
  const before = replaceFromSnapshot(snapshot(), runtimeCursor(0));
  const workflows: WorkflowSnapshot = { revision: "9", runs: [run()], omitted_runs: 2 };
  const after = reduce(before, { cursor: runtimeCursor(1), event: { type: "workflows_updated", workflows } });
  assert.deepEqual(after, replaceFromSnapshot(snapshot({ workflows }), runtimeCursor(1)));
  assert.deepEqual(after.transcript, before.transcript);
  assert.deepEqual(after.pendingInteractions, before.pendingInteractions);
  const frozen = JSON.stringify(after);
  for (let i = 0; i < 50; i++) workflowDetails(after.workflows.runs[0]!);
  assert.equal(JSON.stringify(after), frozen, "expand/focus formatting cannot mutate any native fact");
});

it("Concurrent human wait and child coexist without Candidate or handoff rows", () => {
  const text = workflowDetails(run()).join("\n");
  assert.match(text, /human · waiting for review/);
  assert.match(text, /worker · running.*child-right/);
  assert.doesNotMatch(text, /candidate|handoff/i);
  assert.match(text, /root HITL/);
});

it("draining is not terminal cancellation and a completed Loop is not business acceptance", () => {
  assert.match(workflowStatus({ type: "draining" }), /requested.*draining/);
  assert.doesNotMatch(workflowStatus({ type: "draining" }), /cancelled/);
  assert.equal(workflowStatus({ type: "settled", outcome: "cancelled" }), "execution cancelled");
  const value = run();
  value.state = { type: "settled", outcome: "completed" };
  value.instances = [{ ...row("repair", "body"), kind: "loop", state: { type: "settled", outcome: "completed" }, interaction: null,
    checks_passed: false, iteration: 3, iterations_max: 3, loop_exit: "loop_completed" }];
  const text = workflowDetails(value).join("\n");
  assert.match(text, /execution completed/);
  assert.match(text, /iteration 3\/3 · loop_completed.*business checks failed/);
  assert.doesNotMatch(text, /task accepted|✓/);
});

it("nested concrete blocks render under their owner and truncated orphans stay visible", () => {
  const value = run();
  const root = { run: id, definition: { workflow_id: "review", blocks: [] }, invocations: [0] };
  const owner = { ...row("outer", "unused"), block: root, kind: "loop" as const };
  const human = row("human", "outer");
  const repair = { ...row("repair", "outer"), kind: "loop" as const };
  const iteration = { ...row("fix", "unused"), block: {
    ...root, definition: { workflow_id: "review", blocks: ["outer", "body", "repair", "body"] }, invocations: [0, 1, 2],
  } };
  value.instances = [owner, { ...owner, node: "final", kind: "return" }, human, repair, iteration];
  const text = workflowDetails(value).join("\n");
  assert.ok(text.indexOf("outer ·") < text.indexOf("human ·"));
  assert.ok(text.indexOf("repair ·") < text.indexOf("fix ·"));
  assert.ok(text.indexOf("fix ·") < text.indexOf("final ·"));
  assert.match(text, /\n {12}fix ·/);
  value.instances = [iteration];
  value.omitted_instances = 4;
  assert.match(workflowDetails(value).join("\n"), /fix ·[\s\S]*4 execution instances omitted/);
});


it("keeps native Workflow Tool instances out of model-call argument projection", () => {
  const value = run(), instance = row("script", "body");
  value.instances = [{ ...instance, kind: "tool", state: { type: "running" }, interaction: null,
    bash_deadline: { source: "host", effective_millis: "5250" },
    tool_id: "tool-bash", invocation: { caller: "workflow", node: { block: instance.block, node: "script", visit: 0 } } }];
  const workflows = { revision: "1", runs: [value], omitted_runs: 0 };
  const standalone = replaceFromSnapshot(snapshot({ workflows }), runtimeCursor(0));
  assert.equal(correlateTools(standalone).byCallId.size, 0);
  assert.match(workflowDetails(value).join("\n"), /script.*Tool tool-bash.*5\.25s host limit/);
  const messages = [assistantBlocks("owner", [toolCallBlock("outer", "tool-workflow-review", "review", { report: "source.md" })])];
  const coupled = replaceFromSnapshot(snapshot({ messages, workflows }), runtimeCursor(0));
  const correlation = correlateTools(coupled);
  assert.equal(correlation.byCallId.size, 1);
  assert.equal(correlation.byCallId.get("outer")?.argumentsText, '{"report":"source.md"}');
  const shown = plainText(renderToolCard(correlation.byCallId.get("outer")!, { expanded: true, budget: { maxLines: 30, maxChars: 4000 } }));
  assert.match(shown, /script.*Tool tool-bash/);
  assert.doesNotMatch(shown, /Bash \$/);
});

it("reconnect keeps both scripted Runs under their exact call and freezes settled time", () => {
  const messages = [assistantBlocks("outer", [
    toolCallBlock("first", "tool-codemode", "code_mode", {}),
    toolCallBlock("second", "tool-codemode", "code_mode", {}),
  ])];
  const runs = [2, 1].map((child_sequence): WorkflowRunView => ({
    ...run(),
    id: {
      ...id,
      invocation: String(child_sequence) as WorkflowRunView["id"]["invocation"],
      origin: {
        type: "programmatic", attempt_id: "attempt",
        parent: { assistant_message_id: "outer", block_index: 1 },
        child_sequence,
      },
    },
    state: { type: "settled", outcome: "completed" },
    deadline: { started_at_millis: 1000, effective_millis: 90001, settled_at_millis: 4000, source: "ancestor" },
    tool_call_id: null,
    instances: [],
  }));
  const state = replaceFromSnapshot(snapshot({
    messages, workflows: { revision: "9", runs, omitted_runs: 0 },
  }), runtimeCursor(0));
  const tools = correlateTools(state).byCallId;
  assert.equal(tools.get("first")?.scriptWorkflows, undefined);
  assert.deepEqual(tools.get("second")?.scriptWorkflows, runs);
  const slot = foreground("second", "tool-codemode", "code_mode", { type: "running", arguments: "{}" });
  const locator = { type: "by_ledger_position", position: 1 } as const;
  slot.occurrence = { locator, block_index: 1 };
  slot.message_id = "outer";
  slot.block_index = 1;
  const workflows = { revision: "9", runs, omitted_runs: 0 };
  const reused = assistantBlocks("later", [toolCallBlock("second", "tool-codemode", "code_mode", {})]);
  for (const view of [
    stateOf({ workflows, messages: [...messages, reused] }),
    stateOf({ workflows, message_descriptors: [{
      identity: "outer", locator, role: "assistant", kind: "assistant", block_count: "2", tool_call_count: "1",
      tool_calls: [slot], content: [], collections: [],
    }] }),
  ]) {
    const transcript = transcriptString(view);
    assert.equal(transcript.match(/review · child 1/g)?.length, 1);
    assert.equal(transcript.match(/review · child 2/g)?.length, 1);
  }
  const text = plainText(renderToolCard(tools.get("second")!, { expanded: true, budget: { maxLines: 40, maxChars: 4000 } }));
  assert.match(text, /review · child 1/);
  assert.match(text, /review · child 2/);
  assert.match(text, /3s elapsed · 87.001s remaining · ancestor deadline/);
});
