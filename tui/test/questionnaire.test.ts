import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { visibleWidth } from "@earendil-works/pi-tui";

import { QuestionnaireOverlay } from "../src/ui/components/questionnaire.ts";
import { scalarValidationError } from "../src/ui/components/questionnaire-answers.ts";
import { readNumberDraft, readScalarAnswer } from "../../protocol/app-server/number.ts";
import {
  finiteNumberFromWire,
  finiteNumberToWire,
} from "../../protocol/app-server/number.ts";
import type {
  InteractionRequester,
  QuestionnaireResponse,
  QuestionnaireSpecification,
} from "../src/protocol/app-server.ts";
import { plainText } from "../src/ui/theme.ts";

function questionnaire(): QuestionnaireSpecification {
  return {
    questions: [
      {
        question: "Which visual direction should I use?",
        header: "Visual style",
        answer: {
          type: "single_choice",
          options: [
          {
            label: "Swiss / Klein blue",
            description: "Information-first typography with strong hierarchy.",
            preview: "## Swiss preview\n\nBlue hierarchy.",
          },
          {
            label: "Electronic magazine",
            description: "A warmer editorial composition with serif typography.",
          },
        ],
          allow_custom: true,
        },
      },
      {
        question: "Which elements should be enabled?",
        header: "Elements",
        answer: {
          type: "multi_choice",
          options: [
          { label: "Charts", description: "Show quantitative charts." },
          { label: "Comments", description: "Show reviewer comments." },
        ],
          min_selected: 1,
          max_selected: 2,
          allow_custom: true,
        },
      },
    ],
  };
}

const NATIVE_REQUESTER: InteractionRequester = {
  tool_id: "tool-ask-user",
  tool_name: "ask_user_question",
  origin: "builtin",
};

const MCP_REQUESTER: InteractionRequester = {
  tool_id: "mcp:github:create_issue",
  tool_name: "create_issue",
  origin: { mcp: { server_id: "github" } },
};

function overlay(
  onSubmit: (response: QuestionnaireResponse) => void,
  onDecline: () => void = () => {},
  onInterrupt: () => void = () => {},
): QuestionnaireOverlay {
  return new QuestionnaireOverlay({
    interactionId: "attempt-1-interaction-questionnaire-1",
    questionnaire: questionnaire(),
    requester: NATIVE_REQUESTER,
    onSubmit,
    onDecline,
    onInterrupt,
  });
}

function singleQuestionnaire(
  question: QuestionnaireSpecification["questions"][number] = questionnaire().questions[0]!,
): QuestionnaireSpecification {
  return { questions: [question] };
}

function singleOverlay(
  specification: QuestionnaireSpecification,
  onSubmit: (response: QuestionnaireResponse) => void,
): QuestionnaireOverlay {
  return new QuestionnaireOverlay({
    interactionId: "interaction-single",
    questionnaire: specification,
    requester: NATIVE_REQUESTER,
    onSubmit,
    onDecline: () => {},
    onInterrupt: () => {},
  });
}

function focusCustom(view: QuestionnaireOverlay, optionCount: number): void {
  for (let index = 0; index < optionCount; index += 1) {
    view.handleInput("\u001b[B");
  }
}

const BACKSPACE = "\u007f";

function submitSingle(view: QuestionnaireOverlay): void {
  view.handleInput("\t");
  view.handleInput("\r");
}

function assertBounded(lines: string[], width: number, height: number): void {
  assert.ok(lines.length <= height, `expected at most ${height} lines, got ${lines.length}`);
  assert.ok(
    lines.every((line) => visibleWidth(line) <= width),
    "every rendered line must fit the requested display width",
  );
}

type PreviewPage = {
  lines: string[];
  numbers: number[];
  first: number;
  last: number;
  total: number;
};

function previewPage(view: QuestionnaireOverlay, width: number): PreviewPage {
  const lines = view.render(width).map(plainText);
  const status = lines.find((line) => line.includes("lines "));
  const match = status?.match(/lines (\d+)-(\d+) of (\d+)/);
  assert.ok(match, "the visible preview must expose its bounded line range");
  const numbers = lines.flatMap((line) =>
    [...line.matchAll(/preview-(\d{3})/g)].map((found) => Number(found[1])),
  );
  assert.ok(numbers.length > 0, "the visible page must contain preview content");
  const first = Number(match[1]);
  const last = Number(match[2]);
  const total = Number(match[3]);
  assert.equal(first, numbers[0]! + 1, "preview status must start at the first visible line");
  assert.equal(last, numbers[numbers.length - 1]! + 1, "preview status must end at the last visible line");
  assert.equal(last - first + 1, numbers.length, "preview content must be contiguous");
  for (const [index, number] of numbers.entries()) {
    assert.equal(number, first - 1 + index, "preview lines must not have gaps");
  }
  return { lines, numbers, first, last, total };
}

function assertFocusedOption(page: PreviewPage, label: string): void {
  const focused = page.lines.filter((line) => line.includes("›"));
  assert.equal(focused.length, 1, "exactly one focus marker must remain visible");
  assert.ok(focused[0]!.includes(label), `focused row should identify ${label}`);
}

