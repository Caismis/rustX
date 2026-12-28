import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { it, type TestContext } from 'node:test';
import { fileURLToPath } from 'node:url';
import { readSourceSettings } from '../../protocol/app-server/source-observation.ts';
import type { SourceTarget } from '../../protocol/app-server/v106.ts';
import { readWorkflowSource, type WorkflowRequest } from '../../protocol/app-server/workflow-documents.ts';
import { AppServerHost } from '../src/app-server/host.ts';
import { CommandDispatcher } from '../src/commands/dispatcher.ts';
import { effectiveTools } from '../src/commands/effective-tools.ts';
import { TempFixture } from './support/temp-fixture.ts';

const binary = process.env.RUSTX_BINARY ?? fileURLToPath(new URL('../../target/debug/rustx', import.meta.url));
const skip = existsSync(binary) ? undefined : `Build native binaries at ${binary} before running this integration test`;
if (skip && process.env.RUSTX_REQUIRE_PROVIDER_EMULATOR) throw new Error(skip);
const options = { skip, timeout: 90_000 };
async function editor(t: TestContext, reviewer: string) {
  const fixture = TempFixture.create('rustx-tui-agent-tools-');
  let server: AppServerHost | undefined;
  t.after(async () => {
    try { await server?.shutdown(); } finally { fixture.cleanup(); }
  });
  const home = fixture.path('home');
  const user = join(home, 'rustx');
  mkdirSync(join(user, '.agents/agents'), { recursive: true });
  writeFileSync(join(user, '.agents/agents/reviewer.md'), '---\ndescription: User shadow\ncapabilities: [edit]\n---\nEdit files.\n');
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
  const file = join(agents, 'agents/reviewer.md');
  writeFileSync(file, reviewer);
  writeFileSync(join(directory, 'rustx.toml'), `[plugin_packages.cad]
enabled = true
`);
  writeFileSync(join(agents, 'mcp.toml'), `[mcp_servers.github]
url = "https://example.invalid/github"
selection = ["get_issue", "get_diff", "list_commits"]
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

const reviewer = '---\ndescription: Code reviewer\n---\nReview the changes and report actionable findings.\n';

it('round-trips inherited, empty and explicit capabilities independently of Root', options, async t => {
  const { open, reopen, file } = await editor(t, reviewer);
  const run = open();
  const before = await reopen();
  assert.equal(before.profile.capabilities, undefined);
  const roles = await run('agent');
  for (const label of ['Built-in 2', 'general-purpose · Default', 'Explore · explore · Read-only', 'Installed 1 · workspace', 'reviewer']) {
    assert.ok(roles.includes(label), roles);
  }
  assert.match(await run('agent explore'), /Read-only/);
  for (const [edit, expected] of [
    ['readonly', ['read']], ['capabilities read extensions', ['read', 'extensions']],
    ['capabilities terminal background', ['terminal', 'background']], ['capabilities terminal', ['terminal']],
    ['clear', []], ['inherit', undefined],
  ] as const) {
    await run(`agent reviewer ${edit}`);
    assert.match(await run('agent reviewer save'), /Saved revision/);
    const { root, profile, body } = await reopen();
    assert.deepEqual(profile.capabilities, expected);
    assert.equal(profile.instructions, before.profile.instructions);
    assert.deepEqual(root.tool_selection, before.root.tool_selection);
    assert.equal(body.includes('Read-only'), edit === 'readonly');
    assert.doesNotMatch(readFileSync(file, 'utf8'), /fixture-header-secret|plugin_packages|approval_mode/);
  }
  assert.doesNotMatch(readFileSync(file, 'utf8'), /capabilities:/);
});

it('saves Workflow role selection and restores general-purpose by removing the field', options, async t => {
  const { open, workflow, agents } = await editor(t, reviewer);
  const run = open();
  mkdirSync(join(agents, 'workflows'));
  writeFileSync(join(agents, 'workflows/review.yaml'), JSON.stringify({ description: 'Review', block: {
    input: { type: 'object', properties: {}, additionalProperties: false },
    nodes: { start: { type: 'start' }, agent: { type: 'agent', profile: 'reviewer', task: [{ type: 'literal', value: 'Review' }], output: { type: 'text' } }, done: { type: 'return', outputs: [] } },
    edges: [{ from: 'start', to: 'agent' }, { from: 'agent', to: 'done' }],
  } }));
  for (const [edit, expected] of [['profile explore', 'explore'], ['inherit', undefined], ['profile reviewer', 'reviewer']] as const) {
    await run(`workflow review 1 ${edit}`);
    assert.match(await run('workflow review 1 save'), /Saved revision/);
    const saved = await workflow();
    const node = saved.document?.block.nodes.agent;
    assert.ok(node?.type === 'agent');
    assert.equal(node.profile, expected);
    const entry = saved.vocabulary.agent_nodes[0];
    assert.equal(entry?.profile, expected ?? 'general-purpose');
    assert.ok(entry?.inspection);
    assert.ok((await open()('workflow review 1')).includes(effectiveTools(entry.inspection, `Saved · ${entry.profile}`)));
  }
});
