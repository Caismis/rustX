/**
 * The tool card: runtime facts decide semantics, tool identity decides looks.
 *
 * The two halves are tested separately on purpose. The status half must be
 * identical for every tool given the same runtime result; the presentation
 * half may differ per tool and must always degrade to the generic renderer
 * rather than fail.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { CODE_MODE_TOOL_ID } from "../../protocol/app-server/code-mode.ts";
import type { CorrelatedTool } from "../src/presentation/tools.ts";
import type { ToolExecutionResult } from "../src/protocol/app-server.ts";
import {
  formatDuration,
  renderToolCard,
} from "../src/ui/components/tool-card.ts";
import { hasSpecializedRenderer } from "../src/ui/components/tool-renderers.ts";
import {
  DEFAULT_PREVIEW_CHARS,
  DEFAULT_PREVIEW_LINES,
} from "../src/ui/preferences.ts";
import { plainText } from "../src/ui/theme.ts";
import { toolResult } from "./support/fixtures.ts";

const BUDGET = {
  maxLines: DEFAULT_PREVIEW_LINES,
  maxChars: DEFAULT_PREVIEW_CHARS,
};
const context = { expanded: false, budget: BUDGET };
const expanded = { expanded: true, budget: BUDGET };

function tool(overrides: Partial<CorrelatedTool> = {}): CorrelatedTool {
  return {
    callId: "call-1",
    toolId: "tool-unknown",
    name: "unknown_tool",
    argumentsText: "{}",
    lifecycle: { type: "assembled" },
    committed: false,
    resultCommitted: false,
    ...overrides,
  };
}

function card(overrides: Partial<CorrelatedTool> = {}, ctx = context): string {
  return plainText(renderToolCard(tool(overrides), ctx));
}

function settled(result: Partial<ToolExecutionResult> = {}) {
  return { type: "settled" as const, result: toolResult(result) };
}

function lineCount(rendered: string): number {
  return rendered.split("\n").length;
}

describe("runtime-owned outcomes", () => {
  it("reports every settlement exactly as the runtime published it", () => {
    const cases: Array<[Partial<ToolExecutionResult>, RegExp]> = [
      [{}, /ok/],
      [{ status: { type: "failed", error: "boom" } }, /failed/],
      // The header names the settlement; the reason is a separate band.
      [{ status: { type: "denied", reason: "human denied" } }, /denied/],
      [
        {
          status: {
            type: "cancelled",
            reason: "user_requested",
            phase: "during_execution",
          },
        },
        /cancelled \(user_requested, during_execution\)/,
      ],
      [{ status: { type: "timed_out" } }, /timed out/],
      [
        { status: { type: "outcome_unknown", detail: "process vanished" } },
        /outcome unknown/,
      ],
    ];
    for (const [result, expected] of cases) {
      assert.match(card({ lifecycle: settled(result) }), expected);
    }
  });

  it("keeps an unknown outcome distinct from a known failure, detail and all", () => {
    const unknown = card({
      lifecycle: settled({
        status: {
          type: "outcome_unknown",
          detail: "worker exited before settlement was recorded",
        },
      }),
    });
    // The header names the settlement as unknown, never as a failure, and
    // the bounded detail lands in the reason band like a denial's prose.
    assert.match(unknown, /outcome unknown/);
    assert.match(unknown, /worker exited before settlement was recorded/);
    assert.ok(!/failed/.test(unknown));
    assert.ok(!/interrupted/.test(unknown));

    const failed = card({
      lifecycle: settled({ status: { type: "failed", error: "boom" } }),
    });
    assert.match(failed, /failed/);
    assert.ok(!/outcome unknown/.test(failed));
  });

  it("never reads a status out of the output text", () => {
    // Output that says "ok" under an outcome-unknown settlement is still of
    // unknown outcome; output that says "error" under a success is still ok.
    const unknown = card({
      lifecycle: settled({
        status: { type: "outcome_unknown", detail: "settlement not recorded" },
        content: [{ type: "text", text: "test result: ok. 842 passed" }],
      }),
    });
    assert.match(unknown, /outcome unknown/);
    assert.ok(!/(^|\s)ok(\s|$)/.test(unknown.split("\n")[0] ?? ""));

    const success = card({
      lifecycle: settled({
        content: [{ type: "text", text: "error: everything is on fire" }],
      }),
    });
    assert.match(success.split("\n")[0] ?? "", /ok/);
  });

  it("does not infer running from an absent result", () => {
    assert.match(card({ lifecycle: { type: "assembled" } }), /preparing/);
    assert.ok(!/running/.test(card({ lifecycle: { type: "assembled" } })));
  });

  it("shows the runtime's duration and exit code, and never invents them", () => {
    assert.match(
      card({ lifecycle: settled({ duration_ms: "2800", exit_code: 0 }) }),
      /2\.8s.*exit 0/,
    );
    assert.ok(!/exit/.test(card({ lifecycle: settled({ duration_ms: "12" }) })));
  });

  it("reports runtime truncation separately from the visual collapse", () => {
    const rendered = card({
      lifecycle: settled({
        truncation: { truncated: true, original_bytes: "9001" },
      }),
    });
    assert.match(rendered, /runtime-truncated result \(from 9001 bytes\)/);
    // Expanding the card is a client act and does not undo the runtime's own
    // truncation, which stays reported.
    assert.match(
      card(
        {
          lifecycle: settled({
            truncation: { truncated: true, original_bytes: "9001" },
          }),
        },
        expanded,
      ),
      /runtime-truncated result/,
    );
  });

  it("keeps the lifecycle identical across tools with different renderers", () => {
    const lifecycle = settled({ status: { type: "failed", error: "boom" } });
    const specialized = card({
      toolId: "tool-bash",
      name: "bash",
      argumentsText: "{\"command\":\"ls\"}",
      lifecycle,
    });
    const generic = card({
      toolId: "tool-python-thing",
      name: "thing",
      argumentsText: "{}",
      lifecycle,
    });

    assert.ok(hasSpecializedRenderer("tool-bash"));
    assert.ok(!hasSpecializedRenderer("tool-python-thing"));
    for (const rendered of [specialized, generic]) {
      assert.match(rendered.split("\n")[0] ?? "", /failed/);
      assert.match(rendered, /boom/);
    }
  });
});

describe("progressive disclosure", () => {
  const long = Array.from({ length: 30 }, (_, index) => `line ${index}`).join("\n");

  it("bounds a long body and says how much is hidden", () => {
    const rendered = card({
      lifecycle: settled({ content: [{ type: "text", text: long }] }),
    });
    assert.match(rendered, /line 0/);
    assert.match(rendered, /line 7/);
    assert.ok(!rendered.includes("line 8"));
    assert.match(rendered, /… 22 more lines · ctrl\+o to expand/);
  });

  it("shows everything when expanded, deterministically", () => {
    const rendered = card(
      { lifecycle: settled({ content: [{ type: "text", text: long }] }) },
      expanded,
    );
    assert.match(rendered, /line 29/);
    assert.ok(!rendered.includes("more lines"));
  });

  it("renders an empty result without inventing content", () => {
    const rendered = card({ lifecycle: settled({ content: [] }) });
    assert.match(rendered.split("\n")[0] ?? "", /ok/);
    assert.equal(rendered.split("\n").length, 1);
  });
});

describe("progressive disclosure bounds call details too", () => {
  /**
   * A collapsed card must stay concise whatever the *call* looks like, not
   * only whatever the result looks like. The bound is owned by the card
   * shell, so it applies to every renderer — including ones written later.
   *
   * Expanding is pure presentation throughout: each case renders the same
   * `CorrelatedTool` twice, with nothing but the collapse flag changed.
   */
  it("bounds a huge generic argument object", () => {
    const items = Array.from({ length: 300 }, (_, index) => `item-${index}`);
    const argumentsText = JSON.stringify({ items });
    const collapsed = card({
      toolId: "tool-mcp-bulk",
      name: "bulk",
      argumentsText,
      lifecycle: { type: "running" },
    });
    assert.ok(
      lineCount(collapsed) <= DEFAULT_PREVIEW_LINES + 3,
      `collapsed card was ${lineCount(collapsed)} lines`,
    );
    assert.match(collapsed, /… \d+ more argument lines · ctrl\+o to expand/);
    assert.ok(!collapsed.includes("item-299"), "the full object is not printed");

    const opened = card(
      {
        toolId: "tool-mcp-bulk",
        name: "bulk",
        argumentsText,
        lifecycle: { type: "running" },
      },
      expanded,
    );
    // Every argument fact the client already holds, and nothing more: the
    // expansion reads the same `argumentsText` string.
    assert.match(opened, /item-0/);
    assert.match(opened, /item-299/);
    assert.ok(!/more argument lines/.test(opened));
  });

  it("bounds a large Edit diff instead of dumping it", () => {
    const oldText = Array.from({ length: 60 }, (_, i) => `old ${i}`).join("\n");
    const newText = Array.from({ length: 60 }, (_, i) => `new ${i}`).join("\n");
    const call = {
      toolId: "tool-edit",
      name: "edit",
      argumentsText: JSON.stringify({
        path: "/workspace/src/lib.rs",
        edits: [{ oldText, newText }],
      }),
      lifecycle: { type: "assembled" as const },
    };

    const collapsed = card(call);
    assert.match(collapsed, /Edit/);
    assert.match(collapsed, /src\/lib\.rs/, "the subject stays visible");
    assert.match(collapsed, /1 replacement/, "the runtime-derived count stays visible");
    assert.ok(
      lineCount(collapsed) <= DEFAULT_PREVIEW_LINES + 3,
      `collapsed Edit card was ${lineCount(collapsed)} lines`,
    );
    assert.ok(!collapsed.includes("new 59"), "the whole diff is not dumped");
    assert.match(collapsed, /… \d+ more argument lines/);

    const opened = card(call, expanded);
    assert.match(opened, /^\s*- old 59$/m);
    assert.match(opened, /^\s*\+ new 59$/m);
  });

  it("bounds a large multiline Bash command", () => {
    const command = [
      "set -euo pipefail",
      ...Array.from({ length: 40 }, (_, i) => `echo step-${i}`),
    ].join("\n");
    const call = {
      toolId: "tool-bash",
      name: "bash",
      argumentsText: JSON.stringify({ command }),
      lifecycle: { type: "running" as const },
    };

    const collapsed = card(call);
    assert.match(collapsed, /\$ set -euo pipefail/, "the first line identifies the call");
    assert.match(collapsed, /running/, "the runtime lifecycle is never hidden");
    assert.ok(
      lineCount(collapsed) <= DEFAULT_PREVIEW_LINES + 3,
      `collapsed Bash card was ${lineCount(collapsed)} lines`,
    );
    assert.ok(!collapsed.includes("echo step-39"));

    assert.match(card(call, expanded), /echo step-39/);
  });

  it("bounds a long partially streamed argument fragment", () => {
    // Not JSON yet, and with no line structure to bound: the raw fallback is
    // bounded by characters so a streaming fragment cannot fill the terminal.
    const fragment = `{"query":"${"x".repeat(4_000)}`;
    const call = {
      toolId: "tool-mcp-search",
      name: "search",
      argumentsText: fragment,
      lifecycle: { type: "assembled" as const },
    };

    const collapsed = card(call);
    assert.ok(
      collapsed.length < DEFAULT_PREVIEW_CHARS + 200,
      `collapsed fragment card was ${collapsed.length} characters`,
    );
    assert.match(collapsed, /… \d+ more characters · ctrl\+o to expand/);
    assert.match(collapsed, /search/, "the identity survives the bound");

    const opened = card(call, expanded);
    assert.ok(opened.includes("x".repeat(4_000)));
    assert.ok(!/more characters/.test(opened));
  });

  it("bounds call and result independently on one card", () => {
    const command = Array.from({ length: 40 }, (_, i) => `echo call-${i}`).join("\n");
    const output = Array.from({ length: 40 }, (_, i) => `result-${i}`).join("\n");
    const call = {
      toolId: "tool-bash",
      name: "bash",
      argumentsText: JSON.stringify({ command }),
      lifecycle: settled({
        content: [
          {
            type: "json" as const,
            value: { exit_code: 0, output, truncated: false },
          },
        ],
        exit_code: 0,
      }),
    };

    const collapsed = card(call);
    // Neither band may be starved by the other, and neither may be unbounded.
    assert.match(collapsed, /… \d+ more argument lines/);
    assert.match(collapsed, /… \d+ more lines/);
    assert.match(collapsed, /echo call-0/);
    assert.match(collapsed, /result-0/);
    assert.ok(!collapsed.includes("echo call-39"));
    assert.ok(!collapsed.includes("result-39"));
    assert.ok(
      lineCount(collapsed) <= 2 * DEFAULT_PREVIEW_LINES + 6,
      `collapsed card was ${lineCount(collapsed)} lines`,
    );

    const opened = card(call, expanded);
    assert.match(opened, /echo call-39/);
    assert.match(opened, /result-39/);
  });

  it("bounds a runtime failure reason without hiding its beginning", () => {
    const error = Array.from({ length: 40 }, (_, i) => `reason ${i}`).join("\n");
    const call = {
      lifecycle: settled({ status: { type: "failed" as const, error }, content: [] }),
    };
    const collapsed = card(call);
    assert.match(collapsed.split("\n")[0] ?? "", /failed/, "the settlement is never hidden");
    assert.match(collapsed, /reason 0/, "the explanation starts on screen");
    assert.match(collapsed, /… \d+ more reason lines/);
    assert.ok(!collapsed.includes("reason 39"));
    assert.match(card(call, expanded), /reason 39/);
  });

  it("keeps the subject band to one line whatever the arguments contain", () => {
    // A published path with an embedded newline must not turn the
    // always-visible band into an unbounded one.
    const rendered = card({
      toolId: "tool-write",
      name: "write",
      argumentsText: JSON.stringify({
        path: `a.rs\n${"b\n".repeat(50)}`,
        content: "x",
      }),
    });
    // The subject shares the header line, and stays exactly one line of it.
    assert.match(rendered, /^◇ Write a\.rs …/m);
    assert.ok(!rendered.includes("\nb"));
    assert.ok(rendered.split("\n").length <= DEFAULT_PREVIEW_LINES + 3);
  });

  it("bounds many non-textual result markers as body", () => {
    const rendered = card({
      lifecycle: settled({
        content: Array.from({ length: 40 }, (_, index) => ({
          type: "file" as const,
          artifact_id: `artifact-${index}`,
          name: `out-${index}.txt`,
        })),
      }),
    });
    assert.match(rendered, /\(file\)/);
    assert.match(rendered, /… \d+ more lines/);
    assert.ok(rendered.split("\n").length <= DEFAULT_PREVIEW_LINES + 3);
  });

  it("keeps identity, status, reason, and runtime truncation visible when collapsed", () => {
    const items = Array.from({ length: 200 }, (_, index) => `item-${index}`);
    const collapsed = card({
      toolId: "tool-mcp-bulk",
      name: "bulk",
      argumentsText: JSON.stringify({ items }),
      lifecycle: settled({
        status: { type: "denied", reason: "human denied" },
        content: [{ type: "text", text: Array.from({ length: 50 }, (_, i) => `o${i}`).join("\n") }],
        truncation: { truncated: true, original_bytes: "9001" },
      }),
    });
    assert.match(collapsed, /bulk/);
    // The header states the settlement and stops there; the runtime's own
    // prose lives once, in the bounded reason band below it.
    assert.match(collapsed.split("\n")[0] ?? "", /denied/);
    assert.ok(!(collapsed.split("\n")[0] ?? "").includes("human denied"));
    assert.equal(
      collapsed.split("\n").filter((line) => line.includes("human denied")).length,
      1,
      "one runtime fact, reported once",
    );
    assert.match(collapsed, /runtime-truncated result \(from 9001 bytes\)/);
  });
});

