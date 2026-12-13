import { expect, it } from 'vitest';
import { modelToolCall, parseModelToolCall } from '../../protocol/app-server/model-tool-call';
import { traceProgram } from '../src/client/trace-content';
import { toolCard } from '../src/bindings/tools';
import { nativeTool } from './native-tool-cases';

it('reads flat arguments without unwrapping nested business fields', () => {
  const business = { arguments: { query: 'source', elevation_reason: 'business value' }, command: 'flat invocation' };
  expect(modelToolCall(business)?.arguments).toEqual(business);
  expect(parseModelToolCall(JSON.stringify(business))?.arguments).toEqual(business);
  for (const raw of ['', '{"arguments":', 'null', '[]']) expect(parseModelToolCall(raw)).toBeUndefined();
});

it('keeps source and diff fields inside business arguments and metadata outside them', () => {
  const bash = nativeTool('tool-bash', 'bash', { command: 'printf actual', description: 'Actual source', run_in_background: true }, []);
  bash.state = { type: 'running', arguments: JSON.stringify({ command: 'printf actual', description: 'Actual source', run_in_background: false }) };
  expect(toolCard(bash)).toMatchObject({ input: 'printf actual', summary: 'Actual source', background: false });
  bash.state = { type: 'running', arguments: JSON.stringify({ command: 'printf actual', run_in_background: true }) };
  expect(toolCard(bash).background).toBe(true);
  const edit = nativeTool('tool-edit', 'edit', { path: 'report.md', edits: [{ oldText: 'before', newText: 'after' }] }, []);
  expect(toolCard(edit)).toMatchObject({ path: 'report.md', diffs: [{ path: 'report.md', oldText: 'before', newText: 'after' }] });
});

it('uses the same flat arguments for deferred Trace source extraction', () => {
  const wire = { command: 'printf canonical', arguments: { command: 'nested business field' } };
  expect(traceProgram('tool-bash', wire)).toMatchObject({ field: 'command', language: 'shell', text: { text: 'printf canonical' } });
  expect(traceProgram('tool-write', { content: 'fn main() {}', path: 'main.rs' })).toMatchObject({ field: 'content', text: { text: 'fn main() {}' } });
  expect(traceProgram('tool-bash', { arguments: { command: 'nested invocation' } })).toBeUndefined();
  expect(traceProgram('mcp-write', wire)).toBeUndefined();
});
