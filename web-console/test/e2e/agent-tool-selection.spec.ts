import { expect, test, type Locator, type Page } from '@playwright/test';
import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { AgentInspection, EffectiveToolRoute, ToolSelectionDocument } from '../../../protocol/app-server/v101';
import { en } from '../../src/locale/dictionaries/settings';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { choose, connectRemote, openResourceModule } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';

const readers = { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' } as const;
const githubTools = ['get_issue', 'get_diff', 'list_commits'];
const cad = 'plugin:cad:tools';
const button = (scope: Locator, name: string) => scope.getByRole('button', { name, exact: true });
const toggle = (scope: Locator, name: string) => scope.getByRole('switch', { name, exact: true });
const combo = (scope: Locator, name: string) => scope.getByRole('combobox', { name, exact: true });
const options = (scope: Locator) => scope.getByText('Tool options', { exact: true });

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
[agent.tools.native]
goal = "direct"
scheduler = "direct"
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
    const local = surface.getByRole('group', { name: 'Workspace', exact: true });
    await button(local.getByRole('listitem', { name, exact: true }), name).click();
    await expect(surface.getByRole('form', { name: `Agent ${name}`, exact: true })).toBeVisible();
  };
  const removeRootGrant = async () => {
    await button(surface, 'reviewer').click();
    await button(surface, 'Subagents').click();
    const mcp = await openResourceModule(page, 'mcp', 'Workspace A');
    await button(mcp, 'Actions for github').first().click();
    await page.getByRole('menuitem', { name: 'Root Agent tool availability' }).click();
    const availability = page.getByRole('dialog', { name: 'github' });
    await button(availability, 'Use Global policy').click();
    await expect(combo(availability, 'Root Agent exposure for github')).toHaveText('Disabled');
    await page.keyboard.press('Escape');
    await openResourceModule(page, 'subagents', 'Workspace A');
  };
  return { surface, read, open, removeRootGrant, file, github };
}

