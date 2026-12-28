import { expect, test, type Locator } from '@playwright/test';

const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;
const gap = async (a: Locator, b: Locator) => {
  return a.evaluate((first, next) => next!.getBoundingClientRect().top - first.getBoundingClientRect().bottom, await b.elementHandle());
};
test('completed disclosure precedes the deferred tool and its approval record', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-spacing&case=descriptor-approval`);
  const header = page.locator('[data-turn-process]');
  const tool = page.locator('[data-tool-call-id="spacing-deferred-bash"]');
  const approval = page.locator('[data-approval-record]');
  const answer = page.getByRole('heading', { name: 'Canonical answer' });
  await expect(header).toHaveCount(1);
  await expect(answer).toBeVisible();
  await expect(tool).toBeHidden();
  await header.click();
  await expect(tool).toBeVisible();
  await page.locator('[data-process-activity]:visible').click();
  await expect(approval).toBeVisible();
  expect(await gap(header, tool)).toBeGreaterThanOrEqual(0);
  expect(await gap(tool, approval)).toBeGreaterThanOrEqual(0);
  expect(await gap(approval, answer)).toBeGreaterThanOrEqual(0);
  await header.click();
  await expect(tool).toBeHidden();
  await expect(approval).toBeHidden();
  await expect(answer).toBeVisible();
});

for (const kind of ['descriptor-denied', 'descriptor-denied-inline']) test(`auxiliary denial folds before the final answer without a human receipt (${kind})`, async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-spacing&case=${kind}`);
  await expect(page).toHaveTitle('Session A — rustX');
  const header = page.locator('button[data-turn-process]');
  const user = page.getByRole('article', { name: 'Your message' });
  const answer = page.getByRole('heading', { name: 'Canonical answer' });
  const tool = page.locator('[data-tool-call-id="spacing-denied-write"]');
  await expect(header).toHaveCount(1);
  await expect(header).toHaveAttribute('aria-expanded', 'false');
  await expect(tool).toBeHidden();
  await expect(answer).toBeVisible();
  expect(await gap(user, header)).toBeGreaterThanOrEqual(0);
  expect(await gap(header, answer)).toBeGreaterThanOrEqual(0);
  await header.press('Enter');
  await expect(header).toHaveAttribute('aria-expanded', 'true');
  await expect(tool).toBeVisible();
  await tool.locator('[data-disclosure-row]').click();
  await expect(tool).toContainText('Auxiliary permission review denied this write');
  expect(await gap(header, tool)).toBeGreaterThanOrEqual(0);
  expect(await gap(tool, answer)).toBeGreaterThanOrEqual(0);
  await expect(page.locator('[data-approval-record]')).toHaveCount(0);
  await header.click();
  await expect(header).toHaveAttribute('aria-expanded', 'false');
  await expect(tool).toBeHidden();
  await expect(answer).toBeVisible();
  await expect(page.locator('vite-error-overlay')).toHaveCount(0);
  expect(errors).toEqual([]);
});

for (const width of [1440, 390]) test(`steer preserves workflow and background job order at ${width}px`, async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width, height: 900 });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-spacing&case=workflow-steer`);
  const card = page.locator('[data-workflow-run-id]');
  await expect(card).toHaveCount(1);
  const reply = page.getByText('Current reply', { exact: true });
  const job = page.locator('[data-inbound-source="job"]');
  await expect(job).toBeVisible();
  await expect(page.getByText('Change direction', { exact: true })).toHaveCount(1);
  await expect(page.getByText('One more instruction', { exact: true })).toHaveCount(1);
  await expect(page.locator('[data-pending-steering]')).toHaveCount(2);
  for (const [before, after] of [[card, job], [job, reply], [reply, page.locator('[data-chat-running]')]]) {
    expect(await gap(before, after)).toBeGreaterThanOrEqual(0);
  }
  await card.locator('[data-disclosure-row]').first().click();
  expect(await gap(card, reply)).toBeGreaterThanOrEqual(0);
  expect(errors).toEqual([]);
});

test('folded Turns show intermediate replies by default', async ({ page }) => {
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-spacing&case=workflow-turns-hidden`);
  const headers = page.locator('[data-turn-process]');
  await expect(headers).toHaveCount(2);
  for (const header of await headers.all()) await expect(header).toHaveAttribute('aria-expanded', 'false');
  await expect(page.locator('[data-chat-anchor-key="message:workflow-turn-intermediate"]')).toBeVisible();
});