describe("QuestionnaireOverlay", () => {
  it("preserves a single selection while switching tabs and submits in question order", () => {
    let submitted: QuestionnaireResponse | undefined;
    let changes = 0;
    const view = new QuestionnaireOverlay({
      interactionId: "interaction-1",
      questionnaire: questionnaire(),
      requester: NATIVE_REQUESTER,
      onSubmit: (response) => {
        submitted = response;
      },
      onDecline: () => {},
      onInterrupt: () => {},
      onChange: () => {
        changes += 1;
      },
    });

    view.handleInput("\r");
    view.handleInput("\t");
    view.handleInput("\u001b[Z");
    assert.match(view.render(80).join("\n"), /●/);
    view.handleInput("\t");
    view.handleInput("\t");
    view.handleInput("\r");

    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{
          question_index: 0,
          answer: { type: "option", value: { option_index: 0 } },
        }],
      },
    });
    assert.ok(changes >= 3);
  });

  it("supports authored-order multi-select and partial submission", () => {
    let submitted: QuestionnaireResponse | undefined;
    const view = overlay((response) => {
      submitted = response;
    });

    view.handleInput("\t");
    view.handleInput(" ");
    view.handleInput("\u001b[B");
    view.handleInput(" ");
    view.handleInput("\t");
    view.handleInput("\r");

    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{
          question_index: 1,
          answer: {
            type: "options",
            value: { option_indices: [0, 1] },
          },
        }],
      },
    });
  });

  it("supports bounded custom answers and renders previews at narrow and wide widths", () => {
    let submitted: QuestionnaireResponse | undefined;
    const view = overlay((response) => {
      submitted = response;
    });
    const narrow = view.render(56).join("\n");
    const wide = view.render(120).join("\n");

    view.handleInput("\u001b[B");
    view.handleInput("\u001b[B");
    view.handleInput("x");
    view.handleInput(" ");
    view.handleInput("y");
    view.handleInput("\r");
    view.handleInput("\t");
    view.handleInput("\t");
    view.handleInput("\r");

    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{
          question_index: 0,
          answer: { type: "custom", value: { answer: "x y" } },
        }],
      },
    });

    assert.match(narrow, /Swiss preview/);
    assert.match(wide, /Swiss preview/);
    assert.match(narrow, /Type something\./);
  });

  it("keeps decline and attempt cancellation as separate keyboard actions", () => {
    let declined = 0;
    let cancelled = 0;
    const view = overlay(
      () => assert.fail("decline must not submit a questionnaire response"),
      () => {
        declined += 1;
      },
      () => {
        cancelled += 1;
      },
    );

    view.handleInput("\u001b");
    assert.equal(declined, 1);
    assert.equal(cancelled, 0);

    const second = overlay(
      () => assert.fail("interrupt must not submit a questionnaire response"),
      () => assert.fail("interrupt must not decline a questionnaire"),
      () => {
        cancelled += 1;
      },
    );
    second.handleInput("\u0003");
    assert.equal(cancelled, 1);
  });

  it("preserves complete and chunked bracketed paste through tab switches", () => {
    let submitted: QuestionnaireResponse | undefined;
    const view = overlay((response) => {
      submitted = response;
    });

    focusCustom(view, 2);
    view.handleInput("\u001b[200~pasted text\u001b[201~");
    view.handleInput("\t");
    view.handleInput("\u001b[Z");
    view.handleInput("\t");
    view.handleInput("\t");
    view.handleInput("\r");

    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{
          question_index: 0,
          answer: { type: "custom", value: { answer: "pasted text" } },
        }],
      },
    });

    let chunkedSubmitted: QuestionnaireResponse | undefined;
    const chunked = overlay((response) => {
      chunkedSubmitted = response;
    });
    focusCustom(chunked, 2);
    chunked.handleInput("\u001b[200~pasted ");
    chunked.handleInput("text");
    chunked.handleInput("\u001b[201~");
    chunked.handleInput("\t");
    chunked.handleInput("\t");
    chunked.handleInput("\r");
    assert.deepEqual(chunkedSubmitted, submitted);
  });

  it("accepts ordinary multi-character, CJK, emoji, and Kitty printable input", () => {
    let submitted: QuestionnaireResponse | undefined;
    const view = singleOverlay(singleQuestionnaire(), (response) => {
      submitted = response;
    });

    focusCustom(view, 2);
    view.handleInput("你好😀");
    view.handleInput("\u001b[D");
    view.handleInput("🌟");
    view.handleInput("\u001b[97u");
    submitSingle(view);

    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{
          question_index: 0,
          answer: { type: "custom", value: { answer: "你好🌟a😀" } },
        }],
      },
    });
  });

  it("bounds pasted custom answers by Unicode scalar count", () => {
    let exact: QuestionnaireResponse | undefined;
    const exactView = singleOverlay(singleQuestionnaire(), (response) => {
      exact = response;
    });
    focusCustom(exactView, 2);
    const exactText = "😀".repeat(4096);
    exactView.handleInput(`\u001b[200~${exactText}\u001b[201~`);
    submitSingle(exactView);

    assert.equal(exact?.type, "submitted");
    if (exact?.type === "submitted") {
      const answer = exact.value.answers[0]?.answer;
      assert.equal(answer?.type, "custom");
      if (answer?.type === "custom") assert.equal([...answer.value.answer].length, 4096);
    }
  });

  for (const type of ["text", "custom"] as const) {
    it(`preserves an oversized ${type} draft through rejection and correction`, () => {
      const responses: QuestionnaireResponse[] = [];
      const spec = type === "custom" ? singleQuestionnaire() : singleQuestionnaire({
        header: "Notes", question: "Notes?", answer: { type: "text" },
      });
      const view = singleOverlay(spec, response => responses.push(response));
      if (type === "custom") focusCustom(view, 2);
      const valid = "😀".repeat(4094) + "e\u0301";
      view.handleInput(`\u001b[200~${valid}尾\u001b[201~`);
      submitSingle(view);
      assert.equal(responses.length, 0);
      assert.match(plainText(view.render(90).join("\n")), /4096 Unicode scalars/);
      view.handleInput(BACKSPACE);
      submitSingle(view);
      const answer = type === "custom" ? { type, value: { answer: valid } } : { type, value: { value: valid } };
      assert.deepEqual(responses, [{ type: "submitted", value: { answers: [{ question_index: 0, answer }] } }]);
    });
  }

  it("keeps maximum questionnaire content bounded and keeps the focused row visible", () => {
    const labels = ["A", "B", "C", "D"].map((prefix) => `${prefix}${"l".repeat(59)}`);
    const specification = singleQuestionnaire({
      question: "q".repeat(4096),
      header: "Maximum",
      answer: {
        type: "single_choice",
        options: labels.map((label, index) => ({
          label,
          description: `${index}${"d".repeat(1023)}`,
          ...(index === 0 ? { preview: "preview-000 " + "p".repeat(8192) } : {}),
        })),
        allow_custom: true,
      },
    });
    const view = singleOverlay(specification, () => {});
    view.setBodyHeight(16);

    for (let row = 0; row <= labels.length; row += 1) {
      const lines = view.render(56);
      assertBounded(lines, 56, 16);
      const focusedLines = lines.filter((line) => plainText(line).includes("›"));
      assert.equal(focusedLines.length, 1, "exactly one focused row is visible");
      if (row < labels.length) {
        assert.ok(plainText(focusedLines[0]!).includes(`${labels[row]![0]}lll`));
      }
      else assert.match(plainText(focusedLines[0]!), /Type something\./);
      if (row < labels.length) view.handleInput("\u001b[B");
    }

    view.handleInput("\t");
    const review = view.render(56);
    assertBounded(review, 56, 16);
    assert.match(plainText(review.join("\n")), /Review \/ submit/);
    assert.match(plainText(review.join("\n")), /Submit/);
  });

  it("supports bounded previews in both layouts and exposes later preview lines", () => {
    const preview = Array.from(
      { length: 400 },
      (_, index) => `preview-${String(index).padStart(3, "0")} ${"x".repeat(20)}`,
    ).join("\n").slice(0, 8192);
    const specification = singleQuestionnaire({
      question: "Which preview?",
      header: "Preview",
      answer: {
        type: "single_choice",
        options: [
        { label: "First", description: "First option.", preview },
        { label: "Second", description: "Second option." },
      ],
        allow_custom: true,
      },
    });
    const view = singleOverlay(specification, () => {});
    view.setBodyHeight(14);

    const narrow = view.render(56);
    assertBounded(narrow, 56, 14);
    assert.match(plainText(narrow.join("\n")), /Preview/);
    const wide = view.render(120);
    assertBounded(wide, 120, 14);
    assert.match(plainText(wide.join("\n")), /preview-000/);

    view.handleInput("\u001b[6~");
    const later = view.render(120);
    assertBounded(later, 120, 14);
    assert.notEqual(plainText(later.join("\n")), plainText(wide.join("\n")));
    assert.match(plainText(later.join("\n")), /preview-01[0-9]/);
  });

  it("keeps focus visible while independently paging previews in both layouts", () => {
    const preview = Array.from(
      { length: 400 },
      (_, index) => `preview-${String(index).padStart(3, "0")} ${"x".repeat(20)}`,
    ).join("\n").slice(0, 8192);

    for (const width of [120, 56]) {
      const view = singleOverlay(
        singleQuestionnaire({
          question: "Which preview should be inspected?",
          header: "Preview",
          answer: {
            type: "single_choice",
            options: [
            { label: "First option", description: "The initially focused option.", preview },
            { label: "Second option", description: "Another option with its own preview.", preview },
          ],
            allow_custom: true,
          },
        }),
        () => {},
      );
      view.setBodyHeight(14);

      const initial = view.render(width);
      assertBounded(initial, width, 14);
      assert.equal(
        initial.filter((line) => plainText(line).includes("›")).length,
        1,
      );
      assert.match(plainText(initial.join("\n")), /› .*First option/);
      assert.match(plainText(initial.join("\n")), /preview-000/);

      view.handleInput("\u001b[6~");
      const paged = view.render(width);
      assertBounded(paged, width, 14);
      assert.notDeepEqual(paged, initial, `PageDown should advance preview at width ${width}`);
      const pagedFocus = paged.filter((line) => plainText(line).includes("›"));
      assert.equal(pagedFocus.length, 1, "PageDown must not hide the focused row");
      assert.match(plainText(pagedFocus[0]!), /First option/);

      for (let page = 0; page < 100; page += 1) view.handleInput("\u001b[6~");
      const end = view.render(width);
      assertBounded(end, width, 14);
      assert.match(plainText(end.join("\n")), /lines \d+-\d+ of \d+/);
      assert.deepEqual(view.render(width), end, "PageDown at the end must be bounded");

      for (let page = 0; page < 100; page += 1) view.handleInput("\u001b[5~");
      const beginning = view.render(width);
      assertBounded(beginning, width, 14);
      assert.match(plainText(beginning.join("\n")), /preview-000/);

      view.handleInput("\u001b[6~");
      view.handleInput("\u001b[B");
      const secondOption = view.render(width);
      assertBounded(secondOption, width, 14);
      const secondFocus = secondOption.filter((line) => plainText(line).includes("›"));
      assert.equal(secondFocus.length, 1, "the newly focused row must remain visible");
      assert.match(plainText(secondFocus[0]!), /Second option/);
      assert.match(
        plainText(secondOption.join("\n")),
        /preview-000/,
        "moving focus must reset preview scrolling for the new option",
      );

      view.handleInput("\u001b[6~");
      view.handleInput("\t");
      const review = view.render(width);
      assertBounded(review, width, 14);
      assert.match(plainText(review.join("\n")), /Review \/ submit/);
      assert.match(plainText(review.join("\n")), /› .*Submit/);
    }
  });

  it("makes every numbered preview line reachable without page gaps", () => {
    const preview = Array.from(
      { length: 100 },
      (_, index) => `preview-${String(index).padStart(3, "0")}`,
    ).join("\n");

    for (const width of [120, 56]) {
      const view = singleOverlay(
        singleQuestionnaire({
          question: "Which numbered preview should be inspected?",
          header: "Preview",
          answer: {
            type: "single_choice",
            options: [
            { label: "First option", description: "The initially focused option.", preview },
            { label: "Second option", description: "Another preview-bearing option.", preview },
          ],
            allow_custom: true,
          },
        }),
        () => {},
      );
      view.setBodyHeight(14);

      let current = previewPage(view, width);
      const visited = new Set<number>();
      for (let page = 0; page < 100; page += 1) {
        assertBounded(current.lines, width, 14);
        assertFocusedOption(current, "First option");
        current.numbers.forEach((number) => visited.add(number));

        const before = current.lines;
        view.handleInput("\u001b[6~");
        const next = previewPage(view, width);
        if (next.lines.every((line, index) => line === before[index]) && next.lines.length === before.length) {
          break;
        }
        assert.ok(next.first > current.first, "PageDown must advance until the end");
        assert.ok(
          next.first <= current.last + 1,
          "PageDown must not skip a preview line between pages",
        );
        current = next;
      }

      assert.equal(current.numbers.at(-1), 99, "the final preview line must be visible");
      assert.equal(visited.size, 100, "the union of visited pages must contain every line");
      for (let number = 0; number < 100; number += 1) {
        assert.ok(visited.has(number), `preview-${String(number).padStart(3, "0")} must be reachable`);
      }

      const atEnd = view.render(width);
      view.handleInput("\u001b[6~");
      assert.deepEqual(view.render(width), atEnd, "PageDown at the end must be idempotent");

      for (let page = 0; page < 100; page += 1) {
        const before = previewPage(view, width);
        view.handleInput("\u001b[5~");
        const previous = previewPage(view, width);
        if (previous.lines.every((line, index) => line === before.lines[index]) && previous.lines.length === before.lines.length) {
          break;
        }
        assert.ok(
          previous.last + 1 >= before.first,
          "PageUp must not skip backward over a preview line",
        );
        assert.ok(previous.first < before.first, "PageUp must move toward the beginning");
        current = previous;
      }
      assert.equal(current.numbers[0], 0, "repeated PageUp must return to the first line");
      const atBeginning = view.render(width);
      view.handleInput("\u001b[5~");
      assert.deepEqual(view.render(width), atBeginning, "PageUp at the beginning must be idempotent");
    }
  });

  it("accounts for a wrapped wide intro and reconciles preview paging across resize", () => {
    const preview = Array.from(
      { length: 100 },
      (_, index) => `preview-${String(index).padStart(3, "0")}`,
    ).join("\n");
    const view = singleOverlay(
      singleQuestionnaire({
        question: ("A long wrapped question intro ".repeat(200)).slice(0, 4096),
        header: "Preview",
        answer: {
          type: "single_choice",
          options: [
          { label: "First option", description: "The initially focused option.", preview },
          { label: "Second option", description: "Another preview-bearing option.", preview },
        ],
          allow_custom: true,
        },
      }),
      () => {},
    );
    view.setBodyHeight(14);

    const initialWide = previewPage(view, 120);
    assertBounded(initialWide.lines, 120, 14);
    assertFocusedOption(initialWide, "First option");
    view.handleInput("\u001b[6~");
    const pagedWide = previewPage(view, 120);
    assertBounded(pagedWide.lines, 120, 14);
    assertFocusedOption(pagedWide, "First option");

    const pagedNarrow = previewPage(view, 56);
    assertBounded(pagedNarrow.lines, 56, 14);
    assertFocusedOption(pagedNarrow, "First option");
    view.handleInput("\u001b[5~");
    const backWide = previewPage(view, 120);
    assertBounded(backWide.lines, 120, 14);
    assertFocusedOption(backWide, "First option");
    assert.equal(backWide.numbers[0], 0, "PageUp after resizing must reach the first line");

    view.handleInput("\u001b[6~");
    view.handleInput("\u001b[B");
    const second = previewPage(view, 120);
    assertBounded(second.lines, 120, 14);
    assertFocusedOption(second, "Second option");
    assert.equal(second.numbers[0], 0, "changing focus must reset preview paging");

    view.handleInput("\t");
    const review = view.render(120).map(plainText);
    assertBounded(review, 120, 14);
    assert.ok(review.some((line) => line.includes("›") && line.includes("Submit")));
  });

  function typedOverlay(
    specification: QuestionnaireSpecification,
    requester: InteractionRequester = NATIVE_REQUESTER,
    onSubmit: (response: QuestionnaireResponse) => void = () => {},
  ): QuestionnaireOverlay {
    return new QuestionnaireOverlay({
      interactionId: "interaction-typed",
      questionnaire: specification,
      requester,
      onSubmit,
      onDecline: () => {},
      onInterrupt: () => {},
    });
  }

  function type(view: QuestionnaireOverlay, value: string): void {
    for (const scalar of value) view.handleInput(scalar);
  }

  it("names the MCP server that asked, and never labels a native prompt as MCP", () => {
    const mcp = typedOverlay(
      { questions: [{ question: "Which channel?", header: "Channel", answer: { type: "boolean" } }] },
      MCP_REQUESTER,
    );
    const rendered = plainText(mcp.render(80).join("\n"));
    assert.match(rendered, /Requested by MCP server: github/);
    assert.match(rendered, /Tool: create_issue/);
    assert.equal(mcp.popupTitle(), "MCP elicitation · github");

    const native = typedOverlay(
      { questions: [{ id: "channel_id", question: "Which channel?", header: "Channel", answer: { type: "boolean" } }] },
    );
    const nativeRendered = plainText(native.render(80).join("\n"));
    assert.doesNotMatch(nativeRendered, /MCP/);
    assert.match(nativeRendered, /Requested by ask_user_question/);
    assert.match(nativeRendered, /Question · "channel_id"/);
    assert.equal(native.popupTitle(), "Ask user · questionnaire");
  });

  it("renders a text question as an input field with no manufactured options", () => {
    let submitted: QuestionnaireResponse | undefined;
    const view = typedOverlay(
      {
        questions: [{
          question: "What is your GitHub username?",
          header: "Operator",
          answer: { type: "text", min_length: 1, max_length: 39 },
        }],
      },
      MCP_REQUESTER,
      (response) => {
        submitted = response;
      },
    );
    const rendered = plainText(view.render(80).join("\n"));
    assert.doesNotMatch(rendered, /Type something\./);
    assert.match(rendered, /Type your answer\./);
    assert.match(rendered, /1–39 characters/);

    type(view, "octocat");
    submitSingle(view);
    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{ question_index: 0, answer: { type: "text", value: { value: "octocat" } } }],
      },
    });
  });

  it("keeps an invalid numeric edit inside the interaction and submits a typed value", () => {
    const integerQuestionnaire: QuestionnaireSpecification = {
      questions: [{
        question: "How many attempts?",
        header: "Attempts",
        answer: { type: "integer", minimum: "1", maximum: "5" },
      }],
    };
    let submitted: QuestionnaireResponse | undefined;
    const fractional = typedOverlay(integerQuestionnaire, MCP_REQUESTER, (response) => {
      submitted = response;
    });
    type(fractional, "1.5");
    assert.match(plainText(fractional.render(80).join("\n")), /Enter a whole number\./);
    submitSingle(fractional);
    assert.equal(submitted, undefined, "an invalid draft never submits");
    fractional.handleInput("\t");
    assert.match(
      plainText(fractional.render(80).join("\n")),
      /Correct Attempts before submitting\./,
    );

    const outOfRange = typedOverlay(integerQuestionnaire, MCP_REQUESTER, () => {
      assert.fail("an out-of-range draft never submits");
    });
    type(outOfRange, "9");
    assert.match(plainText(outOfRange.render(80).join("\n")), /at most 5/);
    submitSingle(outOfRange);

    let valid: QuestionnaireResponse | undefined;
    const view = typedOverlay(integerQuestionnaire, MCP_REQUESTER, (response) => {
      valid = response;
    });
    type(view, "3");
    submitSingle(view);
    assert.deepEqual(valid, {
      type: "submitted",
      value: {
        answers: [{ question_index: 0, answer: { type: "integer", value: { value: "3" } } }],
      },
    });
  });

  it("keeps an exact whole number above the JavaScript safe range", () => {
    const ledgerQuestionnaire: QuestionnaireSpecification = {
      questions: [{
        question: "Which ledger entry?",
        header: "Ledger",
        answer: {
          type: "integer",
          minimum: "9007199254740992",
          maximum: "9223372036854775807",
        },
      }],
    };

    for (const exact of ["9007199254740993", "9223372036854775807"]) {
      let submitted: QuestionnaireResponse | undefined;
      const view = typedOverlay(ledgerQuestionnaire, MCP_REQUESTER, (response) => {
        submitted = response;
      });
      type(view, exact);
      submitSingle(view);
      assert.deepEqual(submitted, {
        type: "submitted",
        value: {
          answers: [{ question_index: 0, answer: { type: "integer", value: { value: exact } } }],
        },
      }, `${exact} must survive the client unchanged`);
      assert.notEqual(String(Number(exact)), exact);
    }

    for (const outside of ["9007199254740991", "9223372036854775808"]) {
      const view = typedOverlay(ledgerQuestionnaire, MCP_REQUESTER, () => {
        assert.fail(`${outside} is outside the declared range`);
      });
      type(view, outside);
      submitSingle(view);
    }

    // Fractional, exponential, signed-plus, and malformed drafts are refused.
    for (const malformed of ["1.5", "1e3", "+9007199254740993", "12abc", "-"]) {
      const view = typedOverlay(ledgerQuestionnaire, MCP_REQUESTER, () => {
        assert.fail(`${malformed} is not a whole number`);
      });
      type(view, malformed);
      assert.match(plainText(view.render(80).join("\n")), /Enter a whole number/);
      submitSingle(view);
    }

    const widest: QuestionnaireSpecification = {
      questions: [{
        question: "Which offset?",
        header: "Offset",
        answer: {
          type: "integer",
          minimum: "-9223372036854775808",
          maximum: "9223372036854775807",
        },
      }],
    };
    for (const extreme of ["-9223372036854775808", "9223372036854775807"]) {
      let submitted: QuestionnaireResponse | undefined;
      const view = typedOverlay(widest, MCP_REQUESTER, (response) => {
        submitted = response;
      });
      type(view, extreme);
      submitSingle(view);
      assert.deepEqual(
        submitted?.type === "submitted" ? submitted.value.answers[0]!.answer : undefined,
        { type: "integer", value: { value: extreme } },
      );
    }
    const overflow = typedOverlay(widest, MCP_REQUESTER, () => {
      assert.fail("an out-of-domain integer never submits");
    });
    type(overflow, "9223372036854775808");
    assert.match(plainText(overflow.render(80).join("\n")), /inside the 64-bit range/);
    submitSingle(overflow);
  });

  it("refuses a number the runtime could not represent exactly", () => {
    const view = typedOverlay(
      {
        questions: [{
          question: "How much?",
          header: "Amount",
          answer: { type: "number" },
        }],
      },
      MCP_REQUESTER,
      () => {
        assert.fail("an inexact number never submits");
      },
    );
    // The runtime's Number domain is the finite binary64, so this whole number
    // has no exact representation. The client refuses it rather than
    // submitting the rounded value the user did not type.
    type(view, "9007199254740993");
    assert.match(plainText(view.render(80).join("\n")), /represent exactly/);
    submitSingle(view);
  });

  it("refuses an inexact whole number however it is spelled", () => {
    // Every one of these spells the same integer, `2^53 + 1`, which binary64
    // cannot hold. Checking exactness only when the draft *looks* like a plain
    // integer let the decimal and exponent forms through, and `Number` then
    // rounded them to 9007199254740992 — a value the user never typed, which
    // the runtime could not detect because by then it was exact.
    const inexact = [
      "9007199254740993",
      "9007199254740993.0",
      "9.007199254740993e15",
      "90071992547409930e-1",
      "-9007199254740993",
      "-9007199254740993.0",
      "-9.007199254740993e15",
    ];
    for (const draft of inexact) {
      const view = typedOverlay(
        {
          questions: [{
            question: "How much?",
            header: "Amount",
            answer: { type: "number" },
          }],
        },
        MCP_REQUESTER,
        () => {
          assert.fail(`${draft} must never reach a submission`);
        },
      );
      type(view, draft);
      assert.match(
        plainText(view.render(80).join("\n")),
        /represent exactly/,
        `${draft} must be refused`,
      );
      submitSingle(view);
      view.handleInput("\t");
      assert.match(
        plainText(view.render(80).join("\n")),
        /Correct Amount before submitting\./,
      );
      assert.equal(
        Math.abs(Number(draft)),
        9007199254740992,
        `${draft} is exactly the class Number silently rounds`,
      );
    }
  });

  it("submits the exact binary64 value a whole-number spelling denotes", () => {
    // Each spelling denotes a whole number binary64 holds exactly, so the
    // submitted value is the same mathematical number the user entered — the
    // point of the exactness gate is that respelling never changes acceptance.
    const exact: Array<[draft: string, value: number]> = [
      ["9007199254740991", 9007199254740991],
      ["9007199254740992", 9007199254740992],
      ["9007199254740991.0", 9007199254740991],
      ["9007199254740992.0", 9007199254740992],
      ["9.007199254740991e15", 9007199254740991],
      ["9.007199254740992e15", 9007199254740992],
      ["-9007199254740992", -9007199254740992],
      ["-9007199254740992.0", -9007199254740992],
      ["-9.007199254740992e15", -9007199254740992],
      ["1.5e3", 1500],
      ["1500.0", 1500],
      ["-2.5e+4", -25000],
      // Fractional values keep the declared contract: the nearest binary64,
      // which is what a JSON number means at every stage of the pipeline.
      ["0.1", 0.1],
      ["1.5", 1.5],
      ["-2.75", -2.75],
      ["1e-6", 1e-6],
      ["1E-2", 0.01],
      [".5", 0.5],
      ["1.", 1],
    ];
    for (const [draft, value] of exact) {
      let submitted: QuestionnaireResponse | undefined;
      const view = typedOverlay(
        {
          questions: [{
            question: "How much?",
            header: "Amount",
            answer: { type: "number" },
          }],
        },
        MCP_REQUESTER,
        (response) => {
          submitted = response;
        },
      );
      type(view, draft);
      submitSingle(view);
      assert.deepEqual(submitted, {
        type: "submitted",
        value: {
          answers: [{
            question_index: 0,
            answer: { type: "number", value: { value: finiteNumberToWire(value) } },
          }],
        },
      }, `${draft} must submit exactly ${value}`);
      // And the wire spelling reconstructs the very same binary64: the value
      // the gate admitted is the value the runtime will read.
      const wire = (submitted as { value: { answers: Array<{ answer: { value: { value: string } } }> } })
        .value.answers[0]!.answer.value.value;
      assert.equal(finiteNumberFromWire(wire), value, `${draft} must survive its own wire form`);
    }
  });

  it("checks the declared bounds only after the value is known to be exact", () => {
    const bounded: QuestionnaireSpecification = {
      questions: [{
        question: "How much?",
        header: "Amount",
        answer: {
          type: "number",
          minimum: finiteNumberToWire(0),
          maximum: finiteNumberToWire(9007199254740992),
        },
      }],
    };
    const inexact = typedOverlay(bounded, MCP_REQUESTER, () => {
      assert.fail("an inexact draft never submits, in range or not");
    });
    type(inexact, "9007199254740993.0");
    const rendered = plainText(inexact.render(80).join("\n"));
    assert.match(rendered, /represent exactly/);
    assert.doesNotMatch(rendered, /at most/);
    submitSingle(inexact);

    const high = typedOverlay(bounded, MCP_REQUESTER, () => {
      assert.fail("an out-of-range draft never submits");
    });
    type(high, "9.007199254740994e15");
    assert.match(plainText(high.render(80).join("\n")), /at most/);
    submitSingle(high);
  });

  it("answers a Number question pinned to 2^63, the value JSON.stringify cannot spell", () => {
    // `2^63` is exactly representable in binary64 — it is a power of two — but
    // `JSON.stringify(2 ** 63)` prints `9223372036854776000`, a *different*
    // mathematical integer. The bound and the answer therefore cross this
    // protocol as canonical binary64 text, and the client never has to hope
    // that JavaScript's decimal rendering of a `number` preserved its
    // identity.
    const two63 = 2 ** 63;
    assert.equal(JSON.stringify(two63), "9223372036854776000");
    assert.notEqual(JSON.stringify(two63), "9223372036854775808");
    assert.equal(finiteNumberToWire(two63), "43e0000000000000");

    const pinned: QuestionnaireSpecification = {
      questions: [{
        question: "How much?",
        header: "Amount",
        answer: {
          type: "number",
          minimum: finiteNumberToWire(two63),
          maximum: finiteNumberToWire(two63),
        },
      }],
    };
    // The bound reaches the human as an ordinary decimal, never as the bits —
    // and as the decimal they can actually type: `String(2 ** 63)` is the
    // shortest *round-tripping* spelling, which this client refuses as a whole
    // number binary64 cannot hold.
    const shown = plainText(typedOverlay(pinned, MCP_REQUESTER).render(80).join("\n"));
    assert.match(shown, /Number between 9223372036854775808 and 9223372036854775808/);
    assert.doesNotMatch(shown, /43e0000000000000/);
    assert.equal(readNumberDraft(String(two63)).kind, "inexact");
    assert.deepEqual(readNumberDraft("9223372036854775808"), { kind: "value", value: two63 });

    let submitted: QuestionnaireResponse | undefined;
    const exact = typedOverlay(pinned, MCP_REQUESTER, (response) => {
      submitted = response;
    });
    type(exact, "9223372036854775808");
    submitSingle(exact);
    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{
          question_index: 0,
          answer: { type: "number", value: { value: "43e0000000000000" } },
        }],
      },
    });
    assert.equal(finiteNumberFromWire("43e0000000000000"), two63);

    // The next binary64 below the bound is an exact value that is simply out
    // of range. In this binade consecutive binary64 values are 1024 apart, so
    // it is `2^63 - 1024`, and the message is about the range.
    const below = typedOverlay(pinned, MCP_REQUESTER, () => {
      assert.fail("a value below the minimum never submits");
    });
    type(below, "9223372036854774784");
    assert.match(plainText(below.render(80).join("\n")), /at least/);
    submitSingle(below);

    // Neighbouring integers are not members of the domain at all, and the
    // domain question is answered first: `2^63 - 1` and `2^63 + 1` are odd
    // integers far past `2^53`, so no binary64 holds either. Reporting them as
    // out-of-range would be the wrong fact about the wrong value — each rounds
    // *to* `2^63`, so a client that converted before checking would have found
    // them perfectly in range.
    for (const inadmissible of ["9223372036854775807", "9223372036854775809"]) {
      const view = typedOverlay(pinned, MCP_REQUESTER, () => {
        assert.fail(`${inadmissible} is outside the Number domain and never submits`);
      });
      type(view, inadmissible);
      const rejected = plainText(view.render(80).join("\n"));
      assert.match(rejected, /represent exactly/, inadmissible);
      assert.doesNotMatch(rejected, /at most|at least/, inadmissible);
      assert.equal(Number(inadmissible), two63, `${inadmissible} rounds into range`);
      submitSingle(view);
    }
  });

  it("distinguishes an untouched text field from an explicitly empty one", () => {
    const optional: QuestionnaireSpecification = {
      questions: [{
        question: "Any note for the reviewer?",
        header: "Note",
        answer: { type: "text", min_length: 0 },
      }],
    };

    let untouched: QuestionnaireResponse | undefined;
    const idle = typedOverlay(optional, MCP_REQUESTER, (response) => {
      untouched = response;
    });
    submitSingle(idle);
    assert.deepEqual(untouched, { type: "submitted", value: { answers: [] } });

    let committed: QuestionnaireResponse | undefined;
    const explicit = typedOverlay(optional, MCP_REQUESTER, (response) => {
      committed = response;
    });
    explicit.handleInput("\r");
    explicit.handleInput("\t");
    assert.match(plainText(explicit.render(80).join("\n")), /\(empty\)/);
    explicit.handleInput("\r");
    assert.deepEqual(committed, {
      type: "submitted",
      value: {
        answers: [{ question_index: 0, answer: { type: "text", value: { value: "" } } }],
      },
    });

    let erased: QuestionnaireResponse | undefined;
    const cleared = typedOverlay(optional, MCP_REQUESTER, (response) => {
      erased = response;
    });
    type(cleared, "x");
    cleared.handleInput(BACKSPACE);
    submitSingle(cleared);
    assert.deepEqual(erased, {
      type: "submitted",
      value: {
        answers: [{ question_index: 0, answer: { type: "text", value: { value: "" } } }],
      },
    });

    let typed: QuestionnaireResponse | undefined;
    const filled = typedOverlay(optional, MCP_REQUESTER, (response) => {
      typed = response;
    });
    type(filled, "looks good");
    submitSingle(filled);
    assert.deepEqual(typed, {
      type: "submitted",
      value: {
        answers: [{ question_index: 0, answer: { type: "text", value: { value: "looks good" } } }],
      },
    });
  });

  it("cannot submit an empty text answer below a positive minimum length", () => {
    const required: QuestionnaireSpecification = {
      questions: [{
        question: "What is the ticket id?",
        header: "Ticket",
        answer: { type: "text", min_length: 1 },
      }],
    };
    const view = typedOverlay(required, MCP_REQUESTER, () => {
      assert.fail("an empty answer never submits below a positive minimum");
    });
    view.handleInput("\r");
    assert.match(plainText(view.render(80).join("\n")), /Enter at least 1 characters\./);
    submitSingle(view);
    view.handleInput("\t");
    assert.match(plainText(view.render(80).join("\n")), /Correct Ticket before submitting\./);
  });

  it("submits a boolean as true/false while displaying Yes/No", () => {
    for (const [row, value] of [[0, true], [1, false]] as const) {
      let submitted: QuestionnaireResponse | undefined;
      const view = typedOverlay(
        { questions: [{ question: "Notify?", header: "Notify", answer: { type: "boolean" } }] },
        MCP_REQUESTER,
        (response) => {
          submitted = response;
        },
      );
      const rendered = plainText(view.render(80).join("\n"));
      assert.match(rendered, /Yes/);
      assert.match(rendered, /No/);
      for (let index = 0; index < row; index += 1) view.handleInput("\u001b[B");
      view.handleInput("\r");
      submitSingle(view);
      assert.deepEqual(submitted, {
        type: "submitted",
        value: {
          answers: [{ question_index: 0, answer: { type: "boolean", value: { value } } }],
        },
      });
    }
  });

  it("offers no custom-answer row for a bounded MCP choice", () => {
    const view = typedOverlay(
      {
        questions: [{
          question: "Which channel?",
          header: "Channel",
          answer: {
            type: "single_choice",
            options: [
              { label: "stable", description: "MCP value: \"stable\"" },
              { label: "beta", description: "MCP value: \"beta\"" },
            ],
            allow_custom: false,
          },
        }],
      },
      MCP_REQUESTER,
    );
    const rendered = plainText(view.render(80).join("\n"));
    assert.doesNotMatch(rendered, /Type something\./);
    view.handleInput("\u001b[B");
    view.handleInput("\u001b[B");
    const focused = view.render(80).filter((line) => plainText(line).includes("›"));
    assert.equal(focused.length, 1);
    assert.match(plainText(focused[0]!), /beta/);
  });

  it("shows multi-select bounds, refuses to exceed them, and blocks a short submission", () => {
    let submitted: QuestionnaireResponse | undefined;
    const view = typedOverlay(
      {
        questions: [{
          question: "Which regions?",
          header: "Regions",
          answer: {
            type: "multi_choice",
            options: [
              { label: "eu", description: "Europe." },
              { label: "us", description: "Americas." },
              { label: "ap", description: "Asia-Pacific." },
            ],
            min_selected: 2,
            max_selected: 2,
            allow_custom: false,
          },
        }],
      },
      MCP_REQUESTER,
      (response) => {
        submitted = response;
      },
    );
    assert.match(plainText(view.render(80).join("\n")), /Select exactly 2/);

    view.handleInput(" ");
    submitSingle(view);
    assert.equal(submitted, undefined);

    view.handleInput("\u001b[B");
    view.handleInput(" ");
    view.handleInput("\u001b[B");
    view.handleInput(" ");
    submitSingle(view);
    assert.deepEqual(submitted, {
      type: "submitted",
      value: {
        answers: [{
          question_index: 0,
          answer: { type: "options", value: { option_indices: [0, 1] } },
        }],
      },
    });
  });
});

