import AxeBuilder from '@axe-core/playwright';
import { textContrast } from './text-contrast';
import { expect, test } from '@playwright/test';

const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;

for (const colorScheme of ['light', 'dark'] as const) {
  test(`shared controls and code remain readable in ${colorScheme} mode`, { tag: '@presentation' }, async ({ page }) => {
    await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
    await page.goto(`${origin}/test/fixtures/foundation.html`);
    await page.evaluate(dark => document.body.toggleAttribute('data-ds-dark-theme', dark), colorScheme === 'dark');
    const submit = page.getByRole('button', { name: 'Submit form' });
    const secondary = page.getByRole('button', { name: 'Ordinary button' });
    await page.evaluate(() => document.fonts.ready);
    for (const width of [390, 820, 1280, 1600]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(submit).toHaveCSS('height', width < 640 ? '36px' : '32px');
      await expect(secondary).toHaveCSS('height', width < 640 ? '32px' : '28px');
    }
    await secondary.focus();
    await page.keyboard.press('Tab');
    await expect(submit).toBeFocused();
    const focusColor = colorScheme === 'dark' ? 'rgb(103, 158, 254)' : 'rgb(56, 108, 224)';
    const focus = await submit.evaluate(el => {
      const css = getComputedStyle(el);
      return { ring: css.boxShadow, visible: el.matches(':focus-visible') };
    });
    expect(focus.visible).toBe(true);
    expect(focus.ring).toContain(`${focusColor} 0px 0px 0px 3px`);
    await expect(submit).toHaveCSS('transition-duration', '0s');
    const code = page.locator('pre.shiki');
    await expect(code).toContainText('fn main');
    await expect(code).toHaveCSS('color', await page.locator('body').evaluate(body => getComputedStyle(body).color));
    await submit.hover();
    const contrast = await textContrast(page.locator('pre.shiki, pre.shiki .line > span, button[type="submit"]'));
    expect(contrast.length).toBeGreaterThan(2);
    expect(Math.min(...contrast.map(sample => sample.ratio))).toBeGreaterThanOrEqual(4.5);
    const trigger = page.getByRole('button', { name: 'Open dialog' });
    await trigger.focus();
    await page.keyboard.press('Enter');
    const modal = page.getByRole('dialog');
    await expect(modal).toBeVisible();
    await expect(modal).toHaveAccessibleName('Example dialog');
    const focusInside = () => modal.evaluate(el => el.contains(document.activeElement));
    await expect.poll(focusInside).toBe(true);
    for (const key of ['Tab', 'Tab', 'Tab', 'Shift+Tab']) {
      await page.keyboard.press(key);
      await expect.poll(focusInside).toBe(true);
    }
    const audit = await new AxeBuilder({ page }).include('[role="dialog"]').withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa']).analyze();
    expect(audit.violations).toEqual([]);
    expect(await modal.evaluate(el => getComputedStyle(el).getPropertyValue('--primary'))).toBe(colorScheme === 'dark' ? '#679efe' : '#386ce0');
    await page.keyboard.press('Escape');
    await expect(modal).toHaveCount(0);
    await expect(trigger).toBeFocused();
  });
}

test('waiting stays still and reduced motion preserves the work label', { tag: '@presentation' }, async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.goto(`${origin}/test/fixtures/foundation.html?activity`);
  const waiting = page.locator('[data-chat-running="paused"]');
  const working = page.locator('[data-chat-running="true"]');
  await expect(waiting.getByRole('status')).toHaveText('Waiting for approval');
  await expect(waiting.getByText('Waiting for approval', { exact: true }).filter({ visible: true }).last()).toBeVisible();
  await expect(waiting.locator('[data-shimmer]')).toHaveCount(0);
  await expect(working.getByRole('status')).toHaveText(/Deep diving/i);
  const shimmer = working.locator('[data-shimmer] > [inert]');
  await expect(shimmer).toBeVisible();
  expect(await working.evaluate(el => {
    const css = getComputedStyle(el);
    return css.getPropertyValue('--shimmer') === css.getPropertyValue('--primary');
  })).toBe(true);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await expect(shimmer).toBeHidden();
  await expect(working.locator('[data-shimmer]')).toBeVisible();
  await expect(working.getByRole('status')).toHaveText(/Deep diving/i);
  await expect(working.locator('svg')).toBeVisible();
});

test('JSON tree has one tab stop and responds to Enter and Space', { tag: '@presentation' }, async ({ page }) => {
  await page.goto(`${origin}/test/fixtures/foundation.html`);
  const expanders = page.locator('[data-json-expander]');
  await expect(expanders).toHaveCount(2);
  await page.getByRole('button', { name: 'Outside target' }).focus();
  await page.keyboard.press('Tab');
  await expect(expanders.first()).toBeFocused();
  await expect(expanders.last()).toHaveAttribute('tabindex', '-1');
  await page.keyboard.press('Enter');
  await expect(expanders.first()).toHaveAttribute('aria-expanded', 'true');
  await page.keyboard.press('Space');
  await expect(expanders.first()).toHaveAttribute('aria-expanded', 'false');
  await expect(expanders.first()).toBeFocused();
});
