import { Input, Key, Markdown, matchesKey, truncateToWidth, visibleWidth, wrapTextWithAnsi } from "@earendil-works/pi-tui";

import type { InteractionRequester, QuestionSpecification, QuestionnaireAnswer, QuestionnaireAnswerEntry, QuestionnaireResponse, QuestionnaireSpecification } from "../../protocol/app-server.ts";
import { externalDestination } from "../../../../protocol/app-server/questionnaire.ts";
import { sanitizeField } from "../../sanitize.ts";
import { launchOpener, systemOpener, type Opener } from "../../app-server/delivery-files.ts";
import { readScalarAnswer } from "../../../../protocol/app-server/number.ts";
import { recommendedIndices } from "../../../../protocol/app-server/recommendations.ts";
import { allowsCustom, boundsSentence, choiceOptions, numberBoundLabel, requesterLines, requesterTitle, rowsOf, scalarPrompt, scalarValidationError, selectionBoundsLabel, textGuidance } from "./questionnaire-answers.ts";
import { markdownTheme, role } from "../theme.ts";
import type { PopupContent } from "./popup-frame.ts";

const PREVIEW_CONTENT_LINES = 12;

const POPUP_FOOTER =
  "Tab/Shift+Tab tabs · arrows rows · Enter choose/submit · Space toggle · PageUp/PageDown preview · Esc dismiss · Ctrl+C cancel attempt";

export interface QuestionnaireOverlayOptions {
  interactionId: string;
  questionnaire: QuestionnaireSpecification;
  /**
   * The canonical identity of the tool that asked. It is projected by the
   * runtime, never inferred here, so an MCP-originated prompt can name its
   * server and a native `ask_user_question` prompt is never labelled as MCP.
   */
  requester?: InteractionRequester;
  /** The frame title when no tool asked: a Workflow Human Input names its node. */
  title?: string;
  /**
   * The routed source label ("Question from reviewer"), when the interaction
   * did not originate in the conversation this client is attached to.
   *
   * It is deliberately independent of {@link requester}: this says *where* the
   * interaction came from, the requester says *who* asked.
   */
  sourceLabel?: string;
  opener?: { command: string | undefined; launch: Opener };
  onSubmit: (response: QuestionnaireResponse) => void;
  onDecline: () => void;
  onInterrupt: () => void;
  onChange?: () => void;
}

type RenderedBody = {
  lines: string[];
  focusLine: number;
};

/**
 * One ephemeral questionnaire surface.
 *
 * The overlay owns only focus, selections, and unsubmitted drafts. Pi's
 * single-line Input owns editing semantics, including bracketed paste, Kitty
 * printable input, grapheme-aware cursor movement, and deletion. The runtime
 * remains authoritative: the surface sends a response once, and disappears
 * when the pending interaction leaves the projection.
 *
 * Every question is rendered **according to its declared answer shape**: a
 * text/number/integer question shows an input field and no manufactured
 * option rows, a boolean question shows an explicit true/false choice, and a
 * choice question shows a custom-answer row only when the request allows one.
 */
