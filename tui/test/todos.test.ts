/**
 * The task list, derived and drawn.
 *
 * The panel is a pure function of the runtime's own derivation of canonical
 * `todo` results — the snapshot carries it, and a committed result moves it.
 * Every case here drives one of those two paths and asserts what the reader
 * sees. Nothing in the client stores a task, and nothing here simulates one.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { COMMANDS } from "../src/commands/registry.ts";
import {
  emptyPresentationState,
  reduce,
  replaceFromSnapshot,
} from "../src/presentation/projection.ts";
import type { PresentationState } from "../src/presentation/state.ts";
import {
  TODO_TOOL_ID,
  type TodoSnapshot,
  type TodoTask,
  isTodoComposed,
  progress,
  selectTodos,
} from "../src/presentation/todos.ts";
import { sanitizeData, sanitizeField } from "../src/sanitize.ts";
import type { MessageBlock, ToolExecutionResult } from "../src/protocol/app-server.ts";
import { plainText } from "../src/ui/theme.ts";
import { rendererFor } from "../src/ui/components/tool-renderers.ts";
import { renderToolCard } from "../src/ui/components/tool-card.ts";
import {
  DEFAULT_PREVIEW_CHARS,
  DEFAULT_PREVIEW_LINES,
} from "../src/ui/preferences.ts";
import {
  renderTodoInspection,
  renderTodoPanel,
} from "../src/ui/components/todos.ts";
import {
  assistantMessage,
  runtimeCursor,
  sessionModel,
  snapshot as clientSnapshot,
  toolMessage,
  toolResult,
  transcriptCursor,
} from "./support/fixtures.ts";

function task(content: string, overrides: Partial<TodoTask> = {}): TodoTask {
  return { content, status: "pending", ...overrides };
}

function snapshotOf(todos: TodoTask[]): TodoSnapshot {
  const count = (status: TodoTask["status"]) => todos.filter(todo => todo.status === status).length;
  return { todos, counts: { pending: count("pending"), inProgress: count("in_progress"), completed: count("completed") } };
}

function todoResult(snapshot: TodoSnapshot, summary = "Updated #1"): ToolExecutionResult {
  return toolResult({
    content: [
      { type: "text", text: summary },
      { type: "json", value: snapshot as unknown as Record<string, unknown> },
    ],
  });
}

/** The state a client holds after attaching to `todos`, with `messages` loaded. */
function attached(
  todos: TodoSnapshot | undefined | null,
  messages: MessageBlock[] = [],
): PresentationState {
  return replaceFromSnapshot(
    clientSnapshot({ messages, todos, effective_plugins: { goal: null, agent_status: null, todo: {} } }),
    runtimeCursor(1),
  );
}

/** An attached runtime that composes no Todo extension (Issue #259). */
function todoDisabled(messages: MessageBlock[] = []): PresentationState {
  return replaceFromSnapshot(
    clientSnapshot({
      messages,
      todos: null,
      effective_plugins: { goal: null,
        agent_status: {
          time: { enabled: true, timezone: null },
          background: { enabled: true },
        },
        todo: null,
      },
    }),
    runtimeCursor(1),
  );
}

/** One committed message, folded through the real reducer. */
function committed(
  state: PresentationState,
  message: MessageBlock,
  cursor: number,
): PresentationState {
  return reduce(state, {
    cursor: runtimeCursor(cursor),
    event: {
      type: "message_committed",
      message,
      transcript_cursor: transcriptCursor(cursor),
    },
  });
}

