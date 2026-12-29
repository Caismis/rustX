import { rootToolNames } from '../../../tui/test/support/mcp-startup-gate';
import { execFile } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { expect, test } from '@playwright/test';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, createBoundSession, openExistingSession } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';
import { openQuestionnaire } from './source-reading';
import { wireProbe } from './wire-probe';

test('Code Mode renders the native child tree and restores it from history', async ({ page }) => {
  const fixture = await startDogfood('codemode_observation');
  const wire = await wireProbe(page);
  let passed = false;
  try {
    const peer = await fixture.serveMcpPeer(() => ({ tools: [{
      name: 'startup_echo', inputSchema: { type: 'object', properties: { message: { type: 'string' } }, required: ['message'] },
    }] }));
    mkdirSync(join(fixture.workspaceA, '.agents'), { recursive: true });
    writeFileSync(join(fixture.workspaceA, '.agents/mcp.toml'), `[mcp_servers.startup]\nselection = ["startup_echo"]\nurl = "${peer.url}"\n`);
    writeFileSync(join(fixture.workspaceA, 'rustx.toml'), 'approval_mode = "full_access"\n');
    const session = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, session);
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('inspect program calls');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('Program calls verified.', { exact: true })).toBeVisible({ timeout: 30_000 });

    const work = page.getByRole('button', { name: /^Took / });
    const toolGroup = page.getByRole('button', { name: /Ran code|ran code/ });
    await work.click();
    await expect(toolGroup).not.toContainText(/\d+ failed/);
    await toolGroup.click();
    const parents = page.locator('[data-tool-name="codemode"]');
    const success = parents.filter({ hasText: '×21' });
    const failed = parents.filter({ hasNotText: '×21' });
    const children = success.locator('[data-code-mode-child]');
    const sequences = (count: number) => Array.from({ length: count }, (_, i) => String(i + 1));
    const order = () => children.evaluateAll(nodes => nodes.map(node => node.getAttribute('data-code-mode-child')));
    await expect(parents).toHaveCount(2);
    await expect(failed).toContainText('program-error');
    await expect(failed.locator('[data-code-mode-child]')).toHaveCount(1);
    const toggle = success.getByRole('button', { name: /Code Mode/ }).first();
    const elapsed = toggle.getByTitle(/^[1-9]\d* ms$/);
    await expect(elapsed).toHaveCount(1);
    await expect(elapsed).toBeHidden();
    await expect(failed.getByRole('button', { name: /Code Mode/ }).first().getByTitle(/^[1-9]\d* ms$/)).toBeVisible();
    await expect(children).toHaveCount(0);
    await toggle.click();
    await expect(children).toHaveCount(20);
    expect(await order()).toEqual(sequences(20));
    const childReads = wire.requests.filter(request => String(request.params?.domain).includes('code-mode') && Number(request.params?.offset) > 0);
    expect(childReads).toEqual(expect.arrayContaining([expect.objectContaining({ params: expect.objectContaining({ offset: 1, limit: 20 }) })]));
    expect(childReads.every(request => Number(request.params?.limit) <= 20)).toBe(true);
    const source = success.getByRole('button', { name: 'Source code', exact: true });
    await expect(source).toHaveAttribute('aria-expanded', 'false');
    await source.click();
    await expect(success).toContainText('const target');
    const block = success.locator('.md-code-block').first();
    const wrap = block.getByRole('button', { name: 'Wrap lines', exact: true });
    const pre = block.locator('pre');
    await expect(block.locator('[data-code-block-banner]')).toHaveCSS('height', '42px');
    await expect(wrap).toHaveCSS('width', '24px');
    await expect(pre).toHaveCSS('font-size', '11px');
    await expect(pre).toHaveCSS('line-height', '19px');
    await expect(wrap).toHaveAttribute('aria-pressed', 'true');
    await wrap.press('Enter');
    await expect(pre).toHaveCSS('white-space', 'pre');
    await wrap.press('Space');
    await expect(pre).toHaveCSS('white-space', 'pre-wrap');
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    const expectedCode = await pre.textContent();
    await block.getByRole('button', { name: 'Copy', exact: true }).click();
    await expect(block.getByRole('button', { name: 'Copied', exact: true })).toBeVisible();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(expectedCode);
    const result = success.locator('pre').filter({ hasText: 'program-finished' });
    await expect(result).toBeVisible();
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
    await source.click();
    await expect(result).toBeVisible();
    await success.getByRole('button', { name: 'Inspect', exact: true }).click();
    const inspector = page.getByRole('complementary', { name: 'Event details' });
    await expect(inspector).toBeVisible();
    await inspector.locator('summary').filter({ hasText: 'Code Mode' }).click();
    await expect(inspector.locator('[data-code-mode-child]')).toHaveCount(20);
    await inspector.getByRole('tab', { name: 'Result', exact: true }).click();
    await expect(inspector.getByRole('tabpanel')).toContainText('program-finished');
    const path = (relative: string) => fileURLToPath(new URL(relative, import.meta.url));
    await page.goto('about:blank');
    await promisify(execFile)('python3', [path('../../../tui/test/support/code-mode-terminal.py'), process.execPath,
      path('../../../tui/src/main.ts'), '--connect', fixture.endpoint, '--token-file', fixture.tokenFile,
      '--workspace', fixture.workspaceA, '--session', session], { timeout: 65_000 });
    expect(peer.events.filter(event => event.kind === 'C')).toHaveLength(22);
    const status = await fixture.control('requests') as { requests: { body: { messages: { role: string; tool_calls?: { function: { name: string } }[] }[] } }[] };
    const canonical = status.requests.at(-1)?.body.messages ?? [];
    expect(canonical.filter(message => message.role === 'tool')).toHaveLength(2);
    expect(canonical.flatMap(message => message.tool_calls ?? []).map(call => call.function.name)).toEqual(['codemode', 'codemode']);
    passed = true;
  } finally {
    if (!passed) console.error(fixture.diagnostics());
    await stopDogfoodPage(page, fixture, passed);
  }
});

