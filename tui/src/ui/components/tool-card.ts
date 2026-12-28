import { unsignedQuantity } from '../../protocol/quantities.ts';

import type { ToolExecutionResult } from "../../protocol/app-server.ts";
import { peerResult } from '../../../../protocol/app-server/peer.ts';
import { CODE_MODE_TOOL_ID, codeModeDomain, codeModeSource } from '../../../../protocol/app-server/code-mode.ts';
import { workflowDetails, workflowStatus } from "./workflow-details.ts";
import type { CorrelatedTool, ToolLifecycle } from "../../presentation/tools.ts";
import {
  HEADER_BUDGET,
  SUBJECT_BUDGET,
  SUMMARY_BUDGET,
} from "../preferences.ts";
import { sanitizeData, sanitizeField, sanitizeLine } from "../../sanitize.ts";
import { role, style } from "../theme.ts";
import {
  type ToolCallPresentation,
  type ToolPresentationRenderer,
  type ToolRenderContext,
  type ToolResultPresentation,
  bounded,
  boundedLine,
  clipText,
  genericRenderer,
  genericResultLines,
  parseArguments,
  preview,
  rendererFor,
  toLines,
} from "./tool-renderers.ts";

/**
 * Which part of one entity's card to draw.
 *
 * Chosen by the transcript from the canonical fold invariant, never inferred
 * here: this module renders what it is told to render.
 */
export type ToolCardPart = "full" | "call" | "continuation";

/** Renders one correlated tool call as one card, or as one part of one. */
export function renderToolCard(
  published: CorrelatedTool,
  context: ToolRenderContext,
  part: ToolCardPart = "full",
): string {
  const tool = drawableTool(published);
  const goal = goalActivity(tool, context, part);
  if (goal !== undefined) return goal;
  const args = sanitizeData(parseArguments(tool.argumentsText));
  const renderer = rendererFor(tool.toolId);
  if (tool.toolId === CODE_MODE_TOOL_ID && part !== "continuation") {
    const code = codeModeSource(tool.argumentsText);
    const lines = codeModeLines(tool, code === undefined ? undefined : sanitizeField(code, true), context, part);
    for (const run of tool.scriptWorkflows ?? []) {
      if (run.id.origin.type !== "programmatic") continue;
      lines.push(`  ${role.meta("◇")} ${sanitizeLine(run.workflow_id)} · child ${run.id.origin.child_sequence} · ${workflowStatus(run.state)}`);
      if (context.expanded) {
        for (const detail of preview(workflowDetails(run).slice(1), context, "Workflow detail line")) {
          lines.push(`    ${detail}`);
        }
      }
    }
    if (part === "full") pushResult(lines, renderer, tool, args, context);
    return drawable(lines);
  }
  const call = presentCall(renderer.renderCall(args), tool, args);
  const lines: string[] = [];
  if (tool.workflow !== undefined && part !== "call") {
    lines.push(`${role.meta("◇")} ${sanitizeLine(tool.name)} · ${workflowStatus(tool.workflow.state)}`);
    for (const line of preview(workflowDetails(tool.workflow), context, "Workflow detail line")) lines.push(`  ${line}`);
    pushResult(lines, renderer, tool, args, context);
    return drawable(lines);
  }
  const committedWorkflow = tool.committedResult?.workflow
    ?? (tool.lifecycle?.type === "settled" ? tool.lifecycle.result.workflow : undefined);
  if (committedWorkflow != null) {
    const identity = committedWorkflow;
    lines.push(`${role.meta("◇")} ${sanitizeLine(tool.name)} · Workflow invocation`);
    if (part !== "call") {
      lines.push(`  admitted Workflow ${identity.workflow_id} · program ${identity.program_digest}`);
      lines.push("  Historical Workflow details unavailable (retired or process reopened)");
      pushResult(lines, renderer, tool, args, context);
    }
    return drawable(lines);
  }

  if (part === "continuation") {
    lines.push(
      `${role.chrome("↳")} ${statusGlyph(tool.lifecycle)} ${header(call, context)}${statusSuffix(tool.lifecycle)}`,
    );
    pushResult(lines, renderer, tool, args, context);
    return drawable(lines);
  }

  lines.push(
    `${part === "call" ? role.meta("◇") : statusGlyph(tool.lifecycle)} ${header(call, context)}${
      part === "call" ? `${role.chrome(" · ")}${role.meta("result below")}` : statusSuffix(tool.lifecycle)
    }`,
  );
  for (const line of preview(call.detail ?? [], context, "argument line")) {
    lines.push(`  ${line}`);
  }

  if (part === "full") {
    pushResult(lines, renderer, tool, args, context);
  }
  return drawable(lines);
}

