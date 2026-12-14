import { textContrast } from './text-contrast';
import { test, expect, type Locator, type Page } from '@playwright/test';
const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;

// The presentation fixture supplies native model recovery metadata with an empty Trace.
const copy = {
  en: { active: 'Retrying model request (attempt 1/3)', settled: 'Model request retried (attempt 1/3)' },
  zh: { active: '正在重试模型请求（第 1/3 次）', settled: '已重试模型请求（第 1/3 次）' },
} as const;

async function open(page: Page, mode: 'retry-active' | 'retry-settled', locale: 'en' | 'zh', theme: 'light' | 'dark', width: number) {
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript(([theme, locale]) => {
    localStorage.setItem('rustx-appearance-v1', theme);
    localStorage.setItem('rustx-locale-v1', locale);
  }, [theme, locale]);
  await page.goto(`${origin}/test/fixtures/agent.html?mode=${mode}`);
  const notices = page.locator('[data-model-retry]');
  await expect(notices).toHaveCount(1);
  await expect(page.getByText('Partial answer before the idle timeout.', { exact: true })).toHaveCount(0);
  await expect(page.locator('[data-assistant-stopped]')).toHaveCount(0);
  return notices.first();
}

async function presented(page: Page, notice: Locator, theme: 'light' | 'dark') {
  expect(await page.locator('body').evaluate(body => body.hasAttribute('data-ds-dark-theme'))).toBe(theme === 'dark');
  const summary = notice.locator('summary');
  // Readable in its theme: light text on dark, dark text on light.
  const [{ text, background, ratio }] = await textContrast(summary);
  expect(theme === 'dark' ? text > background : text < background).toBe(true);
  expect(ratio).toBeGreaterThanOrEqual(4.5);
  // Within the viewport, with no horizontal page overflow.
  const box = (await summary.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  // A disclosure, operable by pointer and keyboard.
  await expect(notice).not.toHaveAttribute('open');
  await summary.click();
  await expect(notice).toHaveAttribute('open');
  await expect(notice).toContainText('model request exceeded its stream-idle deadline');
  await summary.focus();
  await page.keyboard.press('Enter');
  await expect(notice).not.toHaveAttribute('open');
}

for (const locale of ['en', 'zh'] as const) for (const theme of ['light', 'dark'] as const) for (const width of [1440, 390]) {
  test(`retry notice active and settled ${locale} ${theme} ${width}`, { tag: '@presentation' }, async ({ page }) => {
    const active = await open(page, 'retry-active', locale, theme, width);
    await expect(active.locator('summary')).toHaveText(copy[locale].active);
    await expect(active).toHaveAttribute('data-active', 'true');
    await presented(page, active, theme);

    const settled = await open(page, 'retry-settled', locale, theme, width);
    await expect(settled.locator('summary')).toHaveText(copy[locale].settled);
    await expect(settled).not.toHaveAttribute('data-active');
    // Settled retry history sits in the reply's seat, before the reply.
    const reply = page.getByText('Recovered after timeout.', { exact: true });
    await expect(reply).toBeVisible();
    expect(await settled.evaluate(node => {
      const seat = node.closest('[data-chat-anchor-key]');
      const answer = seat?.querySelector('article');
      return !!answer && !!(node.compareDocumentPosition(answer) & Node.DOCUMENT_POSITION_FOLLOWING);
    })).toBe(true);
    await presented(page, settled, theme);
  });
}
