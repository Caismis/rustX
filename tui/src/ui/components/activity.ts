import { hasInteractionBody, type DisplayInteraction } from '../../presentation/interaction-display.ts';
import { invocationLabel } from "../../presentation/invocation.ts";
/**
 * The activity area: work that is not conversation content.
 *
 * ```text
 * transcript   what was said, and every tool call that was said
 * activity     background executions, subagent live activity, pending HITL
 *              interactions, orphaned executions
 * ```
 *
 * A foreground tool call is deliberately *not* here. It belongs to the
 * assistant message that requested it and renders there, as one card, which
 * is what stops the same call from appearing as transcript JSON, a running
 * card, and a result block at the same time.
 *
 * Background executions and interactions stay runtime-owned. Hiding a card
 * cancels nothing, an empty section is not evidence of settlement, and this
 * client never simulates either lifecycle locally.
 *
 * Foreground cards are keyed by `ToolCallId`, background cards by
 * `ToolExecutionId`, and interaction cards by `InteractionRef`. Those are three
 * runtime identity domains, so their expansion preferences are three sets —
 * never one string set all three would index.
 *
 * ## Every collapsed band here is reversible
 *
 * A background settlement and a pending approval both carry runtime-published
 * prose that can be arbitrarily long, so both are bounded by default. Both are
 * also *decision-relevant*: a reader deciding whether to allow a call, or
 * reading why one failed, must be able to see the whole published fact. So
 * every band this file collapses, it can restore — from `PresentationState`
 * alone, with no runtime request, no re-execution, and no read.
 *
 * One expansion state per entity covers every expandable band of that entity.
 * A background card whose body expanded but whose failure reason stayed
 * clipped would be a collapse the reader cannot undo, which is the one thing
 * client-side collapse may never be.
 */

import type {
  AnswerSpecification,
  InteractionRef,
  RuntimeClientJob,
  RuntimeClientAgent,
  RuntimeClientAgentActivity,
} from "../../protocol/app-server.ts";
import type { PresentationState } from "../../presentation/state.ts";
import { interactionRefLabel } from "../../presentation/interaction-focus.ts";
import type { ToolCorrelation } from "../../presentation/tools.ts";
import {
  activeBackground,
  activeSubagents,
  isBackgroundTerminal,
  originLabel,
} from "../../presentation/selectors.ts";
import {
  type PresentationPreferences,
  HEADER_BUDGET,
  isBackgroundExecutionExpanded,
  isInteractionExpanded,
  interactionKey,
  isToolCallExpanded,
} from "../preferences.ts";
import { role, style } from "../theme.ts";
import { renderToolCard, describeProgress, statusLabel } from "./tool-card.ts";
import { requesterLines, selectionBoundsLabel } from "./questionnaire-answers.ts";
import {
  type ToolRenderContext,
  clipText,
  approvalContext,
  formatJson,
  preview,
  toLines,
} from "./tool-renderers.ts";

/**
 * Executions the runtime still tracks whose transcript anchor is gone.
 *
 * This happens when an attempt settles without committing its assistant
 * message: the stream is dropped, but the executions it started are real and
 * must not vanish from the screen.
 */
export function renderOrphanExecutions(
  correlation: ToolCorrelation,
  preferences: PresentationPreferences,
): string {
  if (correlation.orphans.length === 0) {
    return "";
  }
  return [
    role.meta("Executions from an uncommitted turn"),
    ...correlation.orphans.map((tool) =>
      renderToolCard(tool, {
        expanded: isToolCallExpanded(preferences, tool.callId),
        budget: preferences.previewBudget,
      }),
    ),
  ].join("\n");
}

/** The background section, or an empty string when nothing is known. */
export function renderBackgroundSection(
  state: PresentationState,
  preferences: PresentationPreferences,
): string {
  if (state.jobs.length === 0) {
    return "";
  }
  const active = activeBackground(state).length;
  return [
    role.strong(
      `Jobs · ${active} active of ${state.jobs.length} known`,
    ),
    ...state.jobs.map((execution) =>
      renderBackground(execution, preferences),
    ),
  ].join("\n");
}

