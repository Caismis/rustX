import { test, expect } from '@playwright/test';
const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;

test('zz tooltip timing', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
  await page.goto(`${origin}/test/fixtures/startup.html?existing`);
  await page.evaluate(() => { const f = (window as any).startupFixture; f.allow('session/summary'); f.allow('thread/resume'); f.resumeCatalog(); });
  await page.locator('button[data-session-id=A]').click();
  await expect(page).toHaveTitle('Session A — rustX');
  const home = page.getByRole('button', { name: 'Home' }).first();
  const t0 = Date.now();
  await home.click();
  let appeared = -1;
  for (let i = 0; i < 40; i++) {
    const visible = await page.locator('[role=tooltip]').count();
    if (visible > 0) { appeared = Date.now() - t0; break; }
    await page.waitForTimeout(25);
  }
  console.log('ZZTT', JSON.stringify({ appearedMs: appeared }));
  const styles = await page.evaluate(() => {
    const tp = document.querySelector('[role=tooltip]');
    return tp ? JSON.stringify({ text: tp.textContent, rect: tp.getBoundingClientRect().toJSON() }) : 'none';
  });
  console.log('ZZTT2', styles);
});
