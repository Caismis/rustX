import { codeModeDomain } from '../../../../protocol/app-server/code-mode.ts';
import type { CodeModeObservation, UserSource } from '../../../../protocol/app-server/v106.ts';
import { boundarySeats, type InputBoundary } from '../../presentation/input-boundaries.ts';
import { attemptOwnerKey } from '../../../../protocol/app-server/attempt-identity.ts';
import { deferredAttemptIdentities, messageDescriptors } from '../../presentation/message-descriptors.ts';
import { liveContinuations, liveDomains } from '../../../../protocol/app-server/live-continuation.ts';
import { presentationCheckpoint } from '../../presentation/projection.ts';
import { sameToolOccurrence, statusIdentity } from '../../../../protocol/app-server/projection.ts';
import { groupedQuantity } from '../../protocol/quantities.ts';
import { deferredJournalFields } from '../../app-server/journal-fields.ts';
import { sanitizeField } from "../../sanitize.ts";
import { invocationLabel } from "../../presentation/invocation.ts";
/**
 * The semantic transcript grammar.
 *
 * The transcript is not a log of protocol records. Each canonical role and
 * content type has its own presentation, and the assistant's answer is the
 * primary content on the screen rather than one labelled row among many:
 *
 * ```text
 * user            the question on its own background band
 * assistant text  ordinary Markdown, no banner
 * reasoning       dimmed italic, or one `Thinking...` marker when hidden
 * refusal         explicitly a refusal, never an answer
 * tool_call       one correlated tool card on a state-coloured band
 *                 (see ./tool-card.ts)
 * tool result     folded into that card when folding preserves canonical
 *                 order, otherwise that card's continuation at its own
 *                 canonical position — never repeated, never reordered
 * system          dimmed diagnostic with its authority
 * ```
 *
 * Agent Status is not in that table on purpose. It is runtime-owned
 * model-visible context, not a speaker: its canonical `Context(AgentStatus)`
 * message stays out of the rows above, and what appears instead is a
 * one-line *annotation* placed from runtime facts — beneath the inbound turn
 * it was composed for, or standalone after the settled tool batch it
 * followed. It is deliberately weaker than every row it sits beside and it
 * never borrows the user band. See `./agent-status.ts`.
 *
 * A block may name a *background band* — the visual grammar Pi uses, and the
 * one this client now follows. The band is a layout fact, not a text
 * decoration: a block says which band it belongs to and the app shell fills
 * the terminal width with it, because the shell is the only layer that knows
 * how wide the line is. A band never carries meaning of its own that the
 * text does not also state: a denied tool call says `denied`, and the band
 * surface is neutral across all settlements. Only local foreground accents
 * reinforce native lifecycle words and glyphs.
 *
 * Canonical block order is preserved exactly. When a model emits
 * `reasoning, text, tool_call, text`, that is what the reader sees, in that
 * sequence, streaming and committed alike — and when the result of that
 * `tool_call` commits, it appears *after* the trailing text, because that is
 * where the canonical conversation puts it.
 *
 * Two things this file must never do: invent content the provider did not
 * publish (an absent reasoning body stays absent), and let a presentation
 * preference change a semantic fact (hiding reasoning hides *rendering*, it
 * does not turn reasoning into an answer or alter what rustX requested).
 */

import type { DefaultTextStyle } from "@earendil-works/pi-tui";

import type {
  PresentationState,
  StreamingMessage,
  TranscriptCommitted,
  TranscriptEntry,
  TranscriptInteractionRequested,
  TranscriptInteractionSettled,
  TranscriptConfigurationApplied,
} from "../../presentation/state.ts";
import type {
  AgentStatusView,
  AnswerSpecification,
  BoundedNames,
  RuntimeClientOutcome,
  RuntimeError,
  ForegroundToolExecution,
} from "../../protocol/app-server.ts";
import {
  type AgentStatusPlacement,
  agentStatusPlacement,
} from "../../presentation/selectors.ts";
import {
  type ToolCorrelation,
  nativeToolPresentation,
  correlateTools,
  isFoldedToolResult,
  isSplitToolCall,
} from "../../presentation/tools.ts";
import {
  type AgentStatusAnnotationForm,
  renderAgentStatusAnnotation,
} from "./agent-status.ts";
import {
  type PresentationPreferences,
  isToolCallExpanded,
  compactionKey,
} from "../preferences.ts";
import { requesterLines } from "./questionnaire-answers.ts";
import { type BackgroundRole, role, style } from "../theme.ts";
import {
  type ToolCardPart,
  renderToolCard,
} from "./tool-card.ts";

