import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { it, type TestContext } from 'node:test';
import { fileURLToPath } from 'node:url';
import { readSourceSettings } from '../../protocol/app-server/source-observation.ts';
import type { SourceTarget, ToolSelectionDocument } from '../../protocol/app-server/v95.ts';
import { readWorkflowSource, type WorkflowRequest } from '../../protocol/app-server/workflow-documents.ts';
import { AppServerHost } from '../src/app-server/host.ts';
import { CommandDispatcher } from '../src/commands/dispatcher.ts';
import { effectiveTools } from '../src/commands/effective-tools.ts';
import { TempFixture } from './support/temp-fixture.ts';

const binary = process.env.RUSTX_BINARY ?? fileURLToPath(new URL('../../target/debug/rustx', import.meta.url));
const skip = existsSync(binary) ? undefined : `Build native binaries at ${binary} before running this integration test`;
if (skip && process.env.RUSTX_REQUIRE_PROVIDER_EMULATOR) throw new Error(skip);
const options = { skip, timeout: 90_000 };
const readonlyBuiltins = { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' } satisfies ToolSelectionDocument['builtin'];

async function editor(t: TestContext, reviewer: string) {
  const fixture = TempFixture.create('rustx-tui-agent-tools-');
  let server: AppServerHost | undefined;
  t.after(async () => {
    try { await server?.shutdown(); } finally { fixture.cleanup(); }
  });
  const home = fixture.path('home');
  const user = join(home, 'rustx');
  mkdirSync(join(user, '.agents/agents'), { recursive: true });
  writeFileSync(join(user, '.agents/agents/reviewer.toml'), 'description = "User shadow"\n[tools.builtin]\nwrite = "direct"\n');
  const config = join(user, 'rustx.toml');
  writeFileSync(config, `[providers.fixture]
protocol = "openai_responses"
base_url = "https://example.invalid/v1"
api_key = "$RUSTX_TEST_KEY"
[models.review]
provider = "fixture"
id = "review"
context_window = 128000
max_output_tokens = 8192
capabilities = { input_modalities = ["text"], output_modalities = ["text"] }
[agent.model]
model = "review"
`);
  mkdirSync(fixture.path('workspace/.agents/agents'), { recursive: true });
  const directory = realpathSync(fixture.path('workspace'));
  const target = { kind: 'workspace', directory } satisfies SourceTarget;
  const agents = join(directory, '.agents');
  const file = join(agents, 'agents/reviewer.toml');
  writeFileSync(file, reviewer);
  writeFileSync(join(directory, 'rustx.toml'), `[agent]
agents = ["reviewer"]
skills = []
[agent.tools]
codemode = "on"
builtin = { bash = "direct", write = "code_mode" }
derived = { agents = "direct", jobs = "code_mode" }
[agent.tools.sources.github]
exposure = "code_mode"
selection = ["get_issue"]
[agent.plugins.goal]
enabled = true
[agent.plugins.scheduler]
enabled = true
[plugin_packages.cad]
enabled = true
`);
  writeFileSync(join(agents, 'mcp.toml'), `[mcp_servers.github]
url = "https://example.invalid/github"
headers = { Authorization = "fixture-header-secret" }
permissions = { plan = "deny", automatic = "ask", full_access = "default" }
`);
  const plugin = join(agents, 'plugins/cad');
  mkdirSync(plugin, { recursive: true });
  writeFileSync(join(plugin, 'plugin.json'), JSON.stringify({
    $schema: 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json', name: 'cad', version: '1.0.0',
  }));
  writeFileSync(join(plugin, 'mcp.json'), JSON.stringify({
    $schema: 'https://agent-plugins.org/schemas/1.0.0/mcp.schema.json',
    mcpServers: { tools: { type: 'streamable-http', url: 'https://example.invalid/cad' } },
  }));
  const host = await AppServerHost.spawnLocal({
    binary, launch: { config, runtimeRoot: fixture.path('runtime'), localSessionRoots: [directory] },
    env: { ...process.env, HOME: home, RUSTX_TEST_KEY: 'fixture-key' }, cwd: fixture.root,
  });
  server = host;
  const { client } = host;
  function open() {
    const dispatcher = new CommandDispatcher({ host, session: undefined, sessionSettings: { cwd: directory },
      diagnostics: () => { throw new Error('Unexpected diagnostics request'); } });
    return async (action: string) => {
      const result = await dispatcher.submit(`/settings workspace ${JSON.stringify(directory)} tools ${action}`);
      assert.equal(result.kind, 'inspect', `${action} returned ${JSON.stringify(result)}`);
      return result.body;
    };
  }
  const read = () => readSourceSettings(
    async () => (await client.call('configuration/sourcesRead', { target }, 'source_settings')).projection,
    async (reference, offset) => (await client.call('configuration/sourceValueRead',
      { target, reference, offset, max_bytes: 65_536 }, 'source_value_chunk')).chunk,
    () => true,
  );
  async function reopen() {
    const source = await read();
    const root = source.prospective_resources?.main;
    const child = source.prospective_resources?.agents.reviewer;
    const local = source.agents.find(row => row.name === 'reviewer' && row.scope === 'workspace')?.source;
    assert.ok(root && child, source.prospective_diagnostic ?? 'Missing native profile inspection');
    assert.ok(local?.authored, local?.diagnostic ?? 'Missing Workspace reviewer');
    assert.equal(child.source, file);
    assert.deepEqual(child.tool_selection, local.authored.tools);
    const body = await open()('agent reviewer');
    const routes = effectiveTools(child, 'Saved · future Agent', source.prospective_approval_mode);
    assert.ok(body.startsWith(`${routes}\n${JSON.stringify(local.authored, null, 2)}\n`), body);
    assert.doesNotMatch(body, /fixture-header-secret|User shadow/);
    return { root, child, profile: local.authored, body };
  }
  const request: WorkflowRequest = (operation, expected) => client.call(operation.method, operation.params, expected);
  const workflow = () => readWorkflowSource(client, request, target, 'review');
  return { open, read, reopen, workflow, agents, file };
}

it('G01 saves the Appendix II reviewer independently of Root and round-trips Workflow inheritance', options, async t => {
  const { open, read, reopen, workflow, agents, file } = await editor(t, `description = "Code reviewer"
instructions = "Review the changes and report actionable findings."
skills = []
`);
  const run = open();
  for (const edit of ['readonly', 'builtin bash disabled', 'builtin write disabled', 'builtin edit disabled',
    'extension todo on direct', 'extension agent_status on', 'skills none', 'codemode on']) {
    await run(`agent reviewer ${edit}`);
  }
  assert.match(await run('agent reviewer save'), /Saved revision/);
  const before = await reopen();
  assert.deepEqual(before.root.tool_selection.sources?.github, { exposure: 'code_mode', selection: ['get_issue'] });
  assert.equal(before.root.routes.sources.github?.script, 'pending');
  assert.deepEqual(before.child.tool_selection.sources, {});
  assert.deepEqual(before.child.routes.sources, {});

  mkdirSync(join(agents, 'workflows'));
  writeFileSync(join(agents, 'workflows/review.yaml'), JSON.stringify({ description: 'Review', block: {
    input: { type: 'object', properties: {}, additionalProperties: false },
    nodes: { start: { type: 'start' }, agent: { type: 'agent', profile: 'reviewer', task: [{ type: 'literal', value: 'Review' }], output: { type: 'text' } }, done: { type: 'return', outputs: [] } },
    edges: [{ from: 'start', to: 'agent' }, { from: 'agent', to: 'done' }],
  } }));
  const empty = { codemode: 'on', builtin: {}, derived: {}, sources: {} } satisfies ToolSelectionDocument;
  for (const [edit, expected] of [
    ['clear', empty], ['copy agent reviewer', before.child.tool_selection], ['inherit tools', undefined],
  ] as const) {
    await run(`workflow review 1 ${edit}`);
    assert.match(await run('workflow review 1 save'), /Saved revision/);
    const saved = await workflow();
    const node = saved.document?.block.nodes.agent;
    assert.ok(node?.type === 'agent');
    assert.deepEqual(node.tools, expected);
    const inspection = saved.vocabulary.agent_nodes[0]?.inspection;
    assert.ok(inspection);
    assert.deepEqual(inspection.tool_selection, expected ?? before.child.tool_selection);
    assert.ok((await open()('workflow review 1')).includes(effectiveTools(inspection, 'Saved · reviewer')));
  }

  assert.match(await run('root source github remove'), /Saved revision/);
  for (const edit of ['source github code_mode exact get_issue get_diff list_commits',
    'source github tool get_diff direct', 'source plugin:cad:tools code_mode exact search']) {
    await run(`agent reviewer ${edit}`);
  }
  assert.match(await run('agent reviewer save'), /Saved revision/);
  const { root, child, profile, body } = await reopen();
  assert.deepEqual(root.agents, ['reviewer']);
  assert.equal(root.tool_selection.sources?.github, undefined);
  assert.equal(root.routes.sources.github, undefined);
  assert.deepEqual(profile, { ...before.profile, tools: {
    codemode: 'on', builtin: { ...readonlyBuiltins, bash: 'disabled', write: 'disabled', edit: 'disabled' }, derived: {},
    sources: {
      github: { exposure: 'code_mode', selection: ['get_issue', 'get_diff', 'list_commits'], tool_exposure: { get_diff: 'direct' } },
      'plugin:cad:tools': { exposure: 'code_mode', selection: ['search'] },
    },
  } });
  assert.equal(profile.description, 'Code reviewer');
  assert.equal(profile.instructions, 'Review the changes and report actionable findings.');
  assert.deepEqual(profile.skills, []);
  assert.deepEqual(profile.plugins?.todo, { enabled: true, exposure: 'direct' });
  assert.equal(profile.plugins?.agent_status?.enabled, true);
  assert.equal(child.routes.sources.github?.demand, 'prepare');
  assert.equal(child.routes.sources.github?.tools.get_diff?.configured, 'direct');
  assert.equal(child.routes.sources['plugin:cad:tools']?.binding?.binding, 'cad');
  assert.equal(child.routes.sources['plugin:cad:tools']?.tools.search?.script, 'pending');
  assert.match(body, /"get_diff" · source · direct \(configured\)/);
  assert.match(body, /plugin:cad:tools · code_mode · direct pending · script pending · demand lazy/);

  writeFileSync(file, '[tools.builtin]\nread = "invalid"\n');
  const invalid = await read();
  assert.ok(invalid.agents.some(row => row.scope === 'user' && row.name === 'reviewer' && row.source.authored));
  assert.equal(invalid.prospective_resources, null);
  assert.ok(invalid.prospective_diagnostic);
  assert.ok(invalid.agents.some(row => row.scope === 'workspace' && row.name === 'reviewer' && row.source.diagnostic));
  const unavailable = await open()('agent reviewer');
  assert.match(unavailable, /Effective Tools unavailable[\s\S]*invalid named Agent definition/);
  assert.doesNotMatch(unavailable, /User shadow/);
});

it('G06 copies Root and Profile tools once, then saves clear and read-only without transferring authority', options, async t => {
  const { open, reopen, agents, file } = await editor(t, `description = "Reviewer"
instructions = "Report regressions"
skills = ["review-guide"]
timeout_seconds = 120
model = { model = "review" }
permissions = { plan = "deny", automatic = "ask", full_access = "deny" }
[plugins.todo]
enabled = true
exposure = "direct"
[plugins.agent_status]
enabled = true
`);
  mkdirSync(join(agents, 'skills/review-guide'), { recursive: true });
  writeFileSync(join(agents, 'skills/review-guide/SKILL.md'), '---\nname: review-guide\ndescription: Review changes\n---\nCheck changes.\n');
  writeFileSync(join(agents, 'agents/donor.toml'), `description = "Donor"
instructions = "Use CAD"
permissions = { plan = "allow", automatic = "allow", full_access = "allow" }
[tools]
codemode = "only"
builtin = { edit = "direct" }
derived = { mcp_resources = "direct" }
[tools.sources."plugin:cad:tools"]
exposure = "code_mode"
selection = ["search"]
`);
  const run = open();
  const initial = await reopen();
  assert.equal(initial.profile.timeout_seconds, '120');
  assert.equal(initial.profile.model?.model, 'review');
  assert.deepEqual(initial.profile.skills, ['review-guide']);
  assert.equal(initial.profile.permissions?.full_access, 'deny');
  assert.equal(initial.root.tool_selection.derived?.agents, 'direct');
  assert.deepEqual(initial.root.plugins.filter(plugin => plugin.active).map(plugin => plugin.identity).sort(), ['goal', 'scheduler']);
  assert.ok(initial.root.agent_controls.length > 0);
  const check = async (tools: ToolSelectionDocument) => {
    const { profile, child, body } = await reopen();
    assert.deepEqual(profile, { ...initial.profile, tools });
    assert.deepEqual(child.agents, []);
    assert.deepEqual(child.agent_controls, []);
    assert.deepEqual(child.workflows, []);
    assert.equal(child.routes.native.subagent?.script, 'out_of_scope');
    assert.equal(child.routes.native.codemode?.direct, 'allowed');
    assert.deepEqual(child.plugins.filter(plugin => plugin.active).map(plugin => plugin.identity).sort(), ['agent_status', 'todo']);
    assert.equal(child.routes.native.todo_write?.script, 'allowed');
    assert.match(body, /todo_write · todo · direct \(configured\) · direct (allowed|hidden_by_only) · script allowed/);
    assert.deepEqual(child.skills.map(skill => skill.name), ['review-guide']);
    assert.doesNotMatch(readFileSync(file, 'utf8'), /fixture-header-secret|plugin_packages|approval_mode|\[plugins\.(goal|scheduler)\]/);
    return child;
  };
  const save = async (action: string, tools: ToolSelectionDocument) => {
    const previous = readFileSync(file);
    const draft = await run(`agent reviewer ${action}`);
    assert.match(draft, /omits the Root Agent control[\s\S]*Jobs depend on Bash/);
    assert.deepEqual(readFileSync(file), previous);
    assert.match(await run('agent reviewer save'), /Saved revision/);
    return check(tools);
  };
  const fromRoot: ToolSelectionDocument = {
    codemode: 'on', builtin: { bash: 'direct', write: 'code_mode' }, derived: { jobs: 'code_mode' },
    sources: { github: { exposure: 'code_mode', selection: ['get_issue'] } },
  };
  const copied = await save('copy root', fromRoot);
  assert.equal(copied.routes.native.job_list?.direct, 'script_only');
  assert.equal(copied.routes.sources.github?.tools.get_issue?.permission_origins?.plan, 'source');
  assert.equal(copied.routes.sources.github?.tools.get_issue?.permissions?.plan, 'deny');
  assert.match(await run('root source github remove'), /Saved revision/);
  assert.equal((await reopen()).root.tool_selection.sources?.github, undefined);
  assert.deepEqual((await check(fromRoot)).routes, copied.routes);

  const fromAgent: ToolSelectionDocument = {
    codemode: 'only', builtin: { edit: 'direct' }, derived: { mcp_resources: 'direct' },
    sources: { 'plugin:cad:tools': { exposure: 'code_mode', selection: ['search'] } },
  };
  const detached = await save('copy agent donor', fromAgent);
  assert.equal(detached.routes.native.edit?.direct, 'hidden_by_only');
  assert.equal(detached.routes.sources['plugin:cad:tools']?.script, 'pending');
  await run('agent donor builtin edit disabled');
  assert.match(await run('agent donor save'), /Saved revision/);
  assert.match(await open()('agent donor'), /Builtin Tools · \{"edit":"disabled"\}/);
  assert.deepEqual((await check(fromAgent)).routes, detached.routes);

  const cleared = await save('clear', { codemode: 'only', builtin: {}, derived: {}, sources: {} });
  assert.deepEqual(cleared.routes.sources, {});
  assert.equal(cleared.routes.native.job_list?.script, 'missing_dependency');
  assert.equal(cleared.routes.native.edit?.script, 'disabled');
  await save('copy agent donor', { ...fromAgent, builtin: { edit: 'disabled' } });
  const preset = await save('readonly', { codemode: 'only', builtin: readonlyBuiltins, derived: {}, sources: {} });
  assert.deepEqual(preset.routes.sources, {});
  const available = Object.entries(preset.routes.native)
    .filter(([, route]) => route.owner === 'builtin' && route.script === 'allowed')
    .map(([name]) => name);
  assert.deepEqual(available.sort(), ['find', 'grep', 'ls', 'read']);
  assert.equal(preset.routes.native.read?.direct, 'hidden_by_only');
});
