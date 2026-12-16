/**
 * Tool *presentation* renderers.
 *
 * The rule this module exists to enforce, stated once:
 *
 * > Tool identity may select a presentation renderer.
 * > Tool identity may never select or infer execution semantics.
 *
 * A renderer receives facts that are already authoritative — the runtime's
 * published arguments and its normalized result — and decides how to *show*
 * them. Whether a call is running, succeeded, was denied, cancelled, timed
 * out, or settled with an unknown outcome is decided before a renderer is
 * ever consulted, in Rust, and is rendered by the card shell in
 * {@link ./tool-card.ts}. No
 * function here receives the lifecycle, so none of them can express an
 * opinion about it.
 *
 * A renderer may:
 *   format a title, the published arguments, the normalized result content,
 *   and a deterministic diff derivable from those arguments.
 *
 * A renderer does **not** decide how much of that is shown. Every renderer
 * here is context-free: it separates what must always be visible (a title, a
 * one-line subject, a runtime-published summary) from verbose *detail*, and
 * the card shell in {@link ./tool-card.ts} applies the collapse budget to the
 * detail. That keeps progressive disclosure in one place instead of asking
 * every present and future renderer to remember to truncate itself.
 *
 * A renderer may not:
 *   execute anything, touch the filesystem, shell out, make a network
 *   request, decide a status from output text, mutate arguments or results,
 *   create messages, or change runtime behaviour in any way. There is no I/O
 *   surface in this module and no argument through which one could be
 *   supplied.
 *
 * Arguments arrive as opaque JSON text. Parsing it here is a *formatting*
 * step: a renderer that cannot make sense of a shape returns `undefined` and
 * the generic renderer takes over, so a malformed or unexpected argument
 * object degrades instead of crashing.
 */

import type {
  SessionFileReference,
  ToolExecutionResult,
  ToolId,
} from "../../protocol/app-server.ts";
import type { PreviewBudget } from "../preferences.ts";
import { role, plainText, plainWidth } from "../theme.ts";

/**
 * What a renderer says about the call itself.
 *
 * `subject` is the one-line identity of the call and is always drawn.
 * `detail` is everything verbose — argument JSON, a diff, the continuation
 * lines of a multiline command — and is what the card shell bounds.
 */
export interface ToolCallPresentation {
  /** The display title, e.g. `Bash`. */
  title: string;
  /** The one-line subject, e.g. `$ cargo test --all`. Always visible. */
  subject?: string;
  /** Verbose call detail, e.g. a deterministic diff. Bounded when collapsed. */
  detail?: string[];
}

/**
 * What a renderer says about the settled result.
 *
 * `summary` is runtime-published shape a reader needs even when collapsed —
 * `2 matches`, `applied 1 replacement`, `(no output)`. `detail` is the body.
 */
export interface ToolResultPresentation {
  /** Short runtime-published summary lines. Always visible. */
  summary?: string[];
  /** The verbose result body. Bounded when collapsed. */
  detail?: string[];
}

/**
 * How much of a band a collapsed card shows.
 *
 * `budget` is the *detail* budget — the always-visible bands carry their own
 * fixed budgets from {@link ../preferences.ts}, because a band a reader
 * cannot expand away is not the reader's line-count preference to spend.
 */
export interface ToolRenderContext {
  expanded: boolean;
  budget: PreviewBudget;
}

/**
 * Body adapters receive no status, duration, exit, or effect-certainty authority.
 *
 * `deliveries` are the typed `present` deliveries of a *successfully committed
 * canonical* result, supplied by the card shell. They are empty for every
 * other lifecycle, including a successful foreground settlement that has not
 * committed yet, so no renderer can draw a delivery from pre-commit facts.
 */
export type ToolResultContent = ToolResultBody & {
  readonly deliveries: readonly SessionFileReference[];
};

/** The published result content alone, for formatting helpers. */
export type ToolResultBody = Pick<ToolExecutionResult, "content">;

/**
 * One tool's presentation adapter.
 *
 * Both methods are total over "shapes I understand" and return `undefined`
 * for everything else, which is what makes the generic fallback mandatory
 * rather than aspirational. Neither receives a {@link ToolRenderContext}: a
 * renderer cannot see whether its card is expanded, so it cannot participate
 * in — or forget to participate in — progressive disclosure.
 */
export interface ToolPresentationRenderer {
  renderCall(args: unknown): ToolCallPresentation | undefined;
  renderResult?(
    result: ToolResultContent,
    args: unknown,
  ): ToolResultPresentation | undefined;
}