export class QuestionnaireOverlay implements PopupContent {
  readonly interactionId: string;
  readonly questionnaire: QuestionnaireSpecification;
  readonly requester: InteractionRequester | undefined;
  readonly #title: string | undefined;
  readonly #sourceLabel: string | undefined;
  readonly #opener: NonNullable<QuestionnaireOverlayOptions["opener"]>;
  readonly #onSubmit: (response: QuestionnaireResponse) => void;
  readonly #onDecline: () => void;
  readonly #onInterrupt: () => void;
  readonly #onChange: (() => void) | undefined;
  /** Selected option indices, per question. */
  readonly #selected: Array<Set<number>>;
  /** The chosen boolean, per question. */
  readonly #boolean: Array<boolean | undefined>;
  /** The scalar or custom-answer draft, per question. */
  readonly #draft: Array<string | undefined>;
  readonly #inputs: Input[];
  /** Whether the user has interacted with a question at all. */
  readonly #touched: boolean[];
  /**
   * Whether the user has explicitly committed this question's scalar field.
   *
   * This is the **answer-presence bit**, and it is deliberately independent of
   * the draft's length. For a text question an omitted answer and an explicit
   * empty string are different facts: the first says nothing was answered, the
   * second is a real `Text("")` the runtime accepts whenever `min_length` is
   * absent or `0`, and which reaches an MCP server as `""` rather than a
   * decline. Inferring presence from `draft.length > 0` would collapse the two
   * and make an intentional empty answer unsubmittable.
   *
   * It is set by editing the field — typing a character and erasing it again
   * is an explicit empty answer — and by pressing Enter on the field, which
   * commits the current draft as it stands. An untouched field is never
   * committed, so a blank questionnaire still submits nothing.
   */
  readonly #committed: boolean[];
  #tab = 0;
  #row = 0;
  #submitting = false;
  #bodyHeight = 24;
  #previewOffset = 0;
  #previewLineCount = 0;
  #previewContentViewport = PREVIEW_CONTENT_LINES;
  #notice: string | undefined;

  constructor(options: QuestionnaireOverlayOptions) {
    this.interactionId = options.interactionId;
    this.questionnaire = options.questionnaire;
    this.requester = options.requester;
    this.#title = options.title;
    this.#sourceLabel = options.sourceLabel;
    this.#opener = options.opener ?? { command: systemOpener(), launch: launchOpener };
    this.#onSubmit = options.onSubmit;
    this.#onDecline = options.onDecline;
    this.#onInterrupt = options.onInterrupt;
    this.#onChange = options.onChange;
    const native = this.requester?.origin === "builtin" && this.requester.tool_name === "ask_user_question";
    this.#selected = options.questionnaire.questions.map(question => new Set(native ? recommendedIndices(question) : []));
    this.#boolean = options.questionnaire.questions.map(() => undefined);
    this.#draft = options.questionnaire.questions.map(() => undefined);
    this.#inputs = options.questionnaire.questions.map(() => new Input());
    this.#touched = options.questionnaire.questions.map(() => false);
    this.#committed = options.questionnaire.questions.map(() => false);
  }

  invalidate(): void {
  }

  /** The popup's frame title, which names an MCP requester when there is one. */
  popupTitle(): string {
    return this.#title ?? requesterTitle(this.requester!);
  }