/**
 * One rendered transcript block.
 *
 * `markdown` blocks are laid out by Pi's Markdown renderer; `text` blocks are
 * shown verbatim. Tool output and user input are verbatim on purpose — a
 * shell transcript that gets Markdown-formatted is a shell transcript that
 * lies about its own bytes.
 */
export type TranscriptBlock =
  | {
      kind: 'compaction'; key: string; background: 'compaction';
      head: NonNullable<PresentationState['context']['projection_head']>;
      receipt: PresentationState['context']['latest_compaction'];
      expanded: boolean;
    }
  | {
      kind: "markdown";
      key: string;
      markdown: string;
      diagrams?: "streaming" | "final";
      defaultTextStyle?: DefaultTextStyle;
      /** The background band this block is drawn on, when it has one. */
      background?: BackgroundRole;
    }
  | {
      kind: "text";
      key: string;
      text: string;
      /** The background band this block is drawn on, when it has one. */
      background?: BackgroundRole;
    };

/** Everything the transcript renderer needs beyond the projection itself. */
export interface TranscriptContext {
  preferences: PresentationPreferences;
  correlation: ToolCorrelation;
  /** Composed Agent Statuses grouped by the runtime fact that places them. */
  statuses: AgentStatusPlacement;
  foreground?: ForegroundToolExecution[];
  codeModePages?: ReadonlyMap<string, CodeModeObservation>;
}