// ---------------------------------------------------------------------------
// Shared formatting helpers
// ---------------------------------------------------------------------------

/** Parses published argument text for display. Never for meaning. */
export function parseArguments(argumentsText: string): unknown {
  if (argumentsText.trim().length === 0) {
    return undefined;
  }
  try {
    const value: unknown = JSON.parse(argumentsText);
    const pending = [value];
    while (pending.length) {
      const item = pending.pop();
      // Opaque provider integers have no JavaScript numeric schema. Preserve
      // their original published JSON text rather than formatting a rounded
      // Number through a specialized or generic renderer.
      if (typeof item === 'number' && (!Number.isFinite(item) || Number.isInteger(item) && !Number.isSafeInteger(item))) return undefined;
      if (item != null && typeof item === 'object') pending.push(...Object.values(item));
    }
    return value;
  } catch {
    // A partially streamed argument fragment is not valid JSON yet. That is
    // an ordinary intermediate state, not an error.
    return undefined;
  }
}

function record(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function text(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function count(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

/** Splits a body into lines, dropping a single trailing newline. */
export function toLines(body: string): string[] {
  const normalized = body.endsWith("\n") ? body.slice(0, -1) : body;
  return normalized.length === 0 ? [] : normalized.split("\n");
}

/**
 * Bounds one band of a collapsed card, in height *and* in content length.
 *
 * This is the one disclosure policy of the whole card, and the reason it
 * takes both dimensions is that either one alone is not a bound. Eight lines
 * of pretty-printed JSON can carry a 100 kB string; a thousand characters can
 * arrive as a thousand one-character lines. A band is finite only when both
 * are capped, so both are, here, once, for every band.
 *
 * This is a *client visual collapse* and says nothing about the runtime's own
 * `TruncationState`, which the card reports separately and unconditionally.
 * `noun` names what was hidden so a card carrying both a long call detail and
 * a long result says which is which.
 *
 * Expanding returns the lines untouched. Those lines are already in hand —
 * they were built from the published call and the committed result — so
 * expansion re-renders, and never re-requests, re-executes, or reads.
 */
export function bounded(
  lines: string[],
  budget: PreviewBudget,
  context: ToolRenderContext,
  noun = "line",
): string[] {
  if (context.expanded) {
    return lines;
  }
  const kept: string[] = [];
  let used = 0;
  let consumed = 0;
  let clipped = 0;
  for (const line of lines) {
    if (kept.length >= budget.maxLines || used >= budget.maxChars) {
      break;
    }
    const width = plainWidth(line);
    const room = budget.maxChars - used;
    if (width <= room) {
      kept.push(line);
      used += width;
      consumed += 1;
      continue;
    }
    // The line itself is over budget, so this band's bulk is width rather
    // than height. Keep the part that fits and stop.
    if (room > 0) {
      kept.push(clip(line, room));
      clipped = width - room;
      used = budget.maxChars;
      consumed += 1;
    }
    break;
  }

  const hiddenLines = lines.length - consumed;
  if (hiddenLines === 0 && clipped === 0) {
    return kept;
  }
  // Both dimensions are reported, because hiding either silently would let a
  // collapsed card look complete when it is not.
  const parts: string[] = [];
  if (hiddenLines > 0) {
    parts.push(`${hiddenLines} more ${hiddenLines === 1 ? noun : `${noun}s`}`);
  }
  if (clipped > 0) {
    parts.push(`${clipped} more character${clipped === 1 ? "" : "s"}`);
  }
  return [...kept, role.meta(`… ${parts.join(" · ")} · ctrl+o to expand`)];
}

/**
 * Bounds one always-visible line, keeping the band exactly one line.
 *
 * The subject and the header are one line by contract, so their elision
 * marker is inline rather than a second line. Used for bands a reader cannot
 * scroll past: they must stay finite whatever the runtime published.
 */
export function boundedLine(
  value: string,
  budget: PreviewBudget,
  context: ToolRenderContext,
): string {
  if (context.expanded || plainWidth(value) <= budget.maxChars) {
    return value;
  }
  const hidden = plainWidth(value) - budget.maxChars;
  return `${clip(value, budget.maxChars)}${role.meta(`… ${hidden} more characters`)}`;
}

/**
 * Bounds one always-visible fragment that has no expanded form at all.
 *
 * Header chrome — a tool title, a runtime progress message — is drawn the
 * same whether the card is open or shut, so it is clipped unconditionally.
 */
export function clipText(value: string, maxChars: number): string {
  return plainWidth(value) <= maxChars ? value : `${clip(value, maxChars)}…`;
}

/**
 * Cuts one styled line to a visible-character budget.
 *
 * Styling is dropped rather than sliced: slicing through an SGR sequence
 * would leak escape bytes into the terminal. The band's meaning is in its
 * text, so losing the colour of a clipped line costs nothing.
 */
function clip(line: string, room: number): string {
  return [...plainText(line)].slice(0, Math.max(0, room)).join("");
}

/**
 * Bounds one verbose detail section with the reader's own detail budget.
 *
 * The convenience form of {@link bounded} for the two expandable bands.
 */
export function preview(
  lines: string[],
  context: ToolRenderContext,
  noun = "line",
): string[] {
  return bounded(lines, context.budget, context, noun);
}

/** The text of every textual result block, in publication order. */
export function resultText(result: ToolResultBody): string[] {
  const lines: string[] = [];
  for (const content of result.content ?? []) {
    if (content.type === "text") {
      lines.push(...toLines(content.text));
    }
  }
  return lines;
}

/** The first JSON result block, when the runtime published one. */
export function resultJson(result: ToolResultBody): unknown {
  for (const content of result.content ?? []) {
    if (content.type === "json") {
      return content.value;
    }
  }
  return undefined;
}

/** All review surfaces show the same immutable target and elevation request. */
export function approvalContext(kind: Pick<Extract<import("../../protocol/app-server.ts").InteractionKind, { type: "approval" }>, 'cwd' | 'elevation_reason'>, conversation: string): string[] {
  return [
    `Target · ${conversation}`,
    ...(kind.cwd ? [`Working directory · ${kind.cwd}`] : []),
    ...(kind.elevation_reason ? toLines(`Elevation · ${kind.elevation_reason}`) : []),
  ];
}

/** A stable, readable rendering of any published JSON value. */
export function formatJson(value: unknown): string[] {
  try {
    return toLines(JSON.stringify(value, null, 2) ?? String(value));
  } catch {
    return [String(value)];
  }
}

// ---------------------------------------------------------------------------
// The generic renderer
// ---------------------------------------------------------------------------

/**
 * The renderer every unknown tool gets, and the fallback for every known one.
 *
 * rustX already has heterogeneous tool sources — native and MCP (managed
 * Python tool packages surface as MCP-origin tools), plus whatever a future
 * extension registers — so this is not a courtesy path. It
 * is the normal path, and it must stay good: a readable title, deterministic
 * argument formatting, and a bounded result preview.
 */
export const genericRenderer: ToolPresentationRenderer = {
  renderCall(args: unknown): ToolCallPresentation | undefined {
    if (args === undefined) {
      // Not JSON (yet). The card shows the raw fragment instead, so a call
      // whose arguments are still streaming is never blank.
      return undefined;
    }
    const fields = record(args);
    if (fields === undefined) {
      return { title: "", detail: formatJson(args) };
    }
    const keys = Object.keys(fields);
    if (keys.length === 0) {
      return { title: "" };
    }
    // Arbitrarily large argument objects are normal for MCP tools (including
    // managed Python tool packages, which surface as MCP-origin).
    // The whole object is formatted here and bounded by the card shell, so a
    // few hundred lines of JSON never dominate a collapsed card.
    return { title: "", detail: formatJson(fields) };
  },
};

/**
 * The generic result body: published text first, then published JSON.
 *
 * Used whenever a specialized renderer declines a result shape, so a
 * specialized renderer can never make a result *less* visible than it would
 * have been without one.
 */
export function genericResultLines(
  result: ToolResultBody,
): ToolResultPresentation {
  const detail = resultText(result);
  const json = resultJson(result);
  if (json !== undefined) {
    detail.push(...formatJson(json));
  }
  // Non-textual content markers are body, not summary: a result carrying a
  // hundred file blocks is a hundred lines of detail and is bounded as such.
  for (const content of result.content ?? []) {
    if (content.type === "file") {
      detail.push(role.meta("(file)"));
    }
    if (content.type === "image") {
      detail.push(role.meta("(image)"));
    }
  }
  return { detail };
}

// ---------------------------------------------------------------------------
// Native tool renderers
//
// Keyed by the canonical `ToolId` the runtime publishes, never by the
// model-facing name: the name is what a model was told to type, the id is
// rustX's own identity for the capability.
// ---------------------------------------------------------------------------

const bashRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const fields = record(args);
    const command = text(fields?.["command"]);
    if (command === undefined) {
      return undefined;
    }
    const description = text(fields?.["description"]);
    const safeDescription = description?.replace(/[\u0000-\u001f\u007f-\u009f]/g, " ");
    const timeout = fields?.["run_in_background"] === true ? undefined : count(fields?.["timeout_seconds"]);
    const [first, ...rest] = toLines(command);
    return {
      title: "Bash",
      subject: safeDescription ?? `${role.chrome("$")} ${first ?? ""}${
        timeout === undefined ? "" : ` ${role.meta(`(foreground wait ${timeout}s)`)}`
      }`,
      // The remaining lines of a multiline command are call *detail*: the
      // first line identifies the call, the rest is bounded by the shell.
      detail: (safeDescription === undefined ? rest : toLines(command)).map((line) => `  ${line}`),
    };
  },
  renderResult(result, _args) {
    const payload = record(resultJson(result));
    if (payload === undefined) {
      return undefined;
    }
    const jobId = text(payload["job_id"]);
    const output = text(payload["output"]);
    if (output === undefined && !jobId) return undefined;
    const summary: string[] = [];
    if (jobId) {
      const reason = payload["background_reason"] === "foreground_timeout" ? "Foreground wait ended" : "Background Job";
      summary.push(
        `${reason} · ${jobId} · ${text(payload["status"]) ?? "status unavailable"}`,
        `/job-output ${jobId} · /job-output ${jobId} wait · /job-kill ${jobId}`,
      );
    }
    const detail = [
      payload["truncated"] === true ? "Output truncated" : undefined,
      text(payload["full_output_path"]), text(payload["full_output_error"]),
      text(payload["signal"]),
      ...resultText(result),
      ...toLines(output || "(no output)"),
    ].filter((line): line is string => line !== undefined);
    return { summary, detail };
  },
};

const readRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const fields = record(args);
    const path = text(fields?.["path"]);
    if (path === undefined) {
      return undefined;
    }
    const offset = count(fields?.["offset"]);
    const limit = count(fields?.["limit"]);
    return {
      title: "Read",
      subject: path,
      // Only the window the model actually asked for is stated. The runtime's
      // own defaults are not restated here, because a default is a runtime
      // decision and this client is not its second owner.
      detail: window(offset, limit),
    };
  },
  renderResult(result, _args) {
    const body = resultText(result);
    for (const block of result.content ?? []) {
      if (block.type === "image") body.push(role.meta(`Image · ${block.artifact_id}`));
    }
    if (body.length === 0) {
      return undefined;
    }
    return { detail: body };
  },
};

