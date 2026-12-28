import {editMcpConnection, openResourceModule, savePage } from './shell-actions';
import { openEmptySession } from './shell-actions';
import { connectRemote } from './shell-actions';
import { expect, test } from '@playwright/test';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { choose, chooseWorkspace, openSettingsPage, openWorkspaceSettings, selectedSettingsPage } from './shell-actions';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';

// Real native source fixtures: the browser only edits the generated projection.
test('Auxiliary selections round-trip and implicit MCP sources remain editable', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const fixture = await startDogfood();
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  const summary = `auxiliary = { mode = "explicit", model = "summary-a", profile = { mode = "explicit", id = "deep" }, max_output_tokens = { mode = "limit", tokens = 2048 }, request_params = \'{"temperature":0.2}\' }\n`;
  try {
    mkdirSync(join(fixture.workspaceA, '.agents'), { recursive: true });
    writeFileSync(join(fixture.workspaceA, 'rustx.toml'), ['summary-a', 'summary-b'].map(id => `
[models."${id}"]
provider = "fixture"
id = "console-model"
context_window = 128000
max_output_tokens = 4096
capabilities = { input_modalities = ["text"], output_modalities = ["text"] }
compat = { chat_reasoning_replay = "omit" }
default_profile = "deep"
profiles = { deep = { request_params = '{}' }, quick = { request_params = '{"temperature":0.1}' } }
`).join('') + '[agent.model]\nmodel = "fixture/console-model"\n' + summary);
    const mcpFile = join(fixture.workspaceA, '.agents/mcp.toml');
    writeFileSync(mcpFile, '[mcp_servers.implicit-http]\nurl = "https://example.invalid/mcp"\nheaders = { Authorization = "fixture-header-secret" }\n[mcp_servers.implicit-stdio]\ncommand = "fixture-not-executed"\nenv = { TOKEN = "fixture-env-secret" }\n');
    await routeWorkspaceHost(page, fixture); await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page.getByLabel('Access token')).toBeHidden();
    await openEmptySession(page, fixture, 'Workspace A');
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeEnabled();
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('region', { name: 'Settings', exact: true });

    expect(await selectedSettingsPage(page)).toBe('General');
    await chooseWorkspace(page, 'Workspace A');
    await openWorkspaceSettings(page, 'Workspace A');
    await openSettingsPage(page, 'Agent');
    const form = settings.getByRole('form', { name: 'Default model', exact: true });
    await expect(form.getByRole('combobox', { name: /Auxiliary model$/ })).toBeHidden();
    await choose(form, 'Model', 'summary-b');
    await choose(form, 'Profile', 'quick');
    await savePage(settings);
    const root = readFileSync(join(fixture.workspaceA, 'rustx.toml'), 'utf8');
    expect(root).toContain('model = "summary-b"');
    expect(root).toContain('profile = "quick"');
    expect(root).toContain('auxiliary');
    expect(root).toMatch(/request_params = '\{"temperature":0\.2\}'/);
    const surface=await openResourceModule(page,'mcp','Workspace A');
    for (const transport of ['http', 'stdio'] as const) {
      await editMcpConnection(surface, `implicit-${transport}`);
      await expect(surface).not.toContainText('fixture-header-secret');
      await expect(surface).not.toContainText('fixture-env-secret');
      await surface.getByRole('button', { name: 'JSON', exact: true }).click();
      const editor = surface.getByLabel('Complete configuration',{exact:true});
      const config = JSON.parse(await editor.innerText());
      const definition = config[`implicit-${transport}`];
      expect(config).not.toHaveProperty('retained_headers');
      expect(config).not.toHaveProperty('retained_env');
      if (transport === 'http') definition.url = 'https://example.invalid/edited';
      else definition.cwd = fixture.workspaceA;
      await editor.fill(JSON.stringify(config));
      await surface.getByRole('button', { name: 'Save', exact: true }).click();
      await expect(surface.getByRole('listitem', { name: `implicit-${transport}`, exact: true })).toBeVisible();
    }
    const mcp = readFileSync(mcpFile, 'utf8');
    expect(mcp).toContain('fixture-header-secret'); expect(mcp).toContain('fixture-env-secret');
    expect(mcp).not.toMatch(/^type\s*=/m);
    await openSettingsPage(page, 'Advanced');
    await expect(settings.locator('[data-lifecycle=ready]')).toBeVisible();
    expect(errors).toEqual([]);
  } finally { const report = await stopDogfoodPage(page, fixture, false); expect(report.requestCount).toBe(0); }
});
