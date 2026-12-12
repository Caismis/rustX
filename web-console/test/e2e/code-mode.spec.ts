import { execFile } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { expect, test } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, createBoundSession, openExistingSession } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';
import { wireProbe } from './wire-probe';

test('Code Mode renders the native child tree and restores it from history', async ({ page }) => {
  const fixture = await startDogfood('code_mode_observation');
  const wire = await wireProbe(page);
  let passed = false;
  try {
    const peer = await fixture.serveMcpPeer(() => ({ tools: [{
      name: 'startup_echo', inputSchema: { type: 'object', properties: { message: { type: 'string' } }, required: ['message'] },
    }] }));
    mkdirSync(join(fixture.workspaceA, '.agents'), { recursive: true });
    writeFileSync(join(fixture.workspaceA, '.agents/mcp.toml'), `[mcp_servers.startup]\nurl = "${peer.url}"\n`);
    writeFileSync(join(fixture.workspaceA, 'rustx.toml'), 'approval_mode = "full_access"\n[agent.tools]\nbuiltin = []\n[agent.tools.sources.startup]\nexposure = "code_mode"\nselection = ["startup_echo"]\n');
    const session = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, session);
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('inspect program calls');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('Program calls verified.', { exact: true })).toBeVisible({ timeout: 30_000 });

    const work = page.getByRole('button', { name: /^Took / });
    const toolGroup = page.getByRole('button', { name: 'Called tools', exact: true });
    await work.click();
    await toolGroup.click();
    const parents = page.locator('[data-tool-name="code_mode"]');
    const success = parents.filter({ hasText: 'Child calls: 21' });
    const failed = parents.filter({ hasText: 'Child calls: 1' }).filter({ hasNotText: 'Child calls: 21' });
    const children = success.locator('[data-code-mode-child]');
    const sequences = (count: number) => Array.from({ length: count }, (_, i) => String(i + 1));
    const order = () => children.evaluateAll(nodes => nodes.map(node => node.getAttribute('data-code-mode-child')));
    await expect(parents).toHaveCount(2);
    await expect(failed).toContainText('program-error');
    await expect(failed.locator('[data-code-mode-child]')).toHaveCount(1);
    const toggle = success.getByRole('button', { name: /Code Mode/ }).first();
    await expect(children).toHaveCount(0);
    await toggle.click();
    await expect(children).toHaveCount(20);
    expect(await order()).toEqual(sequences(20));
    const childReads = wire.requests.filter(request => String(request.params?.domain).includes('code-mode') && Number(request.params?.offset) > 0);
    expect(childReads).toEqual(expect.arrayContaining([expect.objectContaining({ params: expect.objectContaining({ offset: 1, limit: 20 }) })]));
    expect(childReads.every(request => Number(request.params?.limit) <= 20)).toBe(true);
    await expect(success).toContainText('const target');
    await expect(success).toContainText('program-finished');
    await success.getByRole('button', { name: 'Show 1 more', exact: true }).click();
    await expect(children).toHaveCount(21);
    expect(await order()).toEqual(sequences(21));
    await toggle.click();
    await expect(children).toHaveCount(0);

    await page.reload();
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, session);
    await expect(work).toBeVisible();
    if (await work.getAttribute('aria-expanded') === 'false') await work.click();
    if (await toolGroup.getAttribute('aria-expanded') === 'false') await toolGroup.click();
    await expect(parents).toHaveCount(2);
    await expect(failed).toContainText('program-error');
    await toggle.click();
    await expect(children).toHaveCount(20);
    expect(await order()).toEqual(sequences(20));
    await success.getByRole('button', { name: 'Inspect', exact: true }).click();
    const inspector = page.getByRole('complementary', { name: 'Event details' });
    await expect(inspector).toBeVisible();
    await inspector.locator('summary').filter({ hasText: 'Code Mode' }).click();
    await expect(inspector.locator('[data-code-mode-child]')).toHaveCount(20);
    await inspector.getByRole('tab', { name: 'Result', exact: true }).click();
    await expect(inspector.getByRole('tabpanel')).toContainText('program-finished');
    const path = (relative: string) => fileURLToPath(new URL(relative, import.meta.url));
    await promisify(execFile)('python3', [path('../../../tui/test/support/code-mode-terminal.py'), process.execPath,
      path('../../../tui/src/main.ts'), '--connect', fixture.endpoint, '--token-file', fixture.tokenFile,
      '--workspace', fixture.workspaceA, '--session', session], { timeout: 65_000 });
    expect(peer.events.filter(event => event.kind === 'C')).toHaveLength(22);
    const status = await fixture.control('requests') as { requests: { body: { messages: { role: string; tool_calls?: { function: { name: string } }[] }[] } }[] };
    const canonical = status.requests.at(-1)?.body.messages ?? [];
    expect(canonical.filter(message => message.role === 'tool')).toHaveLength(2);
    expect(canonical.flatMap(message => message.tool_calls ?? []).map(call => call.function.name)).toEqual(['code_mode', 'code_mode']);
    passed = true;
  } finally {
    if (!passed) console.error(fixture.diagnostics());
    await stopDogfoodPage(page, fixture, passed);
  }
});