describe("the generic fallback", () => {
  it("renders an unknown tool by its published name", () => {
    const rendered = card({
      toolId: "tool-mcp-corpus-search",
      name: "search",
      argumentsText: "{\"query\":\"AttemptSettled\",\"limit\":5}",
      lifecycle: { type: "running" },
    });
    assert.match(rendered, /search/);
    assert.match(rendered, /"query": "AttemptSettled"/);
    assert.match(rendered, /running/);
  });

  it("falls back to the tool id when no name was published", () => {
    assert.match(card({ name: "", toolId: "tool-x" }), /tool-x/);
  });

  it("shows a partially streamed argument fragment without crashing", () => {
    const rendered = card({ argumentsText: '{"command":' });
    assert.match(rendered, /\{"command":/);
  });

  it("renders published JSON result content", () => {
    const rendered = card({
      lifecycle: settled({
        content: [{ type: "json", value: { total: 3, items: ["a"] } }],
      }),
    });
    assert.match(rendered, /"total": 3/);
  });

  it("keeps file and image content explicit", () => {
    const rendered = card({
      lifecycle: settled({
        content: [
          { type: "file", artifact_id: "artifact-1", name: "out.txt" },
          { type: "image", artifact_id: "artifact-2" },
        ],
      }),
    });
    assert.match(rendered, /\(file\)/);
    assert.match(rendered, /\(image\)/);
  });

  it("shows a failure reason even when the result carries no content", () => {
    const rendered = card({
      lifecycle: settled({
        status: { type: "failed", error: "cannot read a.rs" },
        content: [],
      }),
    });
    assert.match(rendered, /cannot read a\.rs/);
  });
});

describe("specialized native renderers", () => {
  it("renders Bash as a command line, not argument JSON", () => {
    const rendered = card({
      toolId: "tool-bash",
      name: "bash",
      argumentsText: "{\"command\":\"cargo test --all\",\"timeout_seconds\":0.5}",
      lifecycle: settled({
        content: [
          {
            type: "json",
            value: {
              exit_code: 0,
              output: "test result: ok. 842 passed\n",
            },
          },
        ],
        exit_code: 0,
        duration_ms: "2800",
      }),
    });
    assert.match(
      rendered,
      /^✓ Bash \$ cargo test --all \(foreground wait 0\.5s\) · ok · 2\.8s · exit 0$/m,
    );
    assert.match(rendered, /test result: ok\. 842 passed/);
    assert.ok(!rendered.includes('"command"'));
  });

  it("renders Bash launch receipts and their optional promotion output", () => {
    const receipt = { job_id: "exec_one", status: "running", background_reason: "requested", full_output_path: "/output", output: "", truncated: false };
    const render = (value: typeof receipt) => card({
      toolId: "tool-bash", name: "bash",
      argumentsText: '{"command":"printf hello","description":"Inspect output"}',
      lifecycle: settled({ content: [{ type: "json", value }] }),
    });
    assert.match(render(receipt), /Bash Inspect output[\s\S]*Background Job · exec_one · running[\s\S]*\/output/);
    const rendered = render({ ...receipt, background_reason: "foreground_timeout", output: "hello", truncated: true });
    assert.match(rendered, /Foreground wait ended · exec_one · running[\s\S]*\/job-output exec_one[\s\S]*\/job-kill exec_one/);
    assert.match(rendered, /Output truncated[\s\S]*\/output[\s\S]*hello/);
    assert.doesNotMatch(rendered, /\(no output\)|exit 0|timed out/);
  });

  it("preserves the native reader guidance and the exact Client path even without a reader", () => {
    for (const text of ['Read more with read({"path":"/client/log"}).', 'Read more in codemode with tools.read.', 'No reader is available to this agent.']) {
      const rendered = card({ toolId: 'tool-bash', name: 'bash', argumentsText: '{"command":"report"}',
        lifecycle: settled({ managed_output: { type: 'partial', locator: '/client/log', diagnostic: 'quota exceeded' },
          content: [{ type: 'json', value: { output: 'preview' } }, { type: 'text', text }] }),
      });
      assert.ok(rendered.includes(text));
      assert.match(rendered, /Saved prefix only · \/client\/log[\s\S]*quota exceeded/);
    }
  });

  it("reports a Bash call with no output as having none", () => {
    const rendered = card({
      toolId: "tool-bash",
      name: "bash",
      argumentsText: "{\"command\":\"true\"}",
      lifecycle: settled({
        content: [
          { type: "json", value: { exit_code: 0, output: "" } },
        ],
        exit_code: 0,
      }),
    });
    assert.match(rendered, /\(no output\)/);
  });

  it("renders Read as a path and the window that was asked for", () => {
    assert.match(
      card({
        toolId: "tool-read",
        name: "read",
        argumentsText:
          "{\"path\":\"/workspace/src/runtime/agent_loop.rs\",\"offset\":120,\"limit\":121}",
      }),
      /Read[\s\S]*src\/runtime\/agent_loop\.rs[\s\S]*lines 120–240/,
    );
    assert.match(
      card({
        toolId: "tool-read",
        name: "read",
        argumentsText: "{\"path\":\"/workspace/a.rs\",\"offset\":10}",
      }),
      /from line 10/,
    );
    // With no window published, none is stated: the runtime's default is the
    // runtime's business.
    const bare = card({
      toolId: "tool-read",
      name: "read",
      argumentsText: "{\"path\":\"/workspace/a.rs\"}",
    });
    assert.ok(!/lines |from line |first /.test(bare));
  });

  it("renders Grep as a query, a scope, and a match summary", () => {
    const rendered = card({
      toolId: "tool-grep",
      name: "grep",
      argumentsText:
        "{\"pattern\":\"AttemptSettled\",\"path\":\"src/runtime\",\"literal\":true}",
      lifecycle: settled({
        content: [{ type: "text", text: "src/runtime/a.rs:12:   AttemptSettled,\nsrc/runtime/b.rs:40: AttemptSettled {" }],
      }),
    });
    assert.match(rendered, /Grep/);
    assert.match(rendered, /"AttemptSettled"/);
    assert.match(rendered, /src\/runtime · literal/);
    assert.match(rendered, /src\/runtime\/a\.rs:12:.*AttemptSettled,/);
  });

  it("renders Find as a pattern and a path count", () => {
    const rendered = card({
      toolId: "tool-find",
      name: "find",
      argumentsText: "{\"pattern\":\"**/*.rs\"}",
      lifecycle: settled({
        content: [{ type: "text", text: "a.rs\nb.rs\nc.rs" }],
      }),
    });
    assert.match(rendered, /Find/);
    assert.match(rendered, /b\.rs/);
  });

  it("renders Edit as a path plus a diff derived only from the arguments", () => {
    const rendered = card({
      toolId: "tool-edit",
      name: "edit",
      argumentsText: JSON.stringify({
        path: "/workspace/src/lib.rs",
        edits: [{ oldText: "let x = 1;", newText: "let x = 2;" }],
      }),
      lifecycle: settled({
        content: [{ type: "text", text: "Successfully replaced 1 block(s) in /workspace/src/lib.rs." }],
      }),
    });
    assert.match(rendered, /Edit/);
    assert.match(rendered, /src\/lib\.rs/);
    assert.match(rendered, /^\s*- let x = 1;$/m);
    assert.match(rendered, /^\s*\+ let x = 2;$/m);
    assert.match(rendered, /Successfully replaced 1 block/);
  });

  it("renders Write as a path plus the runtime's own byte count", () => {
    const rendered = card({
      toolId: "tool-write",
      name: "write",
      argumentsText: JSON.stringify({ path: "/workspace/notes.md", content: "a\nb\nc" }),
      lifecycle: settled({
        content: [
          { type: "text", text: "Successfully wrote to /workspace/notes.md" },
        ],
      }),
    });
    assert.match(rendered, /Write/);
    assert.match(rendered, /\/workspace\/notes\.md/);
    assert.match(rendered, /3 lines/);
    assert.match(rendered, /Successfully wrote to \/workspace\/notes.md/);
  });

  it("degrades to the generic presentation on an unexpected argument shape", () => {
    // Every specialized renderer is handed a shape it cannot read. None may
    // crash, and each must still show the call.
    const shapes = [
      ["tool-bash", "bash", '{"cmd":"ls"}'],
      ["tool-read", "read", '{"file":"a.rs"}'],
      ["tool-grep", "grep", '{"regex":"x"}'],
      ["tool-find", "find", "[1,2,3]"],
      ["tool-edit", "edit", '{"path":"/workspace/a.rs","edits":"not-a-list"}'],
      ["tool-write", "write", '{"path":"/workspace/a.rs"}'],
    ] as const;
    for (const [toolId, name, business] of shapes) {
      const argumentsText = JSON.stringify(JSON.parse(business));
      const rendered = card({ toolId, name, argumentsText });
      assert.match(rendered, new RegExp(name), toolId);
    }
  });

  it("degrades to the generic result body on an unexpected result shape", () => {
    const rendered = card({
      toolId: "tool-bash",
      name: "bash",
      argumentsText: "{\"command\":\"ls\"}",
      lifecycle: settled({ content: [{ type: "text", text: "plain output" }] }),
    });
    assert.match(rendered, /\$ ls/);
    assert.match(rendered, /plain output/);
  });
});

describe("boundedness in both dimensions", () => {
  /**
   * The bug this suite exists for: a line budget alone is not a bound.
   *
   * `{"payload": "<50 kB>"}` is three pretty-printed lines, a 50 kB path is
   * one line, and a 50 kB denial reason is one line. Every case below would
   * have passed a "show the first 8 lines" rule while printing 50 kB.
   *
   * Each case asserts an actual ceiling rather than only the absence of the
   * last token, and asserts that doubling the input does not move it — a
   * collapsed card that cannot grow with its input is bounded, whatever the
   * constants are.
   */
  const HUGE = "x".repeat(50_000);
  const HUGER = "x".repeat(200_000);
  /**
   * The widest a collapsed card may be.
   *
   * Derived from the policy, not guessed: at most one clipped band per
   * budget — subject 160, call detail 1000, reason 1000, summary 240, result
   * detail 1000 — plus header, elision markers, indentation, and the runtime
   * truncation notice. 4 kB is comfortably above that and three orders of
   * magnitude below the inputs here.
   */
  const CEILING = 4_000;

  function bothSizes(build: (payload: string) => Partial<CorrelatedTool>): {
    small: string;
    large: string;
  } {
    return { small: card(build(HUGE)), large: card(build(HUGER)) };
  }

  function assertBounded(name: string, build: (payload: string) => Partial<CorrelatedTool>) {
    const { small, large } = bothSizes(build);
    assert.ok(small.length < CEILING, `${name} collapsed to ${small.length} characters`);
    assert.ok(
      lineCount(small) <= 4 * DEFAULT_PREVIEW_LINES,
      `${name} collapsed to ${lineCount(small)} lines`,
    );
    // Quadrupling the input may move the card only by the decimal width of
    // the omitted-count markers. Anything proportional fails here.
    assert.ok(
      large.length - small.length < 32,
      `${name} grew ${large.length - small.length} characters when the input grew 150 kB`,
    );
    return small;
  }

  it("bounds a parsed JSON argument whose bulk is one enormous string", () => {
    const build = (payload: string) => ({
      toolId: "tool-mcp-ingest",
      name: "ingest",
      argumentsText: JSON.stringify({ payload }),
    });
    const collapsed = assertBounded("generic JSON", build);
    assert.match(collapsed, /ingest/, "the identity survives the bound");
    // Both dimensions are reported: the closing brace was dropped as a line,
    // and the payload line was cut mid-content.
    assert.match(collapsed, /… 1 more argument line · \d+ more characters · ctrl\+o to expand/);

    // Expansion reveals the whole fact the client already holds. It re-renders
    // the published arguments — no request, no re-execution, no read.
    assert.ok(card(build(HUGE), expanded).includes(HUGE));
  });

  it("bounds an Edit diff whose replacement is one enormous line", () => {
    const build = (payload: string) => ({
      toolId: "tool-edit",
      name: "edit",
      argumentsText: JSON.stringify({
        path: "/workspace/src/lib.rs",
        edits: [{ oldText: payload, newText: payload }],
      }),
    });
    const collapsed = assertBounded("Edit", build);
    assert.match(collapsed, /src\/lib\.rs/);
    assert.ok(card(build(HUGE), expanded).includes(HUGE));
  });

  it("bounds a Bash subject that is one enormous command line", () => {
    const build = (payload: string) => ({
      toolId: "tool-bash",
      name: "bash",
      argumentsText: JSON.stringify({ command: payload }),
    });
    const collapsed = assertBounded("Bash", build);
    assert.match(collapsed, /\$ x/);
    assert.match(collapsed, /… \d+ more characters/);
    assert.ok(card(build(HUGE), expanded).includes(HUGE));
  });

  it("bounds a Grep subject that is one enormous pattern", () => {
    assertBounded("Grep", (payload) => ({
      toolId: "tool-grep",
      name: "grep",
      argumentsText: JSON.stringify({ pattern: payload }),
    }));
  });

  it("bounds a Read subject that is one enormous path", () => {
    assertBounded("Read", (payload) => ({
      toolId: "tool-read",
      name: "read",
      argumentsText: JSON.stringify({ path: payload }),
    }));
  });

  it("bounds a Write subject that is one enormous path", () => {
    assertBounded("Write", (payload) => ({
      toolId: "tool-write",
      name: "write",
      argumentsText: JSON.stringify({ path: payload, content: "hi" }),
    }));
  });

  it("bounds a result body that is one enormous line", () => {
    const build = (payload: string) => ({
      toolId: "tool-unknown",
      name: "unknown_tool",
      argumentsText: "{}",
      lifecycle: settled({ content: [{ type: "text" as const, text: payload }] }),
    });
    const collapsed = assertBounded("result text", build);
    assert.match(collapsed, /ok/, "the runtime settlement survives the bound");
    assert.ok(card(build(HUGE), expanded).includes(HUGE));
  });

  it("bounds an enormous denial reason and never repeats it in the header", () => {
    const build = (payload: string) => ({
      lifecycle: settled({ status: { type: "denied" as const, reason: payload } }),
    });
    const collapsed = assertBounded("denial reason", build);
    const header = collapsed.split("\n")[0] ?? "";
    assert.match(header, /denied/, "the settlement is named");
    assert.ok(!header.includes("xx"), "the reason is not in the header");
    assert.ok(header.length < 200, `header was ${header.length} characters`);
    assert.equal(
      collapsed.split("\n").filter((line) => line.includes("xxxx")).length,
      1,
      "the reason is rendered once, in its own band",
    );
    assert.ok(card(build(HUGE), expanded).includes(HUGE));
  });

  it("bounds an enormous failure error and never repeats it in the header", () => {
    const build = (payload: string) => ({
      lifecycle: settled({ status: { type: "failed" as const, error: payload } }),
    });
    const collapsed = assertBounded("failure error", build);
    const header = collapsed.split("\n")[0] ?? "";
    assert.match(header, /failed/);
    assert.ok(!header.includes("xx"));
    assert.ok(card(build(HUGE), expanded).includes(HUGE));
  });

  it("bounds a runtime-published summary, so summary is not an escape hatch", () => {
    // A native Write result is plain model-facing text. The card still bounds
    // the published result body when the path is enormous.
    const build = (payload: string) => ({
      toolId: "tool-write",
      name: "write",
      argumentsText: JSON.stringify({ path: "/workspace/out.txt", content: "hi" }),
      lifecycle: settled({
        content: [
          { type: "text" as const, text: `Successfully wrote to ${payload}` },
        ],
      }),
    });
    const collapsed = assertBounded("summary", build);
    assert.match(collapsed, /Successfully wrote to x+/, "the write result survives truncation");
  });

  it("bounds a huge call and a huge result independently on one card", () => {
    const build = (payload: string) => ({
      toolId: "tool-mcp-ingest",
      name: "ingest",
      argumentsText: JSON.stringify({ payload }),
      lifecycle: settled({ content: [{ type: "text" as const, text: payload }] }),
    });
    const collapsed = assertBounded("mixed", build);
    // Both bands are present, and neither starved the other.
    assert.equal(
      collapsed.split("\n").filter((line) => line.includes("more characters")).length,
      2,
      "each band reports its own elision",
    );
  });
});

describe("duration formatting", () => {
  /**
   * The unit is chosen from the *rounded* value, not the raw one.
   *
   * Choosing the bucket first and rounding inside it let a value round out of
   * its own bucket: `floor(ms / 60000)` with `round(ms % 60000 / 1000)` printed
   * 119,999 ms as `1m60s`, and the sub-minute branch printed 59,999 ms as
   * `60.0s`. Both are durations rendered in the wrong unit's terms.
   */
  it("never rolls a component past its own unit", () => {
    const cases: Array<[number, string]> = [
      [0, "0ms"],
      [12, "12ms"],
      [999, "999ms"],
      [1_000, "1.0s"],
      [2_800, "2.8s"],
      [59_499, "59.5s"],
      [59_949, "59.9s"],
      // Rounds to a full minute, so it is rendered as one rather than 60.0s.
      [59_950, "1m00s"],
      [59_999, "1m00s"],
      [60_000, "1m00s"],
      [119_499, "1m59s"],
      [119_500, "2m00s"],
      [119_999, "2m00s"],
      [120_000, "2m00s"],
      [3_599_999, "60m00s"],
    ];
    for (const [durationMs, expected] of cases) {
      assert.equal(formatDuration(durationMs), expected, `${durationMs} ms`);
    }
  });

  it("keeps the seconds component in 00-59 across every boundary", () => {
    // The invariant, swept rather than sampled: no input may produce a
    // seconds component of 60, and no sub-minute rendering may reach 60.0s.
    for (let durationMs = 0; durationMs <= 300_000; durationMs += 1) {
      const rendered = formatDuration(durationMs);
      const minutes = /^(\d+)m(\d{2})s$/.exec(rendered);
      if (minutes !== null) {
        const seconds = Number(minutes[2]);
        assert.ok(
          seconds >= 0 && seconds <= 59,
          `${durationMs} ms rendered ${rendered}`,
        );
        continue;
      }
      const fractional = /^(\d+(?:\.\d)?)s$/.exec(rendered);
      if (fractional !== null) {
        assert.ok(
          Number(fractional[1]) < 60,
          `${durationMs} ms rendered ${rendered}`,
        );
        continue;
      }
      assert.match(rendered, /^\d+ms$/, `${durationMs} ms rendered ${rendered}`);
    }
  });

  it("reports the runtime's measurement on the card, unaltered", () => {
    assert.match(card({ lifecycle: settled({ duration_ms: "119999" }) }), /2m00s/);
    assert.match(card({ lifecycle: settled({ duration_ms: "12" }) }), /12ms/);
  });
});

describe("neutral Tool content and bounded lifecycle accents", () => {
  it("keeps Bash and Read result bodies identical across every native settlement", () => {
    const statuses: ToolExecutionResult["status"][] = [
      { type: "success" }, { type: "failed", error: "failure" },
      { type: "denied", reason: "denial" }, { type: "timed_out" },
      { type: "cancelled", reason: "user_requested", phase: "during_execution" },
      { type: "outcome_unknown", detail: "not proven" },
    ];
    for (const toolId of ["tool-bash", "tool-read"]) {
      const bodies = statuses.map((status) => renderToolCard(tool({ toolId,
        argumentsText: "{\"command\":\"echo ok\",\"path\":\"a.txt\"}",
        lifecycle: settled({ status, content: [{ type: "text", text: "ok OUTPUT_SENTINEL" }] }),
      }), context).split("\n").find((line) => line.includes("OUTPUT_SENTINEL")));
      assert.ok(bodies[0]);
      assert.equal(new Set(bodies).size, 1, "output never inherits outcome-dependent styling");
      for (const body of bodies) assert.doesNotMatch(body!, /\x1b\[48;/);
    }
  });
});

it("audits title, output and metadata contrast on the neutral surface in truecolor and 256-color", async () => {
  const { execFileSync } = await import("node:child_process");
  const themeUrl = new URL("../src/ui/theme.ts", import.meta.url).href;
  function rgb(text: string): number[] {
    const match = text.match(/\x1b\[(?:38|48);(2|5);([\d;]+)m/)!;
    assert.ok(match, "the actual rendered SGR supplies color evidence");
    const values = match[2]!.split(";").map(Number);
    if (match[1] === "2") return values;
    const index = values[0]!;
    if (index >= 232) return Array(3).fill(8 + (index - 232) * 10);
    const n = index - 16;
    const cube = [0, 95, 135, 175, 215, 255];
    return [cube[Math.floor(n / 36)]!, cube[Math.floor(n / 6) % 6]!, cube[n % 6]!];
  }
  function luminance(color: number[]): number {
    const linear = color.map((c) => c / 255).map((c) => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
    return linear[0]! * 0.2126 + linear[1]! * 0.7152 + linear[2]! * 0.0722;
  }
  for (const colorMode of ["truecolor", ""]) {
    const sample = JSON.parse(execFileSync(process.execPath, ["--input-type=module", "-e",
      `import {role,background} from ${JSON.stringify(themeUrl)}; console.log(JSON.stringify({surface:background.tool.open, roles:Object.fromEntries(['toolTitle','toolOutput','meta','success','error','warning','pending'].map(key=>[key,role[key]('sample')]))}));`,
    ], { env: { ...process.env, COLORTERM: colorMode }, encoding: "utf8" })) as { surface: string; roles: Record<string, string> };
    const surface = luminance(rgb(sample.surface));
    for (const [name, value] of Object.entries(sample.roles)) {
      const contrast = (luminance(rgb(value)) + 0.05) / (surface + 0.05);
      assert.ok(contrast >= 4.5, `${colorMode || "256-color"} ${name}: ${contrast.toFixed(2)}`);
    }
  }
});


it('keeps ordered child results and supervised Job actions when a script fails', () => {
  const result = toolResult({ status: { type: 'failed', error: 'script failed' }, duration_ms: '2300', content: [{ type: 'text', text: 'partial script output' }] });
  const success = { type: 'settled', status: { type: 'success' } } as const;
  const script = tool({ toolId: CODE_MODE_TOOL_ID, name: 'codemode', lifecycle: { type: 'settled', result },
    argumentsText: JSON.stringify({ code: 'await tools.read({path:"notes"})' }), resultCommitted: true, committedResult: result,
    codeMode: { total: 3, children: [
      { sequence: 1, tool_id: 'tool-read', name: 'read', arguments: '{"path":"notes"}', state: success,
        result: toolResult({ content: [{ type: 'text', text: 'original child text' }] }) },
      { sequence: 2, tool_id: 'tool-bash', name: 'bash', arguments: '{"command":"watch","run_in_background":true}', state: success,
        result: toolResult({ content: [{ type: 'json', value: { job_id: 'exec_child', status: 'running', background_reason: 'requested' } }] }) },
      { sequence: 3, tool_id: 'tool-present', name: 'present', arguments: '{"files":[{"path":"a.md"}]}', state: success,
        result: toolResult({ deliveries: [{ scope: { conversation_id: 'child', device: '1', inode: '2' }, name: 'a.md', path: 'a.md', mime_type: 'text/markdown' }] }) },
    ] } });
  const folded = card(script);
  assert.match(folded, /Code Mode · 3 child calls · failed · 2\.3s/);
  assert.doesNotMatch(folded, /original child text/);
  const detail = card(script, expanded);
  assert.match(detail, /await tools.read[\s\S]*1\. read[\s\S]*original child text[\s\S]*2\. bash[\s\S]*\/job-kill exec_child[\s\S]*3\. present[\s\S]*Delivered 1 file/);
  assert.match(detail, /script failed[\s\S]*partial script output/);
});

it('preserves question IDs, skipped answers and the distinction between any and targeted Agent waits', () => {
  const ask = card({ toolId: 'tool-ask-user', name: 'ask_user_question',
    argumentsText: JSON.stringify({ questions: [{ id: 'plan', question: 'Which plan?' }, { id: 'comment', question: 'Comment?' }] }),
    lifecycle: settled({ content: [{ type: 'json', value: { answers: [{ id: 'plan', selected: [] }, { id: 'comment', selected: [], custom: 'later' }] } }] }) }, expanded);
  assert.match(ask, /plan · skipped[\s\S]*comment · later/);
  assert.match(card({ toolId: 'tool-wait_agent', argumentsText: '{"timeout_seconds":0.012}' }), /Wait for Agent any Agent/);
  assert.match(card({ toolId: 'tool-wait_agent', argumentsText: '{"agent_id":"agent-1"}' }), /Wait for Agent agent-1/);
  for (const reason of ['user_input', 'timed_out', 'agent_completed']) {
    const rendered = card({ toolId: 'tool-wait_agent', argumentsText: '{"agent_id":"agent-1"}',
      lifecycle: settled({ content: [{ type: 'json', value: { reason, agent_id: 'agent-1', activation_id: 'activation-1' } }] }),
    });
    assert.ok(rendered.includes(`${reason} · agent-1 · activation-1`));
    if (reason !== 'agent_completed') assert.doesNotMatch(rendered, /agent_completed/);
  }
});

describe("native Goal activity", () => {
  it("renders semantic results and keeps exact evidence in expanded execution details", () => {
    for (const [name, action, label] of [["create_goal", "", "Goal started"], ["update_goal", "pause", "Goal paused"], ["update_goal", "edit", "Goal edited"], ["update_goal", "resume", "Goal resumed"], ["update_goal", "complete", "Goal completed"], ["update_goal", "blocked", "Goal blocked"], ["get_goal", "", "Goal checked"]] as const) {
      const execution = tool({ toolId: `native.${name}`, name, argumentsText: JSON.stringify({ action }), lifecycle: settled() });
      const normal = plainText(renderToolCard(execution, context));
      assert.match(normal, new RegExp(label));
      assert.doesNotMatch(normal, /native\.|create_goal|update_goal|get_goal|call-1|action/);
      const detail = plainText(renderToolCard(execution, expanded));
      for (const exact of [execution.toolId, execution.name, execution.callId, execution.argumentsText, JSON.stringify(execution.lifecycle.type === "settled" ? execution.lifecycle.result : null)]) assert.ok(detail.includes(exact));
      const split = plainText(renderToolCard(execution, context, "call"));
      assert.doesNotMatch(split, /Goal started|Goal completed|Goal blocked|Goal checked/);
      assert.match(plainText(renderToolCard(execution, context, "continuation")), new RegExp(label));
    }
  });
  it("never claims success before settlement or for a failed or uncertain call", () => {
    for (const lifecycle of [{ type: "assembled" }, { type: "running" }, settled({ status: { type: "failed", error: "refused" } }), settled({ status: { type: "outcome_unknown", detail: "unknown" } }), settled({ status: { type: "cancelled", reason: "user_requested", phase: "during_execution" } })] as const) {
      assert.doesNotMatch(card({ toolId: "native.create_goal", name: "create_goal", lifecycle }), /Goal started/);
    }
    assert.match(card({ toolId: "mcp.create_goal", name: "create_goal" }), /create_goal/);
  });
});

it("Job and Agent controls display distinct identities without inventing lifecycle", async () => {
  const { rendererFor } = await import("../src/ui/components/tool-renderers.ts");
  const message = rendererFor("tool-send_message").renderCall({ agent_id: "agent-42", message: "continue" });
  assert.equal(message?.title, "Message Agent");
  assert.equal(message?.subject, "agent-42");
  const wait = rendererFor("tool-job_output").renderCall({ job_id: "job-42" });
  assert.equal(wait?.title, "Job output");
  assert.equal(wait?.subject, "job-42");
  assert.equal(hasSpecializedRenderer("tool-execution"), false);
});


it('T08 T19 tiny opaque Tool integers retain the original raw JSON display', () => {
  const text = card({argumentsText:"{\"native_counter\":18446744073709551615}"});
  assert.match(text, /18446744073709551615/);
  assert.ok(!text.includes('18446744073709552000'));
});


it('deferred canonical metadata never promotes J delivery fields into C content', () => {
  const result = toolResult({deliveries:[{scope:{conversation_id:'original',device:'1',inode:'2'},
    path:'report.md',name:'original report.md',mime_type:'text/markdown'}]});
  const native = tool({toolId:'tool-present',name:'present',lifecycle:{type:'settled',result},
    resultCommitted:true,committedResultDeferred:true});
  const deferred = plainText(renderToolCard(native, expanded));
  assert.match(deferred, /Canonical result content deferred/);
  assert.doesNotMatch(deferred, /Delivered 1 file/);
  const loaded = plainText(renderToolCard({...native,committedResult:result,committedResultDeferred:false}, expanded));
  assert.match(loaded, /Delivered 1 file/);
  assert.match(loaded, /original report.md/);
});

it("renders flat business fields without unwrapping a nested arguments property", () => {
  const flat = card({ toolId: "tool-bash", name: "bash", argumentsText: '{"command":"printf flat"}' });
  assert.match(flat, /Bash \$ printf flat/);
  const generic = card({ toolId: "mcp-search", name: "search", argumentsText: JSON.stringify({
    arguments: { query: "preserved", elevation_reason: "business reason" }, elevation_reason: "runtime reason",
  }) }, expanded);
  assert.match(generic, /"arguments"/);
  assert.match(generic, /"query": "preserved"/);
  assert.match(generic, /business reason/);
});
