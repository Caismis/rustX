import { expect, test } from '@playwright/test';
import { once } from 'node:events';
import { readFile, writeFile } from 'node:fs/promises';
import { createServer, type Socket } from 'node:net';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, createBoundSession, openExistingSession } from './shell-actions';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost } from './workspace-host';

test('default foreground Bash promotes the original process after 120 seconds and lets chat continue', async ({ page }) => {
  test.setTimeout(210_000);
  const fixture = await startDogfood('web_bash_promotion');
  const wire = await wireProbe(page);
  const witnessed: Socket[] = [];
  let identity = '';
  const listener = createServer(socket => {
    witnessed.push(socket);
    socket.setEncoding('utf8');
    socket.on('data', chunk => { identity += String(chunk); });
  });
  let passed = false;
  try {
    listener.listen(0, '127.0.0.1');
    await once(listener, 'listening');
    const address = listener.address();
    if (!address || typeof address === 'string') throw new Error('expected a loopback TCP witness');
    await writeFile(join(fixture.workspaceA, 'promotion.listener'), `${address.port}\n`);
    const session = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, session);
    const send = async (text: string) => {
      await page.getByRole('textbox', { name: 'Message', exact: true }).fill(text);
      await page.getByRole('button', { name: 'Send', exact: true }).click();
    };
    await send('Run the foreground promotion probe');
    const allow = page.getByRole('button', { name: 'Allow once', exact: true });
    await expect(allow).toBeVisible();
    const approvedAt = performance.now();
    await allow.click();
    const launches = () => readFile(join(fixture.workspaceA, 'promotion.pids'), 'utf8');
    await expect(async () => expect(await launches()).toMatch(/^[1-9]\d*\n$/)).toPass({ timeout: 5000 });
    const pid = (await launches()).trim();
    await expect.poll(() => identity).toBe(`${pid}\n`);
    expect(witnessed).toHaveLength(1);
    const [business] = witnessed;
    const trigger = page.locator('[data-session-panel-toggle]');
    const target = await wire.attachedTarget(session);
    const initial = (await wire.read('session/checkpoint', target)).checkpoint.snapshot;
    expect(initial.jobs ?? []).toHaveLength(0);
    const promoted = page.locator('[data-jobs-running], [data-session-panel-section="background-jobs"] [data-job-id]').first();
    await expect(promoted).toBeHidden();
    await expect(promoted).toBeVisible({ timeout: 130_000 });
    const elapsedMs = performance.now() - approvedAt;
    expect(elapsedMs).toBeGreaterThanOrEqual(120_000);
    expect(elapsedMs).toBeLessThan(130_000);
    await expect(page.getByText('The shell is continuing in the background.', { exact: true })).toBeVisible();
    const observed = await fixture.control('requests');
    const toolReply = observed.requests[1].body.messages.find(
      (message: { role: string; tool_call_id?: string }) => message.role === 'tool' && message.tool_call_id === 'promotion-bash',
    )?.content;
    expect(typeof toolReply).toBe('string');
    const receipt = JSON.parse(toolReply);
    expect(receipt).toMatchObject({
      job_id: '1000',
      status: 'running',
      background_reason: 'foreground_timeout',
      full_output_path: expect.stringMatching(/\.output$/),
      output: expect.any(String),
      truncated: expect.any(Boolean),
      wall_time_seconds: expect.any(Number),
    });
    expect(receipt.wall_time_seconds).toBeGreaterThanOrEqual(120);
    const preview = receipt.output;
    if (preview) expect(preview).toContain(`before pid=${pid}`);
    const turn = page.locator('[data-turn-process][aria-expanded]').first();
    if (await turn.getAttribute('aria-expanded') === 'false') await turn.click();
    const call = page.locator('[data-tool-name="bash"][data-tool-call-id]').first();
    const step = page.locator('[data-step-process]').filter({ has: call }).locator(':scope > button[aria-expanded="false"]');
    if (await step.count()) await step.click();
    await expect(call.getByLabel('Tool status', { exact: true })).toHaveText('Moved to background');
    await call.getByRole('button', { expanded: false }).click();
    const cardPreview = call.locator('[data-terminal][data-background]').getByText(`before pid=${pid}`, { exact: true });
    if (preview) await expect(cardPreview).toBeVisible();
    else await expect(cardPreview).toHaveCount(0);
    await expect(call.locator('[data-terminal] [data-state]')).toHaveCount(0);
    await call.getByRole('button', { name: `Job ${receipt.job_id}` }).click();
    await expect(call).toContainText(`Job · ${receipt.job_id}`);
    await expect(call.locator('code')).toHaveText(receipt.full_output_path);
    await call.getByRole('button', { name: 'Load task details' }).click();
    await expect(call.getByRole('button', { name: `Stop task ${receipt.job_id}` })).toBeEnabled();
    const details = call.locator('[data-tool-details]');
    const refresh = call.getByRole('button', { name: 'Refresh observation', exact: true });
    await expect.poll(async () => {
      if (await details.getByText('execution connection is busy', { exact: true }).isVisible() && await refresh.isEnabled()) {
        await refresh.click();
      }
      return details.textContent();
    }).toContain(`before pid=${pid}`);
    await page.screenshot({ path: test.info().outputPath('bash-promotion.png') });
    await call.getByRole('button', { name: 'Inspect', exact: true }).click();
    await expect(page.getByRole('tab', { name: 'Trajectory', exact: true })).toHaveAttribute('aria-selected', 'true');
    await page.getByRole('tab', { name: 'Result', exact: true }).click();
    const result = page.getByRole('complementary', { name: 'Event details' }).getByRole('tabpanel');
    await expect(result).toContainText(`Job · ${receipt.job_id}`);
    await expect(result).toContainText(receipt.full_output_path);
    const tracePreview = result.getByText(`before pid=${pid}`, { exact: true });
    if (preview) await expect(tracePreview).toBeVisible();
    else await expect(tracePreview).toHaveCount(0);
    await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    await send('Continue while the shell runs');
    await expect(page.getByText('Chat continued while the shell ran.', { exact: true })).toBeVisible();

    if (await trigger.getAttribute('aria-expanded') !== 'true') await trigger.click();
    const panel = page.locator('[data-session-panel-section="background-jobs"]');
    const row = panel.locator('[data-job-id]');
    await expect(row).toHaveCount(1);
    await expect(row).toHaveAttribute('data-job-handle', receipt.job_id);
    await expect(row).toHaveAttribute('data-job-id', /^exec_/);
    await expect(row).toHaveAttribute('data-job-state', 'running');
    await row.getByRole('button', { expanded: false }).click();
    await expect(row.getByText(`before pid=${pid}`, { exact: true })).toBeVisible();
    await writeFile(join(fixture.workspaceA, 'promotion.release'), '');
    await expect(row.getByText(`after pid=${pid}`, { exact: true })).toBeVisible();
    await row.getByRole('button', { name: /^Stop task / }).click();
    await expect(row).toHaveAttribute('data-job-state', 'running');
    expect(business!.readableEnded).toBe(false);
    await row.getByRole('button', { name: 'Click again to confirm', exact: true }).click();
    await expect(panel.locator('[data-job-state="cancelled"]')).toHaveCount(1);
    await expect.poll(() => business!.readableEnded).toBe(true);
    expect((await fixture.control('requests')).requests).toHaveLength(3);
    const followUp = 'What happened to the background shell?';
    await send(followUp);
    await expect(page.getByText('The shell has stopped.', { exact: true })).toBeVisible();
    const { requests } = await fixture.control('requests');
    expect(requests).toHaveLength(4);
    const delivery = JSON.stringify(requests[3].body.messages);
    expect(delivery).toContain(followUp);
    expect(delivery.match(/settled: cancelled/g)).toHaveLength(1);
    const notice = page.locator('[data-inbound-source="job"]');
    await notice.getByRole('button', { expanded: false }).click();
    await expect(notice).toHaveAttribute('data-inbound-delivery', 'inject');
    await expect(notice.locator('[data-injection-body]')).toContainText(`Job ${receipt.job_id} (bash) settled: cancelled`);
    // The sidebar is a live view. Only the initial model preview counts as observed.
    expect(delivery).toContain(`after pid=${pid}`);
    await expect(notice.locator('[data-injection-body]')).toContainText(`after pid=${pid}`);
    if (preview) await expect(notice).not.toContainText(`before pid=${pid}`);
    expect(await launches()).toBe(`${pid}\n`);
    expect(witnessed).toHaveLength(1);
    await test.info().attach('promotion', { body: JSON.stringify({ pid, elapsedMs }), contentType: 'application/json' });
    passed = true;
  } finally {
    for (const socket of witnessed) socket.destroy();
    listener.close();
    await writeFile(join(fixture.workspaceA, 'promotion.cleanup'), '');
    await stopDogfoodPage(page, fixture, passed);
  }
});
