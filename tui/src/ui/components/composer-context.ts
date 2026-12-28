import { truncateToWidth } from "@earendil-works/pi-tui";
import type { PresentationState } from "../../presentation/state.ts";
import { isAttemptActive } from "../../presentation/state.ts";
import type { ComposerDraft } from "../composer-draft.ts";
import { sanitizeField } from "../../sanitize.ts";
import { pendingText, queuedHumanInput } from "./pending-input.ts";

/** Small native queue viewport above Pi's height-bounded editor. */
export class ComposerContext {
  readonly #facts: () => { state?: PresentationState; draft: ComposerDraft };
  constructor(facts: () => { state?: PresentationState; draft: ComposerDraft }) { this.#facts = facts; }
  invalidate(): void {}
  render(width: number): string[] {
    const { state, draft } = this.#facts();
    if (!state) return [];
    const rows: string[] = [];
    const senders = new Map<string, { name: string; count: number }>();
    for (const { message: { source } } of state.inbound.pending ?? []) {
      if (typeof source !== "object" || !("session" in source)) continue;
      const { session_id, name } = source.session;
      senders.set(session_id, { name, count: (senders.get(session_id)?.count ?? 0) + 1 });
    }
    for (const [id, { name, count }] of senders) {
      rows.push(`Queued ${count} · Session · ${sanitizeField(name)} · ${sanitizeField(id)}`);
    }
    const pending = (state.inbound.pending ?? []).filter(queuedHumanInput);
    if (pending.length) {
      rows.push(`Queued ${pending.length} · /queue edit/remove${isAttemptActive(state) ? "/steer" : ""}`);
      rows.push(`↳ ${pendingText(pending[0]!).replaceAll("\n", " ↵ ")}`);
    }
    const prefix = draft.tail ? draft.blocks?.filter(block => block.type === "text").map(block => block.text).join("") : "";
    const names = draft.uploadNames;
    if (names.length || prefix) {
      const files = names.length ? `: ${names.join(", ")}` : "";
      const text = prefix ? ` · preceding text: ${prefix.replaceAll("\n", " ↵ ")}` : "";
      rows.push(`${names.length} Session attachment(s)${files}${text}`);
    }
    rows.push(isAttemptActive(state) ? "Enter Steer · Tab Queue · Esc Interrupt" : "Enter Send · Ctrl+P commands · Ctrl+R history");
    return rows.map(row => truncateToWidth(row, Math.max(1, width)));
  }
}
