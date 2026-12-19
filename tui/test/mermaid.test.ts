import assert from "node:assert/strict";
import { it } from "node:test";
import { banded } from "../src/ui/components/transcript-block.ts";
import { renderTranscript } from "../src/ui/components/transcript.ts";
import { plainText, role } from "../src/ui/theme.ts";
import { assistantBlocks, assistantMessage, userMessage } from "./support/fixtures.ts";
import { prefs, stateOf } from "./support/render.ts";

const graph = "~~~Mermaid title\nflowchart LR\n A[Start] --> B[Done]\n~~~";
const compact = (lines: string[]) => lines.map(plainText).join(" ").replace(/\s+/g, " ");

it("fits user and assistant diagrams to the padded terminal and relays out on resize", () => {
  const state = stateOf({ messages: [userMessage("u", graph), assistantMessage("a", graph)] });
  const blocks = renderTranscript(state, prefs());
  assert.equal(blocks.length, 2);
  for (const block of blocks) {
    const component = banded(block);
    assert.match(compact(component.render(23)), /│ Start ├───▶│ Done │/);
    const narrow = compact(component.render(22));
    assert.match(narrow, /flowchart LR/);
    assert.match(narrow, /needs 21 columns, 20 available/);
    assert.match(compact(component.render(23)), /│ Start ├───▶│ Done │/);
  }
});

it("draws partial streams quietly and explains incomplete settled source before width", () => {
  const markdown = "```mermaid\ngraph TD\n A[Start --> B";
  const source = { kind: "markdown", key: "m", markdown } as const;
  const live = banded({ ...source, diagrams: "streaming" });
  assert.match(compact(live.render(80)), /│ Start --> B │/);
  assert.doesNotMatch(compact(live.render(12)), /not rendered/);
  const final = banded({ ...source, diagrams: "final" });
  assert.match(compact(final.render(14)), /graph TD .*missing its closing/);
  assert.ok(final.render(90).join("").includes(role.warning("Mermaid diagram not rendered: node \"A\": label is missing its closing `]`")));
});

it("leaves reasoning, nested fences and unsupported blocks as source", () => {
  const state = stateOf({ messages: [assistantBlocks("a", [
    { type: "reasoning", text: graph },
    { type: "text", text: graph.replace(/^/gm, "> ") + "\n\n```mermaid\nunknown\n```" },
  ])] });
  const blocks = renderTranscript(state, prefs({ reasoningVisible: true }));
  const rendered = compact(blocks.flatMap(block => banded(block).render(80)));
  assert.equal(rendered.match(/flowchart LR/g)?.length, 2);
  assert.match(rendered, /unknown/);
  assert.doesNotMatch(rendered, /▶|not rendered/);
});
