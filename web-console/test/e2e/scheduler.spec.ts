import { test, expect, type Locator } from '@playwright/test';
import { captureEvidence, expectStableScreenshot } from './screenshot';
declare global { interface Window { schedulerRecovery: { hold(held: boolean): void; reconnect(): Promise<void>; complete(): void; commands(): { command_id: string; mutation: unknown }[] } } }
const origin = 'http://127.0.0.1:' + (process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174);
for (const locale of ['en', 'zh'] as const) for (const width of [1440, 390]) for (const theme of ['light', 'dark'] as const) {
  test(`native task creation dialog ${locale} ${theme} at ${width}`, async ({ page }) => {
    const zh = locale === 'zh';
    await page.setViewportSize({ width, height: 1000 }); await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: theme });
    await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
    await page.goto(origin + '/test/fixtures/scheduler.html?empty&locale=' + locale + '&theme=' + theme);
    await page.getByRole('navigation', { name: zh ? '主导航' : 'Primary navigation', exact: true }).getByRole('button', { name: zh ? '计划任务' : 'Scheduled Tasks', exact: true }).click();
    await page.getByRole('button', { name: zh ? '新建' : 'New', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: zh ? '设置自动化任务' : 'Set up an automation task' });
    await expect(dialog).toBeVisible();
    const instruction = dialog.getByRole('textbox', { name: zh ? '任务内容' : 'Task instruction', exact: true });
    const repeat = dialog.getByRole('button', { name: zh ? '重复' : 'Repeat', exact: true });
    const workspace = dialog.getByRole('button', { name: zh ? '工作区' : 'Workspace', exact: true });
    const create = dialog.getByRole('button', { name: zh ? '创建' : 'Create', exact: true });
    const geometry = await Promise.all([instruction, repeat.locator('xpath=ancestor::section[1]'), workspace.locator('xpath=../..'), create].map(locator => locator.boundingBox()));
    const [instructionBox, timingBox, workspaceRowBox, createBox] = geometry;
    const dialogBox = await dialog.boundingBox();
    expect(instructionBox).not.toBeNull(); expect(timingBox).not.toBeNull(); expect(workspaceRowBox).not.toBeNull(); expect(createBox).not.toBeNull();
    expect(Math.abs(instructionBox!.x - (dialogBox!.x + 24))).toBeLessThanOrEqual(1);
    expect(Math.abs(dialogBox!.x + dialogBox!.width - instructionBox!.x - instructionBox!.width - 24)).toBeLessThanOrEqual(1);
    expect(Math.abs(timingBox!.x - instructionBox!.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(timingBox!.x + timingBox!.width - instructionBox!.x - instructionBox!.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(workspaceRowBox!.x - instructionBox!.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(workspaceRowBox!.x + workspaceRowBox!.width - instructionBox!.x - instructionBox!.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(createBox!.x + createBox!.width - instructionBox!.x - instructionBox!.width)).toBeLessThanOrEqual(1);
    await expect(dialog.getByRole('button', { name: zh ? '工作区' : 'Workspace', exact: true })).toHaveText('Workspace A');
    const workspaceHeight = await dialog.getByRole('button', { name: zh ? '工作区' : 'Workspace', exact: true }).evaluate(button => button.getBoundingClientRect().height);
    expect(workspaceHeight).toBeLessThanOrEqual(32);
    await dialog.getByRole('textbox', { name: zh ? '任务内容' : 'Task instruction', exact: true }).fill(zh ? '检查仓库最新变更，汇总需要关注的事项。' : 'Review the latest repository changes and summarize anything that needs attention.');
    await expect(dialog.getByRole('button', { name: zh ? '创建' : 'Create', exact: true })).toBeEnabled();
    await captureEvidence(page, `scheduler-${locale}-${width}-${theme}-create`);
    expect(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth)).toBe(false);
    const rect = await dialog.boundingBox(); expect(rect!.width).toBeLessThanOrEqual(width - 24);
    expect(await page.evaluate(() => (window as unknown as { schedulerFixture: { requests(): { method: string }[] } }).schedulerFixture.requests().some(row => row.method === 'thread/start'))).toBe(false);
    await dialog.getByRole('button', { name: zh ? '取消' : 'Cancel', exact: true }).click();
    await page.getByRole('button', { name: zh ? '新建自动化任务' : 'New automation task', exact: true }).click();
    await expect(dialog).toBeVisible();
    await dialog.getByRole('button', { name: zh ? '创建' : 'Create', exact: true }).click();
    await expect(dialog).toBeHidden();
    const requests = await page.evaluate(() => (window as unknown as { schedulerFixture: { requests(): { method: string; params: unknown }[] } }).schedulerFixture.requests());
    expect(requests.filter(row => row.method === 'thread/start').map(row => row.params)).toEqual([{ settings: { cwd: '/workspace' } }]);
    expect(requests.filter(row => row.method === 'schedule/command')).toHaveLength(1);
    expect(requests.some(row => ['thread/resume', 'turn/start'].includes(row.method))).toBe(false);
    await expect(page.locator('[data-shell-route="schedules"]')).toBeVisible();
  });
}
for (const locale of ['en', 'zh'] as const) for (const width of [1440, 390]) for (const theme of ['light', 'dark'] as const) {
  test(`Automation tasks ${locale} ${theme} at ${width}: list, rule, native Workflow records`, async ({ page }) => {
    const zh = locale === 'zh';
    await page.setViewportSize({ width, height: 1000 }); await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: theme });
    await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
    const prefix = `scheduler-${locale}-${width}${theme === 'dark' ? '-dark' : ''}`;
    await page.goto(origin + '/test/fixtures/scheduler.html?locale=' + locale + '&theme=' + theme);
    await page.getByRole('navigation', { name: zh ? '主导航' : 'Primary navigation', exact: true }).getByRole('button', { name: zh ? '计划任务' : 'Scheduled Tasks', exact: true }).click();
    const title = zh ? '检查仓库最新变更' : 'Review repository changes';
    await expect(page.getByRole('button', { name: new RegExp(title) })).toBeVisible();
    // A pointer resting on the just-clicked rail button opens its tooltip once
    // the hover delay elapses, which is load-dependent: park it before capture.
    await page.mouse.move(0, 0);
    await expectStableScreenshot(page, prefix + '-list.png');
    await page.getByRole('button', { name: new RegExp(title) }).click();
    await expect(page.getByRole('textbox', { name: zh ? '自动化任务名称' : 'Automation task name' })).toHaveValue(title);
    await expectStableScreenshot(page, prefix + '-rules.png');
    const name = page.getByRole('textbox', { name: zh ? '自动化任务名称' : 'Automation task name' });
    await name.fill(zh ? '每日仓库摘要' : 'Daily repository summary');
    await page.getByRole('button', { name: zh ? '保存修改' : 'Save changes', exact: true }).click();
    await expect(page.getByText(zh ? '有未保存的修改' : 'Unsaved changes', { exact: true })).toHaveCount(0);
    await expect(name).toHaveValue(zh ? '每日仓库摘要' : 'Daily repository summary');
    await expect(page.getByText(zh ? '任务已更新' : 'Task updated', { exact: true })).toBeVisible();
    await page.clock.fastForward(5000);
    await expect(page.getByText(zh ? '任务已更新' : 'Task updated', { exact: true })).toHaveCount(0);
    if (width === 390) await page.getByRole('button', { name: zh ? '关闭详情' : 'Close details' }).click();
    await page.getByRole('button', { name: new RegExp(zh ? '每周代码评审摘要' : 'Weekly code review summary') }).click();
    await page.getByRole('tab', { name: zh ? '任务运行记录' : 'Task runs' }).click();
    await expect(page.getByText(zh ? '正在执行' : 'In progress', { exact: true })).toBeVisible();
    await expectStableScreenshot(page, prefix + '-workflow.png');
    expect(await page.evaluate(() => (window as unknown as { schedulerFixture: { requests(): { method: string }[] } }).schedulerFixture.requests().some(row => row.method === 'thread/resume'))).toBe(false);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth > innerWidth); expect(overflow).toBe(false);
  });
}
test('structured time controls preserve the selected IANA zone and submit the exact native rule', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('navigation', { name: 'Primary navigation', exact: true }).getByRole('button', { name: 'Scheduled Tasks', exact: true }).click();
  await page.getByRole('button', { name: /Review repository changes/ }).click();
  await page.getByRole('button', { name: 'Repeat', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Once', exact: true }).click();
  const date = page.getByRole('button', { name: 'Date', exact: true });
  const calendar = page.getByRole('dialog', { name: 'Date', exact: true });
  await date.click();
  const day = calendar.getByRole('gridcell', { name: '28', exact: true });
  await day.click();
  await expect(date).toHaveText('2026/10/28');
  await day.press('Escape');
  await expect(calendar).toBeHidden();
  await expect(date).toBeFocused();
  const time = page.getByRole('button', { name: 'Time', exact: true });
  const clock = page.getByRole('dialog', { name: 'Time', exact: true });
  await time.click();
  const hour = clock.getByRole('listbox', { name: 'Hour', exact: true }).getByRole('option', { name: '14', exact: true });
  await hour.click();
  await hour.press('Escape');
  await expect(clock).toBeHidden();
  await expect(time).toBeFocused();
  const zone = page.getByRole('combobox', { name: 'Time zone', exact: true });
  await zone.click();
  await zone.fill('America/New_York');
  await page.getByRole('listbox', { name: 'Time zone', exact: true }).getByRole('option', { name: /America\/New_York$/ }).click();
  await page.getByRole('button', { name: 'Save changes', exact: true }).click();
  await expect(page.getByText('Task updated', { exact: true })).toBeVisible();
  const command = await page.evaluate(() => (window as unknown as { schedulerFixture: { requests(): { method: string; params: unknown }[] } }).schedulerFixture.requests().filter(row => row.method === 'schedule/command').at(-1));
  expect(command?.params).toMatchObject({ session_id: 'A', node_id: 'node_00000000-0000-7000-8000-000000000001',
    command: { mutation: { type: 'update', timing: { type: 'at' } } } });
  const at = (command?.params as { command: { mutation: { timing: { at: string } } } }).command.mutation.timing.at;
  expect(at).toContain('2026-10-28T18:');
});
for (const locale of ['en', 'zh']) test(`Session clock opens a native task in the Workbench (${locale})`, async ({ page }) => {
  const zh = locale === 'zh';
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=' + locale);
  await page.getByRole('button', { name: zh ? '打开 Session A' : 'Open Session A', exact: true }).click();
  // The authorized Workspace supplies Plan and the native default model.
  // Await both reads before capturing the picker or its Workbench destination.
  const permission = page.getByRole('button', { name: zh ? '工作区权限' : 'Workspace permissions', exact: true });
  await expect(permission).toHaveText(zh ? '计划' : 'Plan');
  await expect(permission).toBeEnabled();
  const model = page.locator('[data-model-select]');
  await expect(model).toHaveText('fixture/native');
  await expect(model).toBeEnabled();
  await expect(model).toHaveAttribute('aria-busy', 'false');
  await page.getByRole('button', { name: zh ? '2 个自动化任务' : '2 automation tasks', exact: true }).click();
  const picker = page.getByRole('dialog', { name: zh ? '自动化任务' : 'Automation tasks', exact: true });
  await expect(picker).toContainText(zh ? '检查仓库最新变更' : 'Review repository changes');
  await expectStableScreenshot(page, `scheduler-${locale}-header-picker.png`);
  await picker.getByRole('button', { name: zh ? '检查仓库最新变更' : 'Review repository changes', exact: true }).click();
  const detail = page.locator('[data-workbench] [data-task-detail]');
  await expect(detail.getByRole('textbox', { name: zh ? '自动化任务名称' : 'Automation task name' })).toBeEnabled();
  await expectStableScreenshot(page, `scheduler-${locale}-workbench.png`);
  await detail.getByRole('button', { name: zh ? '自动化任务操作' : 'Automation task actions', exact: true }).click();
  await page.getByRole('menuitem', { name: zh ? '暂停任务' : 'Pause task', exact: true }).click();
  const command = await page.evaluate(() => (window as unknown as { schedulerFixture: { requests(): { method: string; params: unknown }[] } }).schedulerFixture.requests().filter(row => row.method === 'schedule/command').at(-1));
  expect(command?.params).toMatchObject({ session_id: 'A', node_id: 'node_00000000-0000-7000-8000-000000000001', command: { mutation: { type: 'set_enabled', enabled: false } } });
});
test('recovering a padded task name without Cancel acknowledges the normalized editor baseline', async ({ page }) => {
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('button', { name: 'Open Session A', exact: true }).click();
  await page.getByRole('button', { name: '2 automation tasks', exact: true }).click();
  await page.getByRole('dialog', { name: 'Automation tasks', exact: true }).getByRole('button', { name: 'Review repository changes', exact: true }).click();
  const pane = page.locator('[data-workbench] [data-task-detail]'), name = pane.getByRole('textbox', { name: 'Automation task name' });
  await expect(name).toBeEnabled(); await name.fill(' Recovered intent ');
  await page.evaluate(() => window.schedulerRecovery.hold(true));
  await pane.getByRole('button', { name: 'Save changes', exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.schedulerRecovery.commands().length)).toBe(1);
  await page.evaluate(() => window.schedulerRecovery.reconnect());
  const retry = pane.getByRole('button', { name: 'Retry previous change', exact: true });
  await expect(retry).toBeEnabled(); await retry.click();
  await expect.poll(() => page.evaluate(() => window.schedulerRecovery.commands().length)).toBe(2);
  const commands = await page.evaluate(() => window.schedulerRecovery.commands()); expect(commands[1]).toEqual(commands[0]);
  await page.evaluate(() => window.schedulerRecovery.complete());
  await expect(name).toHaveValue('Recovered intent'); await expect(name).toBeEnabled();
  await expect(pane.getByText('Unsaved changes', { exact: true })).toHaveCount(0);
  await expect(retry).toHaveCount(0);
});
for (const locale of ['en', 'zh']) test(`uncertain Workbench commands remain recoverable after Cancel and reconnect (${locale})`, async ({ page }) => {
  const zh = locale === 'zh';
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=' + locale);
  await page.getByRole('button', { name: zh ? '打开 Session A' : 'Open Session A', exact: true }).click();
  await page.getByRole('button', { name: zh ? '2 个自动化任务' : '2 automation tasks', exact: true }).click();
  await page.getByRole('dialog', { name: zh ? '自动化任务' : 'Automation tasks', exact: true }).getByRole('button', { name: zh ? '检查仓库最新变更' : 'Review repository changes', exact: true }).click();
  const pane = page.locator('[data-workbench] [data-task-detail]'), name = pane.getByRole('textbox', { name: zh ? '自动化任务名称' : 'Automation task name' });
  await expect(name).toBeEnabled(); await name.fill('Original uncertain intent');
  await page.evaluate(() => window.schedulerRecovery.hold(true));
  await pane.getByRole('button', { name: zh ? '保存修改' : 'Save changes', exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.schedulerRecovery.commands().length)).toBe(1);
  await page.evaluate(() => window.schedulerRecovery.reconnect());
  await pane.getByRole('button', { name: zh ? '取消' : 'Cancel', exact: true }).click();
  await page.evaluate(() => window.schedulerRecovery.reconnect());
  const retry = pane.getByRole('button', { name: zh ? '重试上次修改' : 'Retry previous change', exact: true });
  await expect(retry).toBeEnabled(); expect(await page.evaluate(() => window.schedulerRecovery.commands().length)).toBe(1);
  await retry.click();
  await expect.poll(() => page.evaluate(() => window.schedulerRecovery.commands().length)).toBe(2);
  const retained = await page.evaluate(() => window.schedulerRecovery.commands()); expect(retained[1]).toEqual(retained[0]);
  await page.evaluate(() => window.schedulerRecovery.complete());
  await expect(name).toHaveValue('Original uncertain intent'); await expect(name).toBeEnabled();
  await page.evaluate(() => window.schedulerRecovery.hold(false));
  await name.fill('Different intent after recovery');
  await pane.getByRole('button', { name: zh ? '保存修改' : 'Save changes', exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.schedulerRecovery.commands().length)).toBe(3);
  await expect(pane.getByText(zh ? '有未保存的修改' : 'Unsaved changes', { exact: true })).toHaveCount(0);
  const commands = await page.evaluate(() => window.schedulerRecovery.commands()); expect(commands[2].command_id).not.toBe(commands[0].command_id);
});

// ── Drawer contract (PR #644 regression coverage) ───────────────────────────
// The Scheduler detail drawer is modal and full-width at narrow widths and a
// non-modal inset panel on larger screens. Each behavior below regressed in
// the original refactor and is pinned to its contract here.

for (const width of [1440, 390]) test(`detail drawer returns focus to its opening row at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('navigation', { name: 'Primary navigation', exact: true }).getByRole('button', { name: 'Scheduled Tasks', exact: true }).click();
  const row = page.getByRole('button', { name: /Review repository changes/ });
  await row.click();
  await expect(page.locator('[data-slot="drawer-popup"]')).toBeVisible();
  // Both close paths — the explicit Close button and Escape — must return
  // focus to the row that opened the drawer, not lose it to document.body.
  await page.getByRole('button', { name: 'Close details', exact: true }).click();
  await expect(page.locator('[data-slot="drawer-popup"]')).toHaveCount(0);
  await expect(row).toBeFocused();
  await row.click();
  await expect(page.locator('[data-slot="drawer-popup"]')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.locator('[data-slot="drawer-popup"]')).toHaveCount(0);
  await expect(row).toBeFocused();
});

test('delete confirmation dialog renders above the drawer and stays operable on a narrow viewport', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('navigation', { name: 'Primary navigation', exact: true }).getByRole('button', { name: 'Scheduled Tasks', exact: true }).click();
  await page.getByRole('button', { name: /Review repository changes/ }).click();
  const drawer = page.locator('[data-slot="drawer-popup"]');
  await expect(drawer).toBeVisible();
  await drawer.getByRole('button', { name: 'Automation task actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Delete task', exact: true }).click();
  const confirm = page.getByRole('dialog', { name: 'Delete this task?', exact: true });
  await expect(confirm).toBeVisible();
  // Playwright's actionability check rejects a click whose target is covered:
  // a confirmation stuck below the drawer backdrop fails here rather than
  // clicking the underlying drawer.
  await confirm.getByRole('button', { name: 'Cancel', exact: true }).last().click();
  await expect(confirm).toHaveCount(0);
  await expect(drawer).toBeVisible();
  await drawer.getByRole('button', { name: 'Automation task actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Delete task', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Delete this task?', exact: true })).toBeVisible();
  await page.getByRole('dialog', { name: 'Delete this task?', exact: true }).getByRole('button', { name: 'Delete task', exact: true }).click();
  await expect(page.locator('[data-toast]').getByText(/Task deleted/)).toBeVisible();
});

// Layer contract: the non-modal inset drawer layers below the shared modal
// layer, so every dialog opened while details stay open paints above the
// panel and remains operable — even at widths where the panel overlaps the
// centered dialog. Where the panel covers the header's New action visually,
// keyboard activation remains the path: the non-modal drawer never traps
// focus.
for (const width of [761, 1440, 1920]) test(`creation dialog opened over the desktop detail drawer renders above it and stays operable at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('navigation', { name: 'Primary navigation', exact: true }).getByRole('button', { name: 'Scheduled Tasks', exact: true }).click();
  await page.getByRole('button', { name: /Review repository changes/ }).click();
  const drawer = page.locator('[data-slot="drawer-popup"]');
  await expect(drawer).toBeVisible();
  const newButton = page.getByRole('button', { name: 'New', exact: true });
  await newButton.focus();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Set up an automation task' });
  await expect(dialog).toBeVisible();
  // At each width the footer buttons are the hit target at their own center:
  // a dialog painted below the drawer's layer fails here instead of silently
  // clicking the panel.
  const hitSelf = (locator: Locator) => locator.evaluate(button => {
    const rect = button.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
    return hit === button || button.contains(hit);
  });
  const cancel = dialog.getByRole('button', { name: 'Cancel', exact: true });
  const create = dialog.getByRole('button', { name: 'Create', exact: true });
  const instruction = dialog.getByRole('textbox', { name: 'Task instruction', exact: true });
  // A disabled Create has pointer-events: none, so hit-test it only once enabled.
  await instruction.fill('Summarize the weekly inbox triage.');
  await expect(create).toBeEnabled();
  expect(await hitSelf(cancel)).toBe(true);
  expect(await hitSelf(create)).toBe(true);
  await cancel.click();
  await expect(dialog).toBeHidden();
  await expect(drawer).toBeVisible();
  // The opposite footer path stays operable too: reopen, fill, submit.
  await newButton.focus();
  await page.keyboard.press('Enter');
  await expect(dialog).toBeVisible();
  await instruction.fill('Summarize the weekly inbox triage.');
  await expect(create).toBeEnabled();
  expect(await hitSelf(create)).toBe(true);
  await create.click();
  await expect(dialog).toBeHidden();
  const requests = await page.evaluate(() => (window as unknown as { schedulerFixture: { requests(): { method: string }[] } }).schedulerFixture.requests());
  expect(requests.some(row => row.method === 'thread/start')).toBe(true);
});

