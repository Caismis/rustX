import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SourceSettings } from '../../protocol/app-server/v105.ts';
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
    application: { scope: 'fixture', sources: [workspace], version: '3', desired: { input_revision: 'config', attempt: '1' },
      units: { capabilities: { status: 'failed', diagnostic: 'Previous capabilities kept' } } },
  };
}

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
    await assert.rejects(editSourcePolicy({ words: ['agent', 'reviewer', 'notes', 'direct', 'exact', ...names], target: workspace, read, write }), /nonempty tool names/);
  }
  assert.equal(read.mock.callCount(), 0);
  assert.equal(write.mock.callCount(), 0);
});
