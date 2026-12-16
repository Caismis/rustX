const fixtureOrigin = `http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}`;
import { test, expect, type Locator, type Page } from '@playwright/test';

test.afterEach(async ({ page }) => {
  const diagnostics = (await page.consoleMessages())
    .filter(message => message.type() === 'error' && message.text().includes('Base UI:'))
    .map(message => message.text());
  expect(diagnostics).toEqual([]);
});

test('Harness primitive keyboard, menu, modal, hover and disclosure contracts', { tag: '@smoke' }, async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  await expect(page).toHaveTitle('Foundation contracts');
  await page.getByRole('button', { name: 'Ordinary button' }).click();
  await expect(page.getByLabel('Submissions')).toHaveText('0');
  await page.getByRole('button', { name: 'Submit form' }).click();
  await expect(page.getByLabel('Submissions')).toHaveText('1');
  await expect(page.getByRole('button', { name: 'Disabled button' })).toBeDisabled();
  const trigger = page.getByRole('button', { name: 'Actions', exact: true });
  await trigger.click();
  await expect(page.getByRole('menuitem', { name: 'Alpha' })).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(page.getByRole('menuitem', { name: 'Charlie' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByLabel('Selection')).toHaveText('c');
  await expect(trigger).toBeFocused();
  await trigger.click(); await page.keyboard.press('Escape'); await expect(trigger).toBeFocused();
  await page.getByRole('button', { name: 'Details', exact: true }).hover();
  await expect(page.getByText('Hover details')).toBeVisible();
  const open = page.getByRole('button', { name: 'Open dialog' });
  await open.click(); await expect(page.getByRole('dialog')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Close dialog' })).toBeFocused();
  await page.keyboard.press('Shift+Tab'); await expect(page.getByRole('button', { name: 'Done', exact: true })).toBeFocused();
  await page.keyboard.press('Tab'); await expect(page.getByRole('button', { name: 'Close dialog' })).toBeFocused();
  await page.keyboard.press('Escape'); await expect(page.getByRole('dialog')).toHaveCount(0); await expect(open).toBeFocused();
  const disclosure = page.getByRole('button', { name: 'Expand details' });
  await disclosure.click(); await expect(disclosure).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByText('Expanded content')).toBeVisible();
  await expect(page.locator('vite-error-overlay')).toHaveCount(0); expect(errors).toEqual([]);
});

/** The shared Menu's geometry is Floating UI's alone. Each assertion is
 * about the rendered list against its real anchor and the real viewport:
 * side/align placement, flipping to the side that fits, shifting to stay 12px
 * inside the viewport, taking only the height the viewport leaves, and
 * following its anchor when the layout changes while it is open. */
test('portaled Menu placement, flip, shift, bounded height and anchor tracking', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const trigger = page.getByRole('button', { name: 'Actions', exact: true });
  const list = page.getByRole('menu');
  const box = async () => (await list.boundingBox())!;
  const anchor = async () => (await trigger.boundingBox())!;
  const viewport = () => page.viewportSize()!;
  const pin = (style: string) => trigger.evaluate((el, css) => { el.parentElement!.setAttribute('style', css); }, style);
  const open = async () => { await trigger.click(); await expect(page.getByRole('menuitem', { name: 'Alpha' })).toBeFocused(); };
  /** Floating UI rounds coordinates to device pixels; the contract is the
   * placement, not a sub-pixel. */
  const near = (actual: number, expected: number) => expect(Math.abs(actual - expected)).toBeLessThanOrEqual(1);
  const close = async () => { await page.keyboard.press('Escape'); await expect(list).toHaveCount(0); await expect(trigger).toBeFocused(); };

  await open();
  let a = await anchor(), m = await box();
  near(m.y, a.y + a.height + 4);
  near(m.x, a.x);
  await close();

  await pin('position: fixed; right: 2px; bottom: 2px;');
  await open();
  a = await anchor(); m = await box();
  near(m.y + m.height, a.y - 4);
  expect(m.x + m.width).toBeLessThanOrEqual(viewport().width - 12 + 0.5);
  expect(m.x).toBeGreaterThanOrEqual(12 - 0.5);

  // While it stays open, a narrower viewport moves the anchor and the list
  // follows it — no event of the page repositions it, Floating UI does.
  await page.setViewportSize({ width: 700, height: 800 });
  await expect.poll(async () => (await box()).x + (await box()).width).toBeLessThanOrEqual(700 - 12 + 0.5);
  a = await anchor(); m = await box();
  near(m.y + m.height, a.y - 4);
  await close();

  await page.setViewportSize({ width: 700, height: 150 });
  await pin('position: fixed; left: 64px; top: 8px;');
  await open();
  m = await box();
  expect(m.y).toBeGreaterThanOrEqual(12 - 0.5);
  expect(m.y + m.height).toBeLessThanOrEqual(150 - 12 + 0.5);
  expect(await list.evaluate(el => { const rows = el.firstElementChild!; return rows.scrollHeight > rows.clientHeight; })).toBe(true);
  await close();
  expect(errors).toEqual([]);
});

