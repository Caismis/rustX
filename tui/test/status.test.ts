import { contentAdvance } from './support/fixtures.ts';
/**
 * Working status, footer, and the activity area.
 *
 * The rule under test: every state shown is proven by a projection fact. No
 * timer, no inactivity threshold, and no client guess about a phase rustX did
 * not publish.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { reduce } from "../src/presentation/projection.ts";
import { activeBackground } from "../src/presentation/selectors.ts";
import { correlateTools } from "../src/presentation/tools.ts";
import {
  renderBackground,
  renderBackgroundSection,
  renderInteractionSection,
  renderOrphanExecutions,
} from "../src/ui/components/activity.ts";
import {
  contextLabel,
  FooterView,
  renderFooter,
  renderStartup,
  startupVisible,
  workingStatus,
} from "../src/ui/components/status.ts";
import { plainText } from "../src/ui/theme.ts";
import { renderModel } from "../src/commands/presentation.ts";
import type { InteractionRequest } from "../src/protocol/app-server.ts";
import {
  DEFAULT_PREVIEW_CHARS,
  withExpandedBackgroundExecutions,
  withExpandedInteractions,
} from "../src/ui/preferences.ts";
import {
  approvalInteraction,
  attemptModel,
  attemptView,
  backgroundExecution,
  foreground,
  sessionModel,
  toolResult,
  userMessage,
  questionnaireInteraction,
  nextCursor,
} from "./support/fixtures.ts";
import { exact, runtimeCursor } from "./support/fixtures.ts";
import { prefs, stateOf } from "./support/render.ts";

const footer = (...args: Parameters<typeof renderFooter>) =>
  plainText(renderFooter(...args));

describe("working status", () => {
  it("shows runtime-published context compaction with or without an attempt", () => {
    assert.equal(
      workingStatus(
        stateOf({
          context: { compaction_in_progress: true, compaction_count: 0 },
        }),
      ),
      "Compacting context…",
    );
  });

  it("is absent when there is no attempt and when one has settled", () => {
    assert.equal(workingStatus(stateOf()), undefined);
    assert.equal(
      workingStatus(
        stateOf({
          attempt: attemptView({
            phase: { type: "settled", outcome: { type: "timed_out" } },
          }),
        }),
      ),
      undefined,
    );
  });

  it("reports admission before the loop starts", () => {
    assert.equal(
      workingStatus(stateOf({ attempt: attemptView({ phase: { type: "admitted" } }) })),
      "Admitted…",
    );
  });

  it("names the tool the runtime says is running", () => {
    assert.equal(
      workingStatus(
        stateOf({
          attempt: attemptView({
            foreground: [
              foreground("call-1", "tool-bash", "bash", {
                type: "running",
                arguments: "{\"arguments\":{}}",
              }),
            ],
          }),
        }),
      ),
      "Running bash…",
    );
  });

  it("reports an assembled-but-not-started call as preparation", () => {
    assert.equal(
      workingStatus(
        stateOf({
          attempt: attemptView({
            foreground: [
              foreground("call-1", "tool-bash", "bash", {
                type: "assembled",
                arguments: "{\"arguments\":{}}",
              }),
            ],
          }),
        }),
      ),
      "Preparing tool call…",
    );
  });

  it("distinguishes thinking from streaming by the latest published block", () => {
    let state = stateOf();
    const push = (event: Parameters<typeof reduce>[1]["event"]) => {
      state = reduce(state, {
        cursor: nextCursor(state.cursor),
        event,
      });
    };
    push({
      type: "attempt_started",
      attempt_id: "a1",
      execution_settings: null,
      model: attemptModel("alpha/model-a"),
    });
    push({ type: "assistant_message_started", attempt_id: "a1", message_id: "m1", request_id: "r1" });
    push(contentAdvance({attempt_id:"a1",message_id:"m1",block_index:0,kind:'reasoning',delta:"hmm"}, 0, 1));
    assert.equal(workingStatus(state), "Thinking…");

    push(contentAdvance({attempt_id:"a1",message_id:"m1",block_index:1,kind:'text',delta:"well"}, 0, 1));
    assert.equal(workingStatus(state), "Streaming response…");
  });

  it("reports a pending approval for the active attempt", () => {
    const interaction = approvalInteraction();
    assert.equal(
      workingStatus(
        stateOf({
          attempt: attemptView({ attempt_id: "attempt-1" }),
          pending_interactions: [interaction],
        }),
      ),
      "Waiting for approval of bash…",
    );
  });

  it("reports a pending questionnaire as a structured answer request", () => {
    assert.equal(
      workingStatus(
        stateOf({
          attempt: attemptView({ attempt_id: "attempt-1" }),
          pending_interactions: [questionnaireInteraction()],
        }),
      ),
      "Waiting for questionnaire…",
    );
  });

  it("keeps human Review distinct from tool permission and mixed waits", () => {
    const review = approvalInteraction();
    review.request.kind = { type: "review", subject_digest: "a".repeat(64), review: {
      instance: { block: { run: { conversation_id: "conv_413055e0-cb3a-7c6d-b9b6-b446a98e0ad1", origin: {type:'tool' as const,attempt_id:"attempt-1"}, invocation: "1" }, definition: { workflow_id: "example", blocks: [] }, invocations: [0] }, node: "review", visit: 0 },
      questionnaire: { questions: [{ question: "Ship it?", header: "review", answer: { type: "single_choice", options: [{ label: "Approve", description: "" }], allow_custom: false } }] },
    } };
    assert.equal(workingStatus(stateOf({ pending_interactions: [review] })), "Waiting for human review…");
    for (const other of [approvalInteraction(), questionnaireInteraction()]) {
      assert.equal(workingStatus(stateOf({ pending_interactions: [review, other] })), "Waiting for 2 human responses…");
    }
  });

  it("surfaces a pending interaction even when another attempt is active", () => {
    assert.equal(
      workingStatus(
        stateOf({
          attempt: attemptView({ attempt_id: "a-other" }),
          pending_interactions: [approvalInteraction()],
        }),
      ),
      "Waiting for approval of bash…",
    );
  });
});

describe("footer", () => {
  it("shows stable model and context without redundant healthy plumbing", () => {
    const rendered = footer(
      stateOf({
        model: sessionModel("alpha/model-a"),
        capabilities: { configured_tools: [], revision: "3" },
      }),
      "connected",
    );
    assert.match(rendered, /alpha\/model-a/);
    assert.doesNotMatch(rendered, /provider alpha/);
    assert.match(rendered, /context unreported/);
    assert.doesNotMatch(rendered, /online|ready|\/help/);
    assert.doesNotMatch(rendered, /cap r3/);
  });

  it("shows only a published human Session name", () => {
    const rendered = footer(
      stateOf(),
      "connected",
      120,
      {
        id: "ses_cef8bce5-49cd-7050-8b3d-a30f5672426b",
        name: "review branch",
        created_at: "2026-08-21T00:00:00Z",
        updated_at: "2026-08-21T00:00:00Z",
        active_node: "node_a84cfe8a-8631-726c-9ac1-92ef5c781daf",
        active_conversation_id: "conv_95a4e75e-d053-7474-b90f-05e38b1dfd17",
        node_count: 1,
      },
    );
    assert.match(rendered, /session review branch/);
    assert.doesNotMatch(rendered, /node node_a84cfe8a-8631-726c-9ac1-92ef5c781daf/);
  });

  it("surfaces unavailable optional capabilities without dying (Issue #81)", () => {
    const healthy = footer(
      stateOf({ capabilities: { configured_tools: [], revision: "3", sources: [] } }),
      "connected",
    );
    assert.doesNotMatch(healthy, /unavailable/);

    const degraded = footer(
      stateOf({
        capabilities: { configured_tools: [],
          revision: "3",
          sources: [
            { source: { type: "mcp", server_id: "python:echo" }, state: { type: "ready" } },
            {
              source: { type: "mcp", server_id: "exa" },
              state: { type: "unavailable" },
            },
            {
              source: { type: "mcp", server_id: "filesystem" },
              state: { type: "ready" },
            },
          ],
        },
      }),
      "connected",
    );
    assert.match(degraded, /1 optional capability unavailable/);
    assert.doesNotMatch(degraded, /cap r3/);
  });

  it("shows the attempt's frozen model when the session moved on", () => {
    const rendered = footer(
      stateOf({
        model: sessionModel("beta/model-b"),
        attempt: attemptView({ turn: 2, model: attemptModel("alpha/model-a") }),
      }),
      "connected",
    );
    assert.match(rendered, /next beta\/model-b/, "the desired session model");
    assert.match(rendered, /attempt alpha\/model-a/, "the frozen attempt model");
    assert.doesNotMatch(rendered, /Working…/);
  });

  it("collapses to one model when all of them agree", () => {
    const rendered = footer(
      stateOf({
        model: sessionModel("alpha/model-a"),
        attempt: attemptView({ model: attemptModel("alpha/model-a") }),
      }),
      "connected",
    );
    assert.ok(!rendered.includes("attempt alpha/model-a"));
    assert.ok(!rendered.includes("cfg "), "no labels are needed when nothing differs");
    assert.match(rendered, /alpha\/model-a/);
  });

  it("shows the effective model when the session cannot use what it configured", () => {
    // Configured A, effective B, no attempt: both are runtime facts and the
    // footer must not silently present one as the other.
    const rendered = footer(
      stateOf({
        model: {
          ...sessionModel("beta/model-b"),
          configured: { model: "alpha/model-a" },
        },
      }),
      "connected",
    );
    assert.match(rendered, /cfg alpha\/model-a/);
    assert.match(rendered, /eff beta\/model-b/);
  });

  it("keeps configured, effective, and attempt when all three differ", () => {
    const rendered = footer(
      stateOf({
        model: {
          ...sessionModel("beta/model-b"),
          configured: { model: "alpha/model-a" },
        },
        attempt: attemptView({ model: attemptModel("gamma/model-c") }),
      }),
      "connected",
    );
    assert.match(rendered, /cfg alpha\/model-a/);
    assert.match(rendered, /next beta\/model-b/, "the next effective model is explicit");
    assert.match(rendered, /attempt gamma\/model-c/);
  });

  it("defers whole model detail when essential facts cannot fit, never inventing a shorter identity", () => {
    const rendered = footer(stateOf({
      model: sessionModel("provider/" + "long-model-identity".repeat(5)),
      effective_approval_mode: "plan",
    }), "connected", 24);
    assert.equal(rendered, "PLAN · model: /settings");
  });

  it("omits settled outcomes from stable context", () => {
    const rendered = footer(
      stateOf({
        attempt: attemptView({
          phase: { type: "settled", outcome: { type: "cancelled", reason: "user_requested" } },
        }),
      }),
      "connected",
    );
    assert.doesNotMatch(rendered, /cancelled|ready/);
  });

  it("distinguishes known usage from usage the runtime has not published", () => {
    assert.match(
      footer(
        stateOf({
          transcript: { statistics: { turns: "1", steps: "1", completed_responses: "1", model_requests: "1", requests_with_usage: "1", reported_usage: { input_tokens: "12500", output_tokens: "840", total_tokens: "13340" } } },
          attempt: attemptView({
            last_usage: { input_tokens: "12500", output_tokens: "840", total_tokens: "13340" },
          }),
        }),
        "connected",
      ),
      /↑12\.5k ↓840/,
    );
    assert.doesNotMatch(
      footer(stateOf({ attempt: attemptView() }), "connected"),
      /tokens pending/,
    );
  });

  it("keeps absent reported token fields distinct from a reported zero", () => {
    const state = stateOf({ transcript: { statistics: {
      turns: "1", steps: "1", completed_responses: "1", model_requests: "1", requests_with_usage: "1",
      reported_usage: { output_tokens: "0" },
    } } });
    assert.match(footer(state, "connected"), /reported ↑\? ↓0/);
    assert.doesNotMatch(footer(state, "connected"), /reported ↑0/);
  });

  it("does not duplicate pending inbound, background, and approval activity", () => {
    const rendered = footer(
      stateOf({
        jobs: [backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running")],
        pending_interactions: [approvalInteraction()],
        inbound: {
          pending: [
            {
              revision: "0", sequence: "1",
              message: {
                id: "m1",
                content: [{ type: "text", text: "queued" }],
                source: "human",
                kind: "message",
              },
            },
          ],
        },
      }),
      "connected",
    );
    assert.doesNotMatch(rendered, /queued 1/);
    assert.doesNotMatch(rendered, /background 1/);
    assert.doesNotMatch(rendered, /human input 1/);
  });

  it("names the generation-owned effective approval mode", () => {
    assert.match(
      footer(stateOf({ effective_approval_mode: "plan" }), "connected"),
      /approval PLAN/,
    );
    assert.match(
      footer(stateOf({ effective_approval_mode: "full_access" }), "connected"),
      /approval FULL ACCESS/,
    );
  });

  it("reports drain and a closed transport without implying cancellation", () => {
    const rendered = footer(stateOf({ shutting_down: true }), "closed: input_eof");
    assert.match(rendered, /draining/);
    assert.match(rendered, /closed: input_eof/);
    assert.ok(!/cancelled/i.test(rendered));
  });

  it("degrades on a narrow terminal instead of writing one unbounded line", () => {
    const state = stateOf({
      model: sessionModel("alpha/model-a"),
      attempt: attemptView({
        execution_settings: null,
        model: attemptModel("beta/model-b"),
        last_usage: { input_tokens: "12500", output_tokens: "840", total_tokens: "13340" },
      }),
      jobs: [backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running")],
      capabilities: { configured_tools: [], revision: "9" },
    });

    const wide = footer(state, "connected", 200);
    assert.equal(wide.split("\n").length, 1);
    assert.match(wide, /context unreported/);

    const narrow = footer(state, "connected", 40);
    const rows = narrow.split("\n");
    assert.ok(rows.length <= 2, "never more than two rows");
    for (const row of rows) {
      assert.ok(row.length <= 40, `row within width: ${JSON.stringify(row)}`);
    }
    // The essential identities survive; optional status and hint content may
    // be dropped or wrapped for a narrow terminal.
    assert.match(narrow, /alpha\/model-a/);
    assert.match(narrow, /attempt beta\/model-b/);
    assert.ok(!narrow.includes("Ctrl+L model"));
  });
});

describe("startup and context", () => {
  it("makes parent and inspected-child context explicit without changing projection state", () => {
    const state = stateOf();
    const parent = footer(state, "connected", 160, undefined, {
      conversationId: "conv_da2992b1-4e15-7f04-87b8-c93e66c2450d",
    });
    const child = footer(state, "connected", 160, undefined, {
      conversationId: "conv_15cf935a-5ce7-72bc-89a4-dbf96abf5352",
      parentConversationId: "conv_da2992b1-4e15-7f04-87b8-c93e66c2450d",
    });
    assert.doesNotMatch(parent, /conversation-parent|parent /);
    assert.match(child, /read-only · Esc parent/);
    assert.doesNotMatch(child, /conversation-child/);
    assert.doesNotMatch(child, /parent conversation-parent/);
  });

  it("is shown before a real turn and reclaimed after transcript content", () => {
    const initial = stateOf();
    assert.equal(startupVisible(initial), true);
    assert.equal(
      startupVisible(stateOf({ messages: [userMessage("m1", "hello")] })),
      false,
    );
  });

  it("shows authoritative welcome facts without client internals", () => {
    const state = stateOf({
      model: sessionModel("alpha/model-a", {
        protocol: "openai_responses",
        contextWindow: 256_000,
        capabilities: {
          inputModalities: ["text"],
          outputModalities: ["text"],
          jsonSchemaOutput: false,
        },
        profile: "medium",
      }),
    });
    const rendered = plainText(
      renderStartup(state, {
        id: "ses_cef8bce5-49cd-7050-8b3d-a30f5672426b",
        name: "review branch",
        created_at: "2026-08-21T00:00:00Z",
        updated_at: "2026-08-21T00:00:00Z",
        active_node: "node_a84cfe8a-8631-726c-9ac1-92ef5c781daf",
        active_conversation_id: "conv_95a4e75e-d053-7474-b90f-05e38b1dfd17",
        node_count: 1,
      }),
    );

    assert.match(rendered, /rustX/);
    assert.match(rendered, /model alpha\/model-a/);
    assert.match(rendered, /provider alpha · Responses/);
    assert.match(rendered, /context unreported/);
    assert.match(rendered, /profile medium/);
    assert.match(rendered, /session review branch/);
    assert.match(rendered, /Ctrl\+L model/);
    assert.match(rendered, /\/help commands/);
    assert.doesNotMatch(rendered, /attachment|conversation|cursor|cap r/i);
  });

  it("uses only the latest runtime-published request usage", () => {
    const state = stateOf({
      attempt: attemptView({
        execution_settings: null,
        model: attemptModel("alpha/model-a", { contextWindow: 256_000 }),
        last_usage: { input_tokens: "25600", output_tokens: "512", total_tokens: "26112" },
      }),
    });
    assert.equal(contextLabel(state), "context unreported", "latest Attempt usage is not context authority");
    state.context.occupancy = { estimated: false, model_deferred:false, model_source:null, input_tokens: "25600", context_window_tokens: "256000", model: "historical/model", breakdown: { system_tokens: "600", tool_tokens: "5000", message_tokens: "20000" } };
    assert.equal(contextLabel(state), "last context 25.6k/256k");
    state.context.occupancy.estimated = true;
    assert.equal(contextLabel(state), "context ~25.6k/256k");
  });
});

describe("activity area", () => {
  it("renders nothing when the runtime knows of no background work", () => {
    assert.equal(renderBackgroundSection(stateOf(), prefs()), "");
    assert.equal(renderInteractionSection(stateOf(), prefs()), "");
  });

  it("shows active and terminal background executions with runtime state", () => {
    const rendered = plainText(
      renderBackgroundSection(
        stateOf({
          jobs: [
            backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "running", {
              progress: { message: "step 2" },
            }),
            backgroundExecution("exec_5d3d6a95-5f18-7b68-afa6-8d669cc7692d", "succeeded", { result: toolResult() }),
          ],
        }),
        prefs(),
      ),
    );
    assert.match(rendered, /Jobs · 1 active of 2 known/);
    assert.match(rendered, /running exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb/);
    assert.match(rendered, /succeeded exec_5d3d6a95-5f18-7b68-afa6-8d669cc7692d/);
    assert.match(rendered, /step 2/);
  });

  it("renders an unknown background outcome distinctly from failure", () => {
    // Issue #202: `outcome_unknown` is terminal, wears the terminal glyph, and
    // names itself — it is never collapsed into `failed` and never rendered
    // as still pending.
    const unknown = plainText(
      renderBackground(
        backgroundExecution("exec_dcf2482f-0967-712f-a8ac-303b64b041d2", "outcome_unknown", {
          result: toolResult({
            status: {
              type: "outcome_unknown",
              detail: "process exited before settlement could be proven",
            },
          }),
        }),
        prefs(),
      ),
    );
    assert.match(unknown, /● .*outcome_unknown exec_dcf2482f-0967-712f-a8ac-303b64b041d2/);
    assert.ok(!unknown.includes("◐"), "a terminal execution never wears the pending glyph");
    assert.ok(!unknown.includes("failed"), "an unknown outcome is not a known failure");
    // The runtime's prose explaining the unknown outcome rides the reason
    // band, driven by the typed status — no text parsing.
    assert.match(unknown, /process exited before settlement could be proven/);

    const failed = plainText(
      renderBackground(
        backgroundExecution("exec_c91fe96e-c3a1-73c0-a1d4-ad8dfbf38f43", "failed", {
          result: toolResult({ status: { type: "failed", error: "exit 1" } }),
        }),
        prefs(),
      ),
    );
    assert.match(failed, /● .*failed exec_c91fe96e-c3a1-73c0-a1d4-ad8dfbf38f43/);
    assert.match(failed, /exit 1/);
  });

  it("counts only non-terminal lifecycle states as active background work", () => {
    // `publishing_terminal` is not terminal: the executor returned but the
    // registry still owns durable publication. `timed_out` and
    // `outcome_unknown` are proven terminal states and leave the active set.
    const state = stateOf({
      jobs: [
        backgroundExecution("exec_533a7ee2-9c1a-7b20-8e75-370fd586217a", "running"),
        backgroundExecution("exec_7fb469e5-9b06-7cd0-a415-1043762abefb", "publishing_terminal"),
        backgroundExecution("exec_c8fe6ab2-de4c-73e9-a357-07bf8b340edb", "timed_out"),
        backgroundExecution("exec_ae0c9efe-be13-78ba-912b-98bb81d01e19", "outcome_unknown"),
      ],
    });
    assert.deepEqual(
      activeBackground(state).map((execution) => execution.job_id),
      ["exec_533a7ee2-9c1a-7b20-8e75-370fd586217a", "exec_7fb469e5-9b06-7cd0-a415-1043762abefb"],
    );
    assert.match(
      plainText(renderBackgroundSection(state, prefs())),
      /Jobs · 2 active of 4 known/,
    );
  });

  it("shows runtime-owned approval facts and the human-input surface hint", () => {
    const state = stateOf({ pending_interactions: [approvalInteraction()] });
    const rendered = plainText(
      renderInteractionSection(state, prefs(), state.pendingInteractions[0]!.interaction),
    );
    assert.match(rendered, /Human input required · 1 pending/);
    assert.match(rendered, /bash/);
    assert.match(rendered, /attempt-1-interaction-1/);
    assert.match(rendered, /native policy requires approval/);
    assert.match(rendered, /printf original/);
    assert.match(rendered, /Ctrl\+G opens the human-input surface/);
    assert.ok(!rendered.includes("/approve"), "the command path is gone");
  });

  it("marks the focused interaction the human-input surface is showing", () => {
    const later = questionnaireInteraction("attempt-1-interaction-z");
    const focused = questionnaireInteraction("attempt-1-interaction-a");
    const rendered = plainText(
      renderInteractionSection(
        stateOf({ pending_interactions: [later, focused] }),
        prefs(),
        focused.interaction,
      ),
    );
    assert.match(rendered, /Focused interaction: conv_01900000-0000-7000-8000-000000000002::attempt-1-interaction-a/);
  });

  it("surfaces an execution whose stream was dropped", () => {
    const state = stateOf({
      attempt: attemptView({
        phase: { type: "settled", outcome: { type: "timed_out" } },
        foreground: [
          foreground("call-1", "tool-bash", "bash", {
            type: "settled",
            arguments: "{\"arguments\":{\"command\":\"sleep 999\"}}",
            result: toolResult({ status: { type: "timed_out" } }),
          }),
        ],
      }),
    });
    const rendered = plainText(
      renderOrphanExecutions(correlateTools(state), prefs()),
    );
    assert.match(rendered, /Executions from an uncommitted turn/);
    assert.match(rendered, /Bash/);
    assert.match(rendered, /timed out/);
  });

  it("renders nothing when every execution has a transcript anchor", () => {
    const state = stateOf({
      messages: [
        {
          role: "assistant",
          id: "m1",
          content: [
            {
              type: "tool_call",
              id: "call-1",
              tool_id: "tool-bash",
              name: "bash",
              arguments: { arguments: { command: "ls" } },
            },
          ],
        },
      ],
      attempt: attemptView({
        foreground: [
          {...foreground("call-1", "tool-bash", "bash", {
            type: "running",
            arguments: "{\"arguments\":{\"command\":\"ls\"}}",
          }),message_id:"m1",occurrence:{locator:{type:"by_message_id",message_id:"m1"},block_index:0}},
        ],
      }),
    });
    assert.equal(renderOrphanExecutions(correlateTools(state), prefs()), "");
  });
});

describe("client collapse is finite and reversible", () => {
  /**
   * The final disclosure contract, at the two places it was not yet held.
   *
   * ```text
   * client collapse    finite, and reversible from facts already held
   * runtime truncation authoritative, and irreversible
   * ```
   *
   * A background settlement and a pending approval both carry runtime prose
   * that can be arbitrarily long, and both are decision-relevant: one explains
   * why work failed, the other is what a reader says allow or deny to. Bounding
   * them is right; bounding them *irreversibly* is not, because the hidden
   * remainder is already in `PresentationState` and can be shown for free.
   *
   * Every case below asserts both halves. A test that only proved the last
   * token was absent when collapsed would pass on a card that could never be
   * opened again.
   */
  const HUGE = "x".repeat(50_000);
  /** Comfortably above one collapsed band, three orders below the input. */
  const CEILING = 4_000;

  function background(
    result: Parameters<typeof toolResult>[0],
    expanded: boolean,
  ): string {
    const preferences = expanded
      ? withExpandedBackgroundExecutions(prefs(), ["exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb"])
      : prefs();
    return plainText(
      renderBackground(
        backgroundExecution("exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb", "failed", { result: toolResult(result) }),
        preferences,
      ),
    );
  }

  function interaction(
    kind: Partial<Extract<InteractionRequest["kind"], { type: "approval" }>>,
    expanded: boolean,
  ): string {
    const request = approvalInteraction();
    if (request.request.kind.type !== "approval") {
      throw new Error("fixture must be an approval interaction");
    }
    const preferences = expanded
      ? withExpandedInteractions(prefs(), [request.interaction])
      : prefs();
    return plainText(
      renderInteractionSection(
        stateOf({
          pending_interactions: [
            {
              ...request,
              request: {
                ...request.request,
                kind: { ...request.request.kind, ...kind, type: "approval" },
              },
            },
          ],
        }),
        preferences,
      ),
    );
  }

  it("bounds a background failure reason and restores it on expansion", () => {
    const collapsed = background({ status: { type: "failed", error: HUGE } }, false);
    assert.ok(
      collapsed.length < CEILING,
      `collapsed background card was ${collapsed.length} characters`,
    );
    assert.match(collapsed, /failed/, "the runtime settlement stays visible");
    assert.match(collapsed, /exec_f42b7a90-69c3-73bb-ba5b-0a4b3c29d4eb/, "the identity stays visible");
    assert.ok(!collapsed.includes(HUGE));

    // The whole explanation, from the same already-held result.
    assert.ok(background({ status: { type: "failed", error: HUGE } }, true).includes(HUGE));
  });

  it("bounds a background denial reason and restores it on expansion", () => {
    const status = { type: "denied" as const, reason: HUGE };
    const collapsed = background({ status }, false);
    assert.ok(collapsed.length < CEILING);
    assert.match(collapsed, /denied/);
    assert.ok(
      !(collapsed.split("\n")[0] ?? "").includes("xx"),
      "prose never reaches the header",
    );
    assert.ok(!collapsed.includes(HUGE));

    assert.ok(background({ status }, true).includes(HUGE));
  });

  it("expands a background reason and body under one expansion state", () => {
    // The bug this replaces: the body honoured the execution's expansion
    // preference while the reason was rendered through a permanently
    // collapsed context, so `/expand job <id>` revealed half the card.
    const result = {
      status: { type: "failed" as const, error: HUGE },
      content: [{ type: "text" as const, text: `${HUGE}TAIL` }],
    };
    const collapsed = background(result, false);
    assert.ok(collapsed.length < CEILING);
    assert.ok(!collapsed.includes("TAIL"));

    const expanded = background(result, true);
    assert.ok(expanded.includes(HUGE), "the reason is complete");
    assert.ok(expanded.includes("TAIL"), "the body is complete");
  });

  it("keeps the runtime's own truncation irreversible", () => {
    // Expanding restores what the client hid. It cannot restore bytes the
    // runtime never sent, and it must not pretend otherwise.
    const result = {
      status: { type: "failed" as const, error: "boom" },
      truncation: { truncated: true, original_bytes: "9001" },
    };
    for (const rendered of [background(result, false), background(result, true)]) {
      assert.match(rendered, /runtime-truncated result \(from 9001 bytes\)/);
    }
  });

  it("bounds a pending approval reason and restores it on expansion", () => {
    const collapsed = interaction({ reason: HUGE }, false);
    assert.ok(
      collapsed.length < CEILING,
      `collapsed approval card was ${collapsed.length} characters`,
    );
    assert.match(collapsed, /bash/, "the tool identity stays visible");
    assert.match(collapsed, /attempt-1-interaction-1/, "the id stays visible");
    assert.match(collapsed, /^\s*x+/m, "the beginning of the reason is on screen");
    assert.ok(!collapsed.includes(HUGE));

    assert.ok(interaction({ reason: HUGE }, true).includes(HUGE));
  });

  it("bounds pending approval arguments and restores them on expansion", () => {
    // A `Write` approval carrying 50 kB of content is exactly the case a
    // reader must be able to inspect *before* answering allow or deny.
    const args = { path: "large.txt", content: HUGE };
    const collapsed = interaction({ arguments: args }, false);
    assert.ok(collapsed.length < CEILING);
    assert.match(collapsed, /large\.txt/, "the identifying argument survives");
    assert.ok(!collapsed.includes(HUGE));

    const expanded = interaction({ arguments: args }, true);
    assert.ok(expanded.includes(HUGE), "the validated arguments are complete");
    // Exactly what the runtime published, never a client-normalized rewrite.
    assert.ok(expanded.includes(JSON.stringify(args, null, 2).split("\n")[1] ?? ""));
  });

  it("bounds a huge reason and huge arguments independently", () => {
    const fields = { reason: `${HUGE}REASONTAIL`, arguments: { content: `${HUGE}ARGTAIL` } };
    const collapsed = interaction(fields, false);
    assert.ok(
      collapsed.length < CEILING,
      `collapsed approval card was ${collapsed.length} characters`,
    );
    assert.ok(!collapsed.includes("REASONTAIL"));
    assert.ok(!collapsed.includes("ARGTAIL"));
    // Neither band starved the other: both reported their own elision.
    assert.equal(
      collapsed.split("\n").filter((line) => line.includes("more characters")).length,
      2,
    );
    assert.ok(
      collapsed.split("\n").every((line) => line.length < DEFAULT_PREVIEW_CHARS + 200),
    );

    const expanded = interaction(fields, true);
    assert.ok(expanded.includes("REASONTAIL"));
    assert.ok(expanded.includes("ARGTAIL"));
  });

  it("tells the reader how to see the rest", () => {
    const collapsed = interaction({ reason: HUGE }, false);
    assert.match(collapsed, /\/expand interaction <conversation-id>::<interaction-id>/);
    assert.match(collapsed, /Ctrl\+G opens the human-input surface/);
  });
});