/** One background execution card, driven entirely by the runtime lifecycle. */
export function renderBackground(
  execution: RuntimeClientJob,
  preferences: PresentationPreferences,
): string {
  const terminal = isBackgroundTerminal(execution.state);
  const glyph = terminal ? role.meta("●") : role.pending("◐");
  const lines = [
    `${glyph} ${role.toolTitle(style.bold(clipText(execution.tool_name, HEADER_BUDGET.maxChars)))} ${role.chrome("·")} ${
      terminal ? role.meta(execution.state) : role.pending(execution.state)
    } ${role.meta(execution.job_id)}`,
  ];
  if (isBackgroundExecutionExpanded(preferences, execution.job_id)) {
    lines.push(`  /job-output ${execution.handle}${terminal ? "" : ` · /job-kill ${execution.handle}`}`);
  }
  if (execution.bash) {
    const safe = (value: string) => value.replace(/[\u0000-\u001f\u007f-\u009f]/g, " ");
    lines.push(`  ${safe(execution.bash.description ?? execution.bash.command)}`);
    if (isBackgroundExecutionExpanded(preferences, execution.job_id)) lines.push(`  $ ${safe(execution.bash.command)}`);
  }
  const progress = describeProgress(execution.progress);
  if (progress !== undefined) {
    lines.push(`  ${role.meta(progress)}`);
  }
  if (execution.result != null) {
    const result = execution.result;
    // One disclosure context for the whole execution. Keyed by
    // `ToolExecutionId`, in its own preference domain: a foreground
    // `ToolCallId` or an `InteractionId` that happens to serialize to the same
    // string is a different identity and never expands this card.
    const context: ToolRenderContext = {
      expanded: isBackgroundExecutionExpanded(
        preferences,
        execution.job_id,
      ),
      budget: preferences.previewBudget,
    };
    lines.push(`  ${statusLabel(result)}`);
    // The status header names the settlement; the runtime's prose explaining
    // it goes in its own bounded band, exactly as on a foreground card — and
    // under the *same* expansion state as the body, so expanding this card
    // reveals every fact it holds rather than only half of them.
    const reason =
      result.status.type === "failed"
        ? toLines(result.status.error).map((line) => role.error(line))
        : result.status.type === "denied"
          ? toLines(result.status.reason).map((line) => role.warning(line))
          : result.status.type === "outcome_unknown"
            ? toLines(result.status.detail).map((line) => role.warning(line))
            : [];
    for (const line of preview(reason, context, "reason line")) {
      lines.push(`  ${line}`);
    }
    const body: string[] = [];
    for (const content of result.content ?? []) {
      if (content.type === "text") {
        body.push(...content.text.split("\n"));
      }
      if (content.type === "json") {
        body.push(...formatJson(content.value));
      }
    }
    for (const line of preview(body, context)) {
      lines.push(`  ${line}`);
    }
    // The runtime's own truncation is a different fact: expanding restores
    // what this client hid, never what the runtime never sent.
    if (result.truncation?.truncated === true) {
      const original = result.truncation.original_bytes;
      lines.push(
        `  ${role.meta(`⚠ runtime-truncated result${original == null ? "" : ` (from ${original} bytes)`}`)}`,
      );
    }
  }
  return lines.join("\n");
}

/**
 * The subagent section: one compact row per child known to the parent runtime.
 * Active rows show the disposable observation plane; inactive rows remain
 * visible as navigation targets for their durable child conversation (Issue
 * #179).
 *
 * This is the observation plane, not a second authority: the lifecycle
 * label and the activity line are both runtime-published facts. Inactive rows
 * render lifecycle and identity only: their settlement is conversation
 * content, delivered by the durable terminal inbound publication, and
 * `detail` — diagnostics only since Issue #178 — is never rendered as a
 * payload.
 *
 * `now` is injectable so the elapsed and last-activity labels are provable
 * without a wall clock.
 */