/** The whole transcript, including durable messages and historical audits. */
export function renderTranscript(
  state: PresentationState,
  preferences: PresentationPreferences,
  correlation?: ToolCorrelation,
  historicalCompactions: readonly NonNullable<PresentationState['context']['projection_head']>[] = [],
  { codeModePages, boundaries = [] }: Pick<TranscriptContext, 'codeModePages'> & { boundaries?: readonly InputBoundary[] } = {},
): TranscriptBlock[] {
  const context: TranscriptContext = {
    preferences,
    correlation: correlation ?? correlateTools(state),
    statuses: agentStatusPlacement(state),
    foreground:state.attempt?.foreground,
    codeModePages,
  };
  const blocks: TranscriptBlock[] = [];
  const known = new Map(historicalCompactions.map(head => [compactionKey(head), head]));
  const projection = state.context.projection_head;
  if (projection) known.set(compactionKey(projection), projection);
  const durable = state.transcript.filter(entry => 'cursor' in entry);
  const first = durable[0], last = durable.at(-1);
  const seats = boundarySeats(state.transcript, boundaries, state.attempt?.attemptId);
  const adopted = new Set([...seats.values()].flatMap(rows => rows.map(row => row.checkpoint)));
  const markers: Extract<TranscriptBlock, { kind: 'compaction' }>[] = [...known.values()].filter(head => {
    if (adopted.has(head.checkpoint_id) && !preferences.expandedCompactions.has(compactionKey(head))) return false;
    const anchor = BigInt(head.transcript_anchor);
    return last ? anchor <= BigInt(last.cursor) && (anchor >= BigInt(first!.cursor) || state.transcriptNextCursor == null)
      : anchor === 0n && state.transcriptNextCursor == null;
  }).sort((a,b) => {
    const delta = BigInt(a.transcript_anchor) - BigInt(b.transcript_anchor) || BigInt(a.activation_id) - BigInt(b.activation_id);
    return delta < 0n ? -1 : delta > 0n ? 1 : 0;
  }).map(head => ({ kind: 'compaction', background: 'compaction', key: `compaction:${compactionKey(head)}`, head,
    receipt: state.context.latest_compaction, expanded: preferences.expandedCompactions.has(compactionKey(head)) }));
  const addBoundaries = (index: number) => {
    for (const row of seats.get(index) ?? []) blocks.push({ kind: 'text', key: `request-input:${row.id}`, text: role.compactionText(`${row.label} · /context input ${row.id}`) });
  };
  let nextMarker = 0;
  for (const [index, entry] of state.transcript.entries()) {
    while (nextMarker < markers.length && (entry.kind === 'streaming' || 'cursor' in entry && BigInt(entry.cursor) > BigInt(markers[nextMarker]!.head.transcript_anchor))) {
      blocks.push(markers[nextMarker++]!);
    }
    addBoundaries(index);
    blocks.push(...renderEntryBlocks(entry, context));
    if (entry.kind === "committed" && entry.message.role === "assistant") {
      const response = entry.completedResponse;
      const facts: string[] = [];
      if (response?.usage != null) {
        const usage = response.usage;
        if (usage.total_tokens != null) facts.push(`${groupedQuantity(usage.total_tokens)} tok`);
        else if (usage.input_tokens != null || usage.output_tokens != null) facts.push(`↑${usage.input_tokens == null ? '?' : groupedQuantity(usage.input_tokens)} ↓${usage.output_tokens == null ? '?' : groupedQuantity(usage.output_tokens)} tok`);
      }
      if (response?.timing?.total_duration_ms != null) facts.push(`${(response.timing.total_duration_ms / 1000).toFixed(1)}s`);
      if (facts.length) blocks.push({ kind: "text", key: `${entry.key}:response`, text: role.meta(facts.join(" · ")) });
    }
    blocks.push(...renderStatusAnnotations(entry, context));
  }
  blocks.push(...markers.slice(nextMarker));
  addBoundaries(state.transcript.length);
  for(const row of state.deferredTranscriptEntries ?? []) {
    blocks.push({kind:"text",key:`deferred-transcript:${row.offset}`,text:`Transcript record ${row.offset} · content deferred; /content loads bounded source bytes`});
    for(const status of context.statuses.byCursor.get(String(row.offset)) ?? [])blocks.push(statusBlock(status,status.opportunities.fresh_inbound != null ? 'attached' : 'standalone'));
  }
  const descriptorProcesses=new Set(state.transcript.flatMap(entry=>entry.kind==='committed'&&entry.turnProcess?[attemptOwnerKey(entry.turnProcess)]:[]));
  for(const descriptor of messageDescriptors(state)) {
    if (descriptor.kind.startsWith("context/")) continue;
    if(descriptor.identity!=null && state.transcript.some(entry=>entry.kind==="committed" && entry.message.id===descriptor.identity))continue;
    const process=descriptor.turn_process;
    if(process){
      const owner=attemptOwnerKey(process);
      if(!descriptorProcesses.has(owner)){
        descriptorProcesses.add(owner);
        blocks.push({kind:'text',key:`canonical-process:${owner}`,text:`Turn ${process.outcome} · ${process.message_count} messages · ${process.tool_call_count} tools`});
        if(process.outcome==='completed'&&process.final_message_id_deferred&&process.final_message_id_source)blocks.push({kind:'text',key:`canonical-final:${owner}`,text:'Final message identity deferred; /content loads original canonical metadata'});
      }
    }
    blocks.push({kind:"text",key:`canonical:${JSON.stringify(descriptor.locator)}`,text:`${descriptor.peer ? sourceLabel({session: descriptor.peer}) : descriptor.kind === "message" ? descriptor.role : descriptor.kind.replaceAll("_", " ")} · ${descriptor.block_count} blocks · content deferred; /content loads bounded source bytes`});
    if(descriptor.completed_response)blocks.push({kind:'text',key:`canonical-response:${attemptOwnerKey(descriptor.completed_response.origin)}`,text:`Response completed · ${descriptor.completed_response.completed_at}`});
    for(const execution of descriptor.tool_calls){
      if(execution.call_id!=null && execution.tool_id!=null)blocks.push(toolBlock(`canonical-tool:${JSON.stringify(execution.occurrence)}`,execution.call_id,context,'full',execution));
      else blocks.push({kind:'text',key:`canonical-tool:${JSON.stringify(execution.occurrence)}`,text:`Tool metadata deferred · ${execution.state.type}; /content loads bounded source bytes`});
    }
  }
  for(const execution of state.attempt?.foreground??[]) {
    if(execution.committed_result)blocks.push({kind:'text',key:`tool-result-commit:${JSON.stringify(execution.occurrence)}`,text:`Tool result committed · execution ${execution.state.type}`});
    if(execution.committed_result_deferred && execution.result_metadata_ref)blocks.push({kind:"text",key:`tool-result-metadata:${JSON.stringify(execution.occurrence)}`,text:`Tool result metadata deferred · ${execution.result_metadata_ref.readable_end} bytes; /content loads original canonical bytes`});
    if(execution.result_source)blocks.push({kind:"text",key:`tool-result-source:${execution.result_source.sequence}`,text:`Tool result content deferred · ${execution.result_source.encoded_bytes} bytes; /content loads bounded native source bytes`});
    if(execution.call_id!=null && execution.tool_id!=null)continue;
    blocks.push({kind:"text",key:`tool-occurrence:${JSON.stringify(execution.occurrence)}`,text:`Tool metadata deferred · ${execution.state.type}; /content loads bounded source bytes`});
  }
  for (const row of liveContinuations(state.attempt ? presentationCheckpoint(state)?.collections ?? [] : [])) {
    const calls = row.domain === liveDomains.calls;
    blocks.push({ kind: 'text', key: row.domain, text: role.meta(
      `${row.loaded} of ${row.total} ${calls ? 'foreground calls' : 'live blocks'} · /live ${calls ? 'calls' : 'blocks'} ${row.next_offset}`,
    ) });
  }
  for (const field of deferredJournalFields(state.attempt)) {
    if(field.label === 'Tool result')continue;
    blocks.push({kind:'text',key:`attempt-diagnostic:${field.reference.sequence}:${field.label}`,text:`${field.label} content deferred · ${field.reference.encoded_bytes} bytes; /content loads exact native bytes`});
  }
  for(const field of deferredAttemptIdentities(state))blocks.push({kind:'text',key:`attempt-identity:${field.owner}`,text:'Turn owner identity deferred; /content loads original selected bytes'});
  const attemptOutcome = renderAttemptOutcome(state);
  if (attemptOutcome !== undefined) {
    blocks.push(attemptOutcome);
  }
  return blocks;
}