for (const width of [1440, 390]) for (const theme of ['light', 'dark'] as const) test.describe(`${width}px ${theme}`, () => {
  test.use({ hasTouch: width === 390, isMobile: width === 390 });
  for (const kind of ['workflow', 'workflow-turns', 'workflow-turns-hidden', 'workflow-turns-status', 'descriptor', 'descriptor-tools', 'status']) test(`${kind} keeps spacing at native seat boundaries`, async ({ page }) => {
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
    await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' });
    await page.addInitScript(({ theme, foldedReplies }) => {
      localStorage.setItem('rustx-appearance-v1', theme);
      localStorage.setItem('rustx-locale-v1', 'en');
      if (foldedReplies) localStorage.setItem('rustx-conversation-preferences-v1', JSON.stringify({ foldedReplies }));
    }, { theme, foldedReplies: kind === 'workflow-turns-hidden' ? 'final' : undefined });
    await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-spacing&case=${kind}`);
    await expect(page).toHaveTitle('Session A — rustX');
    if (kind.startsWith('workflow-turns')) {
      const headers = page.locator('[data-turn-process]'), cards = page.locator('[data-workflow-run-id]');
      await expect(headers).toHaveCount(2); await expect(cards).toHaveCount(2);
      if (kind === 'workflow-turns-hidden') {
        const intermediate = page.locator('[data-chat-anchor-key="message:workflow-turn-intermediate"]');
        await expect(intermediate).toBeAttached(); await expect(intermediate).toBeHidden();
      }
      const retainedCard = await cards.first().elementHandle();
      const clearance = async () => Promise.all([0, 1].map(index => gap(headers.nth(index), cards.nth(index))));
      await headers.first().scrollIntoViewIfNeeded();
      expect(await clearance()).toEqual([16, 16]);
      for (const index of [0, 1]) {
        const toggle = cards.nth(index).locator('[data-disclosure-row]'); await toggle.press('Enter');
        expect(await clearance()).toEqual([16, 16]);
        await toggle.press('Enter');
        await headers.nth(index).press('Enter'); await headers.nth(index).press('Enter');
        expect(await clearance()).toEqual([16, 16]);
      }
      for (const header of await headers.all()) await header.press('Enter');
      const summaries = [0, 1].map(index => page.locator(`[data-turn-process-owner='["conversation-A","workflow-turn-${index + 1}"]'] [data-process-activity]:visible`).last());
      for (const summary of summaries) await expect(summary).toBeVisible();
      if (kind === 'workflow-turns-status') await expect(page.locator('[data-agent-status]')).toBeHidden();
      const processClearance = () => Promise.all(summaries.map((summary, index) => gap(summary, cards.nth(index))));
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      await headers.first().scrollIntoViewIfNeeded();
      expect(await processClearance()).toEqual([4, 4]);
      for (const [index, summary] of summaries.entries()) {
        await summary.press('Enter');
        if (kind === 'workflow-turns-status' && index === 0) await expect(summary.locator('..').locator('[data-agent-status]')).toBeVisible();
        expect(await gap(summary.locator('..'), cards.nth(index))).toBe(4);
        await summary.press('Enter');
        expect(await processClearance()).toEqual([4, 4]);
      }
      for (const header of await headers.all()) await header.press('Enter');
      expect(await clearance()).toEqual([16, 16]);
      expect(await cards.first().evaluate((element, previous) => element === previous, retainedCard)).toBe(true);
    } else if (kind === 'workflow') {
      const tool = page.locator('[data-tool-call-id="spacing-bash"]'), cards = page.locator('[data-workflow-run-id]');
      await expect(tool).toBeVisible(); await expect(cards).toHaveCount(2);
      expect(await gap(tool, cards.first())).toBe(4);
      const toggle = tool.locator('[data-disclosure-row]'); await toggle.press('Enter');
      await expect(tool).toContainText('/workspace/A');
      expect(await gap(tool, cards.first())).toBe(4);
      await toggle.press('Enter'); expect(await gap(cards.first(), cards.last())).toBe(4);
    } else if (kind.startsWith('descriptor')) {
      const header = page.locator('[data-turn-process]'), answer = page.locator('[data-canonical-locator] [data-assistant-message]'), tail = page.locator('[data-turn-tail]');
      await expect(page.getByRole('heading', { name: 'Canonical answer' })).toBeVisible();
      expect(await gap(page.getByRole('article', { name: 'Your message' }), header)).toBe(16);
      if (kind === 'descriptor-tools') {
        const tool = page.locator('[data-tool-call-id="spacing-deferred-bash"]');
        await expect(tool).toBeHidden();
        await header.press('Enter');
        expect(await gap(header, tool)).toBe(16);
        expect(await gap(tool, answer)).toBe(12);
      } else expect(await gap(header, answer)).toBe(16);
      expect(await gap(answer, tail)).toBe(12);
    } else {
      const user = page.getByRole('article', { name: 'Your message' }), statuses = page.locator('[data-agent-status]');
      await expect(statuses).toHaveCount(2);
      expect(await gap(user, statuses.first())).toBe(4);
      expect(await gap(page.locator('[data-tool-call-id="flow-bash"]'), statuses.last())).toBe(4);
      const toggle = statuses.last().getByRole('button', { name: 'Context injection time', exact: true });
      await toggle.press('Enter');
      await expect(toggle).toHaveAttribute('aria-expanded', 'true');
      const card = statuses.last().locator('[data-injection-body]');
      await expect(card.locator('[data-status-section]')).toBeVisible();
      await expect(card.getByText('Native time observation after tools')).toBeVisible();
      await expect(card).toHaveCSS('font-size', '11px');
      await expect(card).toHaveCSS('line-height', '16px');
      await expect(card).toHaveCSS('max-height', '141px');
      expect(await gap(toggle, card)).toBe(4);
      expect((await card.boundingBox())!.x - (await toggle.boundingBox())!.x).toBe(22);
      await toggle.press('Enter');
      await page.evaluate(() => window.chatFlowFixture.settle());
      const process = page.locator('[data-turn-process]'); await process.press('Enter');
      await page.evaluate(() => window.chatFlowFixture.fontSize(16));
      const group = page.locator('[data-step-process]').filter({ has: page.locator('[data-agent-status]') });
      const step = group.locator('[data-process-activity]');
      await expect(group.locator('[data-agent-status]')).toHaveCount(2);
      await expect(statuses.first()).toBeHidden();
      await step.press('Enter');
      await expect(statuses.first()).toBeVisible();
      const time = statuses.first().getByRole('button', { name: 'Context injection time', exact: true });
      const background = statuses.first().getByRole('button', { name: 'Context injection background', exact: true });
      await expect(process).toHaveCSS('font-size', '16px');
      await expect(step).toHaveCSS('font-size', '16px');
      await expect(time).toHaveCSS('height', '26px');
      await expect(time.getByText('Context injection')).toHaveCSS('font-size', '14px');
      expect(await gap(time, background)).toBe(4);
      await time.press('Enter');
      await expect(background).toHaveAttribute('aria-expanded', 'false');
      await expect(statuses.first()).not.toContainText('bash');
      await background.press('Space');
      await expect(statuses.first().locator('[data-injection-body]')).toHaveCount(2);
      await time.press('Enter');
      await expect(background).toHaveAttribute('aria-expanded', 'true');
      await expect(statuses.first()).toContainText('bash · running');
      await statuses.first().getByText('Full model input').click();
      await expect(statuses.first().getByText('Native time and background observation')).toBeVisible();
      await background.press('Space');
      await expect(statuses.first().locator('svg').first()).toHaveCSS('width', '16px');
      expect(await gap(process, step)).toBe(16);
      await expect(step).toHaveCSS('height', '26px');
      expect(await gap(step, statuses.first())).toBe(8);
      expect(await gap(statuses.first(), group.locator('[data-variant=think]'))).toBe(4);
      expect(await gap(group.locator('[data-tool-call-id="flow-bash"]'), statuses.last())).toBe(4);
      await step.press('Enter');
      await expect(statuses.last()).toBeHidden();
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await expect(page.locator('vite-error-overlay')).toHaveCount(0); expect(errors).toEqual([]);
  });
});

for (const width of [390, 1280]) test(`mailbox receipts and exact status input survive replay at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: width === 390 ? 'dark' : 'light' });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-spacing&case=mailbox`);
  const chat = page.getByLabel('Canonical conversation');
  for (const replay of [false, true]) {
    if (replay) await page.reload();
    await expect(chat.locator('[data-turn-trigger]')).toHaveCount(2);
    await expect(chat.locator('[data-inbound-trigger=scheduled_prompt]')).toContainText('Turn started by Scheduled prompt');
    await expect(chat.locator('[data-inbound-source=agent]')).toContainText('Message from reviewer');
    await expect(chat.locator('[data-inbound-source=job]')).toContainText('Background task status update');
    await expect(chat.locator('[data-chat-flow-kind=user]')).toHaveCount(0);
    await expect(page.getByRole('region', { name: 'Queue' })).toHaveCount(0);
    const status = chat.getByRole('note', { name: 'Agent Status' });
    const toggle = status.getByRole('button', { expanded: false });
    await toggle.focus();
    await page.keyboard.press('Enter');
    await expect(status.getByText('Job 1001 · no output for 5 min', { exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    const job = chat.locator('[data-inbound-source=job]');
    await expect(job.locator('[data-turn-trigger] time')).toHaveAttribute('datetime', '2026-12-28T05:37:00Z');
    await job.getByRole('button', { expanded: false }).click();
    await expect(job).toContainText('This notification triggered this reply.');
    await expect(job).toContainText('Job 1000 (bash) settled: failed');
    await expect(job.getByText('Action required', { exact: true })).toBeVisible();
    if (replay) await test.info().attach('mailbox', { body: await page.screenshot(), contentType: 'image/png' });
  }
});