function nestedMenu(page: Page) {
  const trigger = page.getByRole('button', { name: 'Nested actions', exact: true });
  const row = (name: string) => page.getByRole('menuitem', { name, exact: true });
  const parent = page.getByRole('menu').filter({ has: row('Tango') });
  const submenu = page.getByRole('menu').filter({ hasNot: row('Tango') });
  const rect = (locator: Locator) => locator.evaluate(el => { const r = el.getBoundingClientRect(); return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height }; });
  const pin = (style: string) => trigger.evaluate((el, css) => { el.parentElement!.setAttribute('style', css); }, style);
  const open = async () => { await trigger.click(); await expect(row('A deliberately long dynamic label that must truncate at the design width of the shared menu card')).toBeFocused(); };
  const inside = async (locator: Locator) => {
    const r = await rect(locator);
    const { width, height } = page.viewportSize()!;
    return r.left >= 12 - 0.5 && r.top >= 12 - 0.5 && r.right <= width - 12 + 0.5 && r.bottom <= height - 12 + 0.5;
  };
  const scrolls = (locator: Locator) => locator.evaluate(el => { const rows = el.firstElementChild!; return rows.scrollHeight > rows.clientHeight; });
  const besideRow = async (name: string) => {
    const s = await rect(submenu), r = await rect(row(name));
    const bottomAligned = Math.abs(s.bottom - (r.bottom + 4)) <= 1;
    if (bottomAligned && Math.abs(s.left - (r.right + 10)) <= 1) return 'right';
    if (bottomAligned && Math.abs(s.right - (r.left - 10)) <= 1) return 'left';
    return null;
  };
  return { trigger, row, parent, submenu, rect, pin, open, inside, scrolls, besideRow };
}

/**
 * A frame-level probe of one floating surface while its anchor is taken away.
 * It samples in requestAnimationFrame: after the frame's scroll events, and so
 * after Floating UI's placement for them, and before the frame is painted. At
 * each sample it records whether the anchor lies wholly outside its clipping
 * region (the geometry Floating UI's `referenceHidden` reports), whether the
 * surface is live — rendered and visible, so it can be seen, hit and focused —
 * and where the keyboard is. Between samples it records every focus move: the
 * element that took the keyboard, or `released` when it fell to the document.
 * `stop` ends the probe and returns both records.
 */
