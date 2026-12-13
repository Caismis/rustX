import { expect, test } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { choose, connectRemote, enableWorkspaceCustomization, openSettingsPage, openWorkspaceSettings, settledSetting } from './shell-actions';

// Model/provider creation and shared API format have their own real-native
// coverage in model-authoring.spec.ts. This flow covers the other settings.
test('Workspace settings save permissions and features, and keep configuration repair actionable without diagnostics dumps', async ({ page }) => {
  const fixture = await startDogfood();
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openWorkspaceSettings(page, 'Workspace A');
    const settings = page.getByRole('region', { name: 'Settings', exact: true });
    await openSettingsPage(page, 'Agent');
    await enableWorkspaceCustomization(page);
    await expect(settings.getByRole('form', { name: 'Global instructions', exact: true })).toHaveCount(0);
    const guidance = settings.getByRole('form', { name: 'Project guidance', exact: true });
    await guidance.getByRole('switch', { name: 'Automatically load project guidance' }).uncheck();
    await settledSetting(guidance);
    expect(readFileSync(`${fixture.workspaceA}/rustx.toml`, 'utf8')).toContain('inherit = false');
    await expect(settings.getByRole('form', { name: 'Instructions', exact: true })).toHaveCount(0);

    await openSettingsPage(page, 'Tools & Permissions');
    await enableWorkspaceCustomization(page);
    const tools = settings.getByRole('form', { name: 'Built-in tools', exact: true });
    await tools.getByRole('switch', { name: 'read', exact: true }).uncheck();
    await settledSetting(tools);
    await choose(tools, 'Exposure for write', 'Code Mode');
    await settledSetting(tools);
    const mode = settings.getByRole('form', { name: 'Code Mode', exact: true });
    const derived = settings.getByRole('form', { name: 'Derived tools', exact: true });
    const effective = settings.locator('details').filter({ has: page.locator('summary', { hasText: 'Effective Tools · Saved settings for the next admission' }) });
    await effective.locator('summary').click();
    const route = (name: string) => effective.getByRole('listitem').filter({ has: page.getByText(name, { exact: true }) });
    await expect(route('write')).toContainText('Direct · Script only');
    await expect(route('write')).toContainText('Code Mode · Available');
    await choose(derived, 'Jobs', 'Code Mode');
    await settledSetting(derived);
    await choose(mode, 'Code Mode', 'Off');
    await settledSetting(mode);
    await expect(route('bash')).toContainText('Job controls unavailable');
    await expect(route('grep')).toContainText('Direct · Available');
    await choose(derived, 'Jobs', 'Automatic');
    await settledSetting(derived);
    await expect(route('bash')).toContainText('Direct · Available');
    for (const name of ['job_list', 'job_output', 'job_kill']) await expect(route(name)).toContainText('Direct · Available');
    await choose(mode, 'Code Mode', 'Only');
    await settledSetting(mode);
    await expect(route('bash')).toContainText('Direct · Hidden by Code Mode Only');
    await expect(route('bash')).toContainText('Code Mode · Available');
    await choose(mode, 'Code Mode', 'On');
    await settledSetting(mode);
    await expect(route('bash')).toContainText('Direct · Available');
    await expect(tools.getByRole('combobox', { name: 'Exposure for write' })).toHaveAttribute('data-value', 'code_mode');
    await expect(settings.getByRole('form',{name:'Available skills',exact:true})).toHaveCount(0);
    await expect(settings.getByRole('note', { name: 'Agent controls' })).toHaveCount(0);

    await openSettingsPage(page, 'Extensions');
    await settings.getByRole('tab', { name: 'Built-in', exact: true }).click();
    await enableWorkspaceCustomization(page);
    const todo = settings.getByRole('switch', { name: 'Enable Todo', exact: true });
    // The settings row itself is the click target that actuates the toggle.
    await todo.locator('xpath=..').click();
    await settledSetting(todo.locator('xpath=ancestor::form'));
    await expect(todo).toBeEnabled();
    await expect(todo).toBeChecked();
    const scheduler = settings.getByRole('switch', { name: 'Enable Scheduler', exact: true });
    const extension = scheduler.locator('xpath=ancestor::form');
    await scheduler.check();
    await settledSetting(extension);
    await expect(extension).toContainText('schedule_create, schedule_edit, schedule_list, schedule_view');
    await choose(extension, 'Exposure for Enable Scheduler', 'Direct');
    await settledSetting(extension);
    await scheduler.uncheck();
    await settledSetting(extension);
    await expect(extension.getByRole('combobox')).toHaveAttribute('data-value', 'direct');
    await openSettingsPage(page, 'Tools & Permissions');
    await expect(tools.getByRole('switch', { name: 'read', exact: true })).not.toBeChecked();
    await expect(tools.getByRole('combobox', { name: 'Exposure for write' })).toHaveAttribute('data-value', 'code_mode');
    await expect(mode.getByRole('combobox')).toHaveAttribute('data-value', 'on');
    await expect(derived.getByRole('combobox', { name: 'Jobs' })).toContainText('Automatic');

    await openSettingsPage(page, 'Advanced');
    await expect(settings.getByRole('button', { name: 'Configuration details', exact: true })).toHaveCount(0);
    await expect(settings.getByRole('form', { name: 'App Server policy', exact: true })).toHaveCount(0);
    await expect(settings.getByLabel('Source and application projection')).toHaveCount(0);
    await expect(settings.getByText(/Revision:|Draft base revision:/)).toHaveCount(0);
    const file = `${fixture.workspaceA}/rustx.toml`;
    const authored = readFileSync(file, 'utf8');
    writeFileSync(file, 'invalid = [');
    await settings.getByRole('button', { name: 'Rescan configuration files', exact: true }).click();
    await expect(settings.getByRole('form', { name: 'Repair invalid source', exact: true })).toBeVisible();
    await expect(page.locator('[data-toast][data-foreground]').filter({ hasText: 'malformed TOML' }).first()).toBeVisible();
    await settings.screenshot({ path: test.info().outputPath('settings-repair-needed.png') });
    writeFileSync(file, authored);
    await settings.getByRole('button', { name: 'Rescan configuration files', exact: true }).click();
    // The rescan's reread must land before customizing: its adoption re-derives
    // the follow-global state and would drop a customization staged mid-flight.
    await expect(settings.locator('[data-lifecycle="ready"]')).toBeVisible();
    await enableWorkspaceCustomization(page);
    const timeout = settings.getByRole('form', { name: 'Model timeout', exact: true });
    await expect(timeout).toBeVisible();
    await expect(timeout.getByLabel('Response start timeout (ms)', { exact: true })).toBeEnabled();
    await expect(settings.getByRole('form', { name: 'Repair invalid source', exact: true })).toHaveCount(0);
    expect(errors).toEqual([]);
  } finally {
    const report = await stopDogfoodPage(page, fixture, false);
    expect(report.requestCount).toBe(0);
  }
});