test('the modal narrow detail drawer covers the page chrome: New is unreachable until the drawer closes', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('navigation', { name: 'Primary navigation', exact: true }).getByRole('button', { name: 'Scheduled Tasks', exact: true }).click();
  await page.getByRole('button', { name: /Review repository changes/ }).click();
  const drawer = page.locator('[data-slot="drawer-popup"]');
  await expect(drawer).toBeVisible();
  // The full-width modal sheet owns the entire viewport: the page behind it is
  // inert, so its New action leaves the accessibility tree and creation only
  // starts after the sheet closes.
  await expect(page.getByRole('button', { name: 'New', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: 'Close details', exact: true }).click();
  await expect(drawer).toHaveCount(0);
  await page.getByRole('button', { name: 'New', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Set up an automation task' })).toBeVisible();
});

test('desktop detail drawer is a persistent non-modal panel: page interaction neither dismisses it nor loses input state', async ({ page }) => {
  // Wide enough that the overlay drawer does not cover the list-pane search field.
  await page.setViewportSize({ width: 1920, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('navigation', { name: 'Primary navigation', exact: true }).getByRole('button', { name: 'Scheduled Tasks', exact: true }).click();
  await page.getByRole('button', { name: /Review repository changes/ }).click();
  const drawer = page.locator('[data-slot="drawer-popup"]');
  await expect(drawer).toBeVisible();
  const search = page.getByRole('searchbox', { name: 'Search tasks', exact: true });
  await search.click();
  await expect(search).toBeFocused();
  await page.keyboard.type('Weekly');
  // A non-modal panel must not close on outside interaction; typed state survives.
  await expect(drawer).toBeVisible();
  await expect(search).toBeFocused();
  await expect(search).toHaveValue('Weekly');
});

for (const width of [700, 761]) test(`drawer width contract at ${width}px viewport`, async ({ page }) => {
  await page.setViewportSize({ width, height: 900 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.clock.install({ time: new Date('2026-10-27T08:00:00Z') });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en');
  await page.getByRole('navigation', { name: 'Primary navigation', exact: true }).getByRole('button', { name: 'Scheduled Tasks', exact: true }).click();
  await page.getByRole('button', { name: /Review repository changes/ }).click();
  const drawer = page.locator('[data-slot="drawer-popup"]');
  await expect(drawer).toBeVisible();
  const box = await drawer.boundingBox();
  expect(box).not.toBeNull();
  // At or below the 760px contract the drawer is a full-width modal sheet
  // with a backdrop; above it, an inset side panel without one.
  expect(Math.round(box!.width)).toBe(width <= 760 ? width : 480);
  await expect(page.locator('[data-slot="drawer-backdrop"]')).toHaveCount(width <= 760 ? 1 : 0);
});

test('hook rule identities wrap inside the narrow stacked table without overflow', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto(origin + '/test/fixtures/scheduler.html?locale=en&hooks');
  await page.getByRole('button', { name: 'Hooks', exact: true }).click();
  const scope = page.locator('[data-resource-module="hooks"]');
  await expect(scope.getByText('review', { exact: true })).toBeVisible();
  const table = scope.locator('[data-slot="table-container"]');
  expect(await table.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  // Every rule row must contain its unbreakable tool identity inside the card bounds.
  const ids = await table.locator('tbody tr').evaluateAll(rows => rows.map(row => {
    const boundary = row.getBoundingClientRect().right;
    return Array.from(row.querySelectorAll('td, th')).every(cell => cell.getBoundingClientRect().right <= boundary + 1);
  }));
  expect(ids).not.toEqual([]);
  expect(ids.every(Boolean)).toBe(true);
});