describe("the native observed task list", () => {
  it("is the list the runtime derived, whatever the loaded transcript holds", () => {
    const latest = snapshotOf([
      task("Write the parser", { status: "completed" }),
      task("Write the tests", { status: "in_progress" }),
    ]);
    assert.deepEqual(selectTodos(attached(latest)), latest);
    assert.deepEqual(progress(latest), { done: 1, total: 2 });
  });

  /**
   * The regression the transcript scan could not survive.
   *
   * A client is seeded with a bounded newest page of transcript. Once enough
   * messages commit after the last `todo` result, that result is no longer on
   * the page — and a client that derived the list by scanning what it holds
   * showed no list at all, while the runtime still had one.
   */
  it("survives a fresh attach whose transcript page has scrolled past the result", () => {
    const list = snapshotOf([task("Write the parser", { status: "in_progress" })]);
    const since = Array.from({ length: 65 }, (_, index) =>
      assistantMessage(`message-${index}`, `after ${index}`),
    );
    const state = attached(list, since);
    assert.ok(
      !state.transcript.some(
        (entry) => entry.kind === "committed" && entry.message.role === "tool",
      ),
      "the page really does not contain the todo result any more",
    );
    assert.deepEqual(selectTodos(state), list, "the runtime's list is still the list");
  });

  it("only the native read-domain fact replaces the current task list", () => {
    const first = snapshotOf([task("Write the parser")]);
    const latest = snapshotOf([
      task("Write the parser", { status: "completed" }),
      task("Write the tests"),
    ]);
    let state = attached(first);
    state = committed(
      state,
      toolMessage("m2", "c2", TODO_TOOL_ID, todoResult(latest)),
      2,
    );
    assert.deepEqual(selectTodos(state), first, "canonical Tool content alone is not current Todo authority");
    const native = clientSnapshot({ todos: latest });
    state = reduce(state, { cursor: runtimeCursor(3), event: {
      type: "read_domains_updated", transcript: native.transcript, trace: native.trace,
      todos: latest, occupancy: native.context?.occupancy,
    } });
    assert.deepEqual(selectTodos(state), latest);
    assert.deepEqual(selectTodos(attached(latest)), selectTodos(state), "native checkpoint and event fold converge");
  });

  it("ignores results of other tools and rejected todo calls", () => {
    const published = snapshotOf([task("Write the parser")]);
    let state = attached(published);
    state = committed(
      state,
      toolMessage(
        "m2",
        "c2",
        "tool-bash",
        todoResult(snapshotOf([task("Not a task list")])),
      ),
      2,
    );
    state = committed(
      state,
      toolMessage(
        "m3",
        "c3",
        TODO_TOOL_ID,
        toolResult({ status: { type: "failed", error: "#9 not found" }, content: [] }),
      ),
      3,
    );
    assert.deepEqual(
      selectTodos(state),
      published,
      "a rejected call changes nothing, and another tool's JSON is not this list",
    );
  });

  it("keeps the good list when a payload is malformed", () => {
    const published = snapshotOf([task("Write the parser")]);
    let state = attached(published);
    state = committed(
      state,
      toolMessage(
        "m2",
        "c2",
        TODO_TOOL_ID,
        toolResult({
          content: [{ type: "json", value: { todos: [{ content: 123 }] } }],
        }),
      ),
      2,
    );
    assert.deepEqual(
      selectTodos(state),
      published,
      "an undrawable payload is ignored, never promoted over a good list",
    );
  });

  /**
   * Issue #259 regression 12/14 (client half): a runtime that composes no
   * Todo extension presents no current list, and canonical history it
   * inherited cannot manufacture one.
   *
   * Both directions are proven, because only the pair is the contract: the
   * historical `todo` result still folds into the transcript and still
   * renders as a tool message, and it still leaves the panel absent.
   */
  it("shows no current list for a runtime that composes no Todo extension", () => {
    const historical = snapshotOf([task("Write the parser")]);
    let state = todoDisabled([
      toolMessage(
        "m1",
        "c1",
        TODO_TOOL_ID,
        toolResult({ content: [{ type: "json", value: historical as unknown as Record<string, unknown> }] }),
      ),
    ]);
    assert.equal(
      selectTodos(state),
      undefined,
      "a Todo-disabled runtime has no current list, empty or otherwise",
    );
    assert.equal(isTodoComposed(state), false);
    assert.equal(renderTodoPanel(selectTodos(state), { columns: 80 }), "");
    assert.match(
      renderTodoInspection(selectTodos(state), isTodoComposed(state)),
      /Todo Extension is off/,
    );
    assert.ok(
      state.transcript.some(
        (entry) =>
          entry.kind === "committed" &&
          entry.message.role === "tool" &&
          entry.message.tool_id === TODO_TOOL_ID,
      ),
      "the historical todo result is still a renderable transcript fact",
    );

    // A newly committed `todo` result cannot install a current list either.
    state = committed(
      state,
      toolMessage(
        "m2",
        "c2",
        TODO_TOOL_ID,
        toolResult({ content: [{ type: "json", value: historical as unknown as Record<string, unknown> }] }),
      ),
      2,
    );
    assert.equal(
      selectTodos(state),
      undefined,
      "no canonical fact can install a list into a composition that has none",
    );

    // And the same client, attached to a Todo-enabled runtime, does show it.
    assert.deepEqual(selectTodos(attached(historical)), historical);
    assert.equal(isTodoComposed(attached(historical)), true);
  });

  it("is empty, not absent, when the conversation never used the tool", () => {
    assert.deepEqual(selectTodos(attached(snapshotOf([]))), snapshotOf([]));
    assert.equal(
      selectTodos(emptyPresentationState(sessionModel("alpha/model-a"))),
      undefined,
      "only a client that has not attached yet has no list",
    );
    assert.equal(selectTodos(undefined), undefined);
  });
});

