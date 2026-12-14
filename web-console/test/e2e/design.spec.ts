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
    const contrast = await page.locator('pre.shiki, pre.shiki .line > span, button[type="submit"]').evaluateAll(elements => {
      const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!;
      const luminance = () => {
        const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, byte => {
          const v = byte / 255;
          return v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4;
        });
        return .2126 * r + .7152 * g + .0722 * b;
      };
      function paint(color: string) { ctx.fillStyle = color; ctx.fillRect(0, 0, 1, 1); }
      return elements.map(el => {
        const backgrounds = [];
        for (let parent: Element | null = el; parent; parent = parent.parentElement) backgrounds.push(getComputedStyle(parent).backgroundColor);
        backgrounds.reverse().forEach(paint);
        const bg = luminance();
        paint(getComputedStyle(el).color);
        const fg = luminance();
        return (Math.max(fg, bg) + .05) / (Math.min(fg, bg) + .05);
      });
    });
    expect(contrast.length).toBeGreaterThan(2);
    expect(Math.min(...contrast)).toBeGreaterThanOrEqual(4.5);
    await page.getByRole('button', { name: 'Open dialog' }).click();
    const modal = page.getByRole('dialog');
    await expect(modal).toBeVisible();
    expect(await modal.evaluate(el => getComputedStyle(el).getPropertyValue('--primary'))).toBe(colorScheme === 'dark' ? '#679efe' : '#386ce0');
  });
}
