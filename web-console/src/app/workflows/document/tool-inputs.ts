import { positiveSeconds } from '../../../../../protocol/app-server/seconds';
import type { NodeDefinition, Value } from './model';
import { schemaObject } from './schema';

const defaultBashSeconds = 120;
type Selector = Extract<NodeDefinition, { type: 'tool' }>['selector'];
export const fixedBash = (selector: Selector) => selector.origin === 'builtin' && selector.name === 'bash';

/** Only called when choosing a tool, never while opening a document. */
export function selectedInputs(selector: Selector, input: Value = { type: 'object', fields: {} }): Value {
  if (!fixedBash(selector)) return input;
  if (input.type === 'object') {
    const fields = bashFields(input.fields);
    if (!Object.keys(fields).length) return { type: 'literal', value: { timeout_seconds: defaultBashSeconds } };
    return { type: 'object', fields: { timeout_seconds: { type: 'literal', value: defaultBashSeconds }, ...fields } };
  }
  const literal = input.type === 'literal' && schemaObject(input.value);
  if (!literal) return input;
  return { type: 'literal', value: { timeout_seconds: defaultBashSeconds, ...bashFields(literal) } };
}

function bashFields<T>(values: Record<string, T>): Record<string, T> {
  return Object.fromEntries(Object.entries(values).filter(([name]) =>
    name === 'command' || name === 'description' || name === 'timeout_seconds'));
}

export function bashSeconds(text: string): number | undefined {
  const seconds = positiveSeconds(text.trim());
  if (!seconds) return;
  const value = Number(seconds);
  if (String(value) === seconds && (!Number.isInteger(value) || Number.isSafeInteger(value))) return value;
}