test('a direct questionnaire precedes the script and delivery follows a committed write and failed script', async ({ page }) => {
  const fixture = await startDogfood('web_scripted_tools');
  let passed = false;
  try {
    const user = readFileSync(fixture.settings, 'utf8');
    writeFileSync(fixture.settings, user.replace('approval_mode = "plan"', 'approval_mode = "automatic"'));
    const session = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    const attach = async () => {
      await connectRemote(page, fixture.endpoint, fixture.token);
      await openExistingSession(page, session);
    };
    await attach();
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Prepare a release report and record the Todo');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await openQuestionnaire(page);
    const questionnaire = page.getByRole('region', { name: 'Questionnaire' });
    await expect(questionnaire).toContainText('Which release report?');
    await questionnaire.getByRole('radio', { name: 'Detailed', exact: true }).click();
    await questionnaire.getByRole('button', { name: 'Submit', exact: true }).click();

    const approval = page.getByRole('region', { name: 'Approval', exact: true });
    await expect(approval.getByText('write', { exact: true })).toBeVisible();
    const input = approval.getByRole('group', { name: 'Approval details' });
    await expect(input).toContainText('Confirm the release report path');
    await expect(input).toContainText('.agents/reports/release-report.md');
    await expect(input).toContainText('# Detailed release report');
    await expect(input).not.toContainText('tools.todo_write');
    await approval.getByRole('button', { name: 'Allow once', exact: true }).click();
    const conversation = page.getByLabel('Canonical conversation', { exact: true });
    const settled = conversation.getByText('The report was written before the script failed and delivered afterwards.', { exact: true });
    const committed = async () => {
      await expect(settled).toBeVisible({ timeout: 30_000 });
      await expect(conversation.locator('[data-turn-deliveries] [data-presented-name]')).toHaveText(['release-report.md']);
      const todo = page.getByRole('region', { name: 'To-dos' });
      await expect(todo.getByRole('button')).toContainText('1 completed');
      await todo.getByRole('button', { expanded: false }).click();
      await expect(todo.locator('li')).toHaveText(['Deliver release report']);
      await expect(todo.locator('li')).toHaveAttribute('data-status', 'completed');
    };
    await committed();
    expect(readFileSync(join(fixture.workspaceA, '.agents/reports/release-report.md'), 'utf8')).toBe('# Detailed release report\n');
    const turn = page.locator('[data-turn-process][aria-expanded]');
    await expect(turn).toBeEnabled();
    if (await turn.getAttribute('aria-expanded') === 'false') await turn.click();
    const script = page.locator('[data-tool-name="codemode"]');
    const step = page.locator('[data-step-process]').filter({ has: script }).locator(':scope > button[aria-expanded="false"]');
    if (await step.count()) await step.click();
    await expect(script).toContainText('Detailed report written');
    await expect(script).toContainText('post-write failure');
    const children = script.locator('[data-code-mode-child] [data-tool-name]');
    await expect(children).toHaveCount(2);
    expect(await children.evaluateAll(rows => rows.map(row => row.getAttribute('data-tool-name'))))
      .toEqual(['write', 'todo_write']);
    await page.reload();
    await attach();
    await committed();
    await conversation.getByRole('button', { name: 'Preview release-report.md in sidebar' }).click();
    await expect(page.getByRole('complementary', { name: 'Previews' }).getByRole('heading', { name: 'Detailed release report' })).toBeVisible();
    const { requests } = await fixture.control('requests');
    expect(requests).toHaveLength(5);
    expect(requests[0].body.tools.map((tool: { function: { name: string } }) => tool.function.name).sort()).toEqual(rootToolNames);
    expect(requests[4].body.messages.filter((message: { role: string }) => message.role === 'tool').map((message: { tool_call_id: string }) => message.tool_call_id))
      .toEqual(['report-format', 'scripted-delivery', 'deliver-report']);
    passed = true;
  } finally {
    if (!passed) console.error(fixture.diagnostics());
    await stopDogfoodPage(page, fixture, passed);
  }
});