/**
 * Renders a terminal non-success attempt outcome beside the interrupted
 * conversation. The outcome is already authoritative in the projection;
 * missing assistant text, EOF, detach, or restart never becomes a failure
 * here.
 */
export function renderAttemptOutcome(
  state: PresentationState,
): TranscriptBlock | undefined {
  const phase = state.attempt?.phase;
  if (phase?.type !== "settled" || phase.outcome.type === "completed") {
    return undefined;
  }

  const { heading, detail, colour } = describeOutcome(phase.outcome);
  const lines = [colour(`▌ ${heading}`)];
  if (detail !== undefined && detail.length > 0) {
    lines.push(...bar(bound(detail), colour));
  }
  return {
    kind: "text",
    key: `attempt:${attemptOwnerKey({conversation_id:state.conversationId,attempt_id:state.attempt!.attemptId,attempt_id_source:state.attempt!.attemptSource})}:outcome`,
    text: lines.join("\n"),
  };
}

function describeOutcome(
  outcome: Exclude<RuntimeClientOutcome, { type: "completed" }>,
): {
  heading: string;
  detail?: string;
  colour: (text: string) => string;
} {
  switch (outcome.type) {
    case "cancelled":
      return {
        heading: `cancelled · ${outcome.reason}`,
        colour: role.warning,
      };
    case "timed_out":
      return { heading: "timed out", colour: role.warning };
    case "limit_exceeded":
      return {
        heading: `limit exceeded · ${outcome.limit}`,
        colour: role.warning,
      };
    case "failed":
      if (outcome.error.type === "model") {
        return {
          heading: `request failed · ${outcome.error.kind}`,
          detail: outcome.error.message,
          colour: role.error,
        };
      }
      return {
        heading: `runtime failed · ${outcome.error.error.type}`,
        detail: runtimeErrorDetail(outcome.error.error),
        colour: role.error,
      };
    default:
      return { heading: "request settled", colour: role.meta };
  }
}