describe("readNumberDraft", () => {
  it("reads the value a decimal spelling denotes, not the value Number() lands on", () => {
    // The runtime's Number domain is the finite binary64. A *fractional*
    // decimal means the nearest binary64 — that is what a JSON number means
    // everywhere. A *whole* decimal names one specific integer, and the one
    // binary64 cannot hold is refused rather than rounded, on the value and
    // never on the spelling: `9007199254740993`, `9007199254740993.0` and
    // `9.007199254740993e15` are one case, decided identically.
    const cases: Array<[draft: string, expected: number | "malformed" | "not-finite" | "inexact"]> = [
      ["0", 0],
      ["-0", -0],
      ["1", 1],
      ["-1", -1],
      ["9007199254740991", 9007199254740991],
      ["9007199254740992", 9007199254740992],
      ["-9007199254740992", -9007199254740992],
      ["9007199254740993", "inexact"],
      ["-9007199254740993", "inexact"],
      // The same integers written with a decimal point. These are the
      // spellings a lexical `^-?\d+$` exactness check could not see.
      ["9007199254740991.0", 9007199254740991],
      ["9007199254740992.0", 9007199254740992],
      ["9007199254740993.0", "inexact"],
      ["-9007199254740993.0", "inexact"],
      ["9007199254740993.00000", "inexact"],
      ["9.007199254740991e15", 9007199254740991],
      ["9.007199254740992e15", 9007199254740992],
      ["9.007199254740993e15", "inexact"],
      ["-9.007199254740993e15", "inexact"],
      ["90071992547409930e-1", "inexact"],
      ["900719925474099300e-2", "inexact"],
      ["9007199254740994", 9007199254740994],
      ["9007199254740994.0", 9007199254740994],
      ["18014398509481984", 18014398509481984],
      ["18014398509481985", "inexact"],
      ["-18014398509481985", "inexact"],
      // Ordinary fractions keep the declared binary64 meaning.
      ["0.1", 0.1],
      ["1.5", 1.5],
      ["-2.75", -2.75],
      ["1e-6", 1e-6],
      ["1E-2", 0.01],
      [".5", 0.5],
      ["1.", 1],
      ["-2.5e+4", -25000],
      ["1.5e3", 1500],
      ["1500.0", 1500],
      ["1e3", 1000],
      // A fraction that is not whole is never subject to the whole-number
      // rule, even where its nearest binary64 happens to be an integer.
      ["9007199254740992.4", 9007199254740992],
      ["1e400", "not-finite"],
      ["-1e400", "not-finite"],
      // Zero absorbs any exponent, and an underflowing fraction is the
      // nearest binary64 like every other fraction.
      ["0e999999999", 0],
      ["1e-999999999999", 0],
      ["", "malformed"],
      [".", "malformed"],
      ["-", "malformed"],
      ["e3", "malformed"],
      ["+1", "malformed"],
      ["1e", "malformed"],
      ["1.2.3", "malformed"],
      ["12abc", "malformed"],
      ["0x10", "malformed"],
      ["Infinity", "malformed"],
      ["NaN", "malformed"],
    ];

    for (const [draft, expected] of cases) {
      const reading = readNumberDraft(draft);
      if (typeof expected === "string") {
        assert.equal(reading.kind, expected, `${JSON.stringify(draft)} must read as ${expected}`);
        continue;
      }
      assert.equal(reading.kind, "value", `${JSON.stringify(draft)} must read as a value`);
      assert.equal(
        reading.kind === "value" ? reading.value : undefined,
        expected,
        `${JSON.stringify(draft)} must denote ${expected}`,
      );
    }
  });

  it("decides the same integer identically however it is spelled", () => {
    // The invariant the repair exists for: acceptance is a property of the
    // number, so no lexical form is a way around the domain.
    const spellings = (digits: string): string[] => [
      digits,
      `${digits}.0`,
      `${digits}.000`,
      `${digits}0e-1`,
      `${digits.slice(0, 1)}.${digits.slice(1)}e${digits.length - 1}`,
    ];
    for (const digits of ["9007199254740991", "9007199254740992", "9007199254740994"]) {
      for (const draft of spellings(digits)) {
        const reading = readNumberDraft(draft);
        assert.equal(reading.kind, "value", `${draft} must be accepted like ${digits}`);
        assert.equal(
          reading.kind === "value" ? reading.value : undefined,
          Number(digits),
          `${draft} must denote ${digits}`,
        );
      }
    }
    for (const digits of ["9007199254740993", "18014398509481985"]) {
      for (const draft of [...spellings(digits), ...spellings(`-${digits}`).slice(0, 4)]) {
        assert.equal(readNumberDraft(draft).kind, "inexact", `${draft} must be refused like ${digits}`);
      }
    }
  });
});