async function anchorProbe(page: Page, { surface, anchor, clip }: {
  surface: string
  anchor: string
  clip: string
}) {
  await page.evaluate(({ surface, anchor, clip }) => {
    type Frame = { anchorHidden: boolean; surfaceLive: boolean; keyboard: string };
    const record = { frames: [] as Frame[], moves: [] as string[], watching: true };
    (window as unknown as { rustxAnchorProbe: typeof record }).rustxAnchorProbe = record;
    const anchorElement = () => Array.from(document.querySelectorAll('button')).find(button => button.textContent === anchor) ?? null;
    const describe = (node: Element | null): string => {
      if (node === null || node === document.body) return 'body';
      if (node === anchorElement()) return 'anchor';
      if (document.querySelector(surface)?.contains(node) === true) return 'surface';
      if (node.getAttribute('role') === 'menu') return 'menu';
      return node.getAttribute('aria-label') ?? node.textContent ?? node.tagName;
    };
    document.addEventListener('focusin', event => { if (record.watching) record.moves.push(describe(event.target as Element)); });
    document.addEventListener('focusout', event => { if (record.watching && event.relatedTarget === null) record.moves.push('released'); });
    const frame = () => {
      if (!record.watching) return;
      const target = anchorElement(), region = document.querySelector(clip);
      const a = target?.getBoundingClientRect(), c = region?.getBoundingClientRect();
      const anchorHidden = a === undefined || c === undefined || a.bottom <= c.top || a.top >= c.bottom;
      const card = document.querySelector(surface);
      record.frames.push({ anchorHidden, surfaceLive: card !== null && card.checkVisibility({ visibilityProperty: true }), keyboard: describe(document.activeElement) });
      requestAnimationFrame(frame);
    };
    return new Promise<void>(resolve => requestAnimationFrame(() => { frame(); resolve(); }));
  }, { surface, anchor, clip });
  return {
    stop: () => page.evaluate(async () => {
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
      const record = (window as unknown as { rustxAnchorProbe: { frames: { anchorHidden: boolean; surfaceLive: boolean; keyboard: string }[]; moves: string[]; watching: boolean } }).rustxAnchorProbe;
      record.watching = false;
      return { frames: record.frames, moves: record.moves };
    }),
  };
}