function runtimeErrorDetail(error: RuntimeError): string {
  if (error.type === "missing_workflow_output") return "The agent finished without submitting workflow_output after one correction.";
  if ("message" in error) return error.message;
  if ("reason" in error) return error.reason;
  return `${error.batches} consecutive tool batches could not run`;
}

const OUTCOME_DETAIL_LIMIT = 512;

function bound(text: string): string {
  if (text.length <= OUTCOME_DETAIL_LIMIT) {
    return text;
  }
  return `${text.slice(0, OUTCOME_DETAIL_LIMIT - 1)}…`;
}

/** The independently styled blocks of one transcript entry. */
export function renderEntryBlocks(
  entry: TranscriptEntry,
  context: TranscriptContext,
): TranscriptBlock[] {
  switch (entry.kind) {
    case "workflow_delivery": {
      const { invocation, head, sequence, after_nodes } = entry.item;
      const retry = invocation.caller === "workflow" && invocation.retry ? ` · retry ${invocation.retry}` : "";
      const lines = [
        `◇ ${sanitizeField(invocationLabel(invocation))}${retry} · delivery ${sequence} · after ${after_nodes} node${after_nodes === 1 ? "" : "s"}`,
        `  Delivered ${head.total} file${head.total === "1" ? "" : "s"} · /files to open or save`,
      ];
      for (const { index, file } of head.items) {
        const detail = file == null ? "Metadata deferred · /files to read"
          : `${sanitizeField(file.name)}  ${role.meta(sanitizeField(`${file.mime_type} · ${file.path}`))}`;
        lines.push(`  ${index + 1}. ${detail}`);
        if (file?.description) lines.push(`     ${sanitizeField(file.description)}`);
      }
      return [{ kind: "text", key: entry.key, text: lines.join("\n") }];
    }
    case "attempt_terminal":
      return [{ kind: "markdown", key: entry.key, markdown: entry.turn.outcome === "incomplete_at_cut" ? "Incomplete" : entry.turn.outcome === "cancelled" ? "Stopped" : "Failed" }];
    case "streaming":
      return renderStreaming(entry, context);
    case "committed":
      return renderCommitted(entry, context);
    case "interaction_requested":
      return renderInteractionRequested(entry);
    case "interaction_settled":
      return renderInteractionSettled(entry);
    case "configuration_applied":
      return renderConfigurationApplied(entry);
  }
}

function renderStatusAnnotations(
  entry: TranscriptEntry,
  context: TranscriptContext,
): TranscriptBlock[] {
  if (entry.kind === "streaming") {
    return [];
  }
  const attached =
    entry.kind === "committed"
      ? context.statuses.byMessageId.get(entry.messageId) ?? []
      : [];
  const standalone = context.statuses.byCursor.get(entry.cursor) ?? [];
  const blocks: TranscriptBlock[] = [];
  for (const status of attached) {
    blocks.push(statusBlock(status, "attached"));
  }
  for (const status of standalone) {
    blocks.push(statusBlock(status, status.opportunities.fresh_inbound != null ? "attached" : "standalone"));
  }
  return blocks;
}