function goalActivity(tool: CorrelatedTool, context: ToolRenderContext, part: ToolCardPart): string | undefined {
  const operation = tool.toolId === "native.create_goal" ? "start" : tool.toolId === "native.update_goal" ? "update" : tool.toolId === "native.get_goal" ? "check" : undefined;
  if (!operation) return undefined;
  const success = part !== "call" && tool.lifecycle.type === "settled" && tool.lifecycle.result.status.type === "success";
  const args = parseArguments(tool.argumentsText);
  const action = args && typeof args === "object" && "action" in args ? args.action : undefined;
  const label = operation === "start" ? success ? "Goal started" : "Starting Goal"
    : operation === "check" ? success ? "Goal checked" : "Checking Goal"
    : !success ? "Updating Goal" : action === "complete" ? "Goal completed" : action === "blocked" ? "Goal blocked"
    : action === "edit" ? "Goal edited" : action === "pause" ? "Goal paused" : action === "resume" ? "Goal resumed" : "Goal updated";
  const lines = [`${part === "call" ? role.meta("◇") : statusGlyph(tool.lifecycle)} ${label}${part === "call" ? " · result below" : statusSuffix(tool.lifecycle)}`];
  if (part !== "call" && tool.lifecycle.type === "settled" && !success) {
    pushResult(lines, genericRenderer, tool, args, context);
  }
  if (context.expanded) {
    lines.push("  Execution details", `  Tool: ${tool.toolId}`, `  Name: ${tool.name}`, `  ToolCall: ${tool.callId}`);
    lines.push(...toLines(tool.argumentsText).map(line => `  ${line}`));
    if (part !== "call") {
      lines.push(`  Lifecycle: ${tool.lifecycle.type}`);
      if (tool.lifecycle.type === "settled") lines.push(...toLines(JSON.stringify(tool.lifecycle.result)).map(line => `  ${line}`));
    }
  }
  return drawable(lines);
}

/**
 * The card's one content boundary: the entity as this terminal may draw it.
 *
 * A card composes lines out of two externally-derived sources — the model's
 * own tool arguments and the tool's own output — and neither is validated
 * for *this* terminal. The call band is the sharper case: it is drawn from
 * arguments while the assistant message is still streaming, so a call the
 * runtime will reject has already been printed by the time it is rejected,
 * and no amount of input validation downstream can unprint it.
 *
 * The reduction happens **here**, before a renderer or the theme has touched
 * anything, and that ordering is the whole point. A card is assembled out of
 * styled fragments, and once it is assembled an `ESC` the theme wrote and an
 * `ESC` that arrived in a tool argument are indistinguishable — so a filter
 * on the finished line that spares "this client's own colours" spares the
 * model's `ESC[8m` too, and hidden text, a forged colour, or a reset theme
 * goes to the terminal. Reducing the entity first means every renderer,
 * present and future, is handed content that was never dangerous, and the
 * line filter below is left with nothing but layout to enforce.
 *
 * Argument *text* and parsed argument *values* are reduced separately on
 * purpose: `"\u001b"` inside published JSON is six harmless characters in the
 * text and one `ESC` after `JSON.parse`, so reducing only the text would
 * leave every renderer that reads a field wide open.
 */
function drawableTool(tool: CorrelatedTool): CorrelatedTool {
  return {
    callId: tool.callId,
    toolId: sanitizeField(tool.toolId),
    name: sanitizeField(tool.name),
    argumentsText: sanitizeField(tool.argumentsText, true),
    // One reduction for the whole lifecycle: a runtime-published progress
    // message, a failure reason, result text, result JSON, and any field a
    // future result grows are all covered by construction rather than by a
    // list this function would have to keep current.
    lifecycle: sanitizeData(tool.lifecycle) as ToolLifecycle,
    committed: tool.committed,
    resultCommitted: tool.resultCommitted,
    committedResultDeferred:tool.committedResultDeferred,
    codeMode: sanitizeData(tool.codeMode) as CorrelatedTool["codeMode"],
    occurrence: tool.occurrence,
    committedResult:tool.committedResult == null ? undefined : sanitizeData(tool.committedResult) as CorrelatedTool["committedResult"],
    workflow: sanitizeData(tool.workflow) as CorrelatedTool["workflow"],
    scriptWorkflows: sanitizeData(tool.scriptWorkflows) as CorrelatedTool["scriptWorkflows"],
  };
}