describe("shared numeric answer contract", () => {
  it("refuses inexact whole numbers however spelled and accepts exact or fractional values", () => {
    const number = { type: "number" } as const;
    for (const draft of ["9007199254740993", "9007199254740993.0", "9.007199254740993e15"]) {
      assert.deepEqual(readScalarAnswer(number, draft), { kind: "rejected", reason: "inexact" }, draft);
      assert.equal(scalarValidationError(number, draft), "Enter a number this runtime can represent exactly.", draft);
    }
    assert.deepEqual(readScalarAnswer(number, "9223372036854775808"), { kind: "answer", answer: { type: "number", value: { value: "43e0000000000000" } } });
    assert.equal(scalarValidationError(number, "9223372036854775808"), undefined);
    assert.deepEqual(readScalarAnswer(number, "1.25"), { kind: "answer", answer: { type: "number", value: { value: "3ff4000000000000" } } });
    assert.equal(scalarValidationError(number, "1.25"), undefined);
  });

  it("submits only the canonical integer text the native parse accepts", () => {
    const integer = { type: "integer", minimum: "-5", maximum: "9223372036854775807" } as const;
    assert.deepEqual(readScalarAnswer(integer, " 9007199254740993 "), { kind: "answer", answer: { type: "integer", value: { value: "9007199254740993" } } });
    for (const draft of ["007", "-0", "+1", "1.0", "1e3", ""]) {
      assert.deepEqual(readScalarAnswer(integer, draft), { kind: "rejected", reason: "malformed" }, draft);
    }
    assert.deepEqual(readScalarAnswer(integer, "9223372036854775808"), { kind: "rejected", reason: "out-of-range" });
    assert.deepEqual(readScalarAnswer(integer, "-6"), { kind: "rejected", reason: "below-minimum", bound: "-5" });
    assert.equal(scalarValidationError(integer, "-6"), "Enter a whole number at least -5.");
  });
});