  /** The popup's help line, contained by the frame below the body. */
  popupFooter(): string[] {
    if (!this.#destination()) return [POPUP_FOOTER];
    return [this.#bodyHeight < 4 ? "Resize to inspect link" : "O open in browser", POPUP_FOOTER];
  }

  /** Sets the finite body-row budget the PopupFrame allocated for this pass. */
  setBodyHeight(height: number): void {
    const next = Math.max(1, Math.floor(height));
    if (next !== this.#bodyHeight) this.#bodyHeight = next;
  }

  /** Marks an explicit submission/decline as in flight. */
  beginSubmitting(): void {
    this.#submitting = true;
    this.#changed();
  }

  /** Re-enables the surface when the Runtime Client rejects the response. */
  submissionFailed(): void {
    this.#submitting = false;
    this.#notice = "The runtime refused that response. Correct it and submit again.";
    this.#changed();
  }

  /**
   * The explicit Esc decline: a typed `declined` response, exactly once.
   *
   * Declining settles this questionnaire; it never cancels the attempt and
   * never touches any other pending interaction.
   */
  decline(): void {
    if (this.#submitting) return;
    this.beginSubmitting();
    this.#onDecline();
  }

  handleInput(data: string): void {
    if (this.#submitting) return;
    if (matchesKey(data, Key.ctrl("c"))) {
      this.#onInterrupt();
      return;
    }
    if (matchesKey(data, Key.escape)) {
      this.decline();
      return;
    }
    if (matchesKey(data, Key.shift("tab"))) {
      this.#moveTab(-1);
      return;
    }
    if (matchesKey(data, Key.tab)) {
      this.#moveTab(1);
      return;
    }
    if (matchesKey(data, Key.pageUp)) {
      this.#scrollPreview(-1);
      return;
    }
    if (matchesKey(data, Key.pageDown)) {
      this.#scrollPreview(1);
      return;
    }
    if (matchesKey(data, Key.up)) {
      this.#moveRow(-1);
      return;
    }
    if (matchesKey(data, Key.down)) {
      this.#moveRow(1);
      return;
    }

    if (this.#tab < this.questionnaire.questions.length) {
      this.#handleQuestionInput(data);
      return;
    }

    if (matchesKey(data, Key.enter) && this.#row === 0) {
      this.#submit();
    }
  }

  #destination(): URL | undefined {
    const origin = this.requester?.origin;
    const answer = this.questionnaire.questions[this.#tab]?.answer;
    if (origin && typeof origin === "object" && "mcp" in origin && answer?.type === "single_choice") {
      return externalDestination(answer.external_url);
    }
    return undefined;
  }

  #handleQuestionInput(data: string): void {
    const destination = this.#destination();
    if (destination && (data === "o" || data === "O")) {
      if (this.#bodyHeight < 4 || !this.#previewLineCount) return;
      const { command, launch } = this.#opener;
      const failed = () => {
        this.#notice = "Could not open your browser. Open the displayed URL manually.";
        this.#changed();
      };
      if (!command) failed();
      else void launch(command, destination.href).then(code => { if (code !== 0) failed(); }, failed);
      return;
    }
    const question = this.questionnaire.questions[this.#tab]!;
    const rows = rowsOf(question);
    const row = rows[this.#row];
    if (row === undefined) return;
    if (row.kind === "scalar" || row.kind === "custom") {
      if (row.kind === "custom" && matchesKey(data, Key.enter)) {
        if ((this.#draft[this.#tab] ?? "").length > 0) {
          this.#selected[this.#tab]!.clear();
          this.#changed();
        }
        return;
      }
      if (row.kind === "scalar" && matchesKey(data, Key.enter)) {
        this.#committed[this.#tab] = true;
        this.#touched[this.#tab] = true;
        this.#notice = undefined;
        this.#changed();
        return;
      }
      // Delegate every editing path to Pi's established primitive. This
      // includes raw bracketed-paste markers, multi-character batches, Kitty
      // printable sequences, Unicode graphemes, cursor movement, and
      // backspace/delete. Only the questionnaire's focus/cancellation keys
      // are intercepted above.
      this.#handleDraftInput(data, row.kind === "custom");
      return;
    }
    if (row.kind === "boolean") {
      if (matchesKey(data, Key.enter) || matchesKey(data, Key.space)) {
        this.#boolean[this.#tab] = row.value;
        this.#touched[this.#tab] = true;
        this.#changed();
      }
      return;
    }
    const answer = question.answer;
    const multi = answer.type === "multi_choice";
    if (matchesKey(data, Key.space) && !multi && this.requester?.origin === "builtin" && this.requester.tool_name === "ask_user_question") {
      const selected = this.#selected[this.#tab]!;
      const checked = selected.has(row.optionIndex);
      selected.clear();
      if (!checked) selected.add(row.optionIndex);
      this.#clearDraft(this.#tab);
      this.#changed();
      return;
    }
    if (matchesKey(data, Key.space) && multi) {
      this.#toggleOption(row.optionIndex);
      return;
    }
    if (matchesKey(data, Key.enter)) {
      if (multi) {
        this.#toggleOption(row.optionIndex);
      } else {
        this.#selected[this.#tab]!.clear();
        this.#selected[this.#tab]!.add(row.optionIndex);
        this.#clearDraft(this.#tab);
        this.#touched[this.#tab] = true;
        this.#changed();
      }
    }
  }

  render(width: number): string[] {
    const safeWidth = Math.max(1, Math.floor(width));
    const header = [
      fitLine(role.meta(`interaction ${this.interactionId}`), safeWidth),
      ...(this.requester ? requesterLines(this.requester) : []).map((line) =>
        fitLine(role.meta(line), safeWidth)
      ),
      ...(this.#sourceLabel === undefined
        ? []
        : [fitLine(role.meta(this.#sourceLabel), safeWidth)]),
      ...this.#renderTabs(safeWidth),
    ];
    // Reserve one choice row and the scrollable destination even when tabs wrap.
    if (this.#destination()) header.splice(Math.max(0, this.#bodyHeight - 4));
    const available = Math.max(1, this.#bodyHeight - header.length);
    const body = this.#submitting
      ? { lines: [role.pending("Submitting response…")], focusLine: 0 }
      : this.#tab === this.questionnaire.questions.length
        ? this.#renderReview(safeWidth, available)
        : this.#renderQuestion(safeWidth, available);
    const lines = [...header, ...body.lines];

    return lines.slice(0, this.#bodyHeight).map((line) => fitLine(line, safeWidth));
  }

  #renderTabs(width: number): string[] {
    const labels = this.questionnaire.questions.map((question, index) =>
      index === this.#tab ? role.accent(`[${question.header}]`) : role.meta(question.header),
    );
    labels.push(
      this.#tab === this.questionnaire.questions.length
        ? role.accent("[Review / submit]")
        : role.meta("Review / submit"),
    );

    const lines: string[] = [];
    let current = "";
    for (const label of labels) {
      const next = current.length === 0 ? label : `${current}  ${label}`;
      if (current.length > 0 && visibleWidth(next) > width) {
        lines.push(fitLine(current, width));
        current = label;
      } else {
        current = next;
      }
    }
    if (current.length > 0) lines.push(fitLine(current, width));
    return lines.length > 0 ? lines : [""];
  }

  #renderQuestion(width: number, viewportHeight: number): RenderedBody {
    const question = this.questionnaire.questions[this.#tab]!;
    const questionLines = this.#destination() ? [] : wrapStyled(role.strong(sanitizeField(question.question, true)), width);
    const guidance = this.#guidance(question);
    const intro = [
      "",
      ...(this.#notice && this.#destination() ? wrapStyled(role.warning(this.#notice), width) : []),
      ...(question.id ? [fitLine(role.meta(`Question · ${JSON.stringify(question.id)}`), width)] : []),
      ...questionLines.map((line) => fitLine(line, width)),
      ...(guidance === undefined ? [] : [fitLine(role.meta(guidance), width)]),
    ];
    const preview = this.#focusedPreview(question);

    if (preview !== undefined && width >= 100) {
      const gutter = 1;
      const leftWidth = Math.max(1, Math.floor((width - gutter) * 0.52));
      const rightWidth = Math.max(1, width - gutter - leftWidth);
      const minimumPaneHeight = Math.min(3, viewportHeight);
      const introHeight = Math.min(
        intro.length,
        Math.max(0, viewportHeight - minimumPaneHeight),
      );
      const visibleIntro = intro.slice(0, introHeight);
      const paneHeight = Math.max(1, viewportHeight - visibleIntro.length);
      const rows = this.#renderQuestionRows(question, leftWidth);
      const left = clipToFocus(
        rows.lines,
        rows.focusLine,
        paneHeight,
      );
      const right = this.#renderPreview(
        preview,
        rightWidth,
        Math.max(1, paneHeight - 2),
      );
      const visibleRight = right.slice(0, paneHeight);
      const count = Math.max(left.lines.length, visibleRight.length);
      const combined = Array.from({ length: count }, (_, index) => {
        const leftLine = padLine(left.lines[index] ?? "", leftWidth);
        const rightLine = fitLine(visibleRight[index] ?? "", rightWidth);
        return `${leftLine} ${rightLine}`;
      });
      return clipToFocus(
        [...visibleIntro, ...combined],
        visibleIntro.length + left.focusLine,
        viewportHeight,
      );
    }

    const rows = this.#renderQuestionRows(question, width);
    const list = clipToFocus(
      [...intro, ...rows.lines],
      intro.length + rows.focusLine,
      preview === undefined
        ? viewportHeight
        : narrowOptionViewport(viewportHeight),
    );
    if (preview === undefined) {
      this.#previewLineCount = 0;
      this.#previewOffset = 0;
      this.#previewContentViewport = PREVIEW_CONTENT_LINES;
      return list;
    }

    const previewViewport = narrowPreviewViewport(viewportHeight);
    if (previewViewport === 0) {
      this.#previewLineCount = 0;
      this.#previewOffset = 0;
      this.#previewContentViewport = PREVIEW_CONTENT_LINES;
      return list;
    }
    const previewLines = this.#renderPreview(
      preview,
      width,
      Math.max(1, previewViewport - 2),
    );
    return {
      lines: [...list.lines, ...previewLines].slice(0, viewportHeight),
      focusLine: list.focusLine,
    };
  }

  /** The concise explanation of what a legal answer to this question is. */
  #guidance(question: QuestionSpecification): string | undefined {
    const answer = question.answer;
    switch (answer.type) {
      case "multi_choice":
        return selectionBoundsLabel(answer.min_selected, answer.max_selected);
      case "integer":
        return boundsSentence("Whole number", answer.minimum ?? undefined, answer.maximum ?? undefined);
      case "number":
        return boundsSentence(
          "Number",
          numberBoundLabel(answer.minimum ?? undefined),
          numberBoundLabel(answer.maximum ?? undefined),
        );
      case "text":
        return textGuidance(answer);
      default:
        return undefined;
    }
  }

  #renderQuestionRows(question: QuestionSpecification, width: number): RenderedBody {
    const lines: string[] = [];
    let focusLine = 0;
    const rows = rowsOf(question);
    const options = choiceOptions(question);
    const multi = question.answer.type === "multi_choice";
    for (const [index, row] of rows.entries()) {
      if (index === this.#row) focusLine = lines.length;
      const marker = index === this.#row ? role.accent("›") : " ";
      if (row.kind === "option") {
        const option = options[row.optionIndex]!;
        const selected = this.#selected[this.#tab]!.has(row.optionIndex);
        const box = multi
          ? selected ? "[x]" : "[ ]"
          : selected ? "●" : "○";
        lines.push(fitLine(`${marker} ${box} ${role.strong(option.label)}`, width));
        const descriptionWidth = Math.max(1, width - 2);
        for (const line of wrapStyled(role.meta(option.description), descriptionWidth)) {
          lines.push(fitLine(`  ${line}`, width));
        }
        continue;
      }
      if (row.kind === "boolean") {
        const chosen = this.#boolean[this.#tab] === row.value;
        lines.push(
          fitLine(
            `${marker} ${chosen ? "●" : "○"} ${role.strong(row.value ? "Yes" : "No")}`,
            width,
          ),
        );
        lines.push(
          fitLine(`  ${role.meta(row.value ? "true" : "false")}`, width),
        );
        continue;
      }
      lines.push(
        fitLine(
          `${marker} ${role.accent(row.kind === "custom" ? "Type something." : scalarPrompt(question.answer))}`,
          width,
        ),
      );
      const input = this.#inputs[this.#tab]!;
      input.focused = index === this.#row;
      const inputLine = input.render(Math.max(1, width - 2))[0] ?? "";
      input.focused = false;
      const draft = this.#draft[this.#tab];
      if (draft !== undefined || index === this.#row) {
        lines.push(fitLine(`  ${inputLine}`, width));
      } else {
        lines.push(
          fitLine(
            `  ${role.meta(row.kind === "custom" ? "Enter a custom answer" : "Enter a value")}`,
            width,
          ),
        );
      }
    }

    const error = this.#answerError(this.#tab);
    if (error !== undefined) {
      lines.push(fitLine(role.warning(error), width));
    }
    return { lines, focusLine };
  }

  #renderPreview(
    preview: string,
    width: number,
    contentViewport = PREVIEW_CONTENT_LINES,
  ): string[] {
    const destination = this.#destination();
    const allLines = destination
      ? wrapStyled(preview, width)
      : new Markdown(preview, 0, 0, markdownTheme).render(Math.max(1, width));
    const lines = allLines.length > 0 ? allLines : ["(empty preview)"];
    this.#previewLineCount = lines.length;
    this.#previewContentViewport = Math.max(1, Math.floor(contentViewport));
    const maxOffset = Math.max(0, lines.length - this.#previewContentViewport);
    this.#previewOffset = Math.max(
      0,
      Math.min(this.#previewOffset, maxOffset),
    );
    const visible = lines.slice(
      this.#previewOffset,
      this.#previewOffset + this.#previewContentViewport,
    );
    const first = this.#previewOffset + 1;
    const last = Math.min(
      this.#previewOffset + visible.length,
      this.#previewLineCount,
    );
    return [
      fitLine(role.strong(destination?.host ?? "Preview"), width),
      fitLine(
        role.meta(
          `lines ${first}-${last} of ${this.#previewLineCount} · PageUp/PageDown scroll`,
        ),
        width,
      ),
      ...visible.map((line) => fitLine(line, width)),
    ];
  }

  #renderReview(width: number, viewportHeight: number): RenderedBody {
    const lines: string[] = ["", fitLine(role.strong("Review your answers"), width)];
    for (const [index, question] of this.questionnaire.questions.entries()) {
      const error = this.#answerError(index);
      const answer = this.#answerFor(index);
      lines.push(
        fitLine(
          error !== undefined
            ? role.warning(`${question.header}: ${error}`)
            : answer === undefined
              ? role.warning(`${question.header}: unanswered`)
              : role.success(`${question.header}: ${answer}`),
          width,
        ),
      );
    }
    if (this.#notice !== undefined) {
      lines.push(fitLine(role.warning(this.#notice), width));
    }
    lines.push(
      "",
      fitLine(
        `${this.#row === 0 ? role.accent("›") : " "} ${role.strong(this.#hasAnswers() ? "Submit answers" : "Submit (decline)")}`,
        width,
      ),
      fitLine(
        role.meta(
          width < 60 ? "Esc declines" : "Esc explicitly declines this questionnaire",
        ),
        width,
      ),
    );
    return clipToFocus(lines, lines.length - 2, viewportHeight);
  }

  #focusedPreview(question: QuestionSpecification): string | undefined {
    const destination = this.#destination();
    if (destination) return `${role.strong(sanitizeField(question.question, true))}\n${destination.href}`;
    const row = rowsOf(question)[this.#row];
    if (row === undefined || row.kind !== "option") return undefined;
    return choiceOptions(question)[row.optionIndex]?.preview ?? undefined;
  }

  /**
   * The concise reason this question's current draft is not submittable, or
   * `undefined` when it is. An unanswered question is not an error: a partial
   * questionnaire is a legal submission.
   */
  #answerError(index: number): string | undefined {
    const question = this.questionnaire.questions[index]!;
    const answer = question.answer;
    const draft = this.#draft[index];
    if (answer.type === "text") {
      if (!this.#committed[index]) return undefined;
      return scalarValidationError(answer, draft ?? "");
    }
    if (draft) return scalarValidationError(answer, draft);
    if (answer.type === "multi_choice") {
      const count = this.#selected[index]!.size;
      if (count === 0 && !this.#touched[index]) return undefined;
      if (count < answer.min_selected) {
        return selectionBoundsLabel(answer.min_selected, answer.max_selected);
      }
      if (count > answer.max_selected) {
        return selectionBoundsLabel(answer.min_selected, answer.max_selected);
      }
    }
    return undefined;
  }

  #answerFor(index: number): string | undefined {
    const question = this.questionnaire.questions[index]!;
    const answer = question.answer;
    const draft = this.#draft[index];
    if (answer.type === "text") {
      if (!this.#committed[index]) return undefined;
      return draft === undefined || draft.length === 0 ? "(empty)" : draft;
    }
    if (answer.type === "number" || answer.type === "integer") {
      return draft !== undefined && draft.length > 0 ? draft : undefined;
    }
    if (answer.type === "boolean") {
      const value = this.#boolean[index];
      return value === undefined ? undefined : value ? "Yes (true)" : "No (false)";
    }
    if (draft !== undefined && draft.length > 0) return `custom: ${draft}`;
    const selected = this.#selected[index]!;
    if (selected.size === 0) {
      return answer.type === "multi_choice" && answer.min_selected === 0 &&
          this.#touched[index]
        ? "(none)"
        : undefined;
    }
    return answer.options
      .filter((_, optionIndex) => selected.has(optionIndex))
      .map((option) => option.label)
      .join(", ");
  }

  #hasAnswers(): boolean {
    return this.questionnaire.questions.some((_, index) => this.#answerFor(index) !== undefined);
  }

  /** Submits, unless a draft is invalid — an invalid draft keeps the user here. */
  #submit(): void {
    const invalid = this.questionnaire.questions.findIndex(
      (_, index) => this.#answerError(index) !== undefined,
    );
    if (invalid >= 0) {
      const question = this.questionnaire.questions[invalid]!;
      this.#notice = `Correct ${question.header} before submitting.`;
      this.#tab = invalid;
      this.#row = this.#draft[invalid] && allowsCustom(question.answer) ? rowsOf(question).length - 1 : 0;
      this.#changed();
      return;
    }
    this.#notice = undefined;
    this.#submitting = true;
    this.#onSubmit(this.#submission());
    this.#changed();
  }

  #submission(): QuestionnaireResponse {
    const answers: QuestionnaireAnswerEntry[] = [];
    for (const [questionIndex, question] of this.questionnaire.questions.entries()) {
      const answer = this.#typedAnswer(questionIndex, question);
      if (answer !== undefined) answers.push({ question_index: questionIndex, answer });
    }
    return { type: "submitted", value: { answers } };
  }

  #typedAnswer(
    index: number,
    question: QuestionSpecification,
  ): QuestionnaireAnswer | undefined {
    const answer = question.answer;
    const draft = this.#draft[index];
    const filled = draft !== undefined && draft.length > 0;
    switch (answer.type) {
      case "text":
        return this.#committed[index]
          ? { type: "text", value: { value: draft ?? "" } }
          : undefined;
      case "number":
      case "integer": {
        // The same shared reading that admitted the draft produces the value
        // that crosses the wire: the accepted binary64 encoded through the one
        // seam that preserves it exactly, or the canonical digits the runtime
        // parses. A draft that has no reading is left out rather than rounded
        // into an answer — the submit gate refuses it first, and this cannot
        // invent a value behind it.
        if (!filled) return undefined;
        const reading = readScalarAnswer(answer, draft);
        return reading.kind === "answer" ? reading.answer : undefined;
      }
      case "boolean": {
        const value = this.#boolean[index];
        return value === undefined ? undefined : { type: "boolean", value: { value } };
      }
      default: {
        if (filled && allowsCustom(answer)) {
          return { type: "custom", value: { answer: draft } };
        }
        const selected = [...this.#selected[index]!].sort((a, b) => a - b);
        if (answer.type === "single_choice") {
          return selected.length === 0
            ? undefined
            : { type: "option", value: { option_index: selected[0]! } };
        }
        if (selected.length === 0 && !(answer.min_selected === 0 && this.#touched[index])) {
          return undefined;
        }
        return { type: "options", value: { option_indices: selected } };
      }
    }
  }

  #handleDraftInput(data: string, custom: boolean): void {
    const index = this.#tab;
    const input = this.#inputs[index]!;
    const before = input.getValue();
    input.handleInput(data);
    const value = input.getValue();
    const next = value.length > 0 ? value : undefined;
    if (next !== this.#draft[index]) {
      this.#draft[index] = next;
      this.#touched[index] = true;
      this.#committed[index] = true;
      if (next !== undefined && custom) this.#selected[index]!.clear();
    }
    if (before !== input.getValue() || data.length > 0) this.#changed();
  }

  #clearDraft(index: number): void {
    this.#draft[index] = undefined;
    this.#inputs[index]!.setValue("");
  }

  /**
   * Toggles one multi-choice option, refusing to select above the request's
   * own `max_selected`. Preventing the obviously invalid selection is UX; the
   * runtime enforces the same bound authoritatively.
   */
  #toggleOption(optionIndex: number): void {
    const question = this.questionnaire.questions[this.#tab]!;
    const selected = this.#selected[this.#tab]!;
    this.#touched[this.#tab] = true;
    if (selected.has(optionIndex)) {
      selected.delete(optionIndex);
    } else {
      const answer = question.answer;
      if (answer.type === "multi_choice" && selected.size >= answer.max_selected) {
        this.#notice = selectionBoundsLabel(answer.min_selected, answer.max_selected);
        this.#changed();
        return;
      }
      selected.add(optionIndex);
    }
    this.#clearDraft(this.#tab);
    this.#changed();
  }

  #moveTab(delta: number): void {
    const count = this.questionnaire.questions.length + 1;
    this.#tab = (this.#tab + delta + count) % count;
    this.#row = 0;
    this.#previewOffset = 0;
    this.#previewLineCount = 0;
    this.#previewContentViewport = PREVIEW_CONTENT_LINES;
    this.#changed();
  }

  #moveRow(delta: number): void {
    const max = this.#tab === this.questionnaire.questions.length
      ? 0
      : Math.max(0, rowsOf(this.questionnaire.questions[this.#tab]!).length - 1);
    const next = Math.max(0, Math.min(max, this.#row + delta));
    if (next === this.#row) return;
    this.#row = next;
    this.#previewOffset = 0;
    this.#previewLineCount = 0;
    this.#previewContentViewport = PREVIEW_CONTENT_LINES;
    this.#changed();
  }

  #scrollPreview(direction: number): void {
    if (this.#tab >= this.questionnaire.questions.length || this.#previewLineCount <= 0) {
      return;
    }
    const page = Math.max(1, this.#previewContentViewport);
    const maxOffset = Math.max(0, this.#previewLineCount - this.#previewContentViewport);
    const next = Math.max(
      0,
      Math.min(maxOffset, this.#previewOffset + direction * page),
    );
    if (next === this.#previewOffset) return;
    this.#previewOffset = next;
    this.#changed();
  }

  #changed(): void {
    this.#onChange?.();
  }
}

function wrapStyled(value: string, width: number): string[] {
  return wrapTextWithAnsi(value, Math.max(1, width));
}

function clipToFocus(lines: string[], focusLine: number, viewportHeight: number): RenderedBody {
  const height = Math.max(1, Math.floor(viewportHeight));
  if (lines.length === 0) return { lines: [""], focusLine: 0 };
  const safeFocus = Math.max(0, Math.min(focusLine, lines.length - 1));
  const maxOffset = Math.max(0, lines.length - height);
  const offset = Math.max(
    0,
    Math.min(maxOffset, safeFocus - Math.floor(height / 2)),
  );
  return {
    lines: lines.slice(offset, offset + height),
    focusLine: safeFocus - offset,
  };
}

function narrowPreviewViewport(viewportHeight: number): number {
  if (viewportHeight < 4) return 0;
  return Math.min(14, Math.max(3, Math.floor(viewportHeight / 2)));
}

function narrowOptionViewport(viewportHeight: number): number {
  const previewHeight = narrowPreviewViewport(viewportHeight);
  return Math.max(1, viewportHeight - previewHeight);
}

function fitLine(value: string, width: number): string {
  return truncateToWidth(value, Math.max(1, width), "…");
}

function padLine(value: string, width: number): string {
  const fitted = fitLine(value, width);
  return `${fitted}${" ".repeat(Math.max(0, width - visibleWidth(fitted)))}`;
}
