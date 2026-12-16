import { choose } from './shell-actions';
import { expect, test } from '@playwright/test';
import { existsSync, mkdirSync, readFileSync, renameSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { AppServerHost } from '../../../tui/src/app-server/host';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, enableWorkspaceCustomization, openSettingsPage, openWorkspaceSettings, returnHome, selectedSessionId } from './shell-actions';
import { readEffective } from './source-reading';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost, startWorkspaceHost } from './workspace-host';

test('a launcher restart with a renamed workspace keeps management available', async ({ page }) => {
  const fixture = await startDogfood('web_config_repair');
  let restarted: Awaited<ReturnType<typeof startWorkspaceHost>> | undefined;
  try {
    await fixture.workspaceHost.stop();
    const moved = join(fixture.directory, 'renamed');
    renameSync(fixture.workspaceA, moved);
    await fixture.restartApp();
    restarted = await startWorkspaceHost({ ...JSON.parse(readFileSync(fixture.hostConfigFile, 'utf8')), initialWorkspaces: [moved, fixture.workspaceB] });
    await routeWorkspaceHost(page, { workspaceHostUrl: restarted.url });
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const sidebar = page.getByRole('region', { name: 'Workspaces and Sessions' });
    await expect(sidebar.getByRole('status').filter({ hasText: moved })).toContainText(fixture.workspaceA);
    await sidebar.getByRole('button', { name: 'Select Workspace Workspace A' }).hover();
    await sidebar.getByRole('button', { name: 'Workspace actions for Workspace A' }).click();
    await page.getByRole('menuitem', { name: 'Unregister Workspace' }).click();
    await page.getByRole('button', { name: 'Unregister', exact: true }).click();
    await expect(sidebar.getByRole('button', { name: 'Select Workspace Workspace A' })).toHaveCount(0);
    await expect(sidebar.getByRole('button', { name: 'Select Workspace Workspace B' })).toBeVisible();
    await expect(sidebar.getByRole('status').filter({ hasText: moved })).toHaveCount(0);
  } finally {
    try { await stopDogfoodPage(page, fixture); }
    finally { await restarted?.stop(); }
  }
});