describe("task text a terminal must not be handed", () => {
  const ESC = String.fromCharCode(27);

  it("keeps every field to one line, whatever the payload says", () => {
    const state = attached(snapshotOf([task("safe\nspoofed\tfield\r")]));
    const content = selectTodos(state)?.todos[0]?.content ?? "";
    assert.ok(!/[\n\r\t]/.test(content), content);
  });

  it("bounds the panel in physical rows, not in tasks", () => {
    const tasks = Array.from({ length: 6 }, (_, index) =>
      task(`line${String.fromCharCode(10)}break ${index}`),
    );
    const state = attached(snapshotOf(tasks));
    const panel = renderTodoPanel(selectTodos(state), { columns: 80, rows: 3 });
    assert.equal(
      plainText(panel).split(String.fromCharCode(10)).length,
      3,
      "a newline in a subject cannot buy a task a second row",
    );
  });

  it("never lets an escape sequence through to the terminal", () => {
    const state = attached(snapshotOf([task(`${ESC}[31mred${ESC}[0m${ESC}]0;retitled${String.fromCharCode(7)}`)]));
    const panel = renderTodoPanel(selectTodos(state), { columns: 80 });
    assert.ok(!plainText(panel).includes(ESC), "no ESC survives sanitization");
    assert.equal(
      sanitizeField(`a${ESC}b`),
      `a${String.fromCharCode(0xfffd)}b`,
      "a removed character leaves a visible mark rather than vanishing",
    );
  });

  /**
   * Unicode's `Bidi_Control` property is twelve code points, and the twelfth
   * is the one that gets left out: `U+061C` ARABIC LETTER MARK sits in the
   * Arabic block rather than beside the other eleven, and it is `Cf` rather
   * than a control character, so it survives every rule written from the
   * LRM/RLM, embedding, and isolate families — while reversing reading order
   * exactly as they do. The list is asserted whole so the next one added is
   * added here too.
   */
  it("strips every bidi control that would reverse what the reader sees", () => {
    const MARK = String.fromCharCode(0xfffd);
    for (const code of [
      0x061c, 0x200e, 0x200f, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067, 0x2068,
      0x2069,
    ]) {
      const control = String.fromCharCode(code);
      assert.equal(
        sanitizeField(`ship${control}dangerous`),
        `ship${MARK}dangerous`,
        `U+${code.toString(16).toUpperCase().padStart(4, "0")} still reaches the row`,
      );
      assert.equal(
        sanitizeField(`ship${control}dangerous`, true),
        `ship${MARK}dangerous`,
        "the long-form field keeps line breaks, not bidi controls",
      );
      assert.deepEqual(
        sanitizeData({ [`own${control}er`]: [`me${control}`, 3] }),
        { owner: ["me", 3] },
        "nor does a key or a nested value keep one",
      );
    }
  });

  it("keeps line breaks in the one long-form field", () => {
    const paragraph = `first${String.fromCharCode(10)}second`;
    assert.equal(sanitizeField(paragraph, true), paragraph);
  });
});

