import { expect, test } from '@playwright/test';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { selectCossOption } from './coss-select';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, openResourceModule } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';

test('MCP access can restrict an offline server and separately allow resource reads', async ({ page }, info) => {
  const fixture = await startDogfood();
  try {
    const agents = join(fixture.workspaceA, '.agents');
    const file = join(agents, 'mcp.toml');
    const saved = () => readFileSync(file, 'utf8');
    mkdirSync(agents, { recursive: true });
    writeFileSync(file, '[mcp_servers.github]\nurl = "https://example.invalid/mcp"\n');
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const mcp = await openResourceModule(page, 'mcp', 'Workspace A');
    await mcp.getByRole('button', { name: 'Actions for github' }).click();
    await page.getByRole('menuitem', { name: 'Tool access' }).click();
    const access = page.getByRole('dialog', { name: 'github' });
    const selection = access.getByRole('combobox', { name: 'Tool selection' });
    const reads = access.getByRole('switch', { name: 'Read resources' });
    await expect(selection).toHaveText('All tools');
    await expect(reads).not.toBeChecked();
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: info.outputPath('mcp-after.png'), animations: 'disabled' });
    await selectCossOption(selection, 'exact');
    await expect.poll(saved).toContain('selection = []');
    await access.getByLabel('Raw tool name').fill('get_issue');
    await access.getByRole('button', { name: 'Add', exact: true }).click();
    await expect.poll(saved).toContain('get_issue');
    await reads.click();
    await expect.poll(saved).toContain('resources = true');
    await expect(access.getByRole('checkbox', { name: 'get_issue' })).toBeChecked();
    await selectCossOption(selection, 'all');
    await expect.poll(saved).not.toContain('selection');
    expect(saved()).toContain('resources = true');
    expect((await fixture.control('requests')).requests).toEqual([]);
  } finally {
    await stopDogfoodPage(page, fixture, false);
  }
});
