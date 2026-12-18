import { expect, test, type Locator, type Page, type WebSocketRoute } from '@playwright/test';
import { once } from 'node:events';
import { mkdirSync, symlinkSync, writeFileSync } from 'node:fs';
import { createConnection, createServer } from 'node:net';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { startHttpMcpPeer } from './http-mcp-startup-gate';
import { choose, connectRemote, openEmptySession, openResourceModule, openSettingsPage } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';

function writePackage(directory: string, identity: string, url?: string) {
  const skill = join(directory, 'skills/check');
  mkdirSync(skill, { recursive: true });
  writeFileSync(join(skill, 'SKILL.md'), '---\nname: check\ndescription: Check a drawing\n---\nCheck the fixture drawing.\n');
  for (const folder of ['agents','workflows','hooks']) mkdirSync(join(directory, folder));
  writeFileSync(join(directory, 'agents/reviewer.toml'), "description='Review drawings'\ninstructions='Review the latest changes'\n");
  writeFileSync(join(directory, 'hooks/ready.toml'), "phase='stop'\nenabled=false\ndeadline_seconds=1\n[handler]\ntype='command'\nargv=['check']\n");
  writeFileSync(join(directory, 'workflows/release.yaml'), `description: Release drawings
block:
  input: {type: object, properties: {}, additionalProperties: false}
  nodes: {start: {type: start}, done: {type: return, outputs: []}}
  edges: [{from: start, to: done}]
`);
  if (url) {
    const python = join(directory, 'tools/geometry');
    mkdirSync(python, { recursive: true });
    writeFileSync(join(python, 'server.py'), 'from fastmcp import FastMCP\nmcp = FastMCP("geometry")\n');
    writeFileSync(join(python, 'requirements.txt'), '');
  }
  writeFileSync(join(directory, 'plugin.json'), JSON.stringify({
    extensions: { rustx: { python: url ? ['geometry'] : [], agents: ['reviewer'], workflows: ['release'], hooks: ['ready'], icon: 'lucide:pen-tool', category: 'Design' } },
    $schema: 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json', name: identity, version: '1.0.0', description: 'Inspect drawings',
  }));
  if (url) writeFileSync(join(directory, 'mcp.json'), JSON.stringify({
    $schema: 'https://agent-plugins.org/schemas/1.0.0/mcp.schema.json',
    mcpServers: { drawing: { type: 'streamable-http', url }, broken: { type: 'unsupported' } },
  }));
}

