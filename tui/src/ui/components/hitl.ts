import { hasInteractionBody, type DisplayInteraction } from '../../presentation/interaction-display.ts';
import { invocationLabel } from "../../presentation/invocation.ts";

import {
  Key,
  matchesKey,
  truncateToWidth,
} from "@earendil-works/pi-tui";

import type {
  ApprovalDecision,
  ReviewResponse,
  InteractionRef,
  QuestionnaireResponse,
  RoutedInteraction,
} from "../../protocol/app-server.ts";
import {
  interactionRefLabel,
  moveInteractionFocus,
  sameInteractionRef,
} from "../../presentation/interaction-focus.ts";
import {
  interactionSourceName,
  originLabel,
} from "../../presentation/selectors.ts";
import {
  HEADER_BUDGET,
  isInteractionExpanded,
  type PresentationPreferences,
} from "../preferences.ts";
import { hardWrapLossless } from "../text-wrap.ts";
import { role, style } from "../theme.ts";
import { windowAroundSelected, type PopupContent } from "./popup-frame.ts";
import { QuestionnaireOverlay, type QuestionnaireDraft } from "./questionnaire.ts";
import { requesterName } from "./questionnaire-answers.ts";
import {
  clipText,
  approvalContext,
  formatJson,
  preview,
  toLines,
  type ToolRenderContext,
} from "./tool-renderers.ts";

const QUEUE_BUDGET = 4;

const DENY_REASON = "denied by the user";

const APPROVAL_FOOTER =
  "↑↓ choose · Enter confirm (Deny preselected) · Ctrl+E expand · PgUp/PgDn scroll detail · Ctrl+↑↓ other pending · Esc dismiss · Ctrl+C cancel attempt";

export interface HumanInteractionOverlayOptions {
  onReview: (interaction: InteractionRef, response: ReviewResponse) => void;
  /** The one typed response path for approvals: allow once, or deny. */
  onDecision: (interaction: InteractionRef, decision: ApprovalDecision) => void;
  /** The existing typed questionnaire submission, for the exact ref. */
  onQuestionnaireSubmit: (
    interaction: InteractionRef,
    response: QuestionnaireResponse,
  ) => void;
  /** The existing typed questionnaire decline, for the exact ref. */
  onQuestionnaireDecline: (interaction: InteractionRef) => void;
  /**
   * Presentation-only dismissal of the surface (approval Esc). Settles
   * nothing; the interaction remains pending and visible in the activity
   * section, and Ctrl+G reopens the surface.
   */
  onDismiss: (interaction: InteractionRef) => void;
  /** Cancellation intent for the owning attempt (Ctrl+C), never an answer. */
  onInterrupt: () => void;
  /** Presentation-only focus move to another pending interaction. */
  onNavigate: (interaction: InteractionRef) => void;
  /** Presentation-only disclosure toggle for one interaction's detail. */
  onToggleExpand: (interaction: InteractionRef) => void;
  onChange?: () => void;
  onPage?: (direction: -1 | 1) => void;
  pageLabel?: () => string | undefined;
  onLoadBody?: (interaction: InteractionRef) => void;
  onArguments?: (interaction: InteractionRef, next: boolean, field?: ApprovalField) => void;
  argumentRange?: (interaction: InteractionRef) => {label:string;text:string} | undefined;
}

export type ApprovalField = 'arguments' | 'reason' | 'tool_name' | 'cwd';

export class PendingAnswers {
  readonly approvals = new WeakSet<InteractionRef>();
  readonly drafts = new WeakMap<InteractionRef, QuestionnaireDraft>();
}

export class HumanInteractionOverlay implements PopupContent {
  readonly #options: HumanInteractionOverlayOptions;
  #interactions: DisplayInteraction[] = [];
  #focused: InteractionRef | undefined;
  #preferences: PresentationPreferences | undefined;
  #approvalChoice: 0 | 1 = 0;
  readonly #answers: PendingAnswers;
  readonly #detailScroll = new WeakMap<InteractionRef, number>();
  #detailViewport: { key: InteractionRef; room: number; total: number } | undefined;
  readonly #questionnaires = new WeakMap<RoutedInteraction["request"], QuestionnaireOverlay>();
  #bodyHeight = 24;