export function renderSubagentSection(
  state: PresentationState,
  preferences: PresentationPreferences,
  now: Date = new Date(),
  selectedAgentId?: string,
): string {
  if (state.agents.length === 0) {
    return "";
  }
  const active = activeSubagents(state);
  const actions = ["Ctrl+↑↓ select", "Enter conversation", "i details", "/send-message", "/wait-agent", "/interrupt-agent", "Esc Main"];
  return [
    role.strong(
      `Agents · ${active.length} active of ${state.agents.length} known · ${actions.join(" · ")}`,
    ),
    ...state.agents.map((subagent) => renderSubagent(
      subagent,
      preferences,
      now,
      subagent.agent_id === selectedAgentId,
    )),
  ].join("\n");
}

/**
 * The authoritative detail of one subagent, as `agent/status` returns it.
 *
 * This is a read of the child's projected identity, lifecycle, activity,
 * execution profile and workspace. It is deliberately not an attachment to the
 * child's conversation: the App Server exposes no such method, and composing a
 * second conversation client here would make this TUI an owner of semantics it
 * is a client of.
 */
export function renderSubagentDetail(subagent: RuntimeClientAgent): string {
  const workspace = subagent.workspace;
  const observation = subagent.observation;
  const profile = subagent.execution_profile;
  const lines = [
    `- agent: \`${subagent.agent}\``,
    `- Agent ID: \`${subagent.agent_id}\``,
    `- current activation: ${subagent.current_activation ?? "none"}`,
    `- latest activation: \`${subagent.activation_id}\` (${subagent.activation_state})`,
    `- parent Agent: \`${subagent.parent_agent_id}\``,
    `- child conversation: \`${subagent.child_conversation_id}\``,
    `- state: ${subagent.state}`,
    `- started: ${subagent.started_at}`,
    `- definition digest: \`${subagent.definition_digest}\``,
    `- profile digest: \`${subagent.profile_digest}\``,
  ];
  if (subagent.state === "unavailable") {
    lines.push("- unavailable: physical settlement or publication requires explicit repair");
  }
  if (subagent.detail != null) {
    lines.push(`- detail: ${subagent.detail}`);
  }
  if (profile != null) {
    lines.push(
      `- model: \`${profile.model}\`${profile.profile == null ? "" : ` · profile ${profile.profile}`}`,
    );
  }
  if (observation != null) {
    lines.push(
      `- activity: ${activityLine(observation.activity)} (revision ${observation.revision})`,
    );
    if (observation.last_activity_at != null) {
      lines.push(`- last activity: ${observation.last_activity_at}`);
    }
    const counters = observation.counters;
    if (counters != null) {
      lines.push(
        `- counters: ${counters.model_requests} model requests · ${counters.model_retries} retries · ${counters.tool_executions} tool executions`,
      );
    }
  }
  lines.push(`- workspace: \`${workspace}\` (shared Session workspace)`);
  return ["### Agent", ...lines].join("\n");
}

/** One compact row for a subagent identity and its optional live observation. */
function renderSubagent(
  subagent: RuntimeClientAgent,
  _preferences: PresentationPreferences,
  now: Date,
  selected: boolean,
): string {
  const inactive = subagent.state === "inactive";
  const unavailable = subagent.state === "unavailable";
  const glyph = unavailable ? role.warning("!") : inactive ? role.meta("●") : role.pending("◐");
  const timing = inactive || unavailable ? "" : ` ${role.chrome("·")} ${role.meta(formatElapsed(now, subagent.started_at))}`;
  const lines = [
    `${selected ? role.accent("▸") : " "} ${glyph} ${role.toolTitle(style.bold(bounded(subagent.agent)))} ${role.chrome("·")} ${unavailable ? role.warning(subagent.state) : inactive ? role.meta(subagent.state) : role.pending(subagent.state)}${timing} ${role.chrome("·")} ${role.meta(bounded(subagent.agent_id))}`,
  ];
  lines.push(`  ${role.meta(`conversation ${bounded(subagent.child_conversation_id)} · activation ${subagent.current_activation ?? "none"} · latest ${subagent.activation_id} (${subagent.activation_state})`)}`);
  if (unavailable) {
    lines.push(`  ${role.warning("Physical settlement, publication, or workspace authority requires explicit repair.")}`);
    return lines.join("\n");
  }
  if (inactive) {
    return lines.join("\n");
  }
  const observation = subagent.observation;
  if (observation != null) {
    lines.push(`  ${role.meta(activityLine(observation.activity))}`);
    const lastActivityAt = observation.last_activity_at;
    if (lastActivityAt != null) {
      lines.push(
        `  ${role.meta(`last activity ${formatElapsed(now, lastActivityAt)} ago`)}`,
      );
    }
  }
  const profile = subagent.execution_profile;
  if (profile != null) {
    const selected = profile.profile;
    lines.push(
      `  ${role.meta(bounded(selected == null ? profile.model : `${profile.model} · ${selected}`))}`,
    );
  }
  return lines.join("\n");
}