test('portaled Menu keeps its 218–360px design width inside the viewport', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const menu = nestedMenu(page);
  const long = menu.row('A deliberately long dynamic label that must truncate at the design width of the shared menu card');
  await menu.pin('position: fixed; left: 8px; top: 8px;');
  await menu.open();
  const wide = await menu.rect(menu.parent);
  expect(wide.width).toBeLessThanOrEqual(360 + 0.5);
  expect(wide.width).toBeGreaterThanOrEqual(218 - 0.5);
  expect(await menu.inside(menu.parent)).toBe(true);
  const label = await long.evaluate(el => {
    const text = Array.from(el.querySelectorAll('span')).find(span => span.textContent?.startsWith('A deliberately'))!;
    const style = getComputedStyle(text);
    return { truncated: text.scrollWidth > text.clientWidth, whiteSpace: style.whiteSpace, textOverflow: style.textOverflow, lines: Math.round(text.getBoundingClientRect().height / parseFloat(style.lineHeight)) };
  });
  expect(label).toEqual({ truncated: true, whiteSpace: 'nowrap', textOverflow: 'ellipsis', lines: 1 });
  await page.keyboard.press('Escape'); await expect(menu.parent).toHaveCount(0);

  await page.setViewportSize({ width: 200, height: 800 });
  await menu.open();
  const narrow = await menu.rect(menu.parent);
  expect(narrow.width).toBeLessThanOrEqual(200 - 24 + 0.5);
  expect(await menu.inside(menu.parent)).toBe(true);
  await page.keyboard.press('Escape'); await expect(menu.parent).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('Menu submenu flips, bounds its height, scrolls and follows its row', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const menu = nestedMenu(page);
  const close = async () => { await page.keyboard.press('Escape'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(menu.trigger).toBeFocused(); };
  const show = async (name: string, steps: number) => {
    for (let step = 0; step < steps; step += 1) await page.keyboard.press('ArrowDown');
    await expect(menu.row(name)).toBeFocused();
    await expect(menu.row(name)).toHaveAttribute('aria-expanded', 'true');
  };

  await menu.pin('position: fixed; left: 300px; top: 8px;');
  await menu.open(); await show('Sort by', 2);
  expect(await menu.besideRow('Sort by')).toBe('right');
  expect(await menu.inside(menu.submenu)).toBe(true);

  await menu.pin('position: fixed; right: 8px; top: 8px;');
  await expect.poll(() => menu.besideRow('Sort by')).toBe('left');
  expect(await menu.inside(menu.submenu)).toBe(true);
  expect(await menu.inside(menu.parent)).toBe(true);

  await page.setViewportSize({ width: 900, height: 800 });
  await expect.poll(async () => (await menu.rect(menu.parent)).right).toBeLessThanOrEqual(900 - 12 + 0.5);
  await expect.poll(() => menu.besideRow('Sort by')).toBe('left');
  expect(await menu.inside(menu.submenu)).toBe(true);

  await menu.pin('position: fixed; left: 200px; top: 120px;');
  await expect.poll(() => menu.besideRow('Sort by')).toBe('right');
  await close();

  await page.setViewportSize({ width: 900, height: 300 });
  await menu.pin('position: fixed; left: 200px; top: 8px;');
  await menu.open();
  expect(await menu.inside(menu.parent)).toBe(true);
  expect(await menu.scrolls(menu.parent)).toBe(true);
  await show('More options', 1);
  expect(await menu.inside(menu.submenu)).toBe(true);
  expect(await menu.scrolls(menu.submenu)).toBe(true);
  expect(await menu.inside(menu.parent)).toBe(true);
  expect(await menu.scrolls(menu.parent)).toBe(true);
  await page.keyboard.press('ArrowRight'); await expect(menu.row('Option 1')).toBeFocused();
  await page.keyboard.press('End'); await expect(menu.row('Option 40')).toBeFocused();
  expect(await menu.inside(menu.row('Option 40'))).toBe(true);
  await page.keyboard.press('Escape'); await expect(menu.submenu).toHaveCount(0); await expect(menu.row('More options')).toBeFocused();
  await close();

  await menu.open(); await show('Sort by', 2);
  expect(await menu.besideRow('Sort by')).toBe('right');
  const before = (await menu.rect(menu.submenu)).top;
  await menu.parent.evaluate(el => { el.firstElementChild!.scrollTop = 24; });
  await expect.poll(async () => (await menu.rect(menu.submenu)).top).toBeLessThan(before - 20);
  expect(await menu.besideRow('Sort by')).toBe('right');
  await close();
  expect(errors).toEqual([]);
});

test('Menu surfaces close when their anchor leaves layout', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const trigger = page.getByRole('button', { name: 'Actions', exact: true });
  const hideAnchor = (hidden: boolean) => page.getByRole('button', { name: 'Actions', exact: true, includeHidden: true }).evaluate((el, value) => { el.parentElement!.style.display = value ? 'none' : ''; }, hidden);
  const keyboard = () => page.evaluate(() => { const active = document.activeElement!; return active === document.body ? 'body' : active.getAttribute('role') ?? active.textContent; });

  await trigger.click(); await expect(page.getByRole('menuitem', { name: 'Alpha' })).toBeFocused();
  await hideAnchor(true);
  await expect(page.getByRole('menu')).toHaveCount(0);
  expect(await keyboard()).toBe('body');
  await hideAnchor(false);
  await expect(page.getByRole('menu')).toHaveCount(0);
  await trigger.click(); await expect(page.getByRole('menuitem', { name: 'Alpha' })).toBeFocused();
  await page.keyboard.press('Escape'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(trigger).toBeFocused();
  expect(errors).toEqual([]);
});

test('a Menu whose trigger scrolls out of view closes without undoing the scroll', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const pane = page.getByRole('region', { name: 'Scrolled pane' });
  const trigger = pane.getByRole('button', { name: 'Scrolled actions', exact: true });
  const owner = page.getByRole('button', { name: 'Scrolled pane header' });
  await trigger.scrollIntoViewIfNeeded();
  await expect(trigger).toBeInViewport();
  const observe = () => pane.evaluate(el => {
    const trigger = Array.from(el.querySelectorAll('button')).find(button => button.textContent === 'Scrolled actions')!;
    const row = el.querySelector('[aria-label="Scrolled row"]')!;
    const active = document.activeElement!;
    return {
      scrollTop: el.scrollTop,
      paneTop: el.getBoundingClientRect().top,
      clipped: trigger.getBoundingClientRect().bottom <= el.getBoundingClientRect().top,
      keyboard: active.textContent === 'Scrolled pane header' ? 'owner' : active === row ? 'row' : active === trigger ? 'trigger' : active === document.body ? 'body' : active.getAttribute('role') ?? active.tagName,
    };
  });

  await trigger.focus(); await page.keyboard.press('Enter');
  await expect(page.getByRole('menuitem', { name: 'Alpha' })).toBeFocused();
  const opened = await observe();
  expect(opened).toMatchObject({ scrollTop: 0, clipped: false });

  const probe = await anchorProbe(page, { surface: '[role="menu"]', anchor: 'Scrolled actions', clip: '[aria-label="Scrolled pane"]' });
  const scrolledTo = await pane.evaluate(el => { el.scrollTop = 300; return el.scrollTop; });
  expect(scrolledTo).toBe(300);
  await expect(page.getByRole('menu')).toHaveCount(0);
  const { frames, moves } = await probe.stop();
  expect(frames[0]).toEqual({ anchorHidden: false, surfaceLive: true, keyboard: 'surface' });
  const hidden = frames.filter(frame => frame.anchorHidden);
  expect(hidden.length).toBeGreaterThan(0);
  expect(frames.slice(frames.indexOf(hidden[0]!))).toEqual(hidden);
  expect(new Set(hidden.map(frame => JSON.stringify(frame)))).toEqual(new Set([JSON.stringify({ anchorHidden: true, surfaceLive: false, keyboard: 'Scrolled pane header' })]));
  expect(moves).toEqual(['Scrolled pane header']);
  await expect(page.getByLabel('Scrolled closes')).toHaveText('1');
  expect(await observe()).toEqual({ scrollTop: 300, paneTop: opened.paneTop, clipped: true, keyboard: 'owner' });
  await expect(owner).toBeFocused(); await expect(owner).toBeInViewport();
  await page.keyboard.press('Tab');
  await expect(pane.getByRole('group', { name: 'Scrolled row' })).toBeFocused();

  await pane.evaluate(el => { el.scrollTop = 0; });
  await expect(page.getByRole('menu')).toHaveCount(0);
  await trigger.focus(); await page.keyboard.press('Enter');
  await expect(page.getByRole('menuitem', { name: 'Alpha' })).toBeFocused();
  await page.keyboard.press('Escape'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(trigger).toBeFocused();
  await expect(page.getByLabel('Scrolled closes')).toHaveText('2');
  expect(errors).toEqual([]);
});

test('a submenu whose row scrolls out of the list closes without undoing the scroll', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 900, height: 220 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const menu = nestedMenu(page);
  await menu.pin('position: fixed; left: 200px; top: 8px;');
  const scrollRowsAway = () => menu.parent.evaluate(el => { const rows = el.firstElementChild!; rows.scrollTop = rows.scrollHeight; return rows.scrollTop; });
  const observe = () => menu.parent.evaluate(el => {
    const rows = el.firstElementChild!;
    const row = Array.from(el.querySelectorAll('[role="menuitem"]')).find(item => item.textContent === 'Sort by')!;
    const active = document.activeElement!;
    return {
      scrollTop: rows.scrollTop,
      clipped: row.getBoundingClientRect().bottom <= rows.getBoundingClientRect().top,
      keyboard: active === el ? 'list' : active === row ? 'row' : active === document.body ? 'body' : active.textContent,
    };
  });
  await menu.open();

  await page.keyboard.press('ArrowDown'); await page.keyboard.press('ArrowDown');
  await expect(menu.row('Sort by')).toBeFocused();
  await page.keyboard.press('ArrowRight'); await expect(menu.row('Name')).toBeFocused();
  const probe = await anchorProbe(page, { surface: '[role="menu"]:not([tabindex])', anchor: 'Sort by', clip: '[role="menu"][tabindex="-1"] > [role="presentation"]:first-child' });
  const away = await scrollRowsAway();
  expect(away).toBeGreaterThan(0);
  await expect(menu.submenu).toHaveCount(0);
  const { frames, moves } = await probe.stop();
  expect(frames[0]).toEqual({ anchorHidden: false, surfaceLive: true, keyboard: 'surface' });
  const hidden = frames.filter(frame => frame.anchorHidden);
  expect(hidden.length).toBeGreaterThan(0);
  expect(frames.slice(frames.indexOf(hidden[0]!))).toEqual(hidden);
  expect(new Set(hidden.map(frame => JSON.stringify(frame)))).toEqual(new Set([JSON.stringify({ anchorHidden: true, surfaceLive: false, keyboard: 'menu' })]));
  expect(moves).toEqual(['menu']);
  await expect(menu.row('Sort by')).toHaveAttribute('aria-expanded', 'false');
  await expect(menu.parent).toBeVisible();
  expect(await observe()).toEqual({ scrollTop: away, clipped: true, keyboard: 'list' });

  await menu.parent.evaluate(el => { el.firstElementChild!.scrollTop = 0; });
  await menu.row('Sort by').focus(); await expect(menu.submenu).toBeVisible();
  expect(await scrollRowsAway()).toBe(away);
  await expect(menu.submenu).toHaveCount(0);
  await expect(menu.row('Sort by')).toHaveAttribute('aria-expanded', 'false');
  await expect(menu.parent).toBeVisible();
  expect(await observe()).toEqual({ scrollTop: away, clipped: true, keyboard: 'list' });

  await page.keyboard.press('Escape'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(menu.trigger).toBeFocused();
  expect(errors).toEqual([]);
});

test('Menu submenu keyboard layers, pointer crossing and focus return', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const menu = nestedMenu(page);
  const selection = page.getByLabel('Nested choice');
  await menu.pin('position: fixed; left: 300px; top: 8px;');

  await menu.open();
  await page.keyboard.press('ArrowDown'); await expect(menu.row('More options')).toHaveAttribute('aria-expanded', 'true');
  await page.keyboard.press('ArrowDown'); await expect(menu.row('Sort by')).toBeFocused();
  await expect(menu.row('More options')).toHaveAttribute('aria-expanded', 'false');
  await page.keyboard.press('ArrowRight'); await expect(menu.row('Name')).toBeFocused();
  await page.keyboard.press('ArrowDown'); await expect(menu.row('Date')).toBeFocused();
  await page.keyboard.press('ArrowDown'); await expect(menu.row('Name')).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(menu.row('Sort by')).toBeFocused(); await expect(menu.submenu).toHaveCount(0);
  await expect(menu.row('Sort by')).toHaveAttribute('aria-expanded', 'false');
  await page.keyboard.press('Enter'); await expect(menu.row('Name')).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu.row('Sort by')).toBeFocused(); await expect(menu.submenu).toHaveCount(0); await expect(menu.parent).toBeVisible();
  await page.keyboard.press('Tab'); await expect(menu.row('Name')).toBeFocused();
  await page.keyboard.press('End'); await expect(menu.row('Date')).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(selection).toHaveText('date'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(menu.trigger).toBeFocused();

  // Escape on a parent row closes the whole menu even while it shows a
  // submenu; Shift+Tab from inside a submenu leaves both layers.
  await menu.open(); await page.keyboard.press('ArrowDown');
  await expect(menu.submenu).toBeVisible();
  await page.keyboard.press('Escape'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(menu.trigger).toBeFocused();
  await menu.open(); await page.keyboard.press('ArrowDown'); await page.keyboard.press('ArrowRight');
  await expect(menu.row('Option 1')).toBeFocused();
  await page.keyboard.press('Shift+Tab'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(menu.trigger).toBeFocused();

  await menu.open();
  await menu.row('Sort by').hover(); await expect(menu.submenu).toBeVisible();
  const from = await menu.rect(menu.row('Sort by')), to = await menu.rect(menu.row('Date'));
  const y = (to.top + to.bottom) / 2;
  await page.mouse.move(from.right - 8, y);
  await page.mouse.move((to.left + to.right) / 2, y, { steps: 12 });
  await expect(menu.submenu).toBeVisible();
  await menu.row('Size').click({ force: true });
  await expect(menu.submenu).toBeVisible(); await expect(selection).toHaveText('date');
  await menu.row('Name').click();
  await expect(selection).toHaveText('name'); await expect(page.getByRole('menu')).toHaveCount(0); await expect(menu.trigger).toBeFocused();

  await menu.open(); await menu.row('More options').hover(); await expect(menu.submenu).toBeVisible();
  const card = await menu.rect(menu.parent);
  await page.mouse.click(card.left - 20, card.bottom - 10);
  await expect(page.getByRole('menu')).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('a keyboard-owned submenu survives passive pointer hover until a pointer press takes it over', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
  const menu = nestedMenu(page);
  const selection = page.getByLabel('Nested choice');
  await menu.pin('position: fixed; left: 300px; top: 8px;');
  await page.evaluate(() => {
    const record = window as unknown as { rustxMoves: string[] };
    record.rustxMoves = [];
    document.addEventListener('focusin', event => { record.rustxMoves.push((event.target as Element).textContent ?? ''); });
    document.addEventListener('focusout', event => { if (event.relatedTarget === null) record.rustxMoves.push('released'); });
  });
  const moves = () => page.evaluate(() => { const record = window as unknown as { rustxMoves: string[] }; return record.rustxMoves.splice(0); });
  const glide = async (name: string) => {
    const r = await menu.rect(menu.row(name));
    await page.mouse.move(r.left + 24, (r.top + r.bottom) / 2, { steps: 12 });
    expect(await menu.row(name).evaluate(el => el.matches(':hover'))).toBe(true);
  };
  const hovered = (name: string) => menu.row(name).evaluate(el => el.matches(':hover'));

  await menu.open();
  await page.keyboard.press('ArrowDown'); await page.keyboard.press('ArrowDown');
  await expect(menu.row('Sort by')).toBeFocused();
  await page.keyboard.press('ArrowRight'); await expect(menu.row('Name')).toBeFocused();
  await moves();

  const card = await menu.rect(menu.parent);
  await page.mouse.move(card.left + 24, card.top - 4);
  await glide('Tango');
  await expect(menu.submenu).toBeVisible(); await expect(menu.row('Name')).toBeFocused();
  await expect(menu.row('Sort by')).toHaveAttribute('aria-expanded', 'true');
  await glide('More options');
  await expect(menu.submenu).toBeVisible(); await expect(menu.row('Name')).toBeFocused();
  await expect(menu.row('Option 1')).toHaveCount(0);
  await expect(menu.row('Sort by')).toHaveAttribute('aria-expanded', 'true');
  await expect(menu.row('More options')).toHaveAttribute('aria-expanded', 'false');
  await page.mouse.move(card.left - 40, card.bottom + 40, { steps: 6 });
  await expect(menu.submenu).toBeVisible(); await expect(menu.row('Name')).toBeFocused();
  expect(await moves()).toEqual([]);

  await page.keyboard.press('ArrowDown'); await expect(menu.row('Date')).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(menu.row('Sort by')).toBeFocused(); await expect(menu.submenu).toHaveCount(0);
  await expect(menu.parent).toBeVisible();
  expect(await moves()).toEqual(['Date', 'Sort by']);

  await glide('More options'); await expect(menu.row('Option 1')).toBeVisible();
  await glide('Tango'); await expect(menu.submenu).toHaveCount(0);

  await menu.row('Sort by').focus(); await page.keyboard.press('ArrowRight');
  await expect(menu.row('Name')).toBeFocused();
  await moves();
  await menu.row('More options').click();
  await expect(menu.row('More options')).toBeFocused();
  await expect(menu.row('Option 1')).toBeVisible();
  await expect(menu.row('Name')).toHaveCount(0);
  await expect(menu.row('More options')).toHaveAttribute('aria-expanded', 'true');
  await expect(menu.row('Sort by')).toHaveAttribute('aria-expanded', 'false');
  expect(await moves()).toEqual(['More options']);
  await glide('Tango'); await expect(menu.submenu).toHaveCount(0);
  await expect(menu.row('More options')).toBeFocused();
  await page.keyboard.press('ArrowDown'); await expect(menu.row('Sort by')).toBeFocused();
  await expect(menu.row('Name')).toBeVisible();

  await page.keyboard.press('ArrowRight'); await expect(menu.row('Name')).toBeFocused();
  expect(await hovered('Tango')).toBe(true);
  await menu.row('Tango').click();
  await expect(selection).toHaveText('tango'); await expect(page.getByRole('menu')).toHaveCount(0);
  await expect(menu.trigger).toBeFocused();
  expect(errors).toEqual([]);
});

for (const locale of ['en', 'zh'] as const) for (const dark of [false, true]) {
  test(`compact hover stays bounded and preserves copy feedback (${locale}, dark=${dark})`, async ({ page }) => {
    await page.addInitScript(value => localStorage.setItem('rustx-locale-v1', value), locale);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(`${fixtureOrigin}/test/fixtures/foundation.html`);
    await page.evaluate(dark => { if (dark) document.body.setAttribute('data-ds-dark-theme', ''); }, dark);
    const fixture = page.locator('[data-copy-hover-fixture]');
    await fixture.evaluate(el => { el.setAttribute('style', 'position: fixed; width: 120px; right: 2px; bottom: 2px'); });
    const trigger = fixture.getByRole('button');
    await trigger.hover();
    const card = page.locator('[data-hover-card="default"]');
    await expect(card).toBeVisible();
    const bounded = async () => {
      const rect = (await card.boundingBox())!, viewport = page.viewportSize()!;
      expect(rect.width).toBeLessThanOrEqual(244);
      expect(rect.x).toBeGreaterThanOrEqual(7);
      expect(rect.y).toBeGreaterThanOrEqual(7);
      expect(rect.x + rect.width).toBeLessThanOrEqual(viewport.width - 7);
      expect(rect.y + rect.height).toBeLessThanOrEqual(viewport.height - 7);
      return rect;
    };
    await bounded();
    const path = card.locator('p');
    const text = (await path.textContent())!;
    expect(text.length).toBeGreaterThan(200);
    await card.hover();
    await page.waitForTimeout(250);
    await expect(card).toBeVisible();
    await page.evaluate(() => { Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (text: string) => { (window as unknown as { copiedDetails: string }).copiedDetails = text; } } }); });
    await path.evaluate(el => { const selection = window.getSelection()!; const range = document.createRange(); range.selectNodeContents(el); selection.removeAllRanges(); selection.addRange(range); });
    await card.dispatchEvent('click');
    expect(await page.evaluate(() => (window as unknown as { copiedDetails?: string }).copiedDetails)).toBeUndefined();
    await page.evaluate(() => window.getSelection()!.removeAllRanges());
    const beforeCopy = await bounded();
    await card.click();
    await expect(card).toHaveText(locale === 'zh' ? '已复制' : 'Copied');
    expect(await page.evaluate(() => (window as unknown as { copiedDetails: string }).copiedDetails)).toBe(text);
    expect((await card.boundingBox())!.height).toBeCloseTo(beforeCopy.height, 0);
    await expect(path).toHaveText(text);
    await card.hover({ position: { x: 24, y: 48 } });
    await page.setViewportSize({ width: 1100, height: 780 });
    await expect.poll(async () => { const rect = (await card.boundingBox())!; return rect.x + rect.width; }).toBeLessThanOrEqual(1093);
    await bounded();
    await trigger.click();
    await expect(card).toHaveCount(0);

    await page.setViewportSize({ width: 420, height: 300 });
    await trigger.hover();
    await expect(card).toBeVisible();
    await bounded();
    await trigger.click();
    await expect(card).toHaveCount(0);
    await page.getByRole('button', { name: 'Details', exact: true }).hover();
    await expect(page.getByText('Hover details')).toBeVisible();
    await bounded();
  });
}