describe("what the tool card may hand a terminal", () => {
  const ESC = String.fromCharCode(27);
  const BEL = String.fromCharCode(7);
  const LF = String.fromCharCode(10);
  const RLO = String.fromCharCode(0x202e);
  const cardContext = {
    expanded: false,
    budget: { maxLines: DEFAULT_PREVIEW_LINES, maxChars: DEFAULT_PREVIEW_CHARS },
  };

  function todoCard(args: unknown, result?: ToolExecutionResult): string {
    return renderToolCard(
      {
        callId: "call-todo",
        toolId: TODO_TOOL_ID,
        name: "todo_write",
        argumentsText: JSON.stringify(args),
        lifecycle:
          result === undefined ? { type: "assembled" } : { type: "settled", result },
        committed: result !== undefined,
        resultCommitted: result !== undefined,
      },
      cardContext,
    );
  }

  it("reduces decoded escapes, line breaks, and bidi controls before styling", () => {
    const content = `${ESC}[8mhidden${ESC}[0m${LF}${RLO}ship${ESC}]0;owned${BEL}`;
    const card = todoCard({ todos: [task(content)] });
    for (const escape of [`${ESC}[8m`, `${ESC}]0;`, BEL, RLO]) assert.ok(!card.includes(escape));
    assert.match(plainText(card), /pending · .*hidden/);
    assert.equal(card.split(LF).length, 2);
    assert.notEqual(card, plainText(card));
  });

  it("reduces rejection reasons and unstructured results before styling", () => {
    const payload = `${ESC}[8mrejected${ESC}]0;owned${BEL}${RLO}`;
    const card = todoCard({ todos: [] }, toolResult({
      status: { type: "failed", error: payload }, content: [{ type: "text", text: payload }],
    }));
    assert.match(plainText(card), /Clear list/);
    for (const escape of [`${ESC}[8m`, `${ESC}]0;`, BEL, RLO]) assert.ok(!card.includes(escape));
  });
});

describe("the task panel", () => {
  it("draws nothing when there is nothing to show", () => {
    assert.equal(renderTodoPanel(undefined, { columns: 80 }), "");
    assert.equal(renderTodoPanel(snapshotOf([]), { columns: 80 }), "");
  });

  it("shows progress and the active task in native order", () => {
    const panel = plainText(
      renderTodoPanel(
        snapshotOf([
          task("Write the parser", { status: "completed" }),
          task("Write the tests", {
            status: "in_progress",
          }),
          task("Ship"),
        ]),
        { columns: 80 },
      ),
    );
    assert.equal(
      panel,
      [
        "● Todos (1/3)",
        "├─ ✓ Write the parser",
        "├─ ◐ Write the tests",
        "└─ ○ Ship",
      ].join("\n"),
    );
  });

  it("omits per-row ids when nothing points at one", () => {
    const panel = plainText(
      renderTodoPanel(snapshotOf([task("Write the parser")]), { columns: 80 }),
    );
    assert.equal(panel, ["● Todos (0/1)", "└─ ○ Write the parser"].join("\n"));
  });

  it("dims the heading once every task is complete", () => {
    const panel = plainText(
      renderTodoPanel(
        snapshotOf([task("Write the parser", { status: "completed" })]),
        { columns: 80 },
      ),
    );
    assert.match(panel, /^○ Todos \(1\/1\)/);
  });

  it("drops completed rows before unfinished ones and names what it hid", () => {
    const tasks = [
      task("Completed first", { status: "completed" }),
      task("Completed second", { status: "completed" }),
      task("Completed third", { status: "completed" }),
      task("Pending first"),
      task("Pending second"),
    ];
    assert.equal(
      plainText(renderTodoPanel(snapshotOf(tasks), { columns: 80, rows: 5 })),
      [
        "● Todos (3/5)",
        "├─ ✓ Completed first",
        "├─ ○ Pending first",
        "├─ ○ Pending second",
        "└─ +2 more (2 completed)",
      ].join("\n"),
      "the oldest completed row is the last completed row to go",
    );
    assert.equal(
      plainText(renderTodoPanel(snapshotOf(tasks), { columns: 80, rows: 4 })),
      [
        "● Todos (3/5)",
        "├─ ○ Pending first",
        "├─ ○ Pending second",
        "└─ +3 more (3 completed)",
      ].join("\n"),
      "unfinished work is the last thing to disappear",
    );
    assert.equal(
      plainText(renderTodoPanel(snapshotOf(tasks), { columns: 80, rows: 3 })),
      [
        "● Todos (3/5)",
        "├─ ○ Pending first",
        "└─ +4 more (3 completed, 1 unfinished)",
      ].join("\n"),
      "past the floor the unfinished tail is trimmed, and named",
    );
  });

  it("clips a row rather than wrapping the panel", () => {
    const panel = plainText(
      renderTodoPanel(snapshotOf([task("x".repeat(200))]), { columns: 40 }),
    );
    for (const line of panel.split("\n")) {
      assert.ok(line.length <= 40, `${line.length} > 40: ${line}`);
    }
    assert.match(panel, /…$/);
  });
});