function drawable(lines: string[]): string {
  return lines.map(sanitizeLine).join("\n");
}

/**
 * The one identity line of a card: what was called, and on what.
 *
 * Title and subject share the line, the way Pi draws a tool call — `read
 * src/lib.rs`, `$ cargo test` — rather than stacking the subject underneath.
 * Both halves are still bounded by their own contracts: the title is header
 * chrome and clipped unconditionally, the subject is externally derived and
 * bounded to one line.
 */
function header(call: ToolCallPresentation, context: ToolRenderContext): string {
  const subject = boundedSubject(call, context);
  return subject === undefined ? title(call) : `${title(call)} ${subject}`;
}

/**
 * The card title, which is header chrome and therefore never expandable.
 *
 * Usually a renderer constant (`Bash`), but the fallback is the runtime's
 * published tool name or tool id, which is externally derived. Clipped
 * unconditionally: a header is drawn the same open or shut, so there is no
 * expanded form in which the rest could appear.
 */
function title(call: ToolCallPresentation): string {
  return role.toolTitle(style.bold(clipText(call.title, HEADER_BUDGET.maxChars)));
}

function boundedSubject(
  call: ToolCallPresentation,
  context: ToolRenderContext,
): string | undefined {
  if (call.subject === undefined || call.subject.length === 0) {
    return undefined;
  }
  const [first, ...rest] = call.subject.split("\n");
  const head = boundedLine(first ?? "", SUBJECT_BUDGET, context);
  return `${head}${rest.length === 0 ? "" : role.meta(" …")}`;
}

function pushResult(
  lines: string[],
  renderer: ToolPresentationRenderer,
  tool: CorrelatedTool,
  args: unknown,
  context: ToolRenderContext,
): void {
  const result=tool.committedResult ?? (tool.lifecycle.type==='settled'?tool.lifecycle.result:undefined);
  if(tool.resultCommitted && tool.lifecycle.type!=='settled')lines.push(`  Result committed · execution ${tool.lifecycle.type}`);
  if(tool.committedResultDeferred)lines.push('  Canonical result content deferred · /content loads original bytes');
  if(result==null)return;
  for (const line of resultBody(renderer, result, tool.committedResult != null, args, context)) {
    lines.push(`  ${line}`);
  }
  for (const line of terminalDetail(result)) {
    lines.push(`  ${line}`);
  }
}

function presentCall(
  presentation: ToolCallPresentation | undefined,
  tool: CorrelatedTool,
  args: unknown,
): ToolCallPresentation {
  const fallbackTitle = tool.name || tool.toolId;
  if (presentation === undefined) {
    const generic = genericRenderer.renderCall(args);
    return {
      title: fallbackTitle,
      subject: generic?.subject,
      detail: generic?.detail ?? rawArgumentLines(tool),
    };
  }
  return {
    ...presentation,
    title: presentation.title.length > 0 ? presentation.title : fallbackTitle,
  };
}

function rawArgumentLines(tool: CorrelatedTool): string[] {
  const text = tool.argumentsText.trim();
  return text.length === 0
    ? []
    : text.split("\n").map((line) => role.meta(line));
}

function resultBody(
  renderer: ToolPresentationRenderer,
  result: ToolExecutionResult,
  resultCommitted: boolean,
  args: unknown,
  context: ToolRenderContext,
): string[] {
  const deliveries = resultCommitted && result.status.type === "success"
    ? result.deliveries ?? []
    : [];
  const specialized: ToolResultPresentation | undefined =
    renderer.renderResult?.({ content: result.content, deliveries }, args);
  const body = specialized ?? genericResultLines(result);

  const reason: string[] = [];
  if (result.status.type === "failed") {
    reason.push(...toLines(result.status.error).map((line) => role.error(line)));
  }
  if (result.status.type === "denied") {
    reason.push(...toLines(result.status.reason).map((line) => role.warning(line)));
  }
  if (result.status.type === "outcome_unknown") {
    reason.push(
      ...toLines(result.status.detail).map((line) => role.warning(line)),
    );
  }
  // Verbatim tool output reads as output, not as answer: one colour for the
  // whole body, the way Pi draws it. The band is applied here rather than in
  // a renderer so no present or future renderer can opt its output out of
  // looking like output.
  const detail = (body.detail ?? []).map((line) => role.toolOutput(line));
  return [
    ...preview(reason, context, "reason line"),
    ...bounded(body.summary ?? [], SUMMARY_BUDGET, context, "summary line"),
    ...preview(detail, context),
  ];
}