function statusBlock(
  status: AgentStatusView,
  form: AgentStatusAnnotationForm,
): TranscriptBlock {
  return {
    kind: "text",
    key: `agent-status:${statusIdentity(status)}`,
    text: renderAgentStatusAnnotation(status, form),
  };
}

function renderInteractionRequested(
  entry: TranscriptInteractionRequested,
): TranscriptBlock[] {
  const lines = [role.meta("▌ historical interaction · requested · not actionable")];
  if (entry.subject.type === "approval") {
    lines.push(
      role.warning(`approval · ${entry.subject.tool_name} · ${invocationLabel(entry.subject.invocation_id)}`),
      ...bar(entry.subject.reason, style.dim),
      ...bar(`arguments digest: ${entry.subject.arguments_digest}`, style.dim),
    );
  } else if (entry.subject.type === "review") {
    lines.push(role.warning(`Human Input · ${entry.subject.review.instance.node}`));
    for (const question of entry.subject.review.questionnaire.questions) {
      lines.push(...bar(question.question, style.dim));
    }
  } else {
    lines.push(role.warning("questionnaire"));
    for (const line of requesterLines(entry.subject.requester)) {
      lines.push(...bar(line, style.dim));
    }
    for (const question of entry.subject.questionnaire.questions) {
      lines.push(...bar(`${question.header}: ${question.question}`, style.dim));
      lines.push(...bar(`answer: ${answerShape(question.answer)}`, style.dim));
    }
  }
  return [{ kind: "text", key: entry.key, text: lines.join("\n") }];
}

function renderInteractionSettled(
  entry: TranscriptInteractionSettled,
): TranscriptBlock[] {
  const lines = [
    role.meta(
      `▌ historical interaction · settled · ${settlementLabel(entry.settlement)}`,
    ),
  ];
  if (entry.settlement.type === "denied" || entry.settlement.type === "cancelled") {
    lines.push(...bar(entry.settlement.reason, style.dim));
  } else if (entry.settlement.type === "questionnaire_submitted" || entry.settlement.type === "reviewed") {
    const submission = entry.settlement.type === "reviewed" ? entry.settlement.response.submission : entry.settlement.submission;
    lines.push(
      ...bar(
        submission.answers
          .map((answer) => `${answer.question_index}: ${answer.answer.type}`)
          .join(", "),
        style.dim,
      ),
    );
  }
  return [{ kind: "text", key: entry.key, text: lines.join("\n") }];
}

function renderConfigurationApplied(entry: TranscriptConfigurationApplied): TranscriptBlock[] {
  const { change } = entry;
  const names = (list: BoundedNames) => list.total > list.names.length
    ? `${list.names.join(", ")} +${list.total - list.names.length} more` : list.names.join(", ");
  const lines = [role.meta(`• Configuration applied · ${change.domains.map(domain => domain.replaceAll("_", " ")).join(", ")}`)];
  for (const [label, changes] of [["Tools", change.tools], ["Skills", change.skills]] as const) {
    for (const kind of ["added", "removed", "changed"] as const) {
      if (changes[kind].total > 0) lines.push(style.dim(`  ${label} ${kind}: ${names(changes[kind])}`));
    }
  }
  return [{ kind: "text", key: entry.key, text: lines.join("\n") }];
}

function settlementLabel(
  settlement: TranscriptInteractionSettled["settlement"],
): string {
  switch (settlement.type) {
    case "reviewed": return "answered";
    case "deadline_expired":
      return "deadline expired";
    case "approved":
      return "approved";
    case "denied":
      return "denied";
    case "questionnaire_submitted":
      return "questionnaire submitted";
    case "questionnaire_declined":
      return "questionnaire declined";
    case "cancelled":
      return "cancelled";
  }
}