function window(offset: number | undefined, limit: number | undefined): string[] {
  if (offset !== undefined && limit !== undefined) {
    return [role.meta(`lines ${offset}–${offset + limit - 1}`)];
  }
  if (offset !== undefined) {
    return [role.meta(`from line ${offset}`)];
  }
  if (limit !== undefined) {
    return [role.meta(`first ${limit} lines`)];
  }
  return [];
}

const grepRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const fields = record(args);
    const pattern = text(fields?.["pattern"]);
    if (pattern === undefined) {
      return undefined;
    }
    const scope: string[] = [];
    const path = text(fields?.["path"]);
    if (path !== undefined) {
      scope.push(path);
    }
    const glob = text(fields?.["glob"]);
    if (glob !== undefined) {
      scope.push(glob);
    }
    if (fields?.["literal"] === true) {
      scope.push("literal");
    }
    if (fields?.["ignoreCase"] === true) {
      scope.push("ignore case");
    }
    const context = count(fields?.["context"]), limit = count(fields?.["limit"]);
    if (context !== undefined) scope.push(`context ${context}`);
    if (limit !== undefined) scope.push(`limit ${limit}`);
    return {
      title: "Grep",
      subject: role.toolSubject(JSON.stringify(pattern)),
      detail: scope.length === 0 ? [] : [role.meta(scope.join(" · "))],
    };
  },
  renderResult(result, _args) {
    const body = resultText(result);
    if (body.length === 0) {
      return undefined;
    }
    return { detail: body };
  },
};

const findRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const fields = record(args);
    const pattern = text(fields?.["pattern"]);
    if (pattern === undefined) {
      return undefined;
    }
    const path = text(fields?.["path"]);
    return {
      title: "Find",
      subject: role.toolSubject(pattern),
      detail: [...(path === undefined ? [] : [role.meta(path)]),
        ...(count(fields?.["limit"]) === undefined ? [] : [role.meta(`limit ${fields?.["limit"]}`)])],
    };
  },
  renderResult(result, _args) {
    const body = resultText(result);
    if (body.length === 0) {
      return undefined;
    }
    return { detail: body };
  },
};

const editRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const fields = record(args);
    const path = text(fields?.["path"]);
    const edits = fields?.["edits"];
    if (path === undefined || !Array.isArray(edits)) {
      return undefined;
    }
    // The diff is built only from what the model published. The workspace is
    // never read to reconstruct surrounding context — the TUI has no
    // filesystem access and must not acquire one to draw a nicer card.
    const detail: string[] = [
      role.meta(
        `${edits.length} ${edits.length === 1 ? "replacement" : "replacements"}`,
      ),
    ];
    for (const edit of edits) {
      const replacement = record(edit);
      const oldText = text(replacement?.["oldText"]);
      const newText = text(replacement?.["newText"]);
      if (oldText === undefined || newText === undefined) {
        continue;
      }
      detail.push(...toLines(oldText).map((line) => role.diffRemoved(`- ${line}`)));
      detail.push(...toLines(newText).map((line) => role.diffAdded(`+ ${line}`)));
    }
    // A large replacement produces a large diff. It is call detail, so the
    // card shell bounds it: a collapsed Edit card never dumps a whole file.
    return { title: "Edit", subject: path, detail };
  },
  renderResult(result, _args) {
    const body = resultText(result);
    if (body.length === 0) {
      return undefined;
    }
    return { detail: body };
  },
};

const writeRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const fields = record(args);
    const path = text(fields?.["path"]);
    const content = text(fields?.["content"]);
    if (path === undefined || content === undefined) {
      return undefined;
    }
    const lineCount = toLines(content).length;
    return {
      title: "Write",
      subject: path,
      detail: [
        role.meta(`${lineCount} ${lineCount === 1 ? "line" : "lines"}`),
      ],
    };
  },
  renderResult(result, _args) {
    const body = resultText(result);
    if (body.length === 0) {
      return undefined;
    }
    return { detail: body };
  },
};

const todoRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const todos = record(args)?.["todos"];
    if (!Array.isArray(todos)) return undefined;
    return {
      title: "Todo",
      subject: todos.length ? `Replace list · ${todos.length} tasks` : "Clear list",
      detail: todos.map(item => {
        const task = record(item);
        return `${text(task?.["status"])} · ${text(task?.["content"])}`;
      }),
    };
  },
  renderResult(result) {
    const counts = record(record(resultJson(result))?.["counts"]);
    return counts ? { summary: [`${counts["completed"]} completed · ${counts["inProgress"]} in progress · ${counts["pending"]} pending`] } : undefined;
  },
};

/**
 * `present` declarations.
 *
 * The call band shows the declared paths from the published arguments: an
 * intent, not a delivery. Delivered files come only from the committed typed
 * `deliveries`, in canonical order; tool output text and argument JSON never
 * become entries. Before commit, or after failure, the generic body shows the
 * tool's own output and the card header its runtime status.
 */
const presentRenderer: ToolPresentationRenderer = {
  renderCall(args) {
    const files = record(args)?.["files"];
    if (!Array.isArray(files)) {
      return undefined;
    }
    const paths = files.map((file) => text(record(file)?.["path"]));
    if (paths.length === 0 || paths.some((path) => path === undefined)) {
      return undefined;
    }
    return { title: "Present", subject: role.toolSubject(paths.join(", ")), detail: [] };
  },
  renderResult(result) {
    const files = result.deliveries;
    if (files.length === 0) {
      return undefined;
    }
    return {
      summary: [
        `Delivered ${files.length} file${files.length === 1 ? "" : "s"} · /files to open or save`,
      ],
      detail: files.flatMap((file, index) => [
        `${index + 1}. ${file.name}  ${role.meta(`${file.mime_type} · ${file.path}`)}`,
        ...(file.description ? [`   ${file.description}`] : []),
      ]),
    };
  },
};

/**
 * The renderer registry.
 *
 * Small on purpose. A tool without an entry is not degraded — it renders
 * through {@link genericRenderer}, which is a first-class presentation, not a
 * placeholder. MCP tools — including managed Python tool packages, which
 * surface as MCP-origin — and future tool sources are expected to live here
 * forever.
 */