describe("the todo tool card", () => {
  const renderer = rendererFor(TODO_TOOL_ID);

  it("describes replacement, clearing and the native totals", () => {
    const snapshot = snapshotOf([task("Write the parser"), task("Tests", { status: "completed" })]);
    assert.equal(renderer.renderCall({ todos: [] })?.subject, "Clear list");
    assert.deepEqual(renderer.renderCall({ todos: snapshot.todos })?.detail, ["pending · Write the parser", "completed · Tests"]);
    assert.deepEqual(renderer.renderResult?.({ ...todoResult(snapshot), deliveries: [] }, {})?.summary,
      ["1 completed · 0 in progress · 1 pending"]);
    assert.deepEqual(progress({ ...snapshot, todos: [] }), { done: 1, total: 2 });
  });
});

describe("/todos", () => {
  it("is part of the bounded command surface", () => {
    assert.ok(COMMANDS.some((command) => command.name === "/todos"));
  });

  it("prints the complete list grouped by status", () => {
    const body = plainText(
      renderTodoInspection(
        snapshotOf([
          task("Write the parser", { status: "completed" }),
          task("Write the tests", {
            status: "in_progress",
          }),
          task("Ship"),
        ]),
      ),
    );
    assert.equal(
      body,
      [
        "1/3 completed · 1 in progress · 1 pending",
        "",
        "In progress",
        "  ◐ Write the tests",
        "",
        "Pending",
        "  ○ Ship",
        "",
        "Completed",
        "  ✓ Write the parser",
      ].join("\n"),
    );
  });

  it("says so when there is no list yet", () => {
    assert.match(plainText(renderTodoInspection(undefined)), /^No tasks yet/);
  });
});


it('T11 T15 empty loaded Todo prefix remains distinct from native empty and absent composition', () => {
  const empty = snapshotOf([]);
  const deferred = renderTodoPanel(empty, { columns: 80, deferredTasks: '1000' });
  assert.match(deferred, /Todo content deferred/);
  assert.match(deferred, /1000 native task records/);
  assert.match(deferred, /\/observation todos\.todos/);
  assert.equal(renderTodoPanel(empty, { columns: 80 }), '');
  assert.equal(renderTodoPanel(undefined, { columns: 80, deferredTasks: '1000' }), '');
  assert.match(renderTodoInspection(empty, true, '1000'), /content deferred/);
  assert.doesNotMatch(renderTodoInspection(empty, true, '1000'), /No tasks yet/);
  assert.match(renderTodoInspection(undefined, false, '1000'), /Extension is off/);
});
