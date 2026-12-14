const fixtureOrigin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;
import { test, expect, type Page } from '@playwright/test';

/** Bundled typography (DESIGN.md "Visual roles"): the packaged MiSans and
 * JetBrains Mono files load from the rustX origin with every other origin
 * blocked, and the glyphs Chromium actually rasterized come from them. A
 * computed font-family alone proves nothing, so each probe asks the renderer
 * which platform fonts drew its text. */

/** Allow only the rustX preview and fixture origins; record anything else. */
async function sameOriginOnly(page: Page): Promise<string[]> {
  const blocked: string[] = [];
  await page.context().route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.hostname === '127.0.0.1') return route.continue();
    blocked.push(url.href);
    return route.abort('blockedbyclient');
  });
  return blocked;
}

/** Families and glyph counts Chromium used to draw the text of `selector`. */
async function renderedFonts(page: Page, selector: string): Promise<Record<string, number>> {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('DOM.enable'); await cdp.send('CSS.enable');
  const { root } = await cdp.send('DOM.getDocument', { depth: -1 });
  const { nodeId } = await cdp.send('DOM.querySelector', { nodeId: root.nodeId, selector });
  const { fonts } = await cdp.send('CSS.getPlatformFontsForNode', { nodeId });
  await cdp.detach();
  return Object.fromEntries(fonts.map(font => [font.familyName, font.glyphCount]));
}

const sans = 'rustX 中文混排 Ag 0123 设置';
const code = "const 路径 = '/tmp/文件.ts'; // ok";

test('packaged MiSans and JetBrains Mono render from the rustX origin', async ({ page }) => {
  const fontResponses: { url: string; status: number }[] = [];
  page.on('response', response => { if (/\.(ttf|woff2?)$/.test(new URL(response.url()).pathname)) fontResponses.push({ url: response.url(), status: response.status() }); });
  const blocked = await sameOriginOnly(page);
  await page.goto('/');
  await page.evaluate(([sansText, codeText]) => {
    const probe = (id: string, family: string, text: string) => {
      const element = document.createElement('div');
      element.id = id; element.textContent = text;
      element.style.cssText = `position:fixed;left:0;top:${id === 'sans-probe' ? 0 : 40}px;z-index:9999;font:400 14px/20px var(${family});white-space:pre`;
      document.body.append(element);
    };
    probe('sans-probe', '--font-sans', sansText);
    probe('mono-probe', '--font-mono', codeText);
  }, [sans, code]);
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  await expect.poll(() => page.evaluate(() => [...document.fonts].filter(face => face.status === 'loaded').map(face => face.family.replaceAll('"', '')).sort())).toEqual(expect.arrayContaining(['JetBrains Mono', 'MiSans']));

  // Every Latin and Chinese glyph of the UI probe is MiSans; the code probe
  // draws Latin from JetBrains Mono and its Chinese from MiSans.
  expect(await renderedFonts(page, '#sans-probe')).toEqual({ 'MiSans VF': [...sans].length });
  const mono = await renderedFonts(page, '#mono-probe');
  expect(Object.keys(mono).sort()).toEqual(['JetBrains Mono', 'MiSans VF']);
  expect(mono['MiSans VF']).toBe([...code].filter(char => /\p{Script=Han}/u.test(char)).length);

  const origin = new URL(page.url()).origin;
  expect(fontResponses.filter(response => /MiSansVF|JetBrainsMono/.test(response.url))).toEqual(expect.arrayContaining([
    { url: expect.stringMatching(new RegExp(`^${origin}/assets/MiSansVF-[\\w-]+\\.ttf$`)), status: 200 },
    { url: expect.stringMatching(new RegExp(`^${origin}/assets/JetBrainsMono_wght_-[\\w-]+\\.ttf$`)), status: 200 },
  ]));
  expect(fontResponses.every(response => response.url.startsWith(origin))).toBe(true);
  expect(blocked).toEqual([]);
});

test('the browser terminal refits its cell grid to JetBrains Mono without restarting', async ({ page }) => {
  await sameOriginOnly(page);
  await page.goto(`${fixtureOrigin}/test/fixtures/typography.html`);
  await expect(page.locator('.xterm-rows')).toContainText('中文路径 ok');
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  // Chromium can snap the advance to device pixels. Compare the drawn run
  // with the same text measured independently outside xterm.
  const row = page.locator('.xterm-rows > div').first();
  const cell = () => row.evaluate(element => { const range = document.createRange(); range.selectNodeContents(element); return range.getBoundingClientRect().width / 40; });
  const advance = await page.evaluate(() => {
    const sample = document.createElement('span');
    sample.style.font = '13px "JetBrains Mono"';
    sample.textContent = 'M'.repeat(40);
    document.body.append(sample);
    const width = sample.getBoundingClientRect().width;
    sample.remove();
    return width / 40;
  });
  await expect.poll(cell).toBeCloseTo(advance, 1);
  const screenWidth = await page.locator('.xterm-screen').evaluate(element => element.getBoundingClientRect().width);
  const resizes = await page.evaluate(() => (window as unknown as { terminalResizes: { cols: number }[] }).terminalResizes);
  expect(screenWidth / resizes.at(-1)!.cols).toBeCloseTo(await cell(), 1);
  expect(await renderedFonts(page, '.xterm-rows > div:nth-child(1) > span')).toEqual({ 'JetBrains Mono': 40 });
  expect(Object.keys(await renderedFonts(page, '.xterm-rows > div:nth-child(2) > span'))).toContain('MiSans VF');
  // The font swap refits the same terminal; it never resets the session's output.
  await expect(page.locator('.xterm')).toHaveCount(1);
  await expect(row).toHaveText('M'.repeat(40));
});