async function checkEffective(surface: Locator, { routes }: AgentInspection) {
  const details = surface.locator('details').filter({ has: surface.page().locator('summary', {
    hasText: 'Available tools',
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
[tools.native]
present = "direct"
`);
    }
    writeFileSync(join(local, 'broken.toml'), 'description = [');
    const { surface, read, open, removeRootGrant, file, github } = await openProfiles(page, fixture, `description = "Code reviewer"
instructions = "Review the changes and report actionable findings."
skills = []
[tools]
mode = "hybrid"
[tools.native]
todo = "direct"
read = "direct"
grep = "direct"
find = "direct"
ls = "direct"
bash = "disabled"
write = "disabled"
edit = "disabled"
[tools.sources.github]
resources = false
exposure = "code_mode"
selection = ["get_issue", "get_diff", "list_commits"]
[tools.sources.github.tool_exposure]
get_diff = "direct"
[tools.sources."plugin:cad:tools"]
exposure = "code_mode"
selection = ["search"]
[context.time]
enabled = true
`);
    const inherited = surface.getByRole('group', { name: 'Available from Global', exact: true });
    for (const name of ['reviewer', 'broken']) {
      await expect(inherited.getByRole('listitem', { name, exact: true })).toContainText(`Global ${name}`);
    }
    await open('broken');
    const broken = surface.getByRole('form', { name: 'Agent broken', exact: true });
    await expect(broken).toHaveAttribute('data-authored-value', 'unparsed');
    await expect(broken.getByLabel('Instructions', { exact: true })).toHaveValue('');
    await button(surface, 'Subagents').click();
    const { authored: original, profiles } = await read();
    expect(profiles).not.toHaveProperty('broken');
    expect(profiles.reviewer.source).toBe(file);
    const tools = button(surface, 'Resources');
    const githubFields = surface.getByRole('region', { name: 'github', exact: true });
    await open();
    await tools.click();
    await button(githubFields, 'github').click();
    await button(githubFields, 'Remove source policy').click();
    await button(surface, 'Save').click();
    await open();
    await tools.click();
    await expect(toggle(githubFields, 'github')).not.toBeChecked();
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
    await button(githubFields, 'github').click();
    await choose(githubFields, 'Exposure for github', 'Code Mode');
    await choose(githubFields, 'Selection', 'Selected tools');
    for (const name of githubTools) {
      await githubFields.getByLabel('Tool name', { exact: true }).fill(name);
      await button(githubFields, 'Add tool').click();
    }
    await toggle(githubFields, 'Read resources').click();
    await choose(githubFields, 'Exposure for get_diff', 'Direct');
    await button(surface, 'Save').click();
    await open();
    const saved = await read();
    expect(saved.authored).toEqual(original);
    expect(saved.root.tool_selection.sources).toEqual({});
    expect(saved.child.tool_selection).toEqual({ mode: 'hybrid',
      native: { ...readers, todo: 'direct', bash: 'disabled', write: 'disabled', edit: 'disabled' },
      sources: {
        github: { resources: false, exposure: 'code_mode', selection: githubTools, tool_exposure: { get_diff: 'direct' } },
        [cad]: { exposure: 'code_mode', selection: ['search'] },
      },
    });
    expect(readFileSync(file, 'utf8')).toContain('get_diff = "direct"');
    await expect(surface.getByLabel('When to use', { exact: true })).toHaveValue('Code reviewer');
    await expect(surface.getByLabel('Instructions', { exact: true })).toHaveValue('Review the changes and report actionable findings.');
    await button(surface, 'Advanced').click();
    await expect(combo(surface, 'Current time')).toHaveAttribute('data-value', 'on');
    await button(surface, 'reviewer').click();
    await tools.click();
    await options(surface).click();
    await expect(combo(surface, 'Tool mode')).toHaveAttribute('data-value', 'hybrid');
    for (const name of Object.keys(readers)) await expect(combo(surface, `Exposure for ${name}`)).toHaveText('Direct');
    for (const name of ['bash', 'write', 'edit', 'present']) {
      await expect(toggle(surface, name)).not.toBeChecked();
    }
    await button(githubFields, 'github').click();
    await expect(toggle(githubFields, 'Read resources')).not.toBeChecked();
    for (const name of githubTools) await expect(toggle(githubFields, 'github · ' + name)).toBeChecked();
    await expect(combo(githubFields, 'Exposure for get_diff')).toHaveText('Direct');
    await expect(combo(githubFields, 'Exposure for get_issue')).toHaveText('Inherit (Code Mode)');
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
[context.time]
enabled = true
`, `description = "Donor"
instructions = "Do not copy me."
[permissions]
plan = "deny"
automatic = "ask"
full_access = "allow"
[tools]
mode = "code_only"
native = { write = "code_mode" }
[tools.sources."plugin:cad:tools"]
exposure = "code_mode"
selection = ["search"]
`);
    const initial = await read();
    const tools = button(surface, 'Resources');
    const verify = async (selection: ToolSelectionDocument) => {
      await open();
      const { authored, child } = await read();
      expect(authored).toEqual({ ...initial.authored, tools: selection });
      expect(child.tool_selection).toEqual(selection);
      expect(child).toMatchObject({ agents: [], workflows: [], agent_controls: [] });
      expect(readFileSync(file, 'utf8')).not.toMatch(/^(?:agents|workflows|approval_mode|permissions|credentials) =|^\[(?:permissions|plugin_packages|plugins\.goal|plugins\.scheduler|mcp_servers)\b/m);
      await expect(combo(surface, 'Model')).toHaveAttribute('data-value', 'fixture/second-model');
      await expect(surface.getByLabel('Instructions', { exact: true })).toHaveValue('Keep these instructions.');
      await button(surface, 'Advanced').click();
      await expect(surface.getByRole('switch', { name: /Goal|Scheduler/ })).toHaveCount(0);
      await expect(combo(surface, 'Current time')).toHaveAttribute('data-value', 'on');
      await button(surface, 'reviewer').click();
      await tools.click();
      await options(surface).click();
      await expect(combo(surface, 'Agent controls')).toHaveCount(0);
      await expect(combo(surface, 'Tool mode')).toHaveAttribute('data-value', selection.mode ?? 'hybrid');
      for (const name of ['read', 'grep', 'find', 'ls', 'write', 'edit', 'bash', 'ask_user_question', 'present', 'todo']) {
        const exposure = selection.native?.[name];
        if (exposure && exposure !== 'disabled') await expect(combo(surface, `Exposure for ${name}`)).toHaveAttribute('data-value', exposure);
        else await expect(toggle(surface, name)).not.toBeChecked();
      }
      await button(surface, 'github').click();
      await expect(combo(surface, 'Exposure for github')).toHaveAttribute('data-value', selection.sources?.github?.exposure ?? 'disabled');
      expect(child.routes.native.codemode).toMatchObject({ direct: 'allowed', script: 'wrapper_recursion' });
      await checkEffective(surface, child);
    };
    await open();
    await tools.click();
    await options(surface).click();
    await expect(surface.getByText(en['tools-page.copy-help'], { exact: true })).toBeVisible();
    await expect(combo(surface, 'Copy tools from')).toHaveText('Root Agent');
    await button(surface, 'Copy tools').click();
    await expect(combo(surface, 'Jobs')).toHaveCount(0);
    expect(initial.root.tool_selection.sources?.github).toMatchObject({ tool_exposure: { get_diff: 'direct' } });
    const { goal: _goal, scheduler: _scheduler, ...native } = initial.root.tool_selection.native ?? {};
    const copiedRoot = { ...initial.root.tool_selection, native };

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
      mode: 'code_only', native: { write: 'code_mode' },
      sources: { [cad]: { exposure: 'code_mode', selection: ['search'] } },
    });
    await verify(copiedProfile);
    await button(surface, 'reviewer').click();
    await button(surface, 'Subagents').click();
    await open('donor');
    await tools.click();
    await options(surface).click();
    await button(surface, 'Clear tools').click();
    await button(surface, 'Save').click();
    await verify(copiedProfile);
    expect((await read()).profiles.donor.tool_selection.sources).toEqual({});

    await button(surface, 'Clear tools').click();
    await button(surface, 'Save').click();
    const cleared = { mode: 'code_only', native: {}, sources: {} } as const;
    await verify(cleared);
    await choose(surface, 'Exposure for github', 'Code Mode');
    await toggle(surface, 'bash').click();
    await button(surface, 'Read-only builtins').click();
    await button(surface, 'Save').click();
    await verify({ ...cleared, native: readers });
    expect(github.counts).toMatchObject({ probes: 0, initializations: 0 });
  } finally { expect((await stopDogfoodPage(page, fixture, false)).requestCount).toBe(0); }
});

