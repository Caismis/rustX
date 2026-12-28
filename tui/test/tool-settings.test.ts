import assert from 'node:assert/strict';
import { it } from 'node:test';
import type { AgentInspection, SourceMutation, SourceSettings } from '../../protocol/app-server/v106.ts';
import { ToolSettings } from '../src/commands/tool-settings.ts';
import { harness, nextRequest } from './support/app-server-harness.ts';
import { paramsOf } from './support/app-server-peer.ts';

function root(): AgentInspection {
  const read = { owner: 'builtin', configured: 'direct', origin: 'configured', direct: 'hidden_by_only', script: 'allowed' } as const;
  const raw = { owner: 'source', configured: 'code_mode', origin: 'configured', direct: 'hidden_by_only', script: 'pending',
    permissions: { plan: 'deny', automatic: 'ask', full_access: 'default' },
    permission_origins: { plan: 'exact_tool', automatic: 'source', full_access: 'mode_default' } } as const;
  return {
    identity: { kind: 'main' }, terminal: 'off', tools: [], agent_controls: [], skills: [], agents: ['reviewer'], workflows: [], diagnostics: [],
    plugins: [{ identity: 'scheduler', active: true }],
    tool_selection: { mode: 'code_only', native: { read: 'direct' },
      sources: { notes: { exposure: 'direct', selection: 'all', tool_exposure: { 'read note': 'code_mode' } } } },
    routes: { native: { read }, registered: {}, sources: {
      notes: { status: 'pending', script: 'pending', exposure: 'direct', demand: 'lazy', tools: { 'read note': raw },
        resources: { owner: 'mcp_resources', configured: null, direct: 'hidden_by_only', script: 'pending', origin: 'automatic' }, resource_tools: {} },
    } },
  };
}

async function editor() {
  const h = await harness();
  const main = root();
  const profile = { instructions: 'Check the report', description: 'Reviewer' };
  const source: SourceSettings = {
    target: { kind: 'workspace', directory: '/work' }, user_resource_root: '/user', runtime_root: '/run',
    process_policy_impacts: {}, resource_revisions: {}, absent_resource_revision: 'absent', provenance: {}, repair_sequence: '0',
    user: { path: '/user/config', revision: 'u', authored: {} }, user_mcp: { path: '/user/mcp', revision: 'm' },
    workspace: { path: '/work/config', revision: 'w', authored: {} },
    workspace_mcp: { path: '/work/mcp', revision: 'wm', authored: { notes: {
      definition: { type: 'stdio', command: 'notes' }, retained_env: ['KEY'], retained_headers: [],
    } } },
    builtin_agents: [{ name: 'explore', profile: { ...profile, capabilities: ['read'] } }],
    agents: [{ scope: 'workspace', name: 'reviewer', source: { path: '/work/agent', revision: 'a', authored: profile } }],
    prospective_resources: { main, agents: {}, workflows: {}, skills: [], sources: {}, definitions: [], resource_diagnostics: [], skill_diagnostics: [] },
  };
  const writes: { revision: string; mutation: SourceMutation }[] = [];
  const settings = new ToolSettings();
  const run = (...words: string[]) => settings.run(h.client, source.target, words, async () => source, async (revision, mutation) => {
    writes.push({ revision, mutation });
    return 'saved';
  });
  return { run, writes, main, profile, source };
}

it('keeps built-in roles immutable and separates inherited, empty and read-only selections', async () => {
  const { run, writes, profile } = await editor();
  await assert.rejects(run('agent', 'explore', 'clear'), /read-only/);
  for (const action of ['clear', 'readonly', 'inherit']) {
    await run('agent', 'reviewer', action);
    await run('agent', 'reviewer', 'save');
  }
  assert.deepEqual(writes, [{ ...profile, capabilities: [] }, { ...profile, capabilities: ['read'] }, profile]
    .map(authored => ({ revision: 'a', mutation: { kind: 'agent', name: 'reviewer', authored } })));
});