it("absent metadata is omitted and footer never reads transcript history", () => {
  for (const name of [undefined, null, "", "   "]) {
    const state = stateOf();
    Object.defineProperty(state, "transcript", { get: () => assert.fail("footer must not retokenize history") });
    const session = { id: "internal-session", name, active_node: "internal-node" } as unknown as import("../src/protocol/app-server.ts").SessionView;
    const rendered = footer(state, "connected", 120, session, { conversationId: "internal-conversation" });
    assert.doesNotMatch(rendered, /undefined|null|session |internal-|online|ready|provider/);
  }
});

it("an unavailable selection is named as configured, never shown through a fallback", () => {
  // Issue #459: the published catalog no longer admits the configured Model.
  const retained = stateOf({ model: { ...sessionModel("gone/model"), unavailable: "unknown model gone/model" } });
  const loaded = stateOf({ model: { ...sessionModel("gone/model"), effective: undefined, auxiliary: undefined, unavailable: "unknown model gone/model" } });
  for (const state of [retained, loaded]) {
    const rendered = plainText(footer(state, "connected"));
    assert.match(rendered, /gone\/model unavailable/);
    assert.doesNotMatch(rendered, /eff |cfg /);
    const startup = plainText(renderStartup(state));
    assert.match(startup, /gone\/model unavailable/);
    assert.doesNotMatch(startup, /provider /);
    const model = renderModel(state);
    assert.match(model, /- effective: unavailable — unknown model gone\/model/);
    assert.doesNotMatch(model, /context window|capabilities:/);
  }
});