async function loopbackEndpoint(endpoint: string) {
  const upstream = new URL(endpoint);
  const server = createServer(browser => {
    const peer = createConnection({ host: upstream.hostname, port: Number(upstream.port) });
    browser.on('error', () => peer.destroy());
    peer.on('error', () => browser.destroy());
    browser.once('close', () => peer.destroy());
    peer.once('close', () => browser.destroy());
    browser.pipe(peer).pipe(browser);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  if (!address || typeof address === 'string') throw Error('Missing loopback MCP address');
  return { url: `http://127.0.0.1:${address.port}${upstream.pathname}`, close: () => server.close() };
}

const button = (owner: Locator | Page, name: string) => owner.getByRole(/^(Enable|Disable) /.test(name) ? 'switch' : 'button', { name, exact: true });
const heading = (owner: Locator | Page, name: string) => owner.getByRole('heading', { name, exact: true });

async function more(surface: Locator, name: string) {
  await expect(button(surface, 'More actions')).toBeEnabled();
  await button(surface, 'More actions').press('Enter');
  const menu = surface.page().getByRole('menu');
  await expect(menu.getByRole('menuitem', { disabled: false }).first()).toBeFocused();
  await menu.getByRole('menuitem', { name, exact: true }).press('Enter');
}

async function importDirectory(page: Page, surface: Locator, binding: string, directory: string, client = false) {
  await button(surface, 'Import plugin directory').click();
  const dialog = page.getByRole('dialog', { name: 'Import plugin directory' });
  await dialog.getByLabel('Source machine').selectOption(client ? 'client' : 'server');
  await dialog.getByLabel(client ? 'Directory relative to the source workspace' : 'Server directory path').fill(directory);
  await dialog.getByLabel('Installation name').fill(binding);
  await button(dialog, 'Import plugin directory').click();
  await expect(dialog).toHaveCount(0);
  await expect(button(surface, binding)).toBeVisible();
}

test('Agent Plugins follow Global, Workspace and Session authority through the browser', async ({ page }) => {
  const fixture = await startDogfood('web_console_dogfood', undefined, { serverPluginImports: true });
  const lifetime = new AbortController();
  const mcp = await startHttpMcpPeer(lifetime.signal, undefined, 'measure');
  let browserSocket: WebSocketRoute | undefined;
  let disconnected = false;
  let loopback: Awaited<ReturnType<typeof loopbackEndpoint>> | undefined;
  try {
    loopback = await loopbackEndpoint(mcp.url);
    const serverSource = join(fixture.workspaceB, 'incoming/cad');
    writePackage(serverSource, 'cad', loopback.url);
    symlinkSync('missing.txt', join(serverSource, 'broken-link'));
    writePackage(join(fixture.workspaceA, 'incoming/local-check'), 'local-check');
    await page.routeWebSocket(new URL(fixture.endpoint).href, route => {
      if (disconnected) { void route.close(); return; }
      route.connectToServer();
      browserSocket = route;
    });
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page.locator('body')).not.toHaveAttribute('data-ds-dark-theme', '');

    const plugins = await openResourceModule(page, 'plugins', 'Global');
    await importDirectory(page, plugins, 'cad', serverSource);
    await expect(plugins.getByRole('status').filter({ hasText: 'broken-link' })).toBeVisible();
    await openResourceModule(page, 'plugins', 'Workspace A');
    await button(plugins, 'cad').click();
    await button(plugins, 'Enable in this workspace').click();
    await expect(plugins.getByText('Owned here', { exact: true })).toBeVisible();
    await more(plugins, 'Restore global settings');
    await expect(plugins.getByText('Installed · unbound', { exact: true })).toBeVisible();
    await button(plugins, 'Plugins').click();
    await openResourceModule(page, 'plugins', 'Global');
    await button(plugins, 'cad').press('Enter');
    await expect(button(plugins, 'Plugins')).toBeFocused();
    await expect(plugins.getByText('Disabled', { exact: true })).toBeVisible();
    await button(plugins, 'Enable globally').click();
    await expect(plugins.getByText('Enabled', { exact: true })).toBeVisible();
    const geometry = plugins.getByRole('switch', { name: 'geometry', exact: true });
    await expect(plugins.getByText('Managed Python', { exact: true })).toBeVisible();
    await expect(geometry).toBeEnabled();
    if (!await geometry.isChecked()) {
      await geometry.click();
      await expect(geometry).toBeChecked();
    }
    await geometry.click();
    await expect(geometry).not.toBeChecked();
    const reviewer = plugins.getByRole('switch', { name: 'reviewer' });
    await expect(reviewer).toBeChecked();
    await reviewer.click();
    await expect(reviewer).not.toBeChecked();
    await expect(plugins.getByRole('switch', { name: 'release' })).toBeChecked();
    await expect(plugins.getByRole('switch', { name: 'ready' })).toBeVisible();
    await expect(plugins.getByText('Component errors', { exact: true })).toBeVisible();
    await button(plugins, 'drawing').click();
    await expect(plugins.getByRole('listitem', { name: 'drawing', exact: true }).getByText('MCP not prepared', { exact: true })).toBeVisible();
    const exposure = 'Root Agent exposure for plugin:cad:drawing';
    await choose(plugins, exposure, 'Code Mode');
    await expect(plugins.getByRole('combobox', { name: exposure })).toHaveAttribute('data-value', 'code_mode');
    await choose(plugins, exposure, 'Direct');
    await expect(plugins.getByRole('combobox', { name: exposure })).toHaveAttribute('data-value', 'direct');
    const selection = button(plugins, 'Tool selection for plugin:cad:drawing');
    await selection.click();
    await choose(plugins, 'Selection', 'Selected tools');
    await plugins.getByLabel('Raw tool name', { exact: true }).fill('measure');
    await button(plugins, 'Select tool').click();
    await expect(selection).toContainText('1 selected');
    await choose(plugins, 'Exposure for measure', 'Code Mode');
    const measure = plugins.getByRole('combobox', { name: 'Exposure for measure', exact: true });
    await expect(measure).toHaveAttribute('data-value', 'code_mode');
    const memberRules = plugins.locator('span:text-is("measure") + details');
    await memberRules.locator('summary').click();
    await choose(memberRules, 'Plan', 'Deny');
    await button(memberRules, 'Save approval rules').click();
    await expect(memberRules).not.toHaveAttribute('open', '');
    await expect(button(plugins, 'More actions')).toBeEnabled();
    expect(mcp.calls).toBe(0);
    await more(plugins, 'Check version');
    await expect(plugins.getByText('The declared version is unchanged.')).toBeVisible();
    await button(plugins, 'Plugins').press('Enter');
    await expect(heading(plugins, 'Plugins')).toBeFocused();

    const skills = await openResourceModule(page, 'skills', 'Global');
    const skillCard = skills.getByRole('listitem', { name: 'cad:check', exact: true });
    await expect(skillCard).toHaveCount(0);
    await openResourceModule(page, 'plugins', 'Global');
    await button(plugins, 'cad').click();
    await expect(heading(plugins, 'cad')).toBeVisible();
    await button(plugins, 'drawing').click();
    await selection.click();
    await expect(measure).toHaveAttribute('data-value', 'code_mode');
    await memberRules.locator('summary').click();
    await expect(memberRules.getByRole('combobox', { name: 'Plan' })).toHaveAttribute('data-value', 'deny');
    await expect(plugins.getByRole('combobox', { name: exposure })).toHaveAttribute('data-value', 'direct');
    await choose(plugins, 'Exposure for measure', 'Inherit (Direct)');
    await expect(measure).toContainText('Inherit (Direct)');
    await button(plugins, 'Plugins').click();
    const mcpServers = await openResourceModule(page, 'mcp', 'Global');
    const serverCard = mcpServers.getByRole('listitem', { name: 'plugin:cad:drawing', exact: true });
    await expect(serverCard).toHaveCount(0);
    await expect(mcpServers.getByText('plugin:cad:geometry', { exact: true })).toHaveCount(0);
    await openResourceModule(page, 'skills', 'Workspace A');
    await expect(skillCard).toHaveCount(0);
    await openResourceModule(page, 'mcp', 'Workspace A');
    await expect(serverCard).toHaveCount(0);
    await expect(mcpServers.getByText('plugin:cad:geometry', { exact: true })).toHaveCount(0);

    await openResourceModule(page, 'plugins', 'Workspace A');
    await button(plugins, 'cad').click();
    await expect(plugins.getByText('Inherited', { exact: true })).toBeVisible();
    await button(plugins, 'Disable in this workspace').click();
    await expect(plugins.getByText('Explicitly disabled here')).toBeVisible();
    await button(plugins, 'Enable in this workspace').click();
    await expect(plugins.getByText('Inherited', { exact: true })).toBeVisible();
    await button(plugins, 'Disable in this workspace').click();
    await expect(plugins.getByText('Explicitly disabled here')).toBeVisible();
    await button(plugins, 'Plugins').press('Enter');
    await expect(heading(plugins, 'Plugins')).toBeFocused();

    await openEmptySession(page, fixture, 'Workspace A');
    await page.getByRole('button', { name: /^Session panel/ }).click();
    const picker = page.getByRole('region', { name: 'Session plugins' });
    await button(picker, 'cad').click();
    const pluginChoice = picker.getByLabel('Plugin override for cad');
    await pluginChoice.selectOption({ label: 'Use Global installation · 1.0.0' });
    await button(picker, 'Save Session choice').click();
    await mcp.reached;
    await expect(picker.getByText('Pending application', { exact: true })).toBeVisible();
    mcp.release();
    await expect(picker.getByText('Applied to this Session', { exact: true })).toBeVisible({ timeout: 15_000 });

    await openResourceModule(page, 'plugins', 'Workspace A');
    await importDirectory(page, plugins, 'local-check', 'incoming/local-check', true);
    await button(plugins, 'local-check').click();
    await expect(button(plugins, 'Plugins')).toBeFocused();
    await more(plugins, 'Remove installation');
    const confirmation = page.getByRole('dialog', { name: 'Remove installation' });
    await expect(button(confirmation, 'Cancel')).toBeFocused();
    await button(confirmation, 'Remove installation').press('Enter');
    await expect(heading(plugins, 'Plugins')).toBeFocused();
    await expect(button(plugins, 'local-check')).toHaveCount(0);

    await openSettingsPage(page, 'General');
    await choose(page.locator('[data-settings-page]'), 'Language', '中文');
    await button(page, '插件').click();
    const localized = page.getByRole('region', { name: '插件', exact: true });
    await page.setViewportSize({ width: 390, height: 850 });
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
    await expect(page.locator('body')).toHaveAttribute('data-ds-dark-theme', '');
    const workspace = localized.getByRole('tab', { name: '工作区' });
    await workspace.focus();
    await workspace.press('ArrowRight');
    await expect(localized.getByRole('tab', { name: '全局' })).toBeFocused();
    await button(localized, 'cad').press('Enter');
    await expect(heading(localized, 'cad')).toBeVisible();
    expect(await localized.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    await expect(button(localized, '更多操作')).toBeEnabled();

    disconnected = true;
    if (!browserSocket) throw Error('Browser App Server socket was never observed');
    await browserSocket.close();
    await expect(localized.getByText('与应用服务端的连接已断开。', { exact: true })).toBeVisible();
    await expect(localized.getByText('正在显示上次获取的清单。', { exact: true })).toBeVisible();
    await expect(button(localized, '更多操作')).toBeDisabled();
  } finally {
    try { await stopDogfoodPage(page, fixture, false); }
    finally { loopback?.close(); lifetime.abort(); await mcp.close(); }
  }
});