test('Inherited grants persist as exceptions and plugin contents stay read-only', async ({ page }) => {
  const fixture = await startDogfood();
  try {
    const { surface, read, open } = await openProfiles(page, fixture, `description = "Code reviewer"
[inherit]
native = true
mcp = true
skills = true
plugins = true
hooks = true
`);
    await open();
    await button(surface, 'Resources').click();
    await button(surface, 'Add Plugins exception').click();
    const plugins = page.getByRole('dialog', { name: 'Plugins exceptions' });
    await plugins.getByRole('button', { name: /cad/ }).click();
    await expect(plugins).toContainText('review');
    await expect(plugins.getByRole('switch')).toHaveCount(0);
    await expect(plugins.getByRole('combobox')).toHaveCount(1);
    await choose(plugins, 'cad', 'Always off');
    await button(plugins, 'Done').click();
    await button(surface, 'Add MCP servers exception').click();
    const servers = page.getByRole('dialog', { name: 'MCP servers exceptions' });
    await expect(servers.getByText(cad, { exact: true })).toHaveCount(0);
    await choose(servers, 'github', 'Always off');
    await button(servers, 'Done').click();
    await button(surface, 'Save').click();
    await open();
    const { authored, child } = await read();
    expect(authored.exceptions).toMatchObject({ mcp: { github: 'disabled' }, plugins: { cad: 'disabled' } });
    expect(child.tool_selection.sources ?? {}).not.toHaveProperty('github');
    expect(child.skills.some(skill => skill.plugin?.binding === 'cad')).toBe(false);
    await button(surface, 'Resources').click();
    await button(surface, 'Restore inheritance for github').click();
    await button(surface, 'Restore inheritance for cad').click();
    await button(surface, 'Save').click();
    await open();
    const restored = await read();
    expect(restored.child.tool_selection.sources?.github).toEqual(restored.root.tool_selection.sources?.github);
    expect(restored.child.skills.some(skill => skill.plugin?.binding === 'cad')).toBe(true);
  } finally { expect((await stopDogfoodPage(page, fixture, false)).requestCount).toBe(0); }
});

test('Tool mode and time override the main agent independently and can follow it again', async ({ page }) => {
  const fixture = await startDogfood();
  try {
    const { surface, read, open } = await openProfiles(page, fixture, '[inherit]\nnative=true\nmcp=true');
    await open();
    await button(surface, 'Resources').click();
    await expect(combo(surface, 'Tool mode')).toHaveAttribute('data-value', 'inherit');
    await choose(surface, 'Tool mode', 'Direct');
    await button(surface, 'reviewer').click();
    await button(surface, 'Advanced').click();
    await expect(combo(surface, 'Current time')).toHaveAttribute('data-value', 'inherit');
    await expect(combo(surface, 'Time zone')).toHaveCount(0);
    await choose(surface, 'Current time', 'On');
    await choose(surface, 'Time zone', 'Asia/Shanghai');
    await button(surface, 'Save').click();
    await open();
    const saved = await read();
    expect(saved.child.tool_selection.mode).toBe('direct');
    expect(saved.authored.context?.time).toEqual({ enabled: true, timezone: 'Asia/Shanghai' });
    await button(surface, 'Advanced').click();
    await expect(combo(surface, 'Time zone')).toHaveText('Asia/Shanghai');
    await choose(surface, 'Current time', 'Off');
    await expect(combo(surface, 'Time zone')).toHaveCount(0);
    await choose(surface, 'Current time', 'Inherit from main agent');
    await button(surface, 'reviewer').click();
    await button(surface, 'Resources').click();
    await choose(surface, 'Tool mode', 'Inherit from main agent');
    await button(surface, 'Save').click();
    await open();
    const restored = await read();
    expect(restored.authored.context?.time).toBeUndefined();
    expect(restored.authored.tools?.mode).toBeUndefined();
    expect(restored.child.tool_selection.mode).toBe(restored.root.tool_selection.mode);
  } finally { expect((await stopDogfoodPage(page, fixture, false)).requestCount).toBe(0); }
});