it("unknown context window is omitted and snapshot replacement rebuilds approval/model truth", () => {
  const before = stateOf({ model: sessionModel("old/model"), effective_approval_mode: "plan" });
  const after = stateOf({ model: sessionModel("new/model"), effective_approval_mode: "full_access" });
  assert.match(footer(before, "connected"), /approval PLAN/);
  assert.match(footer(after, "connected"), /new\/model.*approval FULL ACCESS/);
  assert.doesNotMatch(footer(after, "connected"), /old\/model|next attempt/);
  const noWindow = stateOf({ model: { ...sessionModel("new/model"), effective: { ...sessionModel("new/model").effective!, contextWindow: 0 } } });
  assert.equal(contextLabel(noWindow), "context unreported");
  assert.match(footer(noWindow, "connected"), /context unreported/);
});

it("drops tokens then Session then context before essential facts require two rows", () => {
  const state = stateOf({ attempt: attemptView({ phase: { type: "settled", outcome: { type: "completed", finish_reason: { type: "stop" } } }, last_usage: { input_tokens: "1", output_tokens: "2", total_tokens: "3" } }) });
  state.statistics = { turns: "1", steps: "1", completed_responses: "1", model_requests: "1", requests_with_usage: "1", reported_usage: { input_tokens: "1", output_tokens: "2", total_tokens: "3" } };
  const session = { name: "work" } as import("../src/protocol/app-server.ts").SessionView;
  const wide = footer(state, "connected", 200, session);
  assert.match(wide, /session work.*↑1 ↓2/);
  const withoutTokens = footer(state, "connected", wide.length - 1, session);
  assert.match(withoutTokens, /session work/); assert.doesNotMatch(withoutTokens, /↑/);
  const withoutSession = footer(state, "connected", withoutTokens.length - 1, session);
  assert.match(withoutSession, /context/); assert.doesNotMatch(withoutSession, /session/);
  const essentials = footer(state, "connected", 30, session);
  assert.doesNotMatch(essentials, /context|session|↑/);
  assert.match(essentials, /alpha\/model-a.*approval PLAN/s);
  assert.ok(essentials.split("\n").length <= 2);
});


