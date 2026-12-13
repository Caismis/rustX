import { formatArguments } from '../../src/app/resources/mcp/form-values';
import {editMcpConnection,openResourceModule,newSubagent} from './shell-actions';
import { expandModelAuthoring } from './shell-actions';
import { openEmptySession } from './shell-actions';
import {
  choose, chooseWorkspace, returnHome, connectRemote, openSettingsPage, openWorkspaceSettings, selectedSettingsPage,
} from './shell-actions';
import { expect, test } from '@playwright/test';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';

test('CFG3 structured source authoring, inert definitions, CAS and automatic no-op application', async ({ page }) => {
  const fixture = await startDogfood(); const errors: string[] = [];
  let invalidateNextWrite = false;
  page.on('pageerror', error => errors.push(error.message));
  try {
    await routeWorkspaceHost(page, fixture, {
      before: async () => {
        if (!invalidateNextWrite) return;
        invalidateNextWrite = false;
        appendFileSync(join(fixture.workspaceA, '.agents/mcp.toml'), '\n# external edit invalidates the draft revision\n');
      },
      observed: async () => {},
    }); await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page.getByLabel('Access token')).toBeHidden();
    await openEmptySession(page, fixture, 'Workspace A');
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeEnabled();
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    let settings = page.getByRole('region', { name: 'Settings', exact: true });
    expect(await selectedSettingsPage(page)).toBe('General');
    // Ordinary settings keep internal source paths out of the page.
    await openSettingsPage(page, 'Advanced');
    await expect(settings).not.toContainText(fixture.settings);
    settings=await openResourceModule(page,'mcp','Global');
    await settings.getByRole('button', { name: '＋ New MCP server', exact: true }).click();
    await settings.getByLabel('Name', { exact: true }).fill('local-fixture');
    await settings.getByLabel('Command', { exact: true }).fill('python3');
    await settings.getByLabel('Arguments (space-separated)',{exact:true}).fill(formatArguments([fileURLToPath(new URL('./web09-mcp.py', import.meta.url)), join(fixture.directory, 'mcp-started')]));
    await settings.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(settings.getByRole('listitem', { name: 'local-fixture', exact: true })).toBeVisible();
    expect(existsSync(join(fixture.directory, 'mcp-started'))).toBe(false);
    await openSettingsPage(page, 'Advanced');
    settings=page.getByRole('region',{name:'Settings',exact:true});
    await expect(settings.locator('[data-lifecycle=ready]')).toBeVisible();
    expect(existsSync(join(fixture.directory, 'mcp-started'))).toBe(false);
    // Author the registered Workspace source from its draft, outside the
    // existing Session's live MCP catalog.
    await chooseWorkspace(page, 'Workspace A');
    await openWorkspaceSettings(page, 'Workspace A'); await expandModelAuthoring(page);
    settings=await openResourceModule(page,'mcp','Workspace A');
    const globalMcp = settings.getByRole('group', { name: 'Available from Global', exact: true });
    const installedMcp = settings.getByRole('group', { name: 'Installed', exact: true });
    const globalMcpFile = join(fixture.directory, 'home/rustx/.agents/mcp.toml');
    const workspaceMcpFile = join(fixture.workspaceA, '.agents/mcp.toml');
    await editMcpConnection(globalMcp, 'local-fixture');
    // Opening a Global card from a Workspace keeps the Global authoring target.
    await expect(settings.getByRole('form', { name: 'Edit MCP server', exact: true }).getByText('Global', { exact: true })).toBeVisible();
    await expect(settings.getByLabel('Command', { exact: true })).toHaveValue('python3');
    await expect(settings.getByLabel('Command', { exact: true })).toBeEnabled();
    await expect(settings.getByRole('button', { name: 'Save', exact: true })).toBeDisabled();
    await expect(settings.getByRole('button', { name: 'Use global default MCP local-fixture', exact: true })).toHaveCount(0);
    await settings.getByLabel('Command', { exact: true }).fill('global-fixture-command');
    await settings.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(globalMcp.getByRole('listitem', { name: 'local-fixture', exact: true })).toContainText('global-fixture-command');
    expect(readFileSync(globalMcpFile, 'utf8')).toContain('global-fixture-command');
    expect(existsSync(workspaceMcpFile)).toBe(false);
    // Only the explicit Workspace override begins a Workspace definition.
    await globalMcp.getByRole('button', { name: 'Actions for local-fixture', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Override in Workspace', exact: true }).click();
    await expect(settings.getByRole('form', { name: 'Edit MCP server', exact: true }).getByText('Workspace A', { exact: true })).toBeVisible();
    await expect(settings.getByLabel('Command', { exact: true })).toHaveValue('global-fixture-command');
    await expect(settings.getByLabel('Command', { exact: true })).toBeDisabled();
    await settings.getByRole('button', { name: 'Override', exact: true }).click();
    await settings.getByLabel('Command', { exact: true }).fill('unused-workspace-command');
    await settings.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(installedMcp.getByRole('listitem', { name: 'local-fixture', exact: true })).toContainText('unused-workspace-command');
    expect(readFileSync(workspaceMcpFile, 'utf8')).toContain('unused-workspace-command');
    expect(readFileSync(globalMcpFile, 'utf8')).toContain('global-fixture-command');
    expect(readFileSync(globalMcpFile, 'utf8')).not.toContain('unused-workspace-command');
    await editMcpConnection(installedMcp, 'local-fixture');
    await settings.getByLabel('Command', { exact: true }).fill('preserved-draft');
    // The reviewed draft must be submitted before the external edit. An edit
    // before clicking can instead invalidate a publication-owned read and
    // correctly prevent submission, which never exercises the native write CAS.
    invalidateNextWrite = true;
    await settings.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(settings.getByRole('alert').filter({hasText:'was not saved because it changed elsewhere'})).toBeVisible();
    expect(invalidateNextWrite).toBe(false);
    await expect(settings.getByLabel('Command', { exact: true })).toHaveValue('preserved-draft');
    await settings.screenshot({ path: test.info().outputPath('cfg3-cas-conflict.png') });
    await settings.getByRole('button', { name: 'Use latest setting', exact: true }).first().click();
    await settings.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(installedMcp.getByRole('listitem', { name: 'local-fixture', exact: true })).toContainText('preserved-draft');
    const permissions = installedMcp.getByRole('button', { name: 'Permissions local-fixture', exact: true });
    await permissions.click();
    const rules = settings.getByRole('form', { name: 'Permissions', exact: true });
    await choose(rules, 'Plan', 'Ask');
    await choose(rules, 'Automatic', 'Allow');
    await choose(rules, 'Full Access', 'Deny');
    await settings.getByRole('button', { name: 'Save', exact: true }).click();
    await expect.poll(() => readFileSync(workspaceMcpFile, 'utf8')).toContain('full_access = "deny"');
    expect(readFileSync(globalMcpFile, 'utf8')).not.toContain('full_access = "deny"');
    await settings.getByRole('button', { name: 'MCP servers', exact: true }).click();
    await permissions.click();
    await expect(rules.getByRole('combobox', { name: 'Plan' })).toHaveText('Ask');
    await expect(rules.getByRole('combobox', { name: 'Automatic' })).toHaveText('Allow');
    await expect(rules.getByRole('combobox', { name: 'Full Access' })).toHaveText('Deny');
    await expect(settings.getByRole('combobox', { name: 'Root Agent exposure for local-fixture' })).toHaveText('Disabled');
    settings=await openResourceModule(page,'subagents','Workspace A');
    await newSubagent(settings,'reviewer');
    await settings.getByLabel('Description', { exact: true }).fill('Independent review profile');
    await settings.getByLabel('System prompt', { exact: true }).fill('Review the requested change and report concrete findings.');
    await settings.getByRole('tab', { name: 'Advanced', exact: true }).click();
    await expect(settings.getByRole('heading', { name: 'Advanced options', exact: true })).toBeVisible();
    const todo = settings.getByRole('switch', { name: 'Todo', exact: true });
    await expect(todo).not.toBeChecked();
    await todo.check();
    await choose(settings, 'Exposure for Todo', 'Code Mode');
    await expect(settings.getByRole('switch', { name: /Goal|Scheduler/ })).toHaveCount(0);
    const toolsTab = settings.getByRole('tab', { name: 'Tools & skills', exact: true });
    await toolsTab.click();
    const builtin = (name: string) => settings.getByRole('checkbox', { name, exact: true });
    await settings.getByRole('button', { name: 'Copy tools', exact: true }).click();
    await expect(builtin('bash')).toBeChecked();
    await expect(settings.getByRole('combobox', { name: 'Agent controls' })).toHaveCount(0);
    await choose(settings, 'Code Mode', 'Only');
    await settings.getByRole('button', { name: 'Clear tools', exact: true }).click();
    await expect(builtin('bash')).not.toBeChecked();
    await expect(builtin('read')).not.toBeChecked();
    await settings.getByRole('button', { name: 'Read-only builtins' }).click();
    for (const name of ['read', 'grep', 'find', 'ls']) await expect(builtin(name)).toBeChecked();
    await expect(builtin('write')).not.toBeChecked();
    await choose(settings, 'Exposure for read', 'Code Mode');
    await expect(settings.getByRole('combobox', { name: 'Code Mode', exact: true })).toHaveAttribute('data-value', 'only');
    await settings.getByRole('button', { name: 'Save', exact: true }).click();
    // A committed save closes the editor; the catalog entry opens it again.
    await settings.getByRole('listitem',{name:'reviewer',exact:true}).getByRole('button',{name:'reviewer',exact:true}).click();
    await expect(settings.getByLabel('Description',{exact:true})).toHaveValue('Independent review profile');
    const profile = readFileSync(join(fixture.workspaceA, '.agents/agents/reviewer.toml'), 'utf8');
    expect(profile).toContain('codemode = "only"');
    expect(profile).toContain('read = "code_mode"');
    expect(profile).not.toMatch(/^(bash|write|agents|approval_mode|workflows) =/m);
    await toolsTab.click();
    await expect(settings.getByRole('combobox', { name: 'Exposure for read' })).toHaveAttribute('data-value', 'code_mode');
    await expect(settings.getByRole('combobox', { name: 'Code Mode', exact: true })).toHaveAttribute('data-value', 'only');
    await expect(builtin('bash')).not.toBeChecked();
    await settings.getByRole('tab', { name: 'Advanced', exact: true }).click();
    await expect(todo).toBeChecked();
    await expect(settings.getByRole('combobox', { name: 'Exposure for Todo' })).toHaveAttribute('data-value', 'code_mode');
    // A clean editor's footer Cancel is disabled; leaving is the breadcrumb.
    await settings.getByRole('button',{name:'Subagents',exact:true}).click();
    await settings.screenshot({ path: test.info().outputPath('cfg3-named-agent.png') });
    await openSettingsPage(page, 'Advanced');
    settings=page.getByRole('region',{name:'Settings',exact:true});
    await expect(settings.locator('[data-lifecycle=ready]')).toBeVisible();
    await expect(settings.getByRole('button', { name: 'Adopt prepared context', exact: true })).toHaveCount(0);
    await page.setViewportSize({ width: 390, height: 844 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: test.info().outputPath('cfg3-settings-mobile.png'), fullPage: true });
    // A Workspace surface has no General page: appearance is set globally, from
    // the desktop layout where the Workspace object action is reachable.
    await page.setViewportSize({ width: 1440, height: 1000 });
    await returnHome(page);
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    settings=page.getByRole('region',{name:'Settings',exact:true});
    await settings.getByRole('button', { name: 'User (global)', exact: true }).click();
    // Scope switching retains the current tab; Appearance lives on General.
    await openSettingsPage(page, 'General');
    await settings.getByRole('group', { name: 'Appearance', exact: true }).getByRole('button', { name: 'Dark', exact: true }).click();
    await returnHome(page);
    await openWorkspaceSettings(page, 'Workspace A'); await expandModelAuthoring(page);
    settings=await openResourceModule(page,'subagents','Workspace A');
    await settings.getByRole('listitem',{name:'reviewer',exact:true}).getByRole('button',{name:'reviewer',exact:true}).click();
    await page.setViewportSize({ width: 390, height: 844 });
    await settings.getByRole('form', { name: 'Agent reviewer', exact: true }).evaluate(el => el.scrollIntoView({ block: 'start' }));
    await page.screenshot({ path: test.info().outputPath('cfg3-agent-mobile-dark.png') });
    expect(errors).toEqual([]);
    expect(existsSync(join(fixture.directory, 'mcp-started'))).toBe(false);
  } finally { const report = await stopDogfoodPage(page, fixture, false); expect(report.requestCount).toBe(0); }
});
