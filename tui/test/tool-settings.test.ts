import assert from 'node:assert/strict';
import { it } from 'node:test';
import type { AgentInspection, SourceMutation, SourceSettings } from '../../protocol/app-server/v95.ts';
import { ToolSettings } from '../src/commands/tool-settings.ts';
import { harness, nextRequest } from './support/app-server-harness.ts';
import { paramsOf } from './support/app-server-peer.ts';
import { domainReceipt } from './support/fixtures.ts';

function root(): AgentInspection {
  const read = { owner: 'builtin', configured: 'direct', origin: 'configured', direct: 'hidden_by_only', script: 'allowed' } as const;
  const raw = { owner: 'source', configured: 'code_mode', origin: 'configured', direct: 'hidden_by_only', script: 'pending',
    permissions: { plan: 'deny', automatic: 'ask', full_access: 'default' },
    permission_origins: { plan: 'exact_tool', automatic: 'source', full_access: 'mode_default' } } as const;
  return {
    identity: { kind: 'main' }, tools: [], agent_controls: [], skills: [], agents: ['reviewer'], workflows: [], diagnostics: [],
    plugins: [{ identity: 'scheduler', active: true }],
    tool_selection: { codemode: 'only', builtin: { read: 'direct' }, derived: { agents: 'direct', jobs: 'code_mode' },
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
  const profile = { instructions: 'Check the report', description: 'Reviewer', skills: ['layout'], timeout_seconds: '0.321',
    plugins: { todo: { enabled: true, exposure: 'direct' as const } }, tools: { builtin: { edit: 'direct' as const } } };
  const source: SourceSettings = {
    target: { kind: 'workspace', directory: '/work' }, user_resource_root: '/user', runtime_root: '/run',
    process_policy_impacts: {}, resource_revisions: {}, absent_resource_revision: 'absent', provenance: {}, repair_sequence: '0',
    user: { path: '/user/config', revision: 'u', authored: {} }, user_mcp: { path: '/user/mcp', revision: 'm' },
    workspace: { path: '/work/config', revision: 'w', authored: {} },
    workspace_mcp: { path: '/work/mcp', revision: 'wm', authored: { notes: {
      definition: { type: 'stdio', command: 'notes' }, retained_env: ['KEY'], retained_headers: [],
    } } },
    agents: [{ scope: 'workspace', name: 'reviewer', source: { path: '/work/agent', revision: 'a', authored: profile } }],
    resolved: { agent: { tools: { derived: { agents: 'code_mode' }, sources: main.tool_selection.sources } } },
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

it('copies a detached selection into a Profile draft without delegation or authority', async () => {
  const { run, writes, main, profile } = await editor();
  const preview = await run('agent', 'reviewer', 'copy', 'root');
  assert.equal(preview.kind, 'inspect');
  assert.match(preview.body, /omits the Root Agent control/);
  assert.equal(writes.length, 0);
  main.tool_selection.builtin!.read = 'disabled';
  await run('agent', 'reviewer', 'save');
  assert.deepEqual(writes, [{ revision: 'a', mutation: { kind: 'agent', name: 'reviewer', authored: { ...profile,
    tools: { codemode: 'only', builtin: { read: 'direct' }, derived: { jobs: 'code_mode' }, sources: main.tool_selection.sources },
  } } }]);
});

it('keeps independently enabled Todo and Code Mode across presets and rejects Root-only grants', async () => {
  for (const action of ['clear', 'readonly']) {
    const { run, writes, profile } = await editor();
    for (const edit of [['derived', 'agents', 'direct'], ['extension', 'goal', 'on'], ['extension', 'scheduler', 'on'], ['builtin', 'job_kill', 'direct']]) {
      await assert.rejects(run('agent', 'reviewer', ...edit));
    }
    await run('agent', 'reviewer', 'copy', 'root');
    const draft = await run('agent', 'reviewer', action);
    assert.equal(draft.kind, 'inspect');
    assert.match(draft.body, /Code Mode · only · Todo · enabled/);
    await run('agent', 'reviewer', 'save');
    const builtin = action === 'clear' ? {} : { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' };
    assert.deepEqual(writes, [{ revision: 'a', mutation: { kind: 'agent', name: 'reviewer', authored: {
      ...profile, tools: { codemode: 'only', builtin, derived: {}, sources: {} },
    } } }]);
  }
});

it('keeps Workspace derived choices local and source overrides independent of Resource selection', async () => {
  const { run, writes } = await editor();
  await run('root', 'derived', 'jobs', 'direct');
  await run('root', 'source', 'notes', 'tool', 'read note', 'inherit');
  await run('root', 'extension', 'scheduler', 'off', 'code_mode');
  assert.deepEqual(writes.map(write => write.mutation), [
    { kind: 'config', mutation: { unit: 'derived_tools', authored: { jobs: 'direct' } } },
    { kind: 'config', mutation: { unit: 'source_tools', id: 'notes', authored: { exposure: 'direct', selection: 'all' } } },
    { kind: 'config', mutation: { unit: 'scheduler', authored: { enabled: false, exposure: 'code_mode' } } },
  ]);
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

it('reads frozen routes from the exact checkpoint without probing a pending MCP catalog', async () => {
  const h = await harness();
  const pending = h.dispatcher.submit('/tools effective');
  const read = await nextRequest(h, 'conversation/checkpointPage');
  const params = paramsOf(read, 'conversation/checkpointPage');
  assert.deepEqual(params, { target: h.target, agent_id: null, domain: 'resources.inspection.main', offset: 0, limit: 1, cut: h.session.checkpoint!.read_cut });
  const { page } = domainReceipt(params.domain, [root()]);
  h.transport.respond(read.id, { type: 'checkpoint_page', page: { ...page, read_cut: params.cut } });
  const result = await pending;
  assert.equal(result.kind, 'inspect');
  for (const fact of ['Frozen · Root', 'direct hidden_by_only · script allowed', 'demand lazy', 'read note', 'exact_tool', 'mode_default']) {
    assert.ok(result.body.includes(fact), fact);
  }
  assert.equal(h.transport.log.count('configuration/sourcesRead'), 0);
  assert.equal(h.transport.log.count('mcp/probe'), 0);
});