it("footer view recomputes segment selection on resize without a native event", () => {
  let state = stateOf();
  const view = new FooterView(() => ({ state, connection: "connected" }));
  assert.match(plainText(view.render(80).join("\n")), /context/);
  const narrow = plainText(view.render(40).join("\n"));
  assert.doesNotMatch(narrow, /context/);
  assert.ok(narrow.split("\n").every((row) => row.length <= 40));
  state = stateOf({ effective_approval_mode: "full_access" });
  assert.match(plainText(view.render(80).join("\n")), /FULL ACCESS/);
});


it('deferred occupancy model keeps native quantities without a guessed identity', () => {
  const state = stateOf({context:{compaction_count:0,compaction_in_progress:false,occupancy:{
    estimated:false,input_tokens:'25600',context_window_tokens:'256000',model:null,
    model_deferred:true,model_source:'context.occupancy.inherited.model',
    breakdown:{system_tokens:'600',tool_tokens:'5000',message_tokens:'20000'},
  }}});
  assert.equal(contextLabel(state), 'last context 25.6k/256k · model deferred (/context-model)');
});

describe("Session configuration status", () => {
  type Status = "applied" | "preparing" | "ready" | "failed" | "uncertain";
  const unit = (status: Status) => status === "failed" || status === "uncertain" ? { status, diagnostic: "store unavailable" } : { status };
  const application = (status: Status, capabilities: Status = "applied") => ({
    scope: "s", sources: [{ kind: "user" as const }], version: "1", desired: { input_revision: "i", attempt: "1" },
    units: { execution_policy: { status: "applied" as const }, instructions: unit(status), capabilities: unit(capabilities) },
  });
  it("never claims the previous configuration was kept for an uncertain commit", () => {
    for (const shown of [application("uncertain"), application("failed", "uncertain")]) {
      const wide = footer(stateOf(), "connected", 160, undefined, undefined, shown);
      assert.match(wide, /config applied, not recorded · new work waits/);
      assert.doesNotMatch(wide, /previous kept/);
      const narrow = footer(stateOf(), "connected", 40, undefined, undefined, shown);
      assert.match(narrow, /config uncertain/);
      assert.doesNotMatch(narrow, /previous kept|config failed/);
    }
  });
  it("is silent once applied and names pending or failed work compactly", () => {
    assert.doesNotMatch(footer(stateOf(), "connected", 160, undefined, undefined, application("applied")), /config/);
    assert.match(footer(stateOf(), "connected", 160, undefined, undefined, application("preparing")), /config preparing/);
    assert.match(footer(stateOf(), "connected", 160, undefined, undefined, application("ready")), /config applies after current work/);
    assert.match(footer(stateOf(), "connected", 160, undefined, undefined, application("failed")), /config failed · previous kept/);
  });
});
