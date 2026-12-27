import { translator } from '../src/locale/translation';
import { insertNode } from '../src/app/workflows/document/commands';
import { bashSeconds, selectedInputs } from '../src/app/workflows/document/tool-inputs';
import { chosenNode } from '../src/app/workflows/ui/editor/NodeChooser';
import { rootBlock } from './workflow-root';
import { expect, it, vi } from 'vitest';
import type { WorkflowToolCatalogCursor, WorkflowToolSource } from '../../protocol/app-server/v105';
import { readToolCatalog, type ToolCatalogPage } from '../../protocol/app-server/tool-catalog';
import { ToolCatalogReads } from '../src/client/tool-catalog';

it('collects every page of one source before exposing the complete catalog', async () => {
  const source: WorkflowToolSource = { source_id: 'large', kind: 'mcp', scope: 'user', state: 'listed', tools: Array.from({ length: 128 }, (_, index) => ({ name: `tool_${index}`, description: '', input_schema: { type: 'object' }, result: { type: 'text' } })) };
  const toolCatalog = vi.fn(async (_source?: string, cursor?: WorkflowToolCatalogCursor | null) => {
    const offset = cursor?.offset ?? 0;
    return { sources: [{ ...source, tools: source.tools.slice(offset, offset + 17) }], next: offset + 17 < source.tools.length ? { offset: offset + 17, version: '1', domain: 'a'.repeat(64) } : null };
  });
  const result = await readToolCatalog({ toolCatalog }, 'large');
  expect(result.sources).toEqual([source]);
  expect(toolCatalog.mock.calls.map(([source, cursor]) => [source, cursor?.offset ?? 0])).toEqual([0, 17, 34, 51, 68, 85, 102, 119].map(offset => ['large', offset]));
});

it('rejects a changed or non-advancing continuation without exposing partial choices', async () => {
  const listed: WorkflowToolSource = { source_id: 'large', kind: 'mcp', scope: 'user', state: 'listed', tools: [] };
  for (const next of [{ offset: 17, version: '1', domain: 'a'.repeat(64) }, { offset: 34, version: '2', domain: 'a'.repeat(64) }, { offset: 34, version: '1', domain: 'b'.repeat(64) }]) {
    let calls = 0;
    await expect(readToolCatalog({ toolCatalog: async () => ({ sources: [listed], next: calls++ === 0 ? { offset: 17, version: '1', domain: 'a'.repeat(64) } : next }) }, 'large')).rejects.toThrow('Invalid Tool catalog continuation');
    expect(calls).toBe(2);
  }
});

it('does not request another MCP catalog page after the discovery owner is retired', async () => {
  let active = true;
  const toolCatalog = vi.fn(async () => {
    active = false;
    return { sources: [], next: { offset: 17, version: '1', domain: 'a'.repeat(64) } };
  });
  await expect(readToolCatalog({ toolCatalog }, 'shared', 'workspace', { owns: () => active })).rejects.toThrow('Tool catalog request superseded');
  expect(toolCatalog).toHaveBeenCalledTimes(1);
});

it('shares a listing within one scope, cancels only the last reader, and expires committed results', async () => {
  vi.useFakeTimers();
  try {
    const reads = new ToolCatalogReads();
    const listed: WorkflowToolSource = { source_id: 'notes', kind: 'mcp', scope: 'user', state: 'listed', tools: [] };
    const pending: { signal?: AbortSignal; resolve: (value: { sources: WorkflowToolSource[] }) => void }[] = [];
    const page: ToolCatalogPage = (_id, _cursor, _owner, signal) => new Promise(resolve => pending.push({ signal, resolve }));
    const mcp = reads.scope('global', page).source('notes', 'user');
    const workflow = reads.scope('global', page).source('notes', 'user');
    const workspace = reads.scope('some-workspace', page).source('notes', 'user');
    const left = new AbortController();
    const right = new AbortController();
    mcp.load(false, left.signal);
    workflow.load(false, right.signal);
    workspace.load(false, right.signal);
    expect(pending).toHaveLength(2);
    left.abort();
    expect(pending[0].signal?.aborted).toBe(false);
    pending[0].resolve({ sources: [listed] });
    await vi.advanceTimersByTimeAsync(0);
    expect(mcp.getSnapshot()).toEqual(workflow.getSnapshot());
    expect(workflow.getSnapshot()).toEqual({ status: 'ready', value: listed });
    right.abort();
    expect(pending[1].signal?.aborted).toBe(true);
    expect(workspace.getSnapshot()).toEqual({ status: 'idle' });
    reads.configurationCommitted({ kind: 'mcp', id: 'notes', authored: null });
    expect(workflow.getSnapshot()).toEqual({ status: 'idle' });
    workflow.load();
    pending[2].resolve({ sources: [listed] });
    await vi.advanceTimersByTimeAsync(30 * 60_000);
    expect(mcp.getSnapshot()).toEqual({ status: 'idle' });
  } finally { vi.useRealTimers(); }
});

it('prefills only a newly selected built-in Bash and preserves authored timeouts', () => {
  const input = insertNode({ description: 'Check', block: rootBlock() }, [], 0, 'tool', 'check');
  const choose = (name: string, source?: string) => chosenNode(translator('en'), input, [], 'check', {
    kind: 'tool', source, tool: { name, description: '', input_schema: {}, result: { type: 'text' } },
  }).document.block.nodes.check;
  expect(choose('bash')).toMatchObject({ arguments: { type: 'literal', value: { timeout_seconds: 120 } } });
  for (const other of [choose('bash', 'provider'), choose('read_file')]) expect(other).toMatchObject({ arguments: { type: 'object', fields: {} } });
  for (const timeout_seconds of [300, 7200.001, null]) {
    const literal = { type: 'literal' as const, value: { command: 'true', timeout_seconds } };
    expect(selectedInputs({ origin: 'builtin', name: 'bash' }, literal)).toEqual(literal);
  }
});

it('removes hidden provider arguments only when switching to built-in Bash', () => {
  const selector = { origin: 'builtin' as const, name: 'bash' };
  const literal = { type: 'literal' as const, value: { path: 'old.txt', command: 'echo', timeout_seconds: 7200.001 } };
  expect(selectedInputs({ origin: 'source', source_id: 'provider', name: 'bash' }, literal)).toBe(literal);
  expect(selectedInputs(selector, literal)).toEqual({ type: 'literal', value: { command: 'echo', timeout_seconds: 7200.001 } });
  const command = { type: 'literal' as const, value: 'echo' };
  expect(selectedInputs(selector, { type: 'object', fields: { command, path: command } })).toEqual({
    type: 'object', fields: { command, timeout_seconds: { type: 'literal', value: 120 } },
  });
});

it('accepts only positive, exactly editable Bash durations with millisecond precision', () => {
  for (const invalid of ['', ' ', 'null', '0', '-1', '1e309', 'NaN', '0.0001', '9007199254740992', '9007199254740991.001']) expect(bashSeconds(invalid)).toBeUndefined();
  for (const seconds of [0.001, 300, 7200.001]) expect(bashSeconds(String(seconds))).toBe(seconds);
});
