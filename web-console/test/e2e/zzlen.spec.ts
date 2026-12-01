import { test, expect } from '@playwright/test';
import { PNG } from 'pngjs';
const fixture = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/startup.html?existing&trajectory`;
for (const theme of ['light', 'dark'] as const) for (const width of [1440, 390]) test(`trajectory composer fade ${theme} ${width}`, async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' });
  await page.goto(fixture);
  await page.evaluate(() => { const f = (window as any).startupFixture; f.allow('session/summary'); f.resumeCatalog(); });
  await page.locator('button[data-session-id=A]').click();
  await page.evaluate(() => (window as any).startupFixture.release('thread/resume'));
  if (width < 600) await page.getByRole('button', { name: 'Collapse Sidebar', exact: true }).click();
  await page.setViewportSize({ width, height: 900 });
  await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
  const ledger = page.locator('[data-trajectory-scroll]'), seat = page.locator('[data-composer-seat]');
  await expect(ledger).toBeVisible();
  for (const draft of ['', 'A growing draft\n'.repeat(8)]) {
    await page.locator('textarea').fill(draft);
    await expect.poll(async () => ledger.evaluate(el => parseFloat(getComputedStyle(el).paddingBottom))).toBe((await seat.boundingBox())!.height + 16);
    const last = ledger.getByText('Saved trace 159', { exact: true });
    await expect(last).toBeVisible();
    const seatBox = (await seat.boundingBox())!, body = (await page.locator('#conversation-view').boundingBox())!;
    expect((await ledger.boundingBox())!.y + (await ledger.boundingBox())!.height).toBe(body.y + body.height);
    expect((await last.boundingBox())!.y + (await last.boundingBox())!.height).toBeLessThanOrEqual(seatBox.y - 16);
    const png = PNG.sync.read(await page.screenshot({ ...(draft === '' ? { path: `/tmp/zzresting-mig-${theme}-${width}.png` } : {}) }));
    const sample = (offset: number) => png.data[(Math.floor(seatBox.y + offset) * png.width + Math.floor(body.x + 4)) * 4]!;
    const top = sample(0), middle = sample(18), solid = sample(40);
    expect(await seat.evaluate(el => getComputedStyle(el, el.hasAttribute('data-sticky-overflow') ? '::before' : null).backgroundImage)).toContain('36px');
    if (theme === 'light' && width === 1440 && draft === '') {
      for (const len of [36, 36.5, 37, 35, 34, 32, 40, 30]) {
        await seat.evaluate((el, L) => {
          el.style.backgroundImage = `linear-gradient(180deg, transparent 0px, rgb(255,255,255) ${L}px)`;
        }, len);
        await page.waitForTimeout(150);
        const buf = PNG.sync.read(await page.screenshot());
        const sx = Math.floor(seatBox.y + 18) * buf.width + Math.floor(body.x + 4);
        console.log('ZZLEN', len, buf.data[sx * 4]);
      }
      await seat.evaluate(el => { el.style.backgroundImage = ''; });
    }
    if (theme === 'dark') {
      expect(middle).toBeGreaterThan(Math.min(top, solid));
      expect(middle).toBeLessThan(Math.max(top, solid));
      expect(sample(36)).toBe(solid);
    } else {
      // Harness light tokens use white for both bg-base and bg-layer-1.
      const cssInfo = await seat.evaluate(el => {
      const cs = getComputedStyle(el);
      const card = el.querySelector('[data-composer-card]') || el.firstElementChild;
      const cardCs = card ? getComputedStyle(card) : null;
      const cardRect = card ? card.getBoundingClientRect() : null;
      return JSON.stringify({
        seatBg: cs.backgroundImage.slice(0, 160),
        seatH: cs.height, seatLh: cs.lineHeight, seatFs: cs.fontSize, seatTf: cs.transform, seatWc: cs.willChange, seatZi: cs.zIndex, seatPos: cs.position, seatContain: cs.contain, seatBackfaceV: cs.backfaceVisibility,
        cardX: cardRect ? cardRect.x : null, cardW: cardRect ? cardRect.width : null,
        cardShadow: cardCs ? cardCs.boxShadow.slice(0, 200) : null,
        cardTransform: cardCs ? cardCs.transform : null,
        cardLh: cardCs ? cardCs.lineHeight : null,
      });
    });
    const scrollInfo = await page.evaluate(() => {
      const sc = document.querySelector('[data-conversation-scroll]') || document.querySelector('[data-trajectory-scroll]');
      const sc2 = document.querySelector('[data-trajectory-scroll]');
      return JSON.stringify({ conv: sc ? sc.scrollTop : null, traj: sc2 ? sc2.scrollTop : null, doc: document.documentElement.scrollTop, winY: window.scrollY });
    });
    console.log("ZZSCROLL", scrollInfo);
    console.log("ZZCSS", cssInfo);
    console.log("ZZSEAT",JSON.stringify({y:seatBox.y,h:seatBox.height,bx:body.x,middle,top,solid}));
    }
  }
  await page.screenshot({ path: `/tmp/rustx-trajectory-fade-${theme}-${width}.png` });
  await ledger.evaluate(el => { el.scrollTop = 0; });
  await expect(ledger.getByText('Saved trace 0', { exact: true })).toBeVisible();
  await page.locator('textarea').fill('Short draft');
  await expect.poll(async () => ledger.evaluate(el => parseFloat(getComputedStyle(el).paddingBottom))).toBe((await seat.boundingBox())!.height + 16);
  expect(await ledger.evaluate(el => el.scrollTop)).toBe(0);
  await page.getByRole('tab', { name: 'Chat', exact: true }).click();
  await expect(page.locator('[data-conversation-composer-overlay]')).toHaveCount(0);
  expect(await seat.evaluate(el => getComputedStyle(el).position)).toBe('sticky');
  expect(errors).toEqual([]);
});
