import { expandModelAuthoring } from './shell-actions';
import { expect, test, type Locator } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { openEmptySession, selectedSettingsPage, settingsSectionMenu } from './shell-actions';

const settingsPageOrder = ['General', 'Models', 'Agent', 'Tools & Permissions', 'Extensions', 'Advanced'];

for (const width of [390, 820, 1280, 1600]) test(`one product keyboard and editor reachability at ${width}px`, async ({ page }) => {
  const fixture = await startDogfood();
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.setViewportSize({ width, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  // Traverse real Tab order. A finite traversal detects focus traps.
  const tabTo = async (target: Locator) => {
    for (let i = 0; i < 180; i++) {
      if (await target.evaluate(el => el === document.activeElement)) return;
      await page.keyboard.press('Tab');
    }
    throw new Error('Keyboard could not reach the requested control');
  };
  const pageTab = (name: string) => page.getByRole('tablist', { name: 'Settings pages' }).getByRole('tab', { name, exact: true });
  /** Select a Settings page from the keyboard alone, through whichever page
   * selector the panel shows: the rail is one roving tab stop moved by
   * ArrowUp/ArrowDown; the narrow section menu opens with Enter on its first
   * row, walks with ArrowDown and settles with Enter, handing focus back to
   * its trigger. */
  const keyboardPage = async (name: string) => {
    const menu = settingsSectionMenu(page);
    if (await menu.isVisible()) {
      await tabTo(menu); await page.keyboard.press('Enter');
      const rows = page.getByRole('menu').getByRole('menuitem');
      await expect(rows.first()).toBeFocused();
      const target = page.getByRole('menu').getByRole('menuitem', { name, exact: true });
      for (let step = 0; step < settingsPageOrder.length && !await target.evaluate(el => el === document.activeElement); step++) await page.keyboard.press('ArrowDown');
      await page.keyboard.press('Enter');
      await expect(page.getByRole('menu')).toHaveCount(0);
      await expect(menu).toHaveAccessibleName(`Settings page: ${name}`); await expect(menu).toBeFocused();
      return;
    }
    const current = await selectedSettingsPage(page);
    await tabTo(pageTab(current));
    const steps = settingsPageOrder.indexOf(name) - settingsPageOrder.indexOf(current);
    for (let step = 0; step < Math.abs(steps); step++) await page.keyboard.press(steps > 0 ? 'ArrowDown' : 'ArrowUp');
    await expect(pageTab(name)).toHaveAttribute('aria-selected', 'true');
  };
  try {
    await routeWorkspaceHost(page, fixture); await page.goto('/'); await expect(page).toHaveTitle(/rustX/);
    await tabTo(page.getByRole('button', { name: 'Settings', exact: true })); await page.keyboard.press('Enter');
    // Global Settings opens at General. At 390 the panel is narrow and the
    // section menu replaces the rail; every other width shows the rail.
    await expect(settingsSectionMenu(page)).toBeVisible({ visible: width === 390 });
    await expect(pageTab('General')).toBeVisible({ visible: width !== 390 });
    expect(await selectedSettingsPage(page)).toBe('General');
    await keyboardPage('Advanced');
    await tabTo(page.getByRole('button', { name: 'Connection', exact: true })); await page.keyboard.press('Enter');
    const mode = page.getByRole('combobox', { name: 'Connection mode' });
    await tabTo(mode);
    await page.keyboard.press('Enter');
    const remote = page.getByRole('option', { name: 'Remote server', exact: true });
    await expect(page.getByRole('option', { name: 'Local', exact: true })).toBeFocused();
    await page.keyboard.press('End');
    await expect(remote).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(mode).toHaveText('Remote server');
    await tabTo(page.getByLabel('WebSocket endpoint')); await page.keyboard.press('ControlOrMeta+A'); await page.keyboard.type(fixture.endpoint);
    await tabTo(page.getByLabel('Access token')); await page.keyboard.type(fixture.token);
    await tabTo(page.getByRole('button', { name: 'Connect', exact: true })); await page.keyboard.press('Enter');
    await expect(page.locator('.connection-status')).toHaveText('Connected');
    await tabTo(page.getByRole('button', { name: 'Home', exact: true })); await page.keyboard.press('Enter');
    const create = page.locator('#home-sidebar button[aria-label="New Conversation"]');
    if (!await create.isVisible()) { await tabTo(page.getByRole('button', { name: 'Home', exact: true })); await page.keyboard.press('Enter'); }
    await tabTo(create); await page.keyboard.press('Enter');
    const workspace = page.getByLabel('Choose Workspace');
    await tabTo(workspace); await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Workspace A', exact: true }).focus(); await page.keyboard.press('Enter');
    await expect(page.getByRole('region', { name: 'New Conversation' })).toBeVisible();
    await openEmptySession(page, fixture, 'Workspace A');
    const message = page.getByLabel('Message', { exact: true }); await expect(message).toBeEnabled();
    const expandSidebar = page.getByRole('button', { name: 'Home', exact: true });
    const wasCollapsed = await expandSidebar.getAttribute('aria-expanded') === 'false';
    if (wasCollapsed) { await tabTo(expandSidebar); await page.keyboard.press('Enter'); }
    await tabTo(page.locator('button[data-session-id]').first()); await page.keyboard.press('Enter');
    if (wasCollapsed) { await expect(expandSidebar).toBeFocused(); await page.keyboard.press('Enter'); }
    const rowActions = page.locator('button[data-session-actions]').first();
    await tabTo(rowActions); await page.keyboard.press('Enter'); await page.keyboard.press('ArrowDown');
    await expect(page.getByRole('menuitem', { name: 'Pin session', exact: true })).toBeFocused();
    await page.keyboard.press('Escape'); await expect(rowActions).toBeFocused();
    if (wasCollapsed) { await tabTo(page.getByRole('button', { name: 'Collapse Sidebar', exact: true })); await page.keyboard.press('Enter'); }
    await tabTo(message); await page.keyboard.type('/mdl');
    await expect(page.getByRole('option', { name: /Model/ })).toBeVisible();
    await page.keyboard.press('Enter');
    const dialog = page.getByRole('listbox', { name: 'Model', exact: true }); await expect(dialog).toBeVisible();
    await page.keyboard.press('Escape'); await expect(dialog).toHaveCount(0); await expect(message).toBeFocused();
    // Harness keeps the rounded card neutral. Keyboard focus is retained on
    // the editor with a visible insertion caret and no rectangular outline.
    expect(await message.evaluate(el => {
      const card = getComputedStyle(el.closest('[data-composer-card]')!);
      const input = getComputedStyle(el);
      return el.matches(':focus-visible') && input.outlineStyle === 'none' && card.boxShadow !== 'none'
        && input.caretColor !== 'transparent' && input.caretColor !== 'rgba(0, 0, 0, 0)'
        && card.getPropertyValue('--dsw-elevation-stroke-color').trim() === card.getPropertyValue('--dsw-alias-border-l2').trim();
    })).toBe(true);
    await page.keyboard.press('ControlOrMeta+A'); await page.keyboard.press('Backspace');
    const chat = page.getByRole('tab', { name: 'Chat', exact: true }); await tabTo(chat);
    await page.keyboard.press('ArrowRight');
    await expect(page.getByRole('tab', { name: 'Trajectory', exact: true })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('region', { name: 'Trajectory', exact: true })).toBeVisible();
    await tabTo(page.getByRole('button', { name: 'Settings', exact: true })); await page.keyboard.press('Enter');
    const settings = page.getByRole('region', { name: 'Settings', exact: true });
    // Primary navigation restores the previously selected internal section.
    expect(await selectedSettingsPage(page)).toBe('Advanced');
    await keyboardPage('Models'); await expandModelAuthoring(page);
    // A resource list is one grid: the row opens its detail with Enter.
    await tabTo(settings.getByRole('button', { name: 'fixture →', exact: true })); await page.keyboard.press('Enter');
    const endpoint = settings.getByLabel('Base URL', { exact: true });
    await tabTo(endpoint); await expect(endpoint).toBeFocused();
    await page.keyboard.press('End'); await page.keyboard.type('/draft-only');
    const actions = settings.getByRole('button', { name: 'Provider actions', exact: true });
    await tabTo(actions);
    // The endpoint edit stays a staged draft; the footer commits it, so the
    // menu trigger stays usable while the page is dirty.
    await expect(actions).toHaveAttribute('aria-disabled', 'false');
    await page.keyboard.press('Enter');
    await expect(page.getByRole('menuitem', { name: 'Choose provider icon', exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(actions).toBeFocused();
    await expect(endpoint).toHaveValue(/\/draft-only$/);
    // The dedicated MCP page and create flow are keyboard reachable.
    await tabTo(page.getByRole('navigation',{name:'Primary navigation'}).getByRole('button',{name:'MCP servers',exact:true}));
    await page.keyboard.press('Enter');
    // The staged provider draft asks before leaving; abandon it here.
    const leave = page.getByRole('button', { name: 'Discard and leave', exact: true });
    if (await leave.isVisible()) await leave.click();
    const mcp=page.getByRole('region',{name:'MCP servers',exact:true});
    const rail = page.getByRole('navigation', { name: 'Primary navigation' });
    const hooksLink = rail.getByRole('button', { name: 'Hooks', exact: true });
    await tabTo(hooksLink); await page.keyboard.press('Enter');
    await expect(hooksLink).toHaveAttribute('aria-current', 'page');
    const hooks = page.getByRole('region', { name: 'Hooks', exact: true });
    await tabTo(hooks.getByRole('button', { name: 'User', exact: true })); await page.keyboard.press('Enter');
    await expect(hooks.getByText('No hooks configured in this scope.')).toBeVisible();
    await tabTo(rail.getByRole('button', { name: 'MCP servers', exact: true })); await page.keyboard.press('Enter');
    await tabTo(mcp.getByRole('tab',{selected:true}));await page.keyboard.press('End');
    await tabTo(mcp.getByRole('button', { name: '＋ New MCP server', exact: true })); await page.keyboard.press('Enter');
    await tabTo(mcp.getByLabel('Name', { exact: true })); await page.keyboard.type('keyboard-draft');
    await tabTo(mcp.getByLabel('Command', { exact: true })); await page.keyboard.type('inert-draft');
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    expect(await page.locator('main').evaluate(el => getComputedStyle(el.parentElement!).transitionDuration)).toBe('0s');
    await page.screenshot({ path: `test-results/acceptance-keyboard-${width}.png`, fullPage: true });
    await page.keyboard.press('Escape');
    await expect(page.locator('vite-error-overlay')).toHaveCount(0); expect(errors).toEqual([]);
  } finally { await page.close(); const report = await fixture.stop(false); expect(report.requestCount).toBe(0); }
});