it('rejects Root routes and writes MCP selection, pause and resource access with the server revision', async () => {
  const { run, writes } = await editor();
  for (const group of ['source', 'native', 'mode']) await assert.rejects(run('root', group, 'notes', 'direct'));
  await assert.rejects(run('mcp', 'notes', 'inherit'));
  await assert.rejects(run('mcp', 'notes', 'exact', 'foo', 'foo'));
  await run('mcp', 'notes', 'exact', 'read note');
  await run('mcp', 'notes', 'none');
  await run('mcp', 'notes', 'pause');
  await run('mcp', 'notes', 'resources', 'on');
  assert.deepEqual(writes, [{ selection: ['read note'] }, { selection: [] }, { paused: true }, { resources: true }].map(patch => ({
    revision: 'wm', mutation: { kind: 'mcp', id: 'notes', authored: {
      definition: { type: 'stdio', command: 'notes', ...patch }, retained_env: ['KEY'], retained_headers: [],
    } },
  })));
});

it('writes standalone and plugin permissions to their respective owners for the same raw name', async () => {
  const { run, writes } = await editor();
  const permissions = { plan: 'deny', automatic: 'ask', full_access: 'default' };
  for (const id of ['notes', 'plugin:cad:tools']) await run('permissions', id, 'tool', 'read note', 'deny', 'ask', 'default');
  await run('permissions', 'plugin:cad:tools', 'tool', 'read note', 'inherit');
  assert.deepEqual(writes, [
    { revision: 'wm', mutation: { kind: 'mcp', id: 'notes', authored: {
      definition: { type: 'stdio', command: 'notes', tools: { 'read note': { permissions } } }, retained_env: ['KEY'], retained_headers: [],
    } } },
    ...[permissions, null].map(value => ({ revision: 'w', mutation: { kind: 'config', mutation: {
      unit: 'plugin_mcp_policy', binding: 'cad', raw_server: 'tools', raw_tool: 'read note', permissions: value,
    } } })),
  ]);
});

it('reads frozen routes and committed declarations without probing a pending MCP catalog', async () => {
  const h = await harness();
  const pending = h.dispatcher.submit('/tools effective');
  const read = await nextRequest(h, 'session/effectiveConfiguration');
  assert.deepEqual(paramsOf(read, 'session/effectiveConfiguration'), { target: h.target });
  h.transport.respond(read.id, { type: 'effective_configuration', projection: {
    revision: '1', collections: [], fields: [
      { name: 'resources', value: { main: { ...root(), declared_direct: ['codemode'] } } },
      { name: 'approval_mode', value: 'automatic' },
    ],
  } });
  const result = await pending;
  assert.equal(result.kind, 'inspect');
  for (const fact of ['Frozen · Root', 'Committed Direct declarations · codemode', 'direct hidden_by_only · script allowed', 'demand lazy', 'read note', 'exact_tool', 'mode_default']) {
    assert.ok(result.body.includes(fact), fact);
  }
  assert.equal(h.transport.log.count('configuration/sourcesRead'), 0);
  assert.equal(h.transport.log.count('mcp/probe'), 0);
});

it('rejects raw tool or skill membership edits without writing', async () => {
  const { run, writes } = await editor();
  for (const target of [['root'], ['agent', 'reviewer']]) {
    await assert.rejects(run(...target, 'skills', 'none'));
    await assert.rejects(run(...target, 'native', 'bash', 'direct'));
  }
  assert.equal(writes.length, 0);
});

it('a capability draft preserves the role text and commits once against the original revision', async () => {
  const { run, profile, writes } = await editor();
  await run('agent', 'reviewer', 'readonly');
  await run('agent', 'reviewer', 'capabilities', 'terminal', 'background');
  await run('agent', 'reviewer', 'capabilities', 'edit');
  assert.equal(writes.length, 0);
  await run('agent', 'reviewer', 'save');
  assert.deepEqual(writes, [{ revision: 'a', mutation: { kind: 'agent', name: 'reviewer', authored: { ...profile, capabilities: ['edit'] } } }]);
  await assert.rejects(run('agent', 'reviewer', 'save'), /No matching draft/);
});

it('invalid selections and stale drafts cannot overwrite a role', async () => {
  const { run, source, writes } = await editor();
  for (const invalid of ['capabilities background', 'capabilities read read', 'capabilities bash', 'mode hybrid', 'skills all', 'time on']) {
    await assert.rejects(run('agent', 'reviewer', ...invalid.split(' ')));
  }
  await run('agent', 'reviewer', 'clear');
  source.agents[0]!.source.revision = 'changed';
  await assert.rejects(run('agent', 'reviewer', 'readonly'), /stale draft/);
  await run('agent', 'reviewer', 'discard');
  assert.deepEqual(writes, []);
});
