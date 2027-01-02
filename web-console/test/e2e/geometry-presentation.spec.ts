import { test, expect, type Locator, type Page } from '@playwright/test';
import { instrument } from './geometry-observation';

const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;
test.use({ connectOptions: { wsEndpoint: process.env.RUSTX_BROWSER_WS_ENDPOINT ?? '', exposeNetwork: '<loopback>' } });

async function load(page: Page) {
  await instrument(page); await page.goto(`${origin}/test/fixtures/geometry.html`);
  await page.getByRole('button', { name: 'Preview cube.glb in sidebar', exact: true }).click();
  await expect(page.locator('[data-geometry-format] canvas[data-geometry-completeness="complete"]')).toBeVisible();
}
/** Resolves any computed CSS color through the canvas so oklch and color-mix compare as sRGB. */
const contrast = (page: Page, foreground: string, background: string) => page.evaluate(([foreground, background]) => {
  const context = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!;
  const luminance = (color: string) => {
    context.clearRect(0, 0, 1, 1); context.fillStyle = color; context.fillRect(0, 0, 1, 1);
    const [r, g, b] = [...context.getImageData(0, 0, 1, 1).data].map(value => { const c = value / 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const [light, dark] = [luminance(foreground), luminance(background)].sort((a, b) => b - a);
  return (light + 0.05) / (dark + 0.05);
}, [foreground, background]);
const style = (locator: Locator, property: string) => locator.evaluate((element, property) => getComputedStyle(element).getPropertyValue(property), property);
const overlaps = (a: { x: number; y: number; width: number; height: number }, b: typeof a) => a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;

for (const theme of ['light', 'dark'] as const) test(`axes and toolbar focus stay readable on the fixed viewport in the ${theme} theme`, async ({ page }) => {
  await load(page);
  if (theme === 'dark') await page.getByRole('button', { name: 'Dark theme', exact: true }).click();
  const viewport = page.locator('[data-geometry-format] canvas').locator('..'), background = await style(viewport, 'background-color');
  for (const axis of ['X', 'Y', 'Z']) {
    const control = page.locator(`[data-geometry-axis-indicator] [data-axis="${axis}"]`);
    expect(await contrast(page, await style(control, 'color'), background), `${axis} axis`).toBeGreaterThanOrEqual(3);
  }
  const x = page.locator('[data-geometry-axis-indicator] [data-axis="X"]');
  await x.focus(); await page.keyboard.press('Shift+Tab'); await page.keyboard.press('Tab');
  await expect(x).toBeFocused(); expect(await x.evaluate(element => element.matches(':focus-visible'))).toBe(true);
  const head = x.locator('path').last();
  expect(await style(head, 'stroke-width')).toBe('2px');
  expect(await contrast(page, await style(head, 'stroke'), background)).toBeGreaterThanOrEqual(3);

  const fit = page.getByRole('button', { name: 'Fit view', exact: true }), view = page.getByRole('button', { name: 'View angle', exact: true });
  await view.focus(); await page.keyboard.press('Shift+Tab'); await expect(fit).toBeFocused();
  const rail = page.getByRole('toolbar', { name: 'Model controls', exact: true }), shadow = await style(fit, 'box-shadow');
  expect(await style(fit, 'outline-style')).toBe('none');
  const ring = shadow.match(/(\w+\([^)]*\)) 0px 0px 0px 3px/)?.[1];
  expect(ring, shadow).toBeTruthy();
  expect(await contrast(page, ring!, await style(rail, 'background-color'))).toBeGreaterThanOrEqual(3);
});

test('supporting text meets the 12px floor and selection actions sit beside the properties heading', async ({ page }) => {
  await load(page);
  await page.getByRole('button', { name: 'Parts', exact: true }).click();
  const preview = page.locator('[data-geometry-format]');
  const sizes = await preview.evaluate(root => [...root.querySelectorAll('*')].filter(element => [...element.childNodes].some(node => node.nodeType === Node.TEXT_NODE && node.textContent!.trim()))
    .map(element => ({ text: element.textContent!.trim().slice(0, 24), size: parseFloat(getComputedStyle(element).fontSize) })));
  expect(sizes.length).toBeGreaterThan(10);
  expect(sizes.filter(entry => entry.size < 12)).toEqual([]);

  const properties = page.getByRole('region', { name: 'Properties', exact: true }), heading = properties.locator('strong');
  const isolate = properties.getByRole('button', { name: 'Isolate', exact: true }), focus = properties.getByRole('button', { name: 'Focus selected', exact: true });
  const panel = page.locator('header', { has: page.getByRole('button', { name: 'Close parts', exact: true }) });
  await expect(panel.getByRole('button', { name: 'Show all', exact: true })).toBeVisible();
  const [name, first, second] = await Promise.all([heading, isolate, focus].map(async locator => (await locator.boundingBox())!));
  for (const button of [first, second]) { expect(Math.abs(button.y + button.height / 2 - (name.y + name.height / 2))).toBeLessThan(2); expect(button.x).toBeGreaterThan(name.x); }

  const parts = page.locator('[data-geometry-format] [id]', { has: panel }).first();
  await page.getByRole('button', { name: 'View angle', exact: true }).click();
  const menu = page.getByRole('menu');
  await expect(menu).toBeVisible();
  expect(overlaps((await menu.boundingBox())!, (await parts.boundingBox())!)).toBe(false);
});

test('narrow views keep half the model and the section actions visible beside the parts panel', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await load(page);
  await page.locator('[data-geometry-format]').scrollIntoViewIfNeeded();
  await page.getByRole('button', { name: 'Parts', exact: true }).click();
  await page.getByRole('button', { name: 'Section', exact: true }).click();
  const viewport = (await page.locator('[data-geometry-format] canvas').locator('..').boundingBox())!;
  const panel = (await page.locator('[data-geometry-format] [id]', { has: page.getByRole('button', { name: 'Close parts', exact: true }) }).first().boundingBox())!;
  expect(panel.height).toBeLessThanOrEqual(viewport.height / 2);
  expect(overlaps(panel, (await page.getByRole('toolbar', { name: 'Model controls', exact: true }).boundingBox())!)).toBe(false);
  const section = page.getByRole('group', { name: 'Section', exact: true });
  const axes = (await section.getByRole('group', { name: 'Axis', exact: true }).boundingBox())!, reverse = (await section.getByRole('button', { name: 'Reverse side', exact: true }).boundingBox())!;
  expect(Math.abs(reverse.y + reverse.height / 2 - (axes.y + axes.height / 2))).toBeLessThan(2);
  await expect(section.getByText('Open cut for visual inspection only.')).toBeInViewport();
});