it("shows the MCP destination as plain text and keeps opening distinct from settlement", () => {
  const url = "https://signin.example.test/login?state=123";
  const opened: string[] = [];
  let dismissals = 0;
  const view = new QuestionnaireOverlay({
    interactionId: "external",
    opener: { command: "browser", launch: async (_, href) => { opened.push(href); return 0; } },
    requester: MCP_REQUESTER,
    questionnaire: singleQuestionnaire({
      header: "External link", question: "Sign in",
      answer: { type: "single_choice", external_url: url, allow_custom: false,
        options: [{ label: "Completed", description: "Finished in my browser." }] },
    }),
    onSubmit: () => assert.fail("unexpected submission"),
    onDecline: () => { dismissals++; },
    onInterrupt: () => assert.fail("unexpected interrupt"),
  });
  assert.match(view.popupFooter().join(" "), /open in browser/);
  assert.ok(view.render(120).map(plainText).join("\n").includes(url));
  view.setBodyHeight(3);
  view.render(24);
  view.handleInput("o");
  assert.deepEqual(opened, []);
  view.setBodyHeight(4);
  const wide = view.render(120).map(plainText).join("\n");
  assert.ok(wide.includes("Sign in"), wide);
  view.handleInput("\u001b[6~");
  assert.ok(view.render(120).map(plainText).join("").includes(url));
  view.handleInput("\u001b[5~");
  const compact = view.render(24).map(plainText).join("\n");
  assert.ok(compact.includes("Sign in"), compact);
  assert.ok(compact.includes("signin.example.test"), compact);
  view.handleInput("\u001b[6~");
  assert.ok(view.render(24).map(plainText).join("").includes("https://signin"));
  view.handleInput("\u001b[6~");
  assert.ok(view.render(24).map(plainText).join("").includes("state=123"));
  view.handleInput("o");
  assert.deepEqual(opened, [url]);
  assert.equal(dismissals, 0);
  view.handleInput("\u001b");
  assert.equal(dismissals, 1);
  assert.match(scalarValidationError({ type: "text", format: "email" }, "bad@@example.org")!, /email/);
  assert.equal(scalarValidationError({ type: "text", format: "email" }, "a+b@example.org"), undefined);
});

