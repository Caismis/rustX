import { expect, test, type Locator, type Page } from '@playwright/test';
import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { AgentInspection, EffectiveToolRoute, ToolSelectionDocument } from '../../../protocol/app-server/v95';
import { en } from '../../src/locale/dictionaries/settings';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { choose, connectRemote, openResourceModule } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';

const readers = { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' } as const;
const githubTools = ['get_issue', 'get_diff', 'list_commits'];
const cad = 'plugin:cad:tools';
const button = (scope: Locator, name: string) => scope.getByRole('button', { name, exact: true });
const combo = (scope: Locator, name: string) => scope.getByRole('combobox', { name, exact: true });
const tab = (scope: Locator, name: string) => scope.getByRole('tab', { name, exact: true });

async function openProfiles(page: Page, fixture: Awaited<ReturnType<typeof startDogfood>>, reviewer: string, donor?: string) {
  const agents = join(fixture.workspaceA, '.agents');
  mkdirSync(join(agents, 'agents'), { recursive: true });
  const file = join(agents, 'agents/reviewer.toml');
  writeFileSync(file, reviewer);
  if (donor) writeFileSync(join(agents, 'agents/donor.toml'), donor);
  cpSync(new URL('../../../examples/local-runtime/agent-plugins/.agents/plugins/cad', import.meta.url),
    join(agents, 'plugins/cad'), { recursive: true });
  const github = await fixture.serveMcpPeer(() => ({
    tools: githubTools.map(name => ({ name, inputSchema: { type: 'object', properties: {} } })),
  }));
  writeFileSync(join(agents, 'mcp.toml'), `[mcp_servers.github]
url = "${github.url}"
[mcp_servers.github.tools.get_diff.permissions]
plan = "deny"
automatic = "ask"
full_access = "allow"
`);
  writeFileSync(join(fixture.workspaceA, 'rustx.toml'), `[plugin_packages.cad]
enabled = true
[agent]
agents = ${JSON.stringify(donor ? ['reviewer', 'donor'] : ['reviewer'])}
[agent.plugins.goal]
enabled = true
[agent.plugins.scheduler]
enabled = true
[agent.tools.derived]
agents = "direct"
jobs = "code_mode"
[agent.tools.sources.github]
exposure = "code_mode"
selection = ["get_issue", "get_diff"]
[agent.tools.sources.github.tool_exposure]
get_diff = "direct"
`);
  await routeWorkspaceHost(page, fixture);
  await page.goto('/');
  await connectRemote(page, fixture.endpoint, fixture.token);
  const surface = await openResourceModule(page, 'subagents', 'Workspace A');
  const host = fixture.workspaceHost.host;
  const workspace = (await host.listWorkspaces()).workspaces.find(row => row.displayName === 'Workspace A')!;
  const read = async () => {
    const result = await host.configureWorkspace(workspace.id, fixture.endpoint, { kind: 'read' });
    if (result.kind !== 'read') throw new Error('Expected a Workspace configuration read');
    const source = result.projection;
    const authored = source.agents.find(row => row.name === 'reviewer' && row.scope === 'workspace')?.source.authored;
    const resources = source.prospective_resources;
    if (!authored || !resources?.main || !resources.agents.reviewer) {
      throw new Error(source.prospective_diagnostic ?? 'Missing native reviewer inspection');
    }
    return { authored, root: resources.main, child: resources.agents.reviewer, profiles: resources.agents };
  };
  const open = async (name = 'reviewer') => {
    const local = surface.getByRole('group', { name: 'Custom subagents', exact: true });
    await button(local.getByRole('listitem', { name, exact: true }), name).click();
    await expect(surface.getByRole('form', { name: `Agent ${name}`, exact: true })).toBeVisible();
  };
  const removeRootGrant = async () => {
    await button(surface, 'Subagents').click();
    const mcp = await openResourceModule(page, 'mcp', 'Workspace A');
    const availability = mcp.getByRole('listitem', { name: 'github', exact: true });
    await button(availability, 'Use Global policy').click();
    await expect(combo(availability, 'Root Agent exposure for github')).toHaveText('Disabled');
    await openResourceModule(page, 'subagents', 'Workspace A');
  };
  return { surface, read, open, removeRootGrant, file, github };
}

// Read through the Product Host independently of the editor. Compare both routes for every
// row, including hidden native tools, exact names and per-source resource dependencies.
async function checkEffective(surface: Locator, { routes }: AgentInspection) {
  const details = surface.locator('details').filter({ has: surface.page().locator('summary', {
    hasText: 'Effective Tools · Saved settings for the next admission',
  }) });
  await details.locator('summary').click();
  await expect(details.getByText(en['tools-page.boundary'], { exact: true })).toBeVisible();
  const expected: [string, EffectiveToolRoute][] = [...Object.entries(routes.native), ...Object.entries(routes.registered)];
  for (const [name, source] of Object.entries(routes.sources)) {
    if (!name.startsWith('python:')) expected.push(['MCP resources', source.resources]);
    expected.push(...Object.entries(source.resource_tools), ...Object.entries(source.tools));
    await expect(details.getByRole('heading').filter({ has: surface.page().getByText(name, { exact: true }) }))
      .toContainText(en[`route.${source.status}`]);
  }
  const rows = details.getByRole('listitem');
  await expect(rows.locator('code')).toHaveText(expected.map(([name]) => name));
  const text = await rows.allTextContents();
  for (const [index, [name, route]] of expected.entries()) {
    expect(text[index], name).toContain(en[`owner.${route.owner}`]);
    expect(text[index], name).toContain(`Direct · ${en[`route.${route.direct}`]}`);
    expect(text[index], name).toContain(`Code Mode · ${en[`route.${route.script}`]}`);
    if (route.permissions) {
      for (const mode of ['plan', 'automatic', 'full_access'] as const) {
        const label = mode === 'full_access' ? en['permission.full-access'] : en[`permission.${mode}`];
        const origin = route.permission_origins?.[mode];
        const policy = `${label} · ${en[`permission.${route.permissions[mode]}`]}`;
        expect(text[index], name).toContain(origin ? `${policy} (${en[`origin.${origin}`]})` : policy);
      }
    }
  }
  return details;
}

test('G01 reviewer round-trips exact standalone and plugin selections independently of Root', async ({ page }) => {
  const fixture = await startDogfood();
  try {
    const global = join(fixture.fixtureHome, 'rustx/.agents/agents');
    const local = join(fixture.workspaceA, '.agents/agents');
    mkdirSync(global, { recursive: true });
    mkdirSync(local, { recursive: true });
    for (const name of ['reviewer', 'broken']) {
      writeFileSync(join(global, `${name}.toml`), `description = "Global ${name}"
instructions = "Global instructions."
[tools.builtin]
present = "direct"
`);
    }
    writeFileSync(join(local, 'broken.toml'), 'description = [');
    const { surface, read, open, removeRootGrant, file, github } = await openProfiles(page, fixture, `description = "Code reviewer"
instructions = "Review the changes and report actionable findings."
skills = []
[tools]
codemode = "on"
[tools.builtin]
read = "direct"
grep = "direct"
find = "direct"
ls = "direct"
bash = "disabled"
write = "disabled"
edit = "disabled"
[tools.sources.github]
exposure = "code_mode"
selection = ["get_issue", "get_diff", "list_commits"]
[tools.sources.github.tool_exposure]
get_diff = "direct"
[tools.sources."plugin:cad:tools"]
exposure = "code_mode"
selection = ["search"]
[plugins.todo]
enabled = true
exposure = "direct"
[plugins.agent_status]
enabled = true
`);
    const inherited = surface.getByRole('group', { name: 'Available from Global', exact: true });
    for (const name of ['reviewer', 'broken']) {
      await expect(inherited.getByRole('listitem', { name, exact: true })).toContainText(`Global ${name}`);
    }
    await open('broken');
    const broken = surface.getByRole('form', { name: 'Agent broken', exact: true });
    await expect(broken).toHaveAttribute('data-authored-value', 'unparsed');
    await expect(broken.getByLabel('System prompt', { exact: true })).toHaveValue('');
    await button(surface, 'Subagents').click();
    const { authored: original, profiles } = await read();
    expect(profiles).not.toHaveProperty('broken');
    expect(profiles.reviewer.source).toBe(file);
    const tools = tab(surface, 'Tools & skills');
    const githubFields = surface.getByRole('region', { name: 'github', exact: true });
    await open();
    await tools.click();
    await button(githubFields, 'Remove source policy').click();
    await button(surface, 'Save').click();
    await open();
    await tools.click();
    await expect(combo(githubFields, 'reviewer exposure for github')).toHaveText('Disabled');
    const rootOnly = await read();
    expect(rootOnly.root.tool_selection.sources?.github).toEqual({
      exposure: 'code_mode', selection: ['get_issue', 'get_diff'], tool_exposure: { get_diff: 'direct' },
    });
    expect(rootOnly.child.tool_selection.sources).toEqual({ [cad]: { exposure: 'code_mode', selection: ['search'] } });
    expect(rootOnly.child.routes.sources).not.toHaveProperty('github');
    await checkEffective(surface, rootOnly.child);

    await removeRootGrant();
    await open();
    await tools.click();
    await choose(githubFields, 'reviewer exposure for github', 'Code Mode');
    await button(githubFields, 'Tool selection for github').click();
    await choose(githubFields, 'Selection', 'Selected tools');
    for (const name of githubTools) {
      await githubFields.getByLabel('Raw tool name', { exact: true }).fill(name);
      await button(githubFields, 'Select tool').click();
    }
    await choose(githubFields, 'Exposure for get_diff', 'Direct');
    await button(surface, 'Save').click();
    await open();
    const saved = await read();
    expect(saved.authored).toEqual(original);
    expect(saved.root.tool_selection.sources).toEqual({});
    expect(saved.child.tool_selection).toEqual({ codemode: 'on', derived: {},
      builtin: { ...readers, bash: 'disabled', write: 'disabled', edit: 'disabled' },
      sources: {
        github: { exposure: 'code_mode', selection: githubTools, tool_exposure: { get_diff: 'direct' } },
        [cad]: { exposure: 'code_mode', selection: ['search'] },
      },
    });
    expect(readFileSync(file, 'utf8')).toContain('get_diff = "direct"');
    await expect(surface.getByLabel('Description', { exact: true })).toHaveValue('Code reviewer');
    await expect(surface.getByLabel('System prompt', { exact: true })).toHaveValue('Review the changes and report actionable findings.');
    await tab(surface, 'Advanced').click();
    for (const name of ['Todo', 'Agent status']) await expect(surface.getByRole('switch', { name, exact: true })).toBeChecked();
    await expect(combo(surface, 'Exposure for Todo')).toHaveText('Direct');
    await tools.click();
    await expect(combo(surface, 'Code Mode')).toHaveAttribute('data-value', 'on');
    for (const name of Object.keys(readers)) await expect(combo(surface, `Exposure for ${name}`)).toHaveText('Direct');
    for (const name of ['bash', 'write', 'edit', 'present']) {
      await expect(surface.getByRole('checkbox', { name, exact: true })).not.toBeChecked();
    }
    await button(githubFields, 'Tool selection for github').click();
    for (const name of githubTools) await expect(githubFields.getByRole('checkbox', { name, exact: true })).toBeChecked();
    await expect(combo(githubFields, 'Exposure for get_diff')).toHaveText('Direct');
    await expect(combo(githubFields, 'Exposure for get_issue')).toHaveText('Inherit (Code Mode)');
    await button(surface, `Tool selection for ${cad}`).click();
    await expect(surface.getByRole('checkbox', { name: 'search', exact: true })).toBeChecked();
    expect(saved.root.routes.sources).not.toHaveProperty('github');
    expect(saved.child.routes.sources.github.tools.get_diff).toMatchObject({
      configured: 'direct', permissions: { plan: 'deny', automatic: 'ask', full_access: 'allow' },
    });
    expect(saved.child.routes.sources[cad]).toMatchObject({ demand: 'lazy', status: 'pending' });
    const effective = await checkEffective(surface, saved.child);
    await expect(effective.getByRole('listitem').filter({ has: page.getByText('get_diff', { exact: true }) }))
      .toContainText('Plan · Deny (Tool override)');
    expect(github.counts).toMatchObject({ probes: 0, initializations: 0 });
  } finally { expect((await stopDogfoodPage(page, fixture, false)).requestCount).toBe(0); }
});

test('G06 detached Root and Profile copies, clear and read-only builtins survive save and reopen', async ({ page }) => {
  const fixture = await startDogfood();
  try {
    const { surface, read, open, removeRootGrant, file, github } = await openProfiles(page, fixture, `description = "Independent reviewer"
instructions = "Keep these instructions."
skills = ["cad:review"]
timeout_seconds = 30
[model]
model = "fixture/second-model"
[agents_md]
inherit = false
[plugins.todo]
enabled = true
exposure = "direct"
[plugins.agent_status]
enabled = true
`, `description = "Donor"
instructions = "Do not copy me."
[permissions]
plan = "deny"
automatic = "ask"
full_access = "allow"
[tools]
codemode = "only"
builtin = { write = "code_mode" }
[tools.derived]
mcp_resources = "direct"
[tools.sources."plugin:cad:tools"]
exposure = "code_mode"
selection = ["search"]
`);
    const initial = await read();
    const tools = tab(surface, 'Tools & skills');
    const verify = async (selection: ToolSelectionDocument) => {
      await open();
      const { authored, child } = await read();
      expect(authored).toEqual({ ...initial.authored, tools: selection });
      expect(child.tool_selection).toEqual(selection);
      expect(child).toMatchObject({ agents: [], workflows: [], agent_controls: [] });
      expect(readFileSync(file, 'utf8')).not.toMatch(/^(?:agents|workflows|approval_mode|permissions|credentials) =|^\[(?:permissions|plugin_packages|plugins\.goal|plugins\.scheduler|mcp_servers)\b/m);
      await expect(combo(surface, 'Model')).toHaveAttribute('data-value', 'fixture/second-model');
      await expect(surface.getByLabel('System prompt', { exact: true })).toHaveValue('Keep these instructions.');
      await tab(surface, 'Advanced').click();
      await expect(surface.getByRole('switch', { name: /Goal|Scheduler/ })).toHaveCount(0);
      await expect(surface.getByRole('switch', { name: 'Todo', exact: true })).toBeChecked();
      await tools.click();
      await expect(surface.getByRole('checkbox', { name: 'cad:review', exact: true })).toBeChecked();
      await expect(combo(surface, 'Agent controls')).toHaveCount(0);
      await expect(combo(surface, 'Code Mode')).toHaveAttribute('data-value', selection.codemode ?? 'on');
      for (const name of ['read', 'grep', 'find', 'ls', 'write', 'edit', 'bash', 'ask_user_question', 'present']) {
        const exposure = selection.builtin?.[name];
        const checked = exposure === 'direct' || exposure === 'code_mode';
        await expect(surface.getByRole('checkbox', { name, exact: true })).toBeChecked({ checked });
        if (checked) await expect(combo(surface, `Exposure for ${name}`)).toHaveAttribute('data-value', exposure);
      }
      for (const name of ['github', cad]) {
        await expect(combo(surface, `reviewer exposure for ${name}`)).toHaveAttribute('data-value', selection.sources?.[name]?.exposure ?? 'disabled');
      }
      expect(child.routes.native.codemode).toMatchObject({ direct: 'allowed', script: 'wrapper_recursion' });
      expect(child.routes.native.todo_write).toMatchObject({ direct: selection.codemode === 'only' ? 'hidden_by_only' : 'allowed', script: 'allowed' });
      await checkEffective(surface, child);
    };
    await open();
    await tools.click();
    await expect(surface.getByText(en['tools-page.copy-help'], { exact: true })).toBeVisible();
    await expect(combo(surface, 'Copy tools from')).toHaveText('Root Agent');
    await button(surface, 'Copy tools').click();
    await expect(combo(surface, 'Jobs')).toHaveText('Code Mode');
    expect(initial.root.tool_selection.sources?.github).toMatchObject({ tool_exposure: { get_diff: 'direct' } });
    expect(initial.root.tool_selection.derived).toEqual({ agents: 'direct', jobs: 'code_mode' });
    const copiedRoot = { ...initial.root.tool_selection, derived: { jobs: 'code_mode' as const } };
    await button(surface, 'Save').click();
    await verify(copiedRoot);
    await removeRootGrant();
    expect((await read()).root.tool_selection.sources).toEqual({});
    await verify(copiedRoot);

    await choose(surface, 'Copy tools from', 'donor');
    await button(surface, 'Copy tools').click();
    await button(surface, 'Save').click();
    const copiedProfile = initial.profiles.donor.tool_selection;
    expect(copiedProfile).toEqual({
      codemode: 'only', builtin: { write: 'code_mode' }, derived: { mcp_resources: 'direct' },
      sources: { [cad]: { exposure: 'code_mode', selection: ['search'] } },
    });
    await verify(copiedProfile);
    await button(surface, 'Subagents').click();
    await open('donor');
    await tools.click();
    await button(surface, 'Clear tools').click();
    await button(surface, 'Save').click();
    await verify(copiedProfile);
    expect((await read()).profiles.donor.tool_selection.sources).toEqual({});

    await button(surface, 'Clear tools').click();
    await button(surface, 'Save').click();
    const cleared = { codemode: 'only', builtin: {}, derived: {}, sources: {} } as const;
    await verify(cleared);
    // Populate all three dimensions again so the preset must remove them independently of Clear.
    await choose(surface, 'reviewer exposure for github', 'Code Mode');
    await choose(surface, 'Jobs', 'Direct');
    await surface.getByRole('checkbox', { name: 'bash', exact: true }).check();
    await button(surface, 'Read-only builtins').click();
    await button(surface, 'Save').click();
    await verify({ ...cleared, builtin: readers });
    expect(github.counts).toMatchObject({ probes: 0, initializations: 0 });
  } finally { expect((await stopDogfoodPage(page, fixture, false)).requestCount).toBe(0); }
});