/** The one activity line of a subagent card, from the latest projection. */
function activityLine(activity: RuntimeClientAgentActivity): string {
  switch (activity.type) {
    case "awaiting_activity":
      return "awaiting activity";
    case "model":
      return activity.retry > 0
        ? `model request · retry ${activity.retry}`
        : "model request";
    case "retrying_model":
      return `retrying · attempt ${activity.retry}`;
    case "tool_group": {
      const representative=activity.representative;
      const count=activity.active>1?`${activity.active} Tool executions · `:'';
      if(!representative)return `${activity.active} Tool executions · details deferred`;
      const progress=describeProgress(representative.progress);
      return count+bounded(representative.tool_id)+(progress===undefined?'':` · ${progress}`);
    }
    case "compacting":
      return "compacting context";
    case "waiting":
      return activity.on.type === "approval"
        ? `waiting · approval (${bounded(activity.on.tool_id ?? "deferred Tool identity")})`
        : "waiting · questionnaire";
  }
}

/** Bounds one externally derived value to a single finite line. */
function bounded(value: string): string {
  return clipText(value.replace(/\r?\n/g, " "), HEADER_BUDGET.maxChars);
}

/** A compact runtime-relative duration (`5s`, `3m`, `2h`, `1d`). */
function formatElapsed(now: Date, since: string): string {
  const ms = now.getTime() - Date.parse(since);
  if (!Number.isFinite(ms) || ms < 0) {
    return "0s";
  }
  const seconds = Math.floor(ms / 1_000);
  if (seconds < 60) {
    return `${seconds}s`;
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return `${minutes}m`;
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return `${hours}h`;
  }
  return `${Math.floor(hours / 24)}d`;
}

/**
 * The live runtime-owned pending interactions, rendered without local outcome
 * state.
 *
 * Every pending routed interaction — approvals and questionnaires, from the
 * primary conversation and from supervised agents — is independently
 * represented here for as long as the runtime keeps it pending. The section
 * answers nothing: the unified human-input surface (opened automatically, or
 * with Ctrl+G after a dismissal) collects the typed responses, and this list
 * is the always-visible record that work is waiting.
 *
 * `focused` is the app's presentation-only focus, passed in so the marker
 * here always names the same interaction the surface is showing.
 */
export function renderInteractionSection(
  state: PresentationState,
  preferences: PresentationPreferences,
  focused?: InteractionRef,
): string {
  if (state.pendingInteractions.length === 0) {
    return "";
  }
  const focusedKey =
    focused === undefined ? undefined : interactionKey(focused);
  return [
    role.pending(`Human input required · ${state.pendingInteractions.length} pending`),
    ...(focused === undefined
      ? []
      : [role.accent(`Focused interaction: ${interactionRefLabel(focused)}`)]),
    ...state.pendingInteractions.map((interaction) =>
      renderInteraction(
        interaction,
        preferences,
        focusedKey !== undefined &&
          interactionKey(interaction.interaction) === focusedKey,
      ),
    ),
    role.meta(
      "Ctrl+G opens the human-input surface · /expand interaction <conversation-id>::<interaction-id> reveals full detail",
    ),
  ].join("\n");
}

/**
 * One pending approval, with its decision facts finite but never lost.
 *
 * The reason is runtime prose and the arguments are model output, so both are
 * externally derived and both are bounded by default — an approval prompt
 * that scrolls its own question off the screen is one nobody can answer. But
 * they are also the facts the decision is *made from*, so the bound must be
 * one the reader can lift: `/expand interaction <conversation-id>::<interaction-id>` reveals the complete
 * reason and the complete validated arguments, rendered from the interaction
 * the client already holds.
 *
 * Expanding is not a second approval gate. Nothing here requires the reader to
 * open the card before answering, and nothing here can edit what they answer
 * about: the arguments are drawn exactly as the runtime validated them, and
 * this client never sends back a modified call.
 */
