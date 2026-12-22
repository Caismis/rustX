import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SourceSettings } from '../../protocol/app-server/v103.ts';
import { editSourcePolicy } from '../src/commands/source-policy.ts';

const workspace = { kind: 'workspace', directory: '/work/project' } as const;
function sourceSettings(): SourceSettings {
  return {
    target: workspace, absent_resource_revision: 'missing', resource_revisions: {}, provenance: {},
    process_policy_impacts: {}, repair_sequence: '0', user_resource_root: '/user', runtime_root: '/runtime',
    user_mcp: { path: '/user/mcp.toml', revision: 'mcp' },
    user: { path: '/user/rustx.toml', revision: 'user', authored: {} },
    workspace: { path: '/work/project/rustx.toml', revision: 'workspace', authored: {} },
    agents: [],
    resolved: { agent: { tools: { sources: { notes: { exposure: 'direct', selection: ['read note'] } } } } },
    application: { scope: 'fixture', sources: [workspace], version: '3', desired: { input_revision: 'config', attempt: '1' },
      units: { capabilities: { status: 'failed', diagnostic: 'Previous capabilities kept' } } },
  };
}

test('disables an inherited Root policy by preserving its exact selection and displays the native apply failure', async t => {
  const source = sourceSettings();
  const write = t.mock.fn(async () => 'saved-revision');
  const result = await editSourcePolicy({ words: ['root', 'notes', 'disabled'], target: workspace, read: async () => source, write });
  assert.deepEqual(write.mock.calls.map(call => call.arguments), [['workspace', {
    kind: 'config', mutation: { unit: 'source_tools', id: 'notes', authored: { exposure: 'disabled', selection: ['read note'] } },
  }]]);
  assert.equal(result.kind, 'inspect');
  assert.match(result.body, /Previous capabilities kept/);
  assert.match(result.body, /Saved at configuration revision saved-revision/);
});

test('workspace inheritance submits removal instead of a disabled policy', async t => {
  const write = t.mock.fn(async () => 'saved-revision');
  await editSourcePolicy({ words: ['root', 'notes', 'inherit'], target: workspace, read: async () => sourceSettings(), write });
  assert.deepEqual(write.mock.calls.map(call => call.arguments), [['workspace', {
    kind: 'config', mutation: { unit: 'source_tools', id: 'notes', authored: null },
  }]]);
});

test('writes a Named policy with the profile CAS and preserves its unrelated fields', async t => {
  const source = sourceSettings();
  const id = 'plugin:cad:tools';
  const tools = { native: { read: 'direct' as const }, sources: { notes: { exposure: 'direct' as const, selection: ['read_note'] as [string] } } };
  const authored = { description: 'Reviewer', tools };
  source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/work/project/.agents/agents/reviewer.toml', revision: 'profile', authored } }];
  const write = t.mock.fn(async () => 'saved-profile');
  await editSourcePolicy({ words: ['agent', 'reviewer', id, 'code_mode', 'exact', 'measure'], target: workspace, read: async () => source, write });
  assert.deepEqual(write.mock.calls.map(call => call.arguments), [['profile', { kind: 'agent', name: 'reviewer', authored: {
    ...authored, tools: { ...tools, sources: { ...tools.sources, [id]: { exposure: 'code_mode', selection: ['measure'] } } },
  } }]]);
});

test('rejects empty or duplicate exact selection before reading or writing', async t => {
  const read = t.mock.fn(async () => sourceSettings());
  const write = t.mock.fn(async () => 'saved-revision');
  for (const names of [[], ['view', 'view'], ['']]) {
    await assert.rejects(editSourcePolicy({ words: ['root', 'notes', 'direct', 'exact', ...names], target: workspace, read, write }), /nonempty tool names/);
  }
  assert.equal(read.mock.callCount(), 0);
  assert.equal(write.mock.callCount(), 0);
});
