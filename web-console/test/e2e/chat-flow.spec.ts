import { expect, test } from '@playwright/test';
import { translator } from '../../src/locale/translation';

const origin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;

for (const width of [1440, 390]) for (const theme of ['light', 'dark'] as const) {
  const locale = width === 390 ? 'zh' : 'en';
  test.describe(`${width}px ${theme}`, () => {
  test.use({ hasTouch: width === 390, isMobile: width === 390 });
  test(`Harness chat flow, disclosure and settlement at ${width}px in ${theme}`, async ({ page }) => {
    const errors: string[] = [], t = translator(locale);
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
    await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: theme });
    await page.clock.setFixedTime(new Date('2026-11-03T01:01:05Z'));
    await page.addInitScript(({ theme, locale }) => {
      localStorage.setItem('rustx-appearance-v1', theme);
      localStorage.setItem('rustx-locale-v1', locale);
    }, { theme, locale });
    await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow`);
    await expect(page).toHaveTitle('Session A — rustX');
    await expect(page.getByText('梳理对话流的布局，让思考、工具调用和最终回复更容易阅读。', { exact: true })).toBeVisible();
    const reasoning = page.locator('[data-variant="think"]');
    const read = page.locator('[data-tool-call-id="flow-read"]');
    const bash = page.locator('[data-tool-call-id="flow-bash"]');
    const running = page.locator('[data-chat-running]');
    await expect(read).toBeVisible(); await expect(bash).toBeVisible();
    await expect(running).toHaveCount(1);
    await expect(page.locator('[data-turn-process]')).toHaveCount(0);
    const gap = async (first: typeof read, second: typeof read) => {
      const a = (await first.boundingBox())!, b = (await second.boundingBox())!;
      return b.y - a.y - a.height;
    };
    expect(await gap(reasoning, read)).toBe(4);
    expect(await gap(read, bash)).toBe(4);
    await page.evaluate(() => document.fonts.ready.then(() => undefined));
    const reasoningToggle = reasoning.getByRole('button');
    const reservedHeight = (await running.boundingBox())!.height;
    expect(reservedHeight).toBe(width === 390 ? 40 : 32);
    for (const [size, labelSize, rowHeight, inset] of [[10, 12, 24, 18], [22, 20, 32, 30], [16, 14, 26, 24], [14, 13, 24, 22]] as const) {
      await page.evaluate(size => window.chatFlowFixture.fontSize(size), size);
      await expect(page.locator('article [data-message-body]').first()).toHaveCSS('font-size', `${size}px`);
      await expect.poll(async () => (await running.boundingBox())!.height).toBe(width === 390 ? 40 : 32 + size - 14);
      const progress = running.locator(':scope > span:last-child');
      await expect(progress).toHaveCSS('font-size', `${Math.max(12, size - 2)}px`);
      await expect(progress).toHaveCSS('line-height', `${size + 8}px`);
      const left = (await reasoning.boundingBox())!.x;
      for (const block of [reasoning, read, bash]) {
        const row = block.locator('[data-disclosure-row]');
        const metrics = await row.evaluate(element => {
          const rect = element.getBoundingClientRect();
          const title = document.createTreeWalker(element, NodeFilter.SHOW_TEXT).nextNode()!;
          const range = document.createRange();
          range.selectNodeContents(title);
          return {
            height: rect.height,
            label: getComputedStyle(title.parentElement!).fontSize,
            textLeft: range.getBoundingClientRect().left,
            overflow: element.scrollWidth > element.clientWidth + 1,
          };
        });
        expect(metrics).toEqual({ height: rowHeight, label: `${labelSize}px`, textLeft: left + inset, overflow: false });
      }
      await reasoningToggle.press('Space');
      await expect(reasoningToggle).toHaveAttribute('aria-expanded', 'true');
      const detail = reasoning.locator('strong').filter({ hasText: '先核对布局与交互' });
      await expect(detail).toBeVisible();
      await expect(detail).toHaveCSS('font-size', `${labelSize}px`);
      await expect(detail).toHaveCSS('line-height', `${20 + labelSize - 13}px`);
      expect((await detail.boundingBox())!.x).toBe(left + inset);
      await reasoningToggle.press('Space');
      await expect(reasoningToggle).toBeFocused();
      await expect(detail).toBeHidden();
      expect(await gap(reasoning, read)).toBe(4);
      expect(await gap(read, bash)).toBe(4);
    }

    const readToggle = read.locator('[data-disclosure-row] button[aria-controls]');
    await readToggle.focus(); await readToggle.press('Enter');
    await expect(readToggle).toHaveAttribute('aria-expanded', 'true');
    await expect(read.getByRole('button', { name: t('tools:tool-card.inspect'), exact: true })).toHaveCSS('opacity', '1');
    if (width === 390) {
      await readToggle.evaluate(element => (element as HTMLElement).blur());
      await expect(read.getByRole('button', { name: t('tools:tool-card.inspect'), exact: true })).toHaveCSS('opacity', '1');
    }
    await expect(read).toContainText('export function Conversation()');
    const output = read.locator('[data-tool-output]');
    await expect(output).toHaveCSS('font-size', '11px');
    await page.evaluate(() => window.chatFlowFixture.fontSize(16));
    await expect(output).toHaveCSS('font-size', '11px');
    await expect(output).toHaveCSS('line-height', '16px');
    await page.evaluate(() => window.chatFlowFixture.fontSize(14));
    await readToggle.press('Enter'); await expect(readToggle).toHaveAttribute('aria-expanded', 'false');
    await expect(readToggle).toBeFocused();
    await page.evaluate(() => window.chatFlowFixture.reply());
    const heading = page.getByRole('heading', { name: '对话流已整理', exact: true });
    const reply = page.locator('[data-chat-group-part="response"]').filter({ has: heading }).last();
    await expect(heading).toBeVisible();
    expect(await gap(bash, reply)).toBe(12);
    expect((await running.boundingBox())!.height).toBe(reservedHeight);
    await page.screenshot({ path: `/tmp/rustx-chat-flow-${width}-${theme}-live.png` });

    const slot = async (row: typeof running) => (await gap(reply, row)) + (await row.boundingBox())!.height;
    const liveSlot = await slot(running);
    await page.evaluate(() => window.chatFlowFixture.finishAttempt());
    await expect(running).toHaveAttribute('aria-hidden', 'true');
    await expect(running).toHaveCSS('visibility', 'hidden');
    expect(await slot(running)).toBe(liveSlot);
    await page.evaluate(() => window.chatFlowFixture.settle());
    await expect(running).toHaveCount(0);
    const actions = page.locator('[data-turn-tail]');
    await expect(actions).toBeVisible();
    expect(await slot(actions)).toBe(liveSlot);
    const process = page.locator('[data-turn-process]');
    const duration = t('agent:duration.minutes-seconds', { m: 1, s: 5 });
    await expect(process).toHaveText(t('agent:copy.took-value', { p0: duration }));
    await expect(process).toHaveAttribute('aria-expanded', 'false');
    expect(await gap(process, reply)).toBe(16);
    await expect(page.getByRole('heading', { name: '对话流已整理', exact: true })).toBeVisible();
    await process.focus(); await process.press('Enter');
    await expect(process).toHaveAttribute('aria-expanded', 'true');
    const activity = page.locator('[data-process-activity]:visible');
    await expect(process).toHaveCSS('font-size', '14px');
    await expect(activity).toHaveCSS('font-size', '14px');
    expect(await gap(process, activity)).toBe(16);
    await activity.focus(); await activity.press('Enter');
    await expect(read).toBeVisible(); await expect(bash).toBeVisible();
    expect(await gap(reasoning, read)).toBe(4);
    expect(await gap(read, bash)).toBe(4);
    await page.screenshot({ path: `/tmp/rustx-chat-flow-${width}-${theme}-settled.png` });
    await activity.press('Enter'); await process.focus(); await process.press('Enter');
    await expect(read).toBeHidden();
    await expect(page.getByRole('heading', { name: '对话流已整理', exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await expect(page.locator('vite-error-overlay')).toHaveCount(0);
    expect(await page.evaluate(() => window.chatFlowFixture.outlineReads())).toBeLessThanOrEqual(4);
    expect(errors).toEqual([]);
  });
  });
}

test('the last line stays in place while a long reply hands off to its actions', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow&longReply`);
  const running = page.locator('[data-chat-running]');
  await expect(running).toBeVisible();
  await page.evaluate(() => window.chatFlowFixture.fontSize(16));
  await page.evaluate(() => window.chatFlowFixture.reply());
  const line = page.getByText('桌面、手机均可展开查看详情', { exact: true });
  await expect(line).toBeInViewport();
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  const bottom = () => line.evaluate(element => element.getBoundingClientRect().bottom);
  const before = await bottom();
  await page.evaluate(() => window.chatFlowFixture.finishAttempt());
  await expect(running).toHaveAttribute('data-holding', '');
  expect(await bottom()).toBe(before);
  await page.evaluate(() => window.chatFlowFixture.settle());
  await expect(page.locator('[data-turn-tail]')).toBeInViewport();
  expect(await bottom()).toBe(before);
});

