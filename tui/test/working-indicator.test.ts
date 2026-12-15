/**
 * The working indicator follows the native Thread status: active work animates,
 * waiting for a human is a still line, and idle shows nothing.
 */

import assert from "node:assert/strict";
import { it, mock } from "node:test";
import type { TUI } from "@earendil-works/pi-tui";

import type { ThreadStatusEntry } from "../../protocol/app-server/v93.ts";
import { ConversationView } from "../src/ui/conversation-view.ts";
import { plainText } from "../src/ui/theme.ts";
import { prefs, stateOf } from "./support/render.ts";

function screen(status: ThreadStatusEntry["status"]): string[] {
  const tui = { terminal: { columns: 80 }, requestRender() {} } as unknown as TUI;
  const view = new ConversationView(tui);
  view.render(stateOf(), {
    threadStatus: { threadId: "t", revision: "1", status, runtimeIncarnation: "1" },
    preferences: prefs(), sessionInfo: undefined, workspace: undefined,
    selectedAgentId: undefined, interactionFocus: undefined, collections: undefined,
  });
  const frames = [view.activity.render(80).map(plainText).join("\n")];
  mock.timers.tick(1000);
  frames.push(view.activity.render(80).map(plainText).join("\n"));
  view.stop();
  return frames;
}

it("animates active work and keeps waiting for a human still", () => {
  mock.timers.enable({ apis: ["setInterval"] });
  try {
    const [first, later] = screen({ type: "active", activeFlags: [] });
    assert.match(first!, /Working…/);
    assert.notEqual(first, later, "work advances the spinner");

    for (const [flags, label] of [
      [["waitingOnApproval"], "Waiting for approval"],
      [["waitingOnUserInput"], "Waiting for user input"],
    ] as const) {
      const [shown, after] = screen({ type: "active", activeFlags: [...flags] });
      assert.equal(shown!.trim(), label);
      assert.equal(after, shown, `${label} has no animation`);
    }

    assert.equal(screen({ type: "idle" })[0]!.trim(), "");
  } finally {
    mock.timers.reset();
  }
});