function renderCommitted(
  entry: TranscriptCommitted,
  context: TranscriptContext,
): TranscriptBlock[] {
  const message = entry.message;
  switch (message.role) {
    case "user": {
      // Provenance is metadata, never a different role: a runtime-originated
      // inbound message is labelled, not disguised as a human turn.
      const labels: string[] = [];
      if (message.source !== "human") {
        labels.push(sourceLabel(message.source));
      }
      const body = message.content
        .filter(block => block.type !== "runtime_archive")
        .map((block) => {
          if (block.type === "text") return block.text;
          if (block.type === "uploaded_file") return `Uploaded file: ${block.name}`;
          return `(${block.type})`;
        })
        .join("\n");
      const blocks: TranscriptBlock[] = [];
      if (labels.length > 0) {
        blocks.push({
          kind: "text",
          key: `${entry.key}:provenance`,
          text: role.meta(labels.join(" · ")),
        });
      }
      blocks.push({
        kind: "markdown",
        key: entry.key,
        markdown: body,
        diagrams: "final",
        defaultTextStyle: { color: role.user },
        background: "user",
      });
      for (const [index, block] of message.content.entries()) {
        if (block.type === "runtime_archive") blocks.push({
          kind: "text",
          key: `${entry.key}:archive:${index}`,
          text: role.meta(`Runtime archive instructions\n${block.text}`),
        });
      }
      return blocks;
    }

    case "assistant": {
      const blocks: TranscriptBlock[] = [];
      let reasoningRun: string[] = [];
      let runIndex = 0;

      const flushReasoning = () => {
        if (reasoningRun.length === 0) {
          return;
        }
        blocks.push(
          reasoningBlock(
            `${entry.key}:reasoning:${runIndex}`,
            reasoningRun,
            context,
          ),
        );
        reasoningRun = [];
        runIndex += 1;
      };

      message.content.forEach((block, index) => {
        const key = `${entry.key}:${index}`;
        if (block.type === "reasoning") {
          reasoningRun.push(
            block.text ?? role.meta("(the provider exposed no reasoning text)"),
          );
          return;
        }
        flushReasoning();
        switch (block.type) {
          case "text":
            blocks.push({ kind: "markdown", key, markdown: block.text, diagrams: "final" });
            break;
          case "refusal":
            blocks.push(refusalBlock(key, block.text));
            break;
          case "tool_call":
            const occurrence={locator:{type:'by_message_id' as const,message_id:message.id},block_index:index};
            const native=entry.toolCalls?.find(tool=>tool.block_index===index && (sameToolOccurrence(tool,{occurrence}) || tool.message_id===message.id));
            blocks.push(toolBlock(key, block.id, context, anchorPart(context, block.id),native, message.id, index));
            break;
          case "image":
            blocks.push({ kind: "text", key, text: role.meta("(image)") });
            break;
          default:
            break;
        }
      });
      flushReasoning();
      if (message.aborted) blocks.push({ kind: "text", key: `${entry.key}:stopped`, text: role.meta("Stopped") });
      return blocks;
    }

    case "tool": {
      const callId = message.tool_call_id;
      if (isFoldedToolResult(context.correlation, callId)) {
        return [];
      }
      const part: ToolCardPart = context.correlation.anchoredCalls.has(callId)
        ? "continuation"
        : "full";
      return [toolBlock(entry.key, callId, context, part)];
    }

    default:
      return [];
  }
}

function renderStreaming(
  entry: StreamingMessage,
  context: TranscriptContext,
): TranscriptBlock[] {
  const blocks: TranscriptBlock[] = [];
  let reasoningRun: string[] = [];
  let runIndex = 0;

  const flushReasoning = () => {
    if (reasoningRun.length === 0) {
      return;
    }
    blocks.push(
      reasoningBlock(`${entry.key}:reasoning:${runIndex}`, reasoningRun, context),
    );
    reasoningRun = [];
    runIndex += 1;
  };

  for (const block of entry.blocks) {
    const key = `${entry.key}:${block.blockIndex}`;
    if (block.kind === "reasoning") {
      reasoningRun.push(block.text);
      continue;
    }
    flushReasoning();
    switch (block.kind) {
      case "text":
        blocks.push({ kind: "markdown", key, markdown: block.text, diagrams: "streaming" });
        break;
      case "refusal":
        blocks.push(refusalBlock(key, block.text));
        break;
      case "tool_call":
        blocks.push(
          block.callId==null || block.toolId==null ? {kind:"text",key,text:"Tool call metadata deferred · /content loads bounded source bytes"} : toolBlock(key, block.callId, context, anchorPart(context, block.callId),context.foreground?.find(slot=>slot.block_index===block.blockIndex && slot.message_id===entry.messageId), entry.messageId, block.blockIndex),
        );
        break;
      default:
        break;
    }
  }
  flushReasoning();
  return blocks;
}