it("keeps native recommendations as drafts, submits tab indices and accepts a custom replacement", () => {
  const spec: QuestionnaireSpecification = { questions: [
    { header: "Review", question: "Choose a review", answer: { type: "single_choice", allow_custom: true,
      options: [{ label: "Quick (Recommended)", description: "Check changed files" }, { label: "Full", description: "" }] } },
    { header: "notes", question: "Any constraints?", answer: { type: "text" } },
  ] };
  const responses: QuestionnaireResponse[] = [];
  const view = singleOverlay(spec, reply => responses.push(reply));
  const first = view.render(100).map(plainText).join("\n");
  assert.match(first, /\[Review\].*notes/);
  assert.match(first, /●.*Quick/);
  assert.match(first, /Check changed files/);
  assert.deepEqual(responses, []);
  focusCustom(view, 2);
  view.handleInput("Other");
  view.handleInput("\t");
  assert.match(view.render(100).map(plainText).join("\n"), /Review.*\[notes\]/);
  submitSingle(view);
  assert.deepEqual(responses, [{ type: "submitted", value: { answers: [
    { question_index: 0, answer: { type: "custom", value: { answer: "Other" } } },
  ] } }]);
});

it("selects native multi-choice recommendations only for native questions", () => {
  const spec = singleQuestionnaire(questionnaire().questions[1]!);
  const answer = spec.questions[0]!.answer;
  assert.equal(answer.type, "multi_choice");
  answer.options[1]!.label = "Comments (Recommended)";
  for (const requester of [NATIVE_REQUESTER, MCP_REQUESTER]) {
    const responses: QuestionnaireResponse[] = [];
    const view = new QuestionnaireOverlay({ interactionId: "choices", questionnaire: spec, requester,
      onSubmit: reply => responses.push(reply), onDecline() {}, onInterrupt() {} });
    assert.deepEqual(responses, []);
    if (requester === MCP_REQUESTER) view.handleInput(" ");
    submitSingle(view);
    assert.deepEqual(responses, [{ type: "submitted", value: { answers: [
      { question_index: 0, answer: { type: "options", value: { option_indices: [requester === MCP_REQUESTER ? 0 : 1] } } },
    ] } }]);
  }
});