for (const width of [1280, 390]) test(`scrolling up during a long reply keeps the reader off the bottom through settlement at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 720 });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow&longReply`);
  const running = page.locator('[data-chat-running]');
  const latest = page.locator('[data-chat-latest]');
  await expect(running).toBeVisible();
  await page.evaluate(() => window.chatFlowFixture.streamReply(30));
  const paragraphs = page.getByText('正文段落', { exact: true });
  await expect(paragraphs).toHaveCount(30);
  await expect(running).toBeInViewport();
  const viewport = page.locator('[data-conversation-scroll]').first();
  const box = (await viewport.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.wheel(0, -520);
  await expect(latest).toBeVisible();
  const reading = paragraphs.nth(9);
  await expect(reading).toBeInViewport();
  await page.evaluate(() => window.chatFlowFixture.streamReply(40));
  await expect(paragraphs).toHaveCount(40);
  await expect(reading).toBeInViewport();
  await page.evaluate(() => window.chatFlowFixture.finishAttempt());
  await expect(running).toHaveAttribute('data-holding', '');
  await expect(reading).toBeInViewport();
  await page.evaluate(() => window.chatFlowFixture.settle());
  const actions = page.locator('[data-turn-tail]');
  await expect(actions).toBeAttached();
  await expect(reading).toBeInViewport();
  await expect(actions).not.toBeInViewport();
  await latest.click();
  await expect(actions).toBeInViewport();
  await expect(latest).toHaveCount(0);
});

