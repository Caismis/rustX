import { expect, test } from '@playwright/test';

const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;

for (const [locale, theme, width] of [['en', 'light', 1280], ['zh', 'dark', 390]] as const) {
  test(`Mermaid in assistant Markdown, ${locale} ${theme} ${width}`, async ({ page, context }, info) => {
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin });
    await page.setViewportSize({ width, height: 900 });
    await page.addInitScript(({ locale, theme }) => {
      localStorage.setItem('rustx-locale-v1', locale);
      localStorage.setItem('rustx-appearance-v1', theme);
    }, { locale, theme });
    await page.goto(`${origin}/test/fixtures/agent.html?mode=mermaid`);
    const diagram = page.getByRole('img', { name: /Mermaid/ });
    await expect(diagram).toBeVisible();
    await expect.poll(() => diagram.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
    const invalid = page.locator('.md-code-block').filter({ hasText: 'unknownDiagram' });
    await expect(invalid.locator('pre')).toBeVisible();
    await expect(invalid.getByRole('status')).toHaveText(locale === 'en' ? 'Could not render diagram' : '图表渲染失败');
    const card = page.locator('.md-code-block').filter({ hasText: /^mermaid/ }).first();
    const toggle = card.getByRole('button', { name: locale === 'en' ? 'Show code' : '显示代码' });
    await expect(toggle).toHaveCSS('width', '24px');
    await expect(toggle.locator('svg')).toBeVisible();
    await expect(card.getByRole('button')).toHaveCount(2);
    await expect(page.locator('pre').filter({ hasText: 'X --> Y' })).toBeVisible();
    await expect(page.locator('pre').filter({ hasText: 'Finish' })).toHaveCount(0);
    await diagram.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath('mermaid.png') });
    const source = 'flowchart LR\n  A[开始] --> B[Finish]';
    await page.getByRole('button', { name: locale === 'en' ? 'Copy code' : '复制代码', exact: true }).first().click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(source);
    await toggle.press('Enter');
    await expect(card.getByRole('button')).toHaveCount(3);
    await expect(page.locator('pre').filter({ hasText: 'Finish' })).toHaveText(source);
    await expect(diagram).toHaveCount(0);
    await page.getByRole('button', { name: locale === 'en' ? 'Show diagram' : '显示图表' }).press('Space');
    await expect(diagram).toBeVisible();
    expect(errors).toEqual([]);
  });
}

test('Mermaid stays source while a following A2UI draft streams', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=mermaid-a2ui`);
  const source = 'flowchart LR\n  Start --> Done';
  const code = page.locator('pre').filter({ hasText: 'Start --> Done' });
  const diagram = page.getByRole('img', { name: 'Mermaid diagram' });
  const copy = page.getByRole('button', { name: 'Copy code', exact: true });
  await expect(code).toHaveText(source);
  await page.evaluate(() => window.mermaidFixture.startDraft());
  await expect(page.getByText('Preparing inline view', { exact: false })).toBeVisible();
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(source);
  await expect(copy).toBeVisible();
  await expect(code).toHaveText(source);
  await expect(diagram).toHaveCount(0);
  await page.evaluate(() => window.mermaidFixture.settle());
  await expect(page.getByText('Delivery ready')).toBeVisible();
  await expect(diagram).toBeVisible();
  await expect(code).toHaveCount(0);
  await page.evaluate(() => navigator.clipboard.writeText(''));
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(source);
});