const RENDERERS: ReadonlyMap<ToolId, ToolPresentationRenderer> = new Map([
  ["tool-bash", bashRenderer],
  ["tool-ask-user", {
    renderCall(args) {
      const questions = record(args)?.["questions"];
      if (!Array.isArray(questions)) return undefined;
      return { title: "Ask user", detail: questions.flatMap(item => {
        const question = record(item);
        return [String(question?.["id"]) + " · " + String(question?.["question"]), ...formatJson(item)];
      }) };
    },
    renderResult(result) {
      const answers = record(resultJson(result))?.["answers"];
      if (!Array.isArray(answers)) return undefined;
      return { detail: answers.map(item => {
        const answer = record(item);
        const selected = answer?.["selected"];
        const values = Array.isArray(selected) ? [...selected] : [];
        const custom = text(answer?.["custom"]);
        if (custom !== undefined) values.push(custom || '""');
        return String(answer?.["id"]) + " · " + (values.length ? values.join(", ") : "skipped");
      }) };
    },
  }],
  ["tool-read", readRenderer],
  ["tool-grep", grepRenderer],
  ["tool-find", findRenderer],
  ["tool-edit", editRenderer],
  ["tool-write", writeRenderer],
  ["tool-todo-write", todoRenderer],
  ["tool-present", presentRenderer],
  ...Object.entries({
    job_list: "List Jobs", job_output: "Job output", job_kill: "Stop Job", ls: "List directory",
    list_mcp_resources: "List MCP resources", list_mcp_resource_templates: "List MCP resource templates", read_mcp_resource: "Read MCP resource",
    schedule_list: "List schedules", schedule_create: "Create schedule", schedule_edit: "Edit schedule", schedule_view: "View schedule",
    subagent: "Create Agent", list_agents: "List Agents", send_message: "Message Agent",
    wait_agent: "Wait for Agent", interrupt_agent: "Interrupt Agent activation",
  }).map(([name, title]): [ToolId, ToolPresentationRenderer] => [
    name.startsWith("schedule_") ? `native.${name}` : `tool-${name}`,
    {
      renderCall(args) {
        const fields = record(args);
        if (!fields) return undefined;
        return {
          title,
          subject: text(fields["agent_id"]) ?? text(fields["job_id"]) ?? text(fields["agent"]) ?? text(fields["server"]) ?? text(fields["path"])
            ?? text(fields["title"]) ?? text(fields["id"]) ?? (name === "wait_agent" ? "any Agent" : undefined),
          // Arguments and results remain published evidence, never a source
          // of lifecycle state for the Agent or Job activity panels.
          detail: toLines(JSON.stringify(fields, null, 2)),
        };
      },
      renderResult(result) {
        const payload = record(resultJson(result));
        if (!payload) return undefined;
        if (name === 'wait_agent') {
          const reason = text(payload['reason']);
          if (!reason) return undefined;
          const summary = [reason, text(payload['agent_id']), text(payload['activation_id']),
            reason === 'agent_completed' ? text(payload['status']) : undefined].filter(Boolean).join(' · ');
          return { summary: [summary, ...(reason === 'timed_out' ? ['Observation ended. The Agent continues.'] : [])], ...genericResultLines(result) };
        }
        if (name !== 'job_list' && name !== 'job_output' && name !== 'job_kill') return undefined;
        const jobs = name === 'job_list' && Array.isArray(payload['jobs']) ? payload['jobs'] : [payload['job']];
        const actions: string[] = [];
        for (const item of jobs) {
          const job = record(item), id = text(job?.['id']), status = text(job?.['status']);
          if (!id || !status) return undefined;
          actions.push(`${id} · ${status} · /job-output ${id} · /job-kill ${id}`);
        }
        if (payload['timed_out'] === true) actions.unshift('Observation timed out. The Job continues.');
        return { summary: actions, ...genericResultLines(result) };
      },
    },
  ]),
]);

/** The renderer for one tool identity, or the generic one. */
export function rendererFor(toolId: ToolId): ToolPresentationRenderer {
  return RENDERERS.get(toolId) ?? genericRenderer;
}

/** Whether a tool identity has a specialized renderer. Presentation only. */
export function hasSpecializedRenderer(toolId: ToolId): boolean {
  return RENDERERS.has(toolId);
}