test('expanded output scrolls independently of its actions and following messages', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow&longRead`);
  const read = page.locator('[data-tool-call-id="flow-read"]');
  const toggle = read.locator('[data-disclosure-row] button[aria-controls]');
  await expect(toggle).toBeVisible();
  await page.evaluate(() => window.chatFlowFixture.fontSize(22));
  await toggle.press('Enter');
  const output = read.locator('[data-tool-output]');
  await output.getByRole('button').press('Enter');
  await expect(output.getByText('line 125', { exact: true })).toBeAttached();
  const last = output.getByText('line 250', { exact: true });
  await expect(last).not.toBeInViewport();
  const following = page.locator('[data-tool-call-id="flow-bash"]');
  const before = await following.boundingBox();
  await output.evaluate(element => { element.scrollTop = element.scrollHeight; });
  await expect(last).toBeInViewport();
  expect(await following.boundingBox()).toEqual(before);
  for (const name of ['Copy', 'Inspect']) {
    const action = read.getByRole('button', { name, exact: true });
    await expect(action).toBeInViewport();
    await action.click({ trial: true });
  }
});

test('MCP shows the registered server and keeps structured content navigable on mobile', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow&mcp`);
  const call = page.locator('[data-tool-call-id="flow-lookup"]');
  const toggle = call.locator('[data-disclosure-row]');
  await expect(toggle).toContainText('docs-local');
  await expect(toggle).toContainText('lookup');
  await toggle.press('Enter');
  const panel = call.locator('[data-mcp-call]');
  await expect(panel.getByRole('tree', { name: 'Arguments' })).toContainText('rustX');
  await expect(panel).toContainText('Found one document');
  const result = panel.getByRole('tree', { name: 'Result' });
  await expect(result).toContainText('matches');
  await page.evaluate(() => window.chatFlowFixture.fontSize(22));
  await expect(toggle).toHaveCSS('font-size', '20px');
  await expect(result).toHaveCSS('font-size', '11px');
  await expect(result).toHaveCSS('line-height', '16px');
  expect(await panel.evaluate(element => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(1);
  await toggle.press('Space');
  await expect(panel).toBeHidden();
  await expect(toggle).toBeFocused();
});