/**
 * Reasoning, shown or summarized.
 *
 * Hidden reasoning collapses to one marker for the whole run — never to
 * nothing (that would hide that the model reasoned at all) and never to
 * assistant text (that would promote it to an answer).
 */
function reasoningBlock(
  key: string,
  texts: string[],
  context: TranscriptContext,
): TranscriptBlock {
  if (!context.preferences.reasoningVisible) {
    return {
      kind: "text",
      key,
      text: style.italic(role.reasoning("Thinking...")),
    };
  }
  return {
    kind: "markdown",
    key,
    markdown: texts.join("\n\n"),
    // Applied as Markdown's default text style so the renderer reapplies it
    // after nested spans reset their own ANSI styling.
    defaultTextStyle: { color: role.reasoning, italic: true },
  };
}

function refusalBlock(key: string, text: string): TranscriptBlock {
  return {
    kind: "text",
    key,
    text: [role.warning("⊘ refusal"), ...bar(text, role.warning)].join("\n"),
  };
}

function anchorPart(context: TranscriptContext, callId: string): ToolCardPart {
  return isSplitToolCall(context.correlation, callId) ? "call" : "full";
}

function toolBlock(
  key: string,
  callId: string,
  context: TranscriptContext,
  part: ToolCardPart = "full",
  native?: ForegroundToolExecution,
  messageId = native?.message_id,
  blockIndex = native?.block_index,
): TranscriptBlock {
  const tool = native ? nativeToolPresentation(native) : context.correlation.byCallId.get(callId);
  if (tool === undefined) {
    return { kind: "text", key, text: role.meta(`◇ tool call ${callId}`) };
  }
  const loaded = tool.occurrence && context.codeModePages?.get(codeModeDomain(tool.occurrence));
  return {
    kind: "text",
    key,
    text: renderToolCard(
      {
        ...tool,
        codeMode: loaded ?? tool.codeMode,
        scriptWorkflows: messageId != null && blockIndex != null
          ? context.correlation.scriptRuns(messageId, blockIndex)
          : undefined,
      },
      {
        // One expansion state for the whole entity: expanding a split call
        // expands both of its parts, because they are one card.
        expanded: isToolCallExpanded(context.preferences, callId),
        budget: context.preferences.previewBudget,
      },
      part,
    ),
    background: "tool",
  };
}

function bar(body: string, colour: (text: string) => string): string[] {
  const lines = body.split("\n");
  return lines.map((line) => `${colour("▌")} ${line}`);
}

function sourceLabel(source: UserSource): string {
  if (typeof source === "object" && "session" in source) {
    return `Session · ${sanitizeField(source.session.name)} · ${sanitizeField(source.session.session_id)} · accepted`;
  }
  if (typeof source === "object" && source !== null && "agent" in source) {
    return `agent ${source.agent.agent_id}`;
  }
  return String(source);
}

function answerShape(answer: AnswerSpecification): string {
  switch (answer.type) {
    case "text":
      return "text";
    case "number":
      return "number";
    case "integer":
      return "integer";
    case "boolean":
      return "boolean";
    case "single_choice":
      return `one of: ${answer.options.map((option) => option.label).join(", ")}${
        answer.allow_custom ? " (or a custom answer)" : ""
      }`;
    default:
      return `${answer.min_selected}–${answer.max_selected} of: ${
        answer.options.map((option) => option.label).join(", ")
      }${answer.allow_custom ? " (or a custom answer)" : ""}`;
  }
}
