import { test, expect, type Locator } from '@playwright/test';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { connectRemote, openEmptySession, choose } from './shell-actions';

/** Both elements sit in the same anchored transcript seat. */
async function expectSharedAnchor(reply: Locator, notice: Locator) {
  const anchor = (element: Locator) => element.evaluate(el => el.closest('[data-chat-anchor-key]')?.getAttribute('data-chat-anchor-key') ?? null);
  await expect.poll(async () => {
    const seat = await anchor(reply);
    return seat !== null && seat === await anchor(notice);
  }).toBe(true);
}

// One native retry workflow per locale, each locale on the other theme and
// width: English light desktop (plus reload) and Chinese dark narrow. Both
// locales' retry copy across every theme and width is pinned by
// test/model-retry.test.tsx; the retry semantics do not vary by presentation.
for (const [locale, theme] of [['en', 'light'], ['zh', 'dark']] as const) {
  test(`native timeout retry disclosure ${locale} ${theme}`, { tag: locale === 'en' ? ['@smoke'] : [] }, async ({ page }) => {
    const fixture = await startDogfood('web_timeout_retry');
    let passed = false;
    const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
    const copy = (en: string, zh: string) => locale === 'en' ? en : zh;
    try {
      await page.addInitScript(theme => localStorage.setItem('rustx-appearance-v1', theme), theme);
      await page.setViewportSize({ width: theme === 'dark' ? 390 : 1440, height: 1000 });
      await routeWorkspaceHost(page, fixture); await page.goto('/');
      await connectRemote(page, fixture.endpoint, fixture.token); const sessionId = await openEmptySession(page, fixture, 'Workspace A');
      if (locale === 'zh') {
        await page.getByRole('button', { name: 'Settings', exact: true }).click();
        await choose(page.getByRole('region', { name: 'Settings', exact: true }), 'Language', '中文');
        await page.getByRole('button', { name: '主页' }).click();
      }
      const input = page.getByRole('textbox', { name: copy('Message', '消息'), exact: true });
      const send = async (text: string) => { await input.fill(text); await input.press('Enter'); };
      const stoppedMarkers = page.locator('[data-assistant-stopped]');
      const stoppedTurns = page.locator('[data-turn-process]').filter({ hasText: locale === 'en' ? /^Stopped$/ : /^已停止$/ });
      const failures = page.locator('[data-turn-error]');
      const notices = page.locator('[data-model-retry]');
      const active = notices.and(page.locator('[data-active]'));
      const partial = 'Partial answer before the idle timeout.';
      await send('Timeout and recover');
      await fixture.gate('timeout-partial');
      await expect(page.getByText(partial, { exact: true })).toBeVisible();
      await fixture.gate('retry-started');
      // The timed-out attempt's client has gone; unpark its response so that step settles.
      await fixture.release('timeout-partial');
      await expect(notices).toHaveCount(1);
      await expect(active.locator('summary')).toHaveText(copy('Retrying model request (attempt 1/3)', '正在重试模型请求（第 1/3 次）'));
      await expect(active).not.toHaveAttribute('open');
      await active.locator('summary').click();
      await expect(active).toContainText('model request exceeded its stream-idle deadline');
      await expect(page.getByRole('button', { name: copy('Stop', '停止'), exact: true })).toBeEnabled();
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await page.screenshot({ path: `/tmp/rustx-timeout-retry-${locale}-${theme}.png` });
      await fixture.release('retry-started');
      const recovered = page.getByText('Recovered after timeout.', { exact: true });
      await expect(recovered).toBeVisible();
      await expect(recovered).toHaveCount(1);
      await expect(notices.locator('summary')).toHaveText(copy('Model request retried (attempt 1/3)', '已重试模型请求（第 1/3 次）'));
      await expect(active).toHaveCount(0);
      await expect(stoppedMarkers).toHaveCount(0);
      await expect(stoppedTurns).toHaveCount(0);
      await expect(failures).toHaveCount(0);
      await expect(page.getByText(partial, { exact: true })).toHaveCount(0);
      // The disclosure stays open when it moves into the reply's durable seat.
      await expect(notices.first()).toHaveAttribute('open');
      await expectSharedAnchor(recovered, notices.first());
      expect(await notices.first().evaluate(el => {
        const reply = el.closest('[data-chat-anchor-key]')?.querySelector('article');
        return !!reply && !!(el.compareDocumentPosition(reply) & Node.DOCUMENT_POSITION_FOLLOWING);
      })).toBe(true);
      await notices.first().locator('summary').click();
      await expect(notices.first()).not.toHaveAttribute('open');
      await page.screenshot({ path: `/tmp/rustx-retry-position-${locale}-${theme}.png` });
      await page.getByRole('tab', { name: copy('Trajectory', '轨迹'), exact: true }).click();
      const ledger = page.getByRole('table', { name: copy('Trace ledger', '追踪明细'), exact: true });
      await expect(ledger.getByText(partial, { exact: true })).toBeVisible();
      await page.getByRole('tab', { name: copy('Chat', '对话'), exact: true }).click();

      await send('Exhaust retries');
      await expect(failures).toHaveCount(1, { timeout: 30_000 });
      await expect(failures).toContainText('Fixture service unavailable 4.');
      await expect(failures.locator('code')).toHaveText('provider_error');
      await expect(stoppedMarkers).toHaveCount(0);
      await expect(stoppedTurns).toHaveCount(0);
      await expect(notices).toHaveCount(2);
      const exhausted = notices.last();
      await exhausted.locator('summary').click();
      for (const attempt of [1, 2, 3]) {
        await expect(exhausted).toContainText(`Fixture service unavailable ${attempt}.`);
      }
      await expect(exhausted).toContainText('provider_error');
      await exhausted.locator('summary').click();

      await send('Wait for the provider');
      const countdown = active.locator('[data-retry-countdown]');
      const countdownText = locale === 'en' ? /Retrying in [1-6]s/ : /[1-6] 秒后重试/;
      await expect(countdown).toBeVisible();
      await expect(countdown).toContainText(countdownText);
      await expect(active.locator('summary')).toContainText('1/3');
      const firstTick = (await countdown.innerText()).match(countdownText)?.[0];
      expect(firstTick).toBeDefined();
      await expect(countdown).not.toContainText(firstTick!);
      await fixture.gate('retry-after-started');
      await expect(countdown).toHaveCount(0);
      await expect(active.locator('summary')).toHaveText(copy('Retrying model request (attempt 1/3)', '正在重试模型请求（第 1/3 次）'));
      await active.locator('summary').click();
      await expect(active).toContainText('Fixture rate limit.');
      await expect(active).toContainText('rate_limit');
      await fixture.release('retry-after-started');
      await expect(page.getByText('Recovered after rate limit.', { exact: true })).toBeVisible();
      await expect(active).toHaveCount(0);
      await expect(failures).toHaveCount(1);
      await expect(stoppedMarkers).toHaveCount(0);
      await expect(stoppedTurns).toHaveCount(0);

      await send('Stop during retry'); await fixture.gate('stop-retry');
      await expect(active).toHaveCount(1);
      await page.getByRole('button', { name: copy('Stop', '停止'), exact: true }).click();
      await expect(page.getByRole('button', { name: copy('Send', '发送'), exact: true })).toBeVisible();
      await expect(active).toHaveCount(0);
      await expect(stoppedTurns).toHaveCount(1);
      await fixture.release('stop-retry');
      await expect(page.getByText('Late retry output must stay hidden.', { exact: true })).toHaveCount(0);
      await expect(input).toBeEditable();
      if (locale === 'en' && theme === 'light') {
        await page.reload(); await connectRemote(page, fixture.endpoint, fixture.token);
        const expand = page.getByRole('button', { name: 'Home', exact: true });
        if (await expand.isVisible()) await expand.click();
        await page.locator(`button[data-session-id="${sessionId}"]`).click();
        await expect(recovered).toHaveCount(1);
        await expect(notices).toHaveCount(4);
        await expect(failures).toHaveCount(1);
        await expect(stoppedTurns).toHaveCount(1);
        await expect(page.locator('[data-model-retry][data-active], [data-model-retry][open]')).toHaveCount(0);
        await expectSharedAnchor(page.getByText('Recovered after timeout.', { exact: true }), notices.first());
      }
      expect(errors).toEqual([]); passed = true;
    } finally { await stopDogfoodPage(page, fixture, passed); }
  });
}