function renderInteraction(
  routed: DisplayInteraction,
  preferences: PresentationPreferences,
  focused: boolean,
): string {
  if (!hasInteractionBody(routed)) return `Pending ${routed.kind} · ${sourceLabel(routed)} · body deferred · Ctrl+G to inspect`;
  const interaction = routed.request;
  const identity = formatInteraction(routed);
  const source = sourceLabel(routed);
  if (interaction.kind.type === "review") {
    return `Review · ${source} · ${interaction.kind.review.instance.node} · Ctrl+G to inspect and decide`;
  }
  if (interaction.kind.type === "questionnaire") {
    const questions = interaction.kind.questionnaire.questions.flatMap((question, index) => [
      `${index + 1}. ${question.header}: ${clipText(question.question, HEADER_BUDGET.maxChars)}`,
      ...answerSummary(question.answer).map((line) => `   ${line}`),
    ]);
    return [
      `${focused ? role.accent("→") : role.pending("?")} ${role.toolTitle(style.bold("Questionnaire"))} ${role.meta(identity)}`,
      `  ${role.meta(source)}`,
      ...requesterLines(interaction.kind.requester).map((line) => `  ${role.meta(line)}`),
      ...questions.map((question) => `  ${role.meta(question)}`),
    ].join("\n");
  }
  const kind = interaction.kind;
  // Keyed by `InteractionRef`, its own preference domain. A `ToolCallId` or a
  // `ToolExecutionId` that serializes to the same string is a different
  // identity and never expands this card — note that `kind.call_id` is a
  // genuinely different identity of the same request, and is displayed, not
  // used as the expansion key.
  const context: ToolRenderContext = {
    expanded: isInteractionExpanded(preferences, routed.interaction),
    budget: preferences.previewBudget,
  };
  return [
    `${focused ? role.accent("→") : role.pending("?")} ${role.toolTitle(style.bold(clipText(kind.tool_name, HEADER_BUDGET.maxChars)))} ${role.meta(identity)}`,
    `  ${role.meta(source)}`,
    `  ${role.meta(`${kind.approval_mode} · ${kind.mode} · ${originLabel(kind.origin)} · ${invocationLabel(kind.invocation_id)}`)}`,
    ...preview([...toLines(kind.reason), ...approvalContext(kind, routed.interaction.conversation_id)], context, "reason line").map(
      (line) => `  ${line}`,
    ),
    ...preview(formatJson(kind.arguments), context, "argument line").map(
      (line) => `  ${role.meta(line)}`,
    ),
  ].join("\n");
}

function formatInteraction(interaction: DisplayInteraction): string {
  return `${interaction.interaction.conversation_id}::${interaction.interaction.interaction_id}`;
}

function sourceLabel(interaction: DisplayInteraction): string {
  if (interaction.source.type === "primary") {
    return "source · primary conversation";
  }
  return `source · subagent ${bounded(interaction.source.agent_name)} · ${bounded(interaction.source.child_conversation_id)}`;
}

/**
 * A bounded summary of one question's declared answer shape.
 *
 * The activity line describes what a legal answer is — the declared options,
 * the selection bounds, or the scalar kind — rather than assuming every
 * question is a choice with an always-available custom answer.
 */
function answerSummary(answer: AnswerSpecification): string[] {
  switch (answer.type) {
    case "text":
      return ["• free-form text"];
    case "number":
      return ["• a number"];
    case "integer":
      return ["• a whole number"];
    case "boolean":
      return ["• true / false"];
    case "single_choice":
      return [
        ...answer.options.map((option) => `• ${option.label}`),
        ...(answer.allow_custom ? ["• a custom answer"] : []),
      ];
    default:
      return [
        ...answer.options.map((option) => `• ${option.label}`),
        `• ${selectionBoundsLabel(answer.min_selected, answer.max_selected)}`,
        ...(answer.allow_custom ? ["• a custom answer"] : []),
      ];
  }
}
