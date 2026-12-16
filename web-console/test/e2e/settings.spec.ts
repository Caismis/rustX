import { expect, test } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { choose, connectRemote, enableWorkspaceCustomization, openSettingsPage, openWorkspaceSettings, savePage } from './shell-actions';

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
    await savePage(settings);
    expect(readFileSync(`${fixture.workspaceA}/rustx.toml`, 'utf8')).toContain('inherit = false');
    await expect(settings.getByRole('form', { name: 'Instructions', exact: true })).toHaveCount(0);

    await openSettingsPage(page, 'Tools & Permissions');
    await enableWorkspaceCustomization(page);
    const tools = settings.getByRole('form', { name: 'Built-in tools', exact: true });
    await tools.getByRole('switch', { name: 'read', exact: true }).uncheck();
    await savePage(settings);
    await choose(tools, 'Exposure for write', 'Code Mode');
    await savePage(settings);
    const mode = settings.getByRole('form', { name: 'Code Mode', exact: true });
    const derived = settings.getByRole('form', { name: 'Derived tools', exact: true });
    const effective = settings.locator('details').filter({ has: page.locator('summary', { hasText: 'Effective Tools · Saved settings for the next admission' }) });
    await effective.locator('summary').click();
    const route = (name: string) => effective.getByRole('listitem').filter({ has: page.getByText(name, { exact: true }) });
    await expect(route('write')).toContainText('Direct · Script only');
    await expect(route('write')).toContainText('Code Mode · Available');
    await choose(derived, 'Jobs', 'Code Mode');
    await savePage(settings);
    await choose(mode, 'Code Mode', 'Off');
    await savePage(settings);
    await expect(route('bash')).toContainText('Job controls unavailable');
    await expect(route('grep')).toContainText('Direct · Available');
    await choose(derived, 'Jobs', 'Automatic');
    await savePage(settings);
    await expect(route('bash')).toContainText('Direct · Available');
    for (const name of ['job_list', 'job_output', 'job_kill']) await expect(route(name)).toContainText('Direct · Available');
    await choose(mode, 'Code Mode', 'Only');
    await savePage(settings);
    await expect(route('bash')).toContainText('Direct · Hidden by Code Mode Only');
    await expect(route('bash')).toContainText('Code Mode · Available');
    await choose(mode, 'Code Mode', 'On');
    await savePage(settings);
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
    await savePage(settings);
    await expect(todo).toBeEnabled();
    await expect(todo).toBeChecked();
    const scheduler = settings.getByRole('switch', { name: 'Enable Scheduler', exact: true });
    const extension = scheduler.locator('xpath=ancestor::form');
    await scheduler.check();
    await savePage(settings);
    await expect(extension).toContainText('schedule_create, schedule_edit, schedule_list, schedule_view');
    await choose(extension, 'Exposure for Enable Scheduler', 'Direct');
    await savePage(settings);
    await scheduler.uncheck();
    await savePage(settings);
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
    await expect(timeout.getByLabel('Response start timeout (seconds)', { exact: true })).toBeEnabled();
    await expect(settings.getByRole('form', { name: 'Repair invalid source', exact: true })).toHaveCount(0);
    expect(errors).toEqual([]);
  } finally {
    const report = await stopDogfoodPage(page, fixture, false);
    expect(report.requestCount).toBe(0);
  }
});

test('Advanced saves fractional seconds in Chinese and reloads them in English', async ({ page }) => {
  const fixture = await startDogfood();
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openSettingsPage(page, 'General');
    await choose(page.getByRole('region', { name: 'Settings', exact: true }), 'Language', '中文');
    const settings = page.getByRole('region', { name: '设置', exact: true });
    await settings.getByRole('tab', { name: '高级', exact: true }).click();
    const start = settings.getByLabel('首个响应超时（秒）');
    const idle = settings.getByLabel('响应中断超时（秒）');
    const save = settings.locator('[data-settings-footer]').getByRole('button', { name: '保存', exact: true });
    await start.fill('120');
    await idle.fill('0.0001');
    await save.click();
    await expect(idle).toHaveAttribute('aria-invalid', 'true');
    expect(readFileSync(fixture.settings, 'utf8')).toContain('response_start_timeout_seconds = 600');
    await idle.fill('0.5'); await save.click();
    await expect(save).toBeDisabled();
    await expect.poll(() => readFileSync(fixture.settings, 'utf8')).toContain('stream_idle_timeout_seconds = 0.5');

    await settings.getByRole('tab', { name: '通用设置', exact: true }).click();
    await choose(settings, '语言', 'English');
    await page.reload();
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openSettingsPage(page, 'Advanced');
    const reloaded = page.getByRole('region', { name: 'Settings', exact: true });
    await expect(reloaded.getByLabel('Response start timeout (seconds)')).toHaveValue('120');
    await expect(reloaded.getByLabel('Response idle timeout (seconds)')).toHaveValue('0.5');
    await reloaded.getByLabel('Response start timeout (seconds)').clear();
    await savePage(reloaded);
    const toml = readFileSync(fixture.settings, 'utf8');
    expect(toml).not.toContain('response_start_timeout_seconds');
    expect(toml).toContain('stream_idle_timeout_seconds = 0.5');
  } finally { await stopDogfoodPage(page, fixture, false); }
});
