import { replaceFromSnapshot } from "../../src/presentation/projection.ts";
import { banded } from '../../src/ui/components/transcript-block.ts';
import type { PresentationState } from "../../src/presentation/state.ts";
import type { RuntimeClientSnapshot } from "../../src/protocol/app-server.ts";
import {
  type TranscriptBlock,
  renderTranscript,
} from "../../src/ui/components/transcript.ts";
import {
  type PresentationPreferences,
  defaultPreferences,
} from "../../src/ui/preferences.ts";
import { plainText } from "../../src/ui/theme.ts";
import { runtimeCursor, snapshot } from "./fixtures.ts";

export { plainText as plain };

export function stateOf(
  overrides: Parameters<typeof snapshot>[0] = {},
): PresentationState {
  return replaceFromSnapshot(snapshot(overrides), runtimeCursor(0));
}

export function prefs(
  overrides: Partial<PresentationPreferences> = {},
): PresentationPreferences {
  return { ...defaultPreferences(), ...overrides };
}

export function blockText(block: TranscriptBlock): string {
  if (block.kind === 'compaction') return banded(block).render(80).map(plainText).join('\n');
  return plainText(block.kind === "markdown" ? block.markdown : block.text);
}

/** The whole transcript as plain text blocks. */
export function transcriptText(
  state: PresentationState,
  preferences: PresentationPreferences = defaultPreferences(),
): string[] {
  return renderTranscript(state, preferences).map(blockText);
}

/** The whole transcript as one plain string. */
export function transcriptString(
  state: PresentationState,
  preferences: PresentationPreferences = defaultPreferences(),
): string {
  return transcriptText(state, preferences).join("\n---\n");
}