function terminalDetail(result: ToolExecutionResult): string[] {
  const lines: string[] = [];
  if (result.truncation?.truncated) {
    const original = result.truncation.original_bytes;
    lines.push(role.meta(`⚠ runtime-truncated result${original === undefined ? "" : ` (from ${original} bytes)`}`));
  }
  const output = result.managed_output;
  if (output && output.type !== 'unavailable') {
    lines.push(role.meta(`${output.type === 'partial' ? 'Saved prefix only' : 'Saved output'} · ${sanitizeLine(output.locator)}`));
  }
  if (output && output.type !== 'complete') lines.push(role.warning(sanitizeLine(output.diagnostic)));
  return lines;
}

function statusGlyph(lifecycle: ToolLifecycle): string {
  switch (lifecycle.type) {
    case "assembled":
      return role.meta("◇");
    case "running":
      return role.pending("◐");
    default:
      return settledGlyph(lifecycle.result);
  }
}

function settledGlyph(result: ToolExecutionResult): string {
  switch (result.status.type) {
    case "success":
      return role.success("✓");
    case "failed":
      return role.error("✗");
    case "denied":
      return role.warning("⊘");
    case "cancelled":
      return role.warning("⊗");
    case "timed_out":
      return role.warning("⧖");
    case "outcome_unknown":
      return role.warning("?");
    default:
      return role.meta("·");
  }
}

function statusSuffix(lifecycle: ToolLifecycle): string {
  const parts = statusParts(lifecycle);
  return parts.length === 0 ? "" : ` ${role.chrome("·")} ${parts.join(role.chrome(" · "))}`;
}

function statusParts(lifecycle: ToolLifecycle): string[] {
  switch (lifecycle.type) {
    case "assembled":
      return [role.meta("preparing")];
    case "running": {
      const parts = [role.pending("running")];
      const progress = describeProgress(lifecycle.progress);
      if (progress !== undefined) {
        parts.push(role.meta(progress));
      }
      return parts;
    }
    default:
      return settledParts(lifecycle.result);
  }
}

function settledParts(result: ToolExecutionResult): string[] {
  const parts = [statusLabel(result)];
  parts.push(role.meta(formatDuration(result.duration_ms)));
  if (result.exit_code !== undefined) {
    parts.push(role.meta(`exit ${result.exit_code}`));
  }
  return parts;
}

