import { textContrast } from './text-contrast';
import { expect, test } from '@playwright/test';

const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;

for (const colorScheme of ['light', 'dark'] as const) {
  test(`shared controls and code remain readable in ${colorScheme} mode`, async ({ page }) => {
    await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
    await page.goto(`${origin}/test/fixtures/foundation.html`);
    await page.evaluate(dark => document.body.toggleAttribute('data-ds-dark-theme', dark), colorScheme === 'dark');
    const submit = page.getByRole('button', { name: 'Submit form' });
    const secondary = page.getByRole('button', { name: 'Ordinary button' });
    for (const width of [390, 1280]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(submit).toHaveCSS('height', width < 640 ? '36px' : '32px');
      await expect(secondary).toHaveCSS('height', width < 640 ? '32px' : '28px');
    }
    await expect(submit).toHaveCSS('transition-duration', '0s');
    const code = page.locator('pre.shiki');
    await expect(code).toContainText('fn main');
    await expect(code).toHaveCSS('color', await page.locator('body').evaluate(body => getComputedStyle(body).color));
    await submit.hover();
    const contrast = await textContrast(page.locator('pre.shiki, pre.shiki .line > span, button[type="submit"]'));
    expect(contrast.length).toBeGreaterThan(2);
    expect(Math.min(...contrast.map(sample => sample.ratio))).toBeGreaterThanOrEqual(4.5);
    await page.getByRole('button', { name: 'Open dialog' }).click();
    const modal = page.getByRole('dialog');
    await expect(modal).toBeVisible();
    expect(await modal.evaluate(el => getComputedStyle(el).getPropertyValue('--primary'))).toBe(colorScheme === 'dark' ? '#679efe' : '#386ce0');
  });
}