test('Client HOME picker adds and configures independent workspaces before starting sessions', async ({ page }) => {
  const fixture = await startDogfood('web_workspace_picker', undefined, { emptyWorkspaceCatalog: true });
  const native = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
  const a = join(fixture.fixtureHome, 'Picker A'), b = join(fixture.fixtureHome, 'Picker B');
  mkdirSync(b);
  mkdirSync(join(fixture.fixtureHome, '.hidden'));
  for (let i = 0; i < 1001; i++) mkdirSync(join(fixture.fixtureHome, `entry-${String(i).padStart(4, '0')}`));
  symlinkSync(b, join(fixture.fixtureHome, 'zz-linked'), 'dir');
  let passed = false;
  try {
    const wire = await wireProbe(page);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const sidebar = page.getByRole('region', { name: 'Workspaces and Sessions' });
    const open = async () => {
      const button = sidebar.getByRole('button', { name: 'Add Workspace', exact: true });
      if (!await button.isVisible()) await page.getByRole('button', { name: 'Home', exact: true }).click();
      await button.click();
      // Opening the picker for the first time starts the machine Client.
      await expect(path).toHaveValue(fixture.fixtureHome, { timeout: 20_000 });
    };
    const dialog = page.getByRole('dialog', { name: 'Add Workspace', exact: true });
    const path = dialog.getByRole('textbox', { name: 'Absolute path' });
    const go = async (directory: string) => {
      await path.fill(directory);
      await dialog.getByRole('button', { name: 'Go', exact: true }).click();
      await expect(dialog.getByRole('list', { name: directory, exact: true })).toBeVisible();
    };
    const add = async (name: string) => {
      await dialog.getByRole('button', { name: 'Add folder', exact: true }).click();
      await expect(dialog).toHaveCount(0);
      await expect(sidebar.getByRole('button', { name: `Select Workspace ${name}` })).toBeVisible();
      await expect(page.getByRole('button', { name: 'Choose Workspace' })).toContainText(name);
    };
    await open();
    const lastFolder = dialog.getByRole('button', { name: 'entry-1000', exact: true });
    await expect(lastFolder).toHaveCount(0);
    await dialog.getByRole('button', { name: 'Next page', exact: true }).click();
    await expect(lastFolder).toBeVisible();
    await dialog.getByRole('button', { name: 'First page', exact: true }).click();
    await expect(dialog.getByRole('button', { name: 'entry-0000', exact: true })).toBeVisible();
    await expect(lastFolder).toHaveCount(0);
    await expect(dialog.getByRole('button', { name: '.hidden' })).toHaveCount(0);
    await dialog.getByRole('checkbox', { name: 'Show hidden (1)' }).check();
    await expect(dialog.getByRole('button', { name: '.hidden' })).toHaveCount(0);
    await dialog.getByRole('searchbox').fill('.hidden');
    await dialog.getByRole('button', { name: 'Filter', exact: true }).click();
    await expect(dialog.getByRole('button', { name: '.hidden', exact: true })).toBeVisible();
    await dialog.getByRole('searchbox').fill('ZZ-LINK');
    await dialog.getByRole('button', { name: 'Filter', exact: true }).click();
    await expect(dialog.getByRole('button', { name: 'zz-linked Symbolic link' })).toBeVisible();
    await dialog.screenshot({ path: test.info().outputPath('client-home-filter.png') });
    await dialog.getByRole('navigation', { name: 'Folder location' }).getByRole('button', { name: '/', exact: true }).click();
    await expect(path).toHaveValue('/');
    await expect(dialog.getByRole('button', { name: 'Up one level' })).toBeDisabled();
    await go(fixture.fixtureHome);
    await dialog.getByRole('button', { name: 'Up one level' }).click();
    await expect(path).toHaveValue(fixture.directory);
    await dialog.getByRole('button', { name: 'home', exact: true }).click();
    await dialog.getByRole('button', { name: 'New folder', exact: true }).click();
    await dialog.getByRole('textbox', { name: 'Folder name' }).fill('Picker A');
    await dialog.getByRole('button', { name: 'Create folder' }).click();
    await expect(path).toHaveValue(a);
    await add('Picker A');

    await open();
    await go(b);
    await add('Picker B');
    expect((await native.listSessions()).sessions).toHaveLength(0);
    for (const [name, directory, tool, skill] of [['Picker A', a, 'read', 'picker-a'], ['Picker B', b, 'write', 'picker-b']]) {
      const skills = join(directory, '.agents/skills', skill);
      mkdirSync(skills, { recursive: true });
      writeFileSync(join(skills, 'SKILL.md'), `---\nname: ${skill}\ndescription: ${skill} workspace only\n---\nUse this workspace.\n`);
      expect(existsSync(join(directory, 'rustx.toml'))).toBe(false);
      await openWorkspaceSettings(page, name);
      await openSettingsPage(page, 'Tools & Permissions');
      await enableWorkspaceCustomization(page);
      const tools = page.getByRole('form', { name: 'Built-in tools', exact: true });
      await choose(tools, `Exposure for ${tool}`, 'Disabled');
      await page.getByRole('region', { name: 'Settings', exact: true }).locator('[data-settings-footer]').getByRole('button', { name: 'Save', exact: true }).click();
      // Wait for the physical Client write and the resulting source observation.
      await expect(tools).not.toHaveAttribute('data-draft', /./, { timeout: 20_000 });
      const authored = readFileSync(join(directory, 'rustx.toml'), 'utf8');
      expect(authored).toContain('[agent.tools.native]');
      expect(authored).toContain(`${tool} = "disabled"`);
      expect(authored).not.toContain(tool === 'read' ? 'write = "direct"' : 'read = "direct"');
      await returnHome(page);
    }
    expect((await native.listSessions()).sessions).toHaveLength(0);
    const verify = async (name: string, directory: string, prompt: string, reply: string, skill: string, missing: string) => {
      await returnHome(page);
      const button = sidebar.getByRole('button', { name: `Select Workspace ${name}` });
      if (!await button.isVisible()) await page.getByRole('button', { name: 'Home', exact: true }).click();
      await button.click();
      await expect(page.getByRole('button', { name: 'Choose Workspace' })).toContainText(name);
      await page.getByRole('textbox', { name: 'Message', exact: true }).fill(prompt);
      const responseOffset = wire.responses.length;
      wire.holdNext('thread/start');
      await page.getByRole('button', { name: 'Send', exact: true }).click();
      await expect.poll(() => wire.held()).toBe(1);
      const created = wire.responses.slice(responseOffset).find(row => row.method === 'thread/start')!.result.session.id;
      // Reserve the scenario's provider requests for the actual Workspace turns.
      await native.renameSession(created, `${name} Session`);
      wire.releaseHeld('thread/start');
      await expect(page.getByText(reply, { exact: true })).toBeVisible({ timeout: 20_000 });
      const session = await native.readSession(await selectedSessionId(page));
      expect(session.id).toBe(created);
      expect((await native.listSessions()).sessions.find(row => row.id === session.id)?.cwd).toBe(directory);
      const { target } = await native.client.call('thread/resume', { threadId: session.active_conversation_id }, 'attached');
      const effective = JSON.stringify(await readEffective(native, target));
      expect(effective).toContain(skill);
      expect(effective).not.toContain(missing);
      return target;
    };
    await verify('Picker A', a, 'Check Workspace A', 'Workspace A is ready.', 'picker-a', 'picker-b');
    const targetB = await verify('Picker B', b, 'Check Workspace B', 'Workspace B is ready.', 'picker-b', 'picker-a');
    const moved = join(fixture.fixtureHome, 'Renamed A');
    renameSync(a, moved);
    await open();
    await go(moved);
    await dialog.getByRole('button', { name: 'Add folder', exact: true }).click();
    await expect(dialog.getByRole('alert')).toHaveText(`This folder is already registered at ${a}. Remove that workspace and add the folder again.`);
    await dialog.getByRole('button', { name: 'Close dialog' }).click();
    await sidebar.getByRole('button', { name: 'Select Workspace Picker A' }).hover();
    await sidebar.getByRole('button', { name: 'Workspace actions for Picker A' }).click();
    await page.getByRole('menuitem', { name: 'Unregister Workspace' }).click();
    await page.getByRole('button', { name: 'Unregister', exact: true }).click();
    await expect(sidebar.getByRole('button', { name: 'Select Workspace Picker A' })).toHaveCount(0);
    await expect(sidebar.getByRole('button', { name: 'Select Workspace Picker B' })).toBeVisible();
    expect(JSON.stringify(await readEffective(native, targetB))).toContain('picker-b');
    expect(existsSync(join(moved, 'rustx.toml'))).toBe(true);
    await open();
    await go(moved);
    await add('Renamed A');
    passed = true;
  } catch (error) {
    const provider = await fixture.control('state').catch(() => undefined);
    await test.info().attach('native-diagnostics', { body: JSON.stringify({ ...fixture.diagnostics(), provider }), contentType: 'application/json' });
    throw error;
  } finally {
    await native.shutdown();
    await stopDogfoodPage(page, fixture, passed);
  }
});