function codeModeLines(tool: CorrelatedTool, code: string | undefined, context: ToolRenderContext, part: ToolCardPart): string[] {
  const run = tool.codeMode;
  const progress = tool.lifecycle.type === "running" ? describeProgress(tool.lifecycle.progress) : undefined;
  const status = (progress ? role.pending(` · ${progress}`) : statusSuffix(tool.lifecycle)) + (run?.control_failure ? role.warning(" · local shutdown unconfirmed") : "");
  const childCount = run == null ? "" : ` · ${run.total} child ${run.total === 1 ? "call" : "calls"}`;
  const lines = [`${statusGlyph(tool.lifecycle)} Code Mode${childCount}${status}`];
  if (!context.expanded) {
    if (code) lines.push(...preview(toLines(code), context, "code line").map(line => `  ${line}`));
    return lines;
  }
  if (code !== undefined) lines.push(...toLines(code).map(line => `  ${line}`));
  else lines.push("  Original source is unavailable.");
  if (run?.control_failure) lines.push(`  ${run.control_failure}`);
  for (const child of run?.children ?? []) {
    const state = child.state;
    const label = state.type === "settled" ? statusLabel(state)
      : state.type === "control_failed" ? role.warning("local shutdown unconfirmed") : role.meta(state.type);
    const name = child.display?.source ? `${child.display.source} / ${child.name}` : child.name;
    const timing = child.duration_ms == null ? "" : ` · ${formatDuration(child.duration_ms)}`;
    lines.push(`  ${child.sequence}. ${sanitizeLine(name)} · ${label}${timing}`);
    if (child.arguments == null && !child.result) {
      if (state.type === 'control_failed') lines.push(...toLines(state.reason).map(line => `    ${line}`));
      continue;
    }
    const renderer = rendererFor(child.tool_id);
    const args = child.arguments == null ? undefined : sanitizeData(parseArguments(child.arguments));
    const call = renderer.renderCall(args) ?? genericRenderer.renderCall(args);
    if (call?.subject) lines.push(...toLines(call.subject).map(line => `    ${line}`));
    for (const line of call?.detail ?? toLines(child.arguments ?? "")) lines.push(`    ${line}`);
    const peer = peerResult(child);
    if (peer?.type === 'send') {
      lines.push(`    ${peer.as} · ${peer.delivery} · ${peer.session_id} · ${peer.message_id}`);
    } else if (peer?.type === 'answer') {
      lines.push(`    ${peer.state}${peer.answers.length ? '' : ' · No final answers in this window.'}`);
      for (const { at, author, text, truncated } of peer.answers) {
        lines.push(`    ${new Date(at).toISOString()} · Preceding input · ${author?.session_id ?? author?.kind ?? 'unknown'}${truncated ? ' · truncated' : ''}`);
        lines.push(...toLines(text).map(line => `    ${line}`));
      }
    } else if (child.result) {
      for (const line of resultBody(renderer, child.result, tool.resultCommitted && !tool.committedResultDeferred, args, context)) lines.push(`    ${line}`);
      for (const line of terminalDetail(child.result)) lines.push(`    ${line}`);
      continue;
    }
    const terminal = state.type === "settled" ? state.status : undefined;
    const reason = state.type === "control_failed" ? state.reason
      : terminal?.type === "failed" ? terminal.error
      : terminal?.type === "outcome_unknown" ? terminal.detail
      : terminal?.type === "denied" ? terminal.reason : undefined;
    if (reason) lines.push(...toLines(reason).map(line => `    ${line}`));
  }
  if (tool.occurrence && run) {
    const domain = codeModeDomain(tool.occurrence);
    const remaining = run.total - run.children.length;
    if (remaining > 0) lines.push(`  ${remaining} more ${remaining === 1 ? "call" : "calls"}. /expand more ${domain}`);
    lines.push(`  /observation ${domain}`);
  }
  if (part === "call") lines.push("  Result below.");
  return lines;
}

export function statusLabel(result: Pick<ToolExecutionResult, "status">): string {
  switch (result.status.type) {
    case "success":
      return role.success("ok");
    case "failed":
      return role.error("failed");
    case "denied":
      return role.warning("denied");
    case "cancelled":
      return role.warning(
        `cancelled (${result.status.reason}, ${result.status.phase})`,
      );
    case "timed_out":
      return role.warning("timed out");
    case "outcome_unknown":
      return role.warning("outcome unknown");
    default:
      return role.meta("settled");
  }
}

/**
 * The runtime's own progress, compactly.
 *
 * `message` is runtime-published prose drawn into a header that has no
 * expanded form, so it is clipped like every other header fragment.
 */
export function describeProgress(
  progress:
    | {
        message?: string | null;
        completed?: number | null;
        total?: number | null;
      }
    | undefined
    | null,
): string | undefined {
  if (progress == null) {
    return undefined;
  }
  const pieces: string[] = [];
  if (progress.message != null) {
    pieces.push(clipText(progress.message, HEADER_BUDGET.maxChars));
  }
  if (progress.completed != null) {
    pieces.push(
      progress.total == null
        ? String(progress.completed)
        : `${progress.completed}/${progress.total}`,
    );
  }
  return pieces.length === 0 ? undefined : pieces.join(" · ");
}

/**
 * A compact duration from the runtime's own millisecond measurement.
 *
 * The unit is chosen from the *rounded* value, not the raw one. Choosing the
 * bucket first and rounding inside it lets a value round out of its own
 * bucket: 59,999 ms rendered as `60.0s`, and 119,999 ms as `1m60s`, because
 * `floor(ms / 60000)` and `round(ms % 60000 / 1000)` were rounded
 * independently. Rounding once and deriving both components from that single
 * value makes the seconds component 0–59 by construction.
 */
export function formatDuration(durationMs: string | number): string {
  const duration = unsignedQuantity(durationMs);
  if (duration < 1_000n) return `${duration}ms`;
  const tenths = (duration + 50n) / 100n;
  if (tenths < 600n) return `${tenths / 10n}.${tenths % 10n}s`;
  const totalSeconds = (duration + 500n) / 1_000n;
  return `${totalSeconds / 60n}m${String(totalSeconds % 60n).padStart(2, '0')}s`;
}
