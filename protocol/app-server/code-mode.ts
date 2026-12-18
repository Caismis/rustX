import type { CheckpointPageItem, CodeModeChild, RuntimeClientToolOccurrence } from './v101.ts';

export const CODE_MODE_TOOL_ID = 'tool-codemode';
export const CODE_MODE_PAGE_SIZE = 20;

export function codeModeDomain(occurrence: RuntimeClientToolOccurrence) {
  const locator = occurrence.locator;
  if (locator.type === 'by_workflow_delivery') throw new Error('Code Mode requires a message locator.');
  const owner = locator.type === 'by_message_id' ? `message:${locator.message_id}` : `ledger:${locator.position}`;
  return `messages.${owner}.code-mode:${occurrence.block_index}`;
}

export function codeModeSource(argumentsText: string): string | undefined {
  try {
    const value: unknown = JSON.parse(argumentsText);
    return typeof value === 'object' && value !== null && 'code' in value && typeof value.code === 'string' ? value.code : undefined;
  } catch {
    return undefined;
  }
}

export function codeModeChild(item: CheckpointPageItem): CodeModeChild {
  const value = item.value;
  if (item.deferred || typeof value !== 'object' || value === null || !('sequence' in value) || !('name' in value) || !('state' in value)
      || !Number.isSafeInteger(value.sequence) || item.identity !== String(value.sequence) || typeof value.name !== 'string'
      || typeof value.state !== 'object' || value.state === null || !('type' in value.state)
      || !['prepared', 'running', 'settled', 'control_failed'].includes(String(value.state.type))) {
    throw new Error('Invalid Code Mode child observation.');
  }
  return value as CodeModeChild;
}