  constructor(options: HumanInteractionOverlayOptions, answers = new PendingAnswers()) {
    this.#answers = answers;
    this.#options = options;
  }

  update(
    interactions: DisplayInteraction[],
    focused: InteractionRef,
    preferences: PresentationPreferences,
  ): void {
    const current = interactions.find(entry => sameInteractionRef(entry.interaction, focused))?.interaction;
    if (this.#focused !== current) {
      this.#approvalChoice = 0;
    }
    this.#interactions = interactions;
    this.#focused = current;
    this.#preferences = preferences;
  }

  /** The interaction the surface currently shows, from the live projection. */
  get focusedInteraction(): DisplayInteraction | undefined {
    const focused = this.#focused;
    if (focused === undefined) {
      return undefined;
    }
    return this.#interactions.find((entry) =>
      sameInteractionRef(entry.interaction, focused),
    );
  }

  escape(): void {
    const focused = this.focusedInteraction;
    if (focused === undefined) {
      return;
    }
    if (!hasInteractionBody(focused) || focused.request.kind.type === "approval") {
      if (!this.#answers.approvals.has(focused.interaction)) {
        this.#options.onDismiss(focused.interaction);
      }
      return;
    }
    this.#questionnairePanel(focused)?.decline();
  }

  submissionFailed(interaction: InteractionRef): void {
    this.#answers.drafts.get(interaction)?.submissionFailed();
    this.#answers.approvals.delete(interaction);
    this.#changed();
  }

  popupTitle(): string {
    return `Human input · ${this.#interactions.length} pending`;
  }

  invalidate(): void {
  }

  popupFooter(): string[] {
    const focused = this.focusedInteraction;
    if (focused === undefined) {
      return [];
    }
    if (!hasInteractionBody(focused) && focused.kind === "approval" && focused.approval) return ["↑↓ choose · Enter confirm (Deny preselected) · a arguments · r reason · t name · w directory · n next bytes · PgUp/PgDn inspect · b full body · Esc dismiss", ...(this.#options.pageLabel?.() ? [this.#options.pageLabel()!] : [])];
    if (!hasInteractionBody(focused)) return ["Enter load selected body · a arguments · n next bytes · ↑↓ scroll · Ctrl+↑↓ pending · Esc dismiss", ...(this.#options.pageLabel?.() ? [this.#options.pageLabel()!] : [])];
    if (focused.request.kind.type === "approval") {
      return [APPROVAL_FOOTER, ...(this.#options.pageLabel?.() ? [this.#options.pageLabel()!] : [])];
    }
    const panel = this.#questionnairePanel(focused);
    return [...(panel?.popupFooter() ?? []), "Ctrl+↑↓ other pending", ...(this.#options.pageLabel?.() ? [this.#options.pageLabel()!] : [])];
  }

  setBodyHeight(height: number): void {
    this.#bodyHeight = Math.max(1, Math.floor(height));
  }

  handleInput(data: string): void {
    if (matchesKey(data, Key.ctrl("pageUp"))) { this.#options.onPage?.(-1); return; }
    if (matchesKey(data, Key.ctrl("pageDown"))) { this.#options.onPage?.(1); return; }
    const focused = this.focusedInteraction;
    if (focused === undefined) {
      return;
    }
    if (matchesKey(data, Key.ctrl("c"))) {
      this.#options.onInterrupt();
      return;
    }
    if (matchesKey(data, Key.ctrl("up"))) {
      this.#navigate(-1);
      return;
    }
    if (matchesKey(data, Key.ctrl("down"))) {
      this.#navigate(1);
      return;
    }
    if (!hasInteractionBody(focused)) {
      const approval = focused.kind === 'approval' && focused.approval;
      if (matchesKey(data, Key.enter) && !approval || data === 'b') this.#options.onLoadBody?.(focused.interaction);
      if (approval) {
        const fields = { a: 'arguments', r: 'reason', t: 'tool_name', w: 'cwd' } as const;
        if (data === 'n' || Object.hasOwn(fields, data)) {
          this.#detailScroll.delete(focused.interaction);
          this.#options.onArguments?.(focused.interaction, data === 'n', fields[data as keyof typeof fields]);
        } else this.#approvalInput(focused.interaction, data);
      } else if (matchesKey(data, Key.escape)) this.#options.onDismiss(focused.interaction);
      else if (matchesKey(data, Key.down)) this.#scrollDetail(focused.interaction, 1);
      else if (matchesKey(data, Key.up)) this.#scrollDetail(focused.interaction, -1);
      return;
    }
    const kind = focused.request.kind;
    if (kind.type === "approval") {
      this.#approvalInput(focused.interaction, data);
      return;
    }
    this.#questionnairePanel(focused)?.handleInput(data);
  }

  render(width: number): string[] {
    const safeWidth = Math.max(1, Math.floor(width));
    const focused = this.focusedInteraction;
    if (focused === undefined || this.#focused === undefined) {
      return [fitLine(role.meta("no pending interaction"), safeWidth)];
    }

    const focusedIndex = this.#interactions.findIndex((entry) =>
      sameInteractionRef(entry.interaction, this.#focused!),
    );
    const queueBudget = Math.min(QUEUE_BUDGET, this.#interactions.length);
    const window = windowAroundSelected(
      this.#interactions.length,
      Math.max(0, focusedIndex),
      queueBudget,
      () => 1,
    );
    const queue: string[] = [];
    for (let index = window.start; index < window.end; index += 1) {
      queue.push(fitLine(this.#queueRow(this.#interactions[index]!, index === focusedIndex), safeWidth));
    }

    const detailHeight = Math.max(1, this.#bodyHeight - queue.length - 1);
    this.#detailViewport = undefined;
    const detail =
      !hasInteractionBody(focused) ? this.#deferredBody(focused, safeWidth, detailHeight) : focused.request.kind.type === "approval"
        ? this.#renderApproval(focused, safeWidth, detailHeight)
        : this.#renderQuestionnaire(focused, safeWidth, detailHeight);

    return [...queue, "", ...detail]
      .slice(0, this.#bodyHeight)
      .map((line) => fitLine(line, safeWidth));
  }

  #deferredBody(focused: DisplayInteraction, width: number, height: number): string[] {
    if(hasInteractionBody(focused)) return [];
    const range=this.#options.argumentRange?.(focused.interaction);
    const approval=focused.kind==='approval'?focused.approval:undefined;
    const rows=range ? [range.label,...hardWrapLossless(range.text,width)] : approval ? [...hardWrapLossless(approval.reason,width),
      ...approvalContext(approval, focused.interaction.conversation_id).flatMap(line => hardWrapLossless(line, width)),
      'Arguments deferred · a input · r reason · t tool · w directory · n next range.',...(approval.deferred_fields.length?['Deferred fields: '+approval.deferred_fields.map(path=>path.join('.')).join(', ')]:[])] : [`Pending ${focused.kind} body is deferred. Enter loads this selected request.`];
    if (focused.workflow_node_deferred) rows.push("Workflow review metadata deferred · /observation reads its original source fields.");
    const foot=approval ? this.#answers.approvals.has(focused.interaction) ? ['Submitting response…'] : [`${this.#approvalChoice===0?'›':' '} Deny`,`${this.#approvalChoice===1?'›':' '} Allow once`] : [];
    const head=approval ? [`Approval from ${interactionSourceName(focused.source)} · ${approval.tool_name||'Tool name deferred'} · ${approval.approval_mode} · ${approval.mode} · b full input`] : [];
    const room=Math.max(1,height-foot.length-head.length);
    const offset = Math.min(this.#detailScroll.get(focused.interaction) ?? 0, Math.max(0, rows.length - room));
    this.#detailScroll.set(focused.interaction, offset);
    this.#detailViewport = { key: focused.interaction, room, total: rows.length };
    return [...head, ...rows.slice(offset, offset + room), ...foot];
  }

  /** One queue row: focus marker, source, kind, and a bounded summary. */
  #queueRow(routed: DisplayInteraction, focused: boolean): string {
    const source = clipText(
      interactionSourceName(routed.source),
      HEADER_BUDGET.maxChars,
    );
    if (!hasInteractionBody(routed)) return `${focused ? "›" : " "} [${source}] Pending ${routed.kind} · deferred`;
    const kind = routed.request.kind;
    const summary =
      kind.type === "approval"
        ? `Approval · ${kind.tool_name}`
        : kind.type === "review" ? `Review · ${kind.review.instance.node}`
        : `Question · ${requesterName(kind.requester)} · ${kind.questionnaire.questions[0]?.header ?? "questionnaire"}`;
    const marker = focused ? role.accent("›") : " ";
    return `${marker} ${role.accent(`[${source}]`)} ${clipText(summary, HEADER_BUDGET.maxChars)}`;
  }

  #approvalInput(interaction: InteractionRef, data: string): void {
    if (this.#answers.approvals.has(interaction)) {
      return;
    }
    if (matchesKey(data, Key.escape)) {
      this.#options.onDismiss(interaction);
      return;
    }
    if (
      matchesKey(data, Key.up) ||
      matchesKey(data, Key.down) ||
      matchesKey(data, Key.left) ||
      matchesKey(data, Key.right)
    ) {
      this.#approvalChoice = this.#approvalChoice === 0 ? 1 : 0;
      this.#changed();
      return;
    }
    if (matchesKey(data, Key.pageUp) || matchesKey(data, Key.pageDown)) {
      this.#scrollDetail(interaction, matchesKey(data, Key.pageUp) ? -1 : 1);
      return;
    }
    if (matchesKey(data, Key.ctrl("e"))) {
      this.#options.onToggleExpand(interaction);
      return;
    }
    if (matchesKey(data, Key.enter)) {
      const decision: ApprovalDecision =
        this.#approvalChoice === 1
          ? { type: "allow" }
          : { type: "deny", reason: DENY_REASON };
      this.#answers.approvals.add(interaction);
      this.#options.onDecision(interaction, decision);
      this.#changed();
    }
  }

  #scrollDetail(key: InteractionRef, direction: -1 | 1): void {
    const viewport = this.#detailViewport;
    if (
      viewport === undefined ||
      viewport.key !== key ||
      viewport.total <= viewport.room
    ) {
      return;
    }
    const step = Math.max(1, viewport.room);
    const maxOffset = viewport.total - viewport.room;
    const current = this.#detailScroll.get(key) ?? 0;
    const next = Math.min(maxOffset, Math.max(0, current + direction * step));
    if (next !== current) {
      this.#detailScroll.set(key, next);
      this.#changed();
    }
  }

  #navigate(delta: -1 | 1): void {
    if (this.#focused === undefined) {
      return;
    }
    const next = moveInteractionFocus(this.#interactions, this.#focused, delta);
    if (next !== undefined && !sameInteractionRef(next, this.#focused)) {
      this.#options.onNavigate(next);
    }
  }

  /**
   * The focused approval: the runtime's prepared invocation, shown for the
   * decision. The choices stay pinned below the detail region so even an
   * expanded detail can never push Deny/Allow off the surface.
   *
   * Collapsed, the detail is bounded by the shared preview budget. Expanded,
   * the *complete* runtime-prepared reason and arguments are reachable: each
   * authoritative line is wrapped to the viewport width into visual rows, and
   * the detail region is a window over that complete row sequence, moved with
   * PgUp/PgDn — presentation-only navigation that answers nothing and drops
   * no character.
   */
  #renderApproval(
    routed: RoutedInteraction,
    width: number,
    height: number,
  ): string[] {
    const kind = routed.request.kind;
    if (kind.type !== "approval") {
      return [];
    }
    const preferences = this.#preferences;
    const key = routed.interaction;
    const expanded =
      preferences !== undefined &&
      isInteractionExpanded(preferences, routed.interaction);
    const context: ToolRenderContext = {
      expanded,
      budget: preferences?.previewBudget ?? { maxLines: 8, maxChars: 1_000 },
    };
    const headBase = [
      role.meta(
        routed.source.type === "primary"
          ? `Approval from ${interactionSourceName(routed.source)}`
          : `Approval from ${interactionSourceName(routed.source)} · subagent ${clipText(routed.source.child_conversation_id, HEADER_BUDGET.maxChars)}`,
      ),
      `${role.toolTitle(style.bold(clipText(kind.tool_name, HEADER_BUDGET.maxChars)))} ${role.meta(interactionRefLabel(routed.interaction))}`,
      role.meta(
        `${kind.approval_mode} · ${kind.mode} · ${originLabel(kind.origin)} · ${clipText(invocationLabel(kind.invocation_id), HEADER_BUDGET.maxChars)}`,
      ),
    ];
    const foot = this.#answers.approvals.has(key)
      ? ["", role.pending("Submitting response…")]
      : [
          "",
          `${this.#approvalChoice === 0 ? role.accent("›") : " "} ${role.strong("Deny")}`,
          `${this.#approvalChoice === 1 ? role.accent("›") : " "} ${role.strong("Allow once")}`,
        ];
    const facts = [...toLines(kind.reason), ...approvalContext(kind, routed.interaction.conversation_id)];
    const middle = [
      ...preview(facts, context, "reason line"),
      ...preview(formatJson(kind.arguments), context, "argument line").map(
        (line) => role.meta(line),
      ),
    ];
    if (!expanded) {
      this.#detailViewport = undefined;
      const room = Math.max(0, height - headBase.length - foot.length);
      const visible = middle.slice(0, room);
      if (middle.length > room && room > 0) {
        visible[room - 1] = role.meta("…");
      }
      return [...headBase, ...visible, ...foot];
    }
    const detailRows = [
      ...facts.flatMap((line) => hardWrapLossless(line, width)),
      ...formatJson(kind.arguments)
        .flatMap((line) => hardWrapLossless(line, width))
        .map((line) => role.meta(line)),
    ];
    const room = Math.max(0, height - headBase.length - 1 - foot.length);
    const maxOffset = Math.max(0, detailRows.length - room);
    const offset = Math.min(Math.max(0, this.#detailScroll.get(key) ?? 0), maxOffset);
    this.#detailScroll.set(key, offset);
    this.#detailViewport = { key, room, total: detailRows.length };
    const visible = detailRows.slice(offset, offset + room);
    const end = Math.min(detailRows.length, offset + visible.length);
    const position = detailRows.length <= room
      ? role.meta(`detail: complete, ${detailRows.length} rows`)
      : role.meta(
          `detail rows ${detailRows.length === 0 ? 0 : offset + 1}–${end} of ${detailRows.length} · PgUp/PgDn scroll`,
        );
    return [...headBase, position, ...visible, ...foot];
  }

  #renderQuestionnaire(
    routed: RoutedInteraction,
    width: number,
    height: number,
  ): string[] {
    const panel = this.#questionnairePanel(routed);
    if (panel === undefined) {
      return [];
    }
    panel.setBodyHeight(height);
    return panel.render(width);
  }

  /**
   * Returns the panel that owns one pending questionnaire, creating it on
   * first focus. Panel callbacks close over the exact routed identity, so a
   * response always names the interaction it was collected for.
   */
  #questionnairePanel(routed: RoutedInteraction): QuestionnaireOverlay | undefined {
    const kind = routed.request.kind;
    if (kind.type === "approval") {
      return undefined;
    }
    const existing = this.#questionnaires.get(routed.request);
    if (existing !== undefined) {
      return existing;
    }
    const ref = routed.interaction;
    const asked = kind.type === "review"
      ? { questionnaire: kind.review.questionnaire, title: `Human Input · ${kind.review.instance.node}`,
        onSubmit: (response: QuestionnaireResponse) => response.type === "submitted"
          ? this.#options.onReview(ref, { instance: kind.review.instance, subject_digest: kind.subject_digest, submission: response.value })
          : this.#options.onDismiss(ref),
        onDecline: () => this.#options.onDismiss(ref) }
      : { questionnaire: kind.questionnaire, requester: kind.requester,
        onSubmit: (response: QuestionnaireResponse) => this.#options.onQuestionnaireSubmit(ref, response),
        onDecline: () => this.#options.onQuestionnaireDecline(ref) };
    const panel = new QuestionnaireOverlay({
      interactionId: interactionRefLabel(ref),
      answers: this.#answers.drafts.get(ref),
      ...asked,
      sourceLabel:
        routed.source.type === "primary"
          ? undefined
          : `Question from ${interactionSourceName(routed.source)}`,
      onInterrupt: () => this.#options.onInterrupt(),
      onChange: () => this.#changed(),
    });
    this.#questionnaires.set(routed.request, panel);
    this.#answers.drafts.set(ref, panel.answers);
    return panel;
  }

  #changed(): void {
    this.#options.onChange?.();
  }
}

function fitLine(value: string, width: number): string {
  return truncateToWidth(value, Math.max(1, width), "…");
}