test('paged MCP arguments scroll locally without displacing the result', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${origin}/test/fixtures/tool-details.html?paged-mcp`);
  await page.locator('[data-disclosure-row]').click();
  const input = page.locator('[data-mcp-arguments]');
  const output = page.getByRole('tree', { name: 'Result' });
  await expect(input).toContainText('0–65536');
  await expect(output).toBeInViewport();
  await expect(page.getByText('Found one document')).toBeInViewport();
  const before = await output.boundingBox();
  const size = await input.evaluate(element => {
    element.scrollTo(element.scrollWidth, element.scrollHeight);
    return [element.clientHeight, element.scrollLeft, element.scrollTop];
  });
  expect(size[0]).toBeLessThanOrEqual(240);
  expect(size[1]).toBeGreaterThan(0);
  expect(size[2]).toBeGreaterThan(0);
  await input.getByRole('button', { name: '→' }).click();
  await expect(input).toContainText('65536–131072');
  expect(await output.boundingBox()).toEqual(before);
  await expect(output).toBeInViewport();
});

test('MCP App stays isolated and can propose a draft only with user consent', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow&mcp&app`);
  const call = page.locator('[data-tool-call-id="flow-lookup"]');
  await call.locator('[data-disclosure-row]').press('Enter');
  await expect(call.locator('iframe')).toHaveCount(0);
  await call.getByRole('button', { name: 'Open app' }).click();
  const frame = call.frameLocator('iframe').frameLocator('iframe');
  await expect(frame.locator('output')).toHaveText('rustX 1');
  expect(await frame.locator('body').evaluate(() => {
    try { return parent.document.title; } catch { return 'isolated'; }
  })).toBe('isolated');
  await expect(call).toContainText('Review the match');
  await expect(page.locator('textarea:visible').first()).toHaveValue('');
  await call.getByRole('button', { name: 'Add to draft' }).click();
  await expect(frame.locator('output')).toHaveText('Draft accepted');
  await expect(page.locator('textarea:visible').first()).toHaveValue('Review the match');
  const navigations: string[] = [];
  await page.route('**/forbidden-navigation', route => {
    navigations.push(route.request().url());
    return route.abort();
  });
  await frame.locator('body').evaluate(() => { location.href = '/forbidden-navigation'; });
  await expect(frame.locator('output')).toHaveCount(0);
  expect(navigations).toEqual([]);
  await call.getByRole('button', { name: 'Close app' }).click();
  await expect(call.locator('iframe')).toHaveCount(0);
  await expect(call).toContainText('Found one document');
});

for (const preview of ['delayed', 'paged']) {
  test(`saved MCP App opens after source removal with ${preview} arguments`, async ({ page }) => {
    await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow&mcp&app&removed&preview=${preview}`);
    const call = page.locator('[data-tool-call-id="flow-lookup"]');
    await call.locator('[data-disclosure-row]').press('Enter');
    const input = call.locator('[data-mcp-arguments]');
    if (preview === 'paged') await expect(input).toContainText('0–65536');
    else await expect(input.getByRole('status')).toBeVisible();
    await call.getByRole('button', { name: 'Open app' }).click();
    const output = call.frameLocator('iframe').frameLocator('iframe').locator('output');
    await expect(output).toHaveText('rustX 1');
    if (preview === 'delayed') {
      await page.evaluate(() => window.chatFlowFixture.releaseArguments());
      await expect(input).toContainText('rustX');
      await expect(output).toHaveText('rustX 1');
    }
  });
}

for (const blocked of [true, false]) {
  test(`MCP App reports an approved link as ${blocked ? 'blocked' : 'opened'}`, async ({ page, context }) => {
    if (blocked) await page.addInitScript(() => { window.open = () => null; });
    const url = 'https://docs.example.test/help';
    await context.route(url, route => route.fulfill({ contentType: 'text/html', body: '<p>Help</p>' }));
    await page.goto(`${origin}/test/fixtures/agent.html?mode=chat-flow&mcp&app&link`);
    const call = page.locator('[data-tool-call-id="flow-lookup"]');
    await call.locator('[data-disclosure-row]').press('Enter');
    await call.getByRole('button', { name: 'Open app' }).click();
    const output = call.frameLocator('iframe').frameLocator('iframe').locator('output');
    const popup = blocked ? undefined : page.waitForEvent('popup');
    await call.getByRole('button', { name: 'Open link' }).click();
    if (popup) {
      const tab = await popup;
      await expect(tab).toHaveURL(url);
      expect(await tab.evaluate(() => [window.opener, document.referrer])).toEqual([null, '']);
      await expect(output).toHaveText('Opened');
    } else {
      await expect(output).toHaveText('Browser could not open the link');
      await expect(call.getByRole('alert').getByRole('link')).toHaveAttribute('href', url);
    }
  });
}
