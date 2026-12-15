import { test, expect } from '@playwright/test';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { connectRemote, openEmptySession, choose, connectionAction } from './shell-actions';
import { openQuestionnaire } from './source-reading';

// One native compaction workflow per locale, each locale on the other theme
// and width: English light desktop (plus reconnect and reload) and Chinese
// dark narrow. The Context summary card's presentation in both themes and
// widths is compaction-summary.spec.ts; the maintenance, continuation, Stop
// and late-output semantics do not vary by presentation.
for (const [locale, theme] of [['en', 'light'], ['zh', 'dark']] as const) {
  test(`compaction continuation, questionnaire and Harness summary ${locale} ${theme}`, async ({ page }) => {
    const fixture = await startDogfood('web_compaction');
    let passed = false;
    const errors: string[] = [];
    const requestCapacityErrors: { method: string | undefined; error: unknown }[] = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    const draft = 'Draft survives native maintenance ' + 'Keep these additional historical facts. '.repeat(512);
    let holdCompact = false;
    let failInput: 'messages' | 'block' | undefined;
    let releaseCompact: (() => void) | undefined;
    await page.routeWebSocket(/ws:\/\//, socket => {
      const server = socket.connectToServer();
      const methods = new Map<string | number, string>();
      socket.onMessage(message => {
        const request = JSON.parse(String(message));
        methods.set(request.id, request.method);
        const domain = request.params?.domain ?? '';
        if (failInput === 'messages' && (request.method === 'session/tracePage' || request.method === 'conversation/checkpointPage') && domain.endsWith('.detail.request.messages')
          || failInput === 'block' && (request.method === 'session/traceValueRead' || request.method === 'conversation/checkpointValueRead') && /\.detail\.request\.messages\.\d+\.blocks$/.test(domain)) {
          failInput = undefined;
          socket.send(JSON.stringify({ jsonrpc: '2.0', id: request.id, error: { code: -32603, message: 'Fixture input range unavailable' } }));
        } else if (holdCompact && request.method === 'context/compact') {
          holdCompact = false; releaseCompact = () => server.send(message);
        } else server.send(message);
      });
      server.onMessage(message => {
        const response = JSON.parse(String(message));
        if (response.error?.data?.kind === 'request_capacity') {
          requestCapacityErrors.push({ method: methods.get(response.id), error: response.error });
        }
        socket.send(message);
      });
    });
    const copy = <T extends string | RegExp>(en: T, zh: T) => locale === 'zh' ? zh : en;
    try {
      await page.addInitScript(theme => localStorage.setItem('rustx-appearance-v1', theme), theme);
      await page.setViewportSize({ width: theme === 'dark' ? 390 : 1440, height: 1000 });
      await routeWorkspaceHost(page, fixture); await page.goto('/');
      await connectRemote(page, fixture.endpoint, fixture.token);
      await openEmptySession(page, fixture, 'Workspace A');
      if (locale === 'zh') {
        await page.getByRole('button', { name: 'Settings', exact: true }).click();
        await choose(page.getByRole('region', { name: 'Settings', exact: true }), 'Language', '中文');
        await page.getByRole('button', { name: '主页' }).click();
      }
      const input = page.getByRole('textbox', { name: copy('Message', '消息'), exact: true });
      // An idle Context seat renders nothing; no request occupancy is disclosed.
      await expect(page.locator('[data-context-seat]')).toHaveCount(0);
      await input.fill('/compact');
      await expect(page.getByRole('option', { name: copy('Compact compact', '压缩 compact'), exact: true })).toBeVisible();
      await input.press('Enter');
      await expect(page.getByText(copy('No eligible history to compact', '没有可压缩的历史记录'), { exact: true })).toBeVisible();
      await expect(page.locator('[data-compaction-marker]')).toHaveCount(0);
      await expect(page.getByRole('dialog')).toHaveCount(0);
      await input.fill('compaction-evidence-435 ' + 'Preserve these historical facts. '.repeat(512));
      await input.press('Enter');
      await expect(page.getByText('Original context ready.', { exact: true })).toBeVisible();
      await expect(page.getByRole('button', { name: copy('Send', '发送'), exact: true })).toBeVisible();
      const dock = page.locator('[data-composer-dock]');
      const contextMeter = dock.getByRole('button', { name: copy(/% of context used$/, /^上下文已用 /), exact: true });
      await expect(contextMeter).toBeVisible();
      const pressureBefore = Number.parseInt(await contextMeter.innerText(), 10);
      const usageBefore = await dock.locator('button').allTextContents();
      const message = page.getByRole('textbox', { name: locale === 'zh' ? '消息' : 'Message', exact: true });
      holdCompact = true;
      await message.fill('/compact'); await message.press('Enter');
      await expect(page.getByText(copy('Compacting context…', '正在压缩…'), { exact: true })).toBeVisible();
      await expect.poll(() => !!releaseCompact).toBe(true);
      releaseCompact!();
      await fixture.gate('manual-summary');
      await expect(page.getByRole('dialog')).toHaveCount(0);
      await expect(page.getByText(locale === 'zh' ? '正在压缩…' : 'Compacting context…', { exact: true })).toBeVisible();
      await expect(message).toHaveValue('');
      await expect(page.locator('[data-context-seat]')).toContainText('compact');
      await page.screenshot({ path: `/tmp/rustx-compacting-${locale}-${theme}.png` });
      await message.fill(draft);
      await expect(message).toBeEditable();
      if (locale === 'en' && theme === 'light') {
        await connectionAction(page, 'Reconnect');
        await expect(message).toBeEditable();
        await expect(message).toHaveValue(draft);
        await expect(page.getByText('Compacting context…', { exact: true })).toBeVisible();
      }
      await page.getByRole('tab', { name: copy('Trajectory', '轨迹'), exact: true }).click();
      const compactionRows = page.locator('[data-display-type="RecordRow"][data-kind="compaction"]');
      await expect(compactionRows).toHaveCount(1);
      const compactionRow = compactionRows.last();
      await expect(compactionRow).toHaveAttribute('data-between-turns', 'true');
      await compactionRow.click();
      await fixture.release('manual-summary');
      const traceInspector = page.getByRole('complementary', { name: copy('Event details', '事件详情'), exact: true });
      await expect(traceInspector.getByText('The user supplied compaction-evidence-435. Preserve that fact.', { exact: true })).toBeVisible();
      await traceInspector.getByRole('tab', { name: copy('Raw Output', '原始输出'), exact: true }).click();
      await expect(traceInspector.getByRole('tabpanel', { name: copy('Raw Output', '原始输出'), exact: true })).toContainText('The user supplied compaction-evidence-435. Preserve that fact.');
      await traceInspector.getByRole('tab', { name: copy('Summary', '概述'), exact: true }).click();
      await page.screenshot({ path: `/tmp/rustx-compaction-trajectory-${locale}-${theme}.png` });
      await traceInspector.getByRole('button', { name: copy('Close details', '关闭详情'), exact: true }).click();
      await page.getByRole('tab', { name: copy('Chat', '对话'), exact: true }).click();
      await expect(page.locator('[data-compaction-marker]')).toBeVisible();
      await expect(dock.getByRole('button', { name: /(% of context used$|^上下文已用 )/ })).toBeVisible();
      const compactedOccupancy = dock.getByRole('button', { name: /(% of context used$|^上下文已用 )/ });
      expect(Number.parseInt(await compactedOccupancy.innerText(), 10)).toBeLessThan(pressureBefore);
      await compactedOccupancy.click();
      await expect(page.getByRole('dialog').locator('[data-occupancy-figures]')).toHaveText(/^~/);
      await page.keyboard.press('Escape');
      // Compaction estimates are separate from reported cumulative billing.
      const usageAfter = await dock.locator('button').allTextContents();
      expect(usageAfter.slice(0, 2)).toEqual(usageBefore.slice(0, 2));
      await expect(message).toHaveValue(draft);
      const marker = page.locator('[data-compaction-marker]').getByRole('button');
      await expect(marker).toHaveCount(1);
      await expect(marker).toContainText(copy('View compaction summary', '点击查看压缩摘要'));
      await expect(marker).not.toContainText('compaction-evidence-435');
      await expect(page.locator('[data-compaction-body]')).toHaveCount(0);
      await marker.focus(); await marker.press('Enter');
      await expect(page.locator('[data-compaction-body]').getByText('The user supplied compaction-evidence-435. Preserve that fact.', { exact: true })).toBeVisible();
      await expect(page.locator('[data-compaction-body]')).not.toContainText(copy('canonical frontier', '规范历史边界'));
      await expect(marker).toHaveAttribute('aria-expanded', 'true');
      await marker.press('Space');
      await expect(marker).toHaveAttribute('aria-expanded', 'false');
      await marker.scrollIntoViewIfNeeded();
      await page.mouse.move(0, 0);
      const checkpointBox = (await marker.boundingBox())!
      const dockBox = (await dock.boundingBox())!;
      const viewport = page.viewportSize()!;
      const top = Math.max(0, checkpointBox.y - 72);
      await page.screenshot({ path: `/tmp/rustx-manual-compaction-${locale}-${theme}.png`, clip: {
        x: Math.max(0, checkpointBox.x - 24), y: top,
        width: Math.min(viewport.width - Math.max(0, checkpointBox.x - 24), checkpointBox.width + 48),
        height: Math.min(viewport.height, dockBox.y + dockBox.height + 8) - top,
      } });
      if (locale === 'en' && theme === 'light') {
        // Exercise a fresh browser attachment, not only an in-place reconnect.
        // Native maintenance has committed; reloading cannot replay /compact.
        await page.reload();
        // This fixture uses an explicit Remote credential held only in memory,
        // rather than the dev launcher's authenticated local bootstrap.
        await connectRemote(page, fixture.endpoint, fixture.token);
        await expect(message).toBeEditable();
        expect(requestCapacityErrors).toEqual([]);
        await expect(marker).toHaveCount(1);
        await expect(dock.getByRole('button', { name: /(% of context used$|^上下文已用 )/ })).toBeVisible();
        await marker.click();
        await expect(page.getByText('The user supplied compaction-evidence-435. Preserve that fact.', { exact: true })).toBeVisible();
        await marker.click();
        await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
        await compactionRow.click();
        await expect(traceInspector.getByText('The user supplied compaction-evidence-435. Preserve that fact.', { exact: true })).toBeVisible();
        await traceInspector.getByRole('button', { name: 'Close details', exact: true }).click();
        await page.getByRole('tab', { name: 'Chat', exact: true }).click();
        // Composer drafts are browser-memory state; restore the fixture's
        // continuation input after creating a fresh page.
        await message.fill(draft);
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await message.press('Enter');
      await openQuestionnaire(page);
      await expect(page.getByRole('heading', { name: 'Continue after compaction?' })).toBeVisible();
      await page.getByRole('radio', { name: 'Continue', exact: true }).click();
      await page.getByRole('button', { name: copy('Submit', '提交'), exact: true }).click();
      await fixture.gate('automatic-summary');
      await expect(page.locator('[data-context-seat]')).toContainText(copy('Context limit reached · compacting…', '已达到上下文上限 · 正在压缩…'));
      await fixture.release('automatic-summary');
      await expect(page.getByText('Question answered after compaction.', { exact: true })).toBeVisible();
      await expect(page.locator('[data-context-seat]')).toHaveCount(0);
      const latest = page.locator('[data-chat-latest]');
      if (await latest.isVisible()) await latest.click();
      await expect(page.getByText('Question answered after compaction.', { exact: true })).toBeInViewport();
      await expect(marker).toHaveCount(2);
      await expect(marker.last()).toContainText(copy('Context compacted', '上下文已压缩'));
      expect(await page.locator('[data-compaction-checkpoint]').last().evaluate(el => !!(el.compareDocumentPosition([...document.querySelectorAll('p')].find(p => p.textContent === 'Question answered after compaction.')!) & Node.DOCUMENT_POSITION_FOLLOWING))).toBe(true);
      await marker.last().click();
      await expect(page.locator('[data-compaction-body]').getByText("Preserve compaction-evidence-435 and the user's instruction to continue.", { exact: true })).toBeVisible();
      await expect(page.locator('[data-projection-history]')).toHaveCount(0);
      await page.screenshot({ path: `/tmp/rustx-compaction-${locale}-${theme}.png` });
      await page.getByRole('tab', { name: copy('Trajectory', '轨迹'), exact: true }).click();
      const inputChanges = page.getByRole('button', { name: copy('Using compacted context · View input', '已使用压缩上下文 · 查看输入'), exact: true });
      await expect(inputChanges).toHaveCount(2);
      const owner = await inputChanges.last().getAttribute('data-input-owner');
      failInput = 'messages';
      await inputChanges.last().focus();
      await page.keyboard.press('Enter');
      const frozenInput = traceInspector.locator(`[data-request-input="${owner}"]`);
      const retryButton = page.getByRole('button', { name: copy('Retry loading details', '重新加载详情') });
      const retryInput = frozenInput.locator(retryButton);
      await expect(frozenInput).toContainText(copy('Request input unavailable', '无法读取本次输入'));
      await retryInput.click();
      const history = frozenInput.getByText(copy('Retained history · 5', '保留的历史 · 5 条'), { exact: true });
      await expect(history).toBeVisible();
      await expect(frozenInput.locator('[data-input-role="tool"]')).toHaveCount(0);
      failInput = 'block';
      await history.click();
      await expect(frozenInput).toContainText(copy('Some input is unavailable', '部分输入暂不可用'));
      await expect(frozenInput).toContainText("Preserve compaction-evidence-435 and the user's instruction to continue.");
      const failedOrdinal = await frozenInput.locator('[data-input-ordinal]').filter({ has: retryButton }).getAttribute('data-input-ordinal');
      await retryInput.click();
      await expect(retryInput).toHaveCount(0);
      await expect(frozenInput.locator(`[data-input-ordinal="${failedOrdinal}"]`)).toContainText('Continue after compaction?');
      await expect(frozenInput.getByText(copy('CONTEXT · Content after compaction', '上下文 · 压缩之后的内容'), { exact: false })).toBeVisible();
      await expect(frozenInput).toContainText("Preserve compaction-evidence-435 and the user's instruction to continue.");
      await traceInspector.getByRole('button', { name: copy('Close details', '关闭详情'), exact: true }).click();
      await page.getByRole('searchbox', { name: copy('Search trajectory', '搜索轨迹') }).fill("Preserve compaction-evidence-435 and the user's instruction to continue.");
      await compactionRow.click();
      await expect(traceInspector.getByText("Preserve compaction-evidence-435 and the user's instruction to continue.", { exact: true })).toBeVisible();
      await traceInspector.getByRole('button', { name: copy('Close details', '关闭详情'), exact: true }).click();
      await page.getByRole('tab', { name: copy('Chat', '对话'), exact: true }).click();
      await expect(page.getByText(copy('Assistant recovery details', '助手恢复详情'), { exact: true })).toHaveCount(0);
      expect(errors).toEqual([]);
      await expect(page.getByRole('region', { name: copy('Questionnaire', '问卷'), exact: true })).toHaveCount(0);
      await message.fill('Stop a partial reply'); await message.press('Enter');
      await fixture.gate('stop-partial');
      await expect(page.getByRole('heading', { name: 'Partial answer' })).toBeVisible();
      await page.getByRole('button', { name: copy('Stop', '停止'), exact: true }).click();
      await expect(page.getByRole('button', { name: copy('Stopped', '已停止'), exact: true })).toBeVisible();
      // Release the abandoned provider stream only after native cancellation.
      // Late output must not replace the frozen partial or enter the next turn.
      await fixture.release('stop-partial');
      await expect(page.getByRole('heading', { name: 'Partial answer' })).toHaveCount(1);
      await expect(page.getByText('This text was already released.', { exact: true })).toBeVisible();
      await expect(page.getByText('This must not appear after stopping.', { exact: true })).toHaveCount(0);
      await expect(page.getByText(copy('Assistant recovery details', '助手恢复详情'), { exact: true })).toHaveCount(0);
      if (await latest.isVisible()) await latest.click();
      await page.screenshot({ path: `/tmp/rustx-stopped-${locale}-${theme}.png` });
      await message.fill('Continue after stopping'); await message.press('Enter');
      // The provider's eighth response is the actual continuation producer.
      // Wait for its terminal fact before asserting the independently rendered text.
      await fixture.control('observations/await?kind=response_completed&count=8&timeoutMs=30000');
      await expect(page.getByText('Conversation continued after stopping.', { exact: true })).toBeVisible();
      await expect(page.getByText('This must not appear after stopping.', { exact: true })).toHaveCount(0);
      await expect(marker).toHaveCount(2);
      if (locale === 'en') {
        await page.reload();
        await connectRemote(page, fixture.endpoint, fixture.token);
        await expect(page.getByText('Conversation continued after stopping.', { exact: true })).toBeVisible();
        expect(requestCapacityErrors).toEqual([]);
        await expect(marker).toHaveCount(2);
        expect(await page.locator('[data-compaction-checkpoint]').last().evaluate(el => !!(el.compareDocumentPosition([...document.querySelectorAll('p')].find(p => p.textContent === 'Question answered after compaction.')!) & Node.DOCUMENT_POSITION_FOLLOWING))).toBe(true);
      }
      expect(errors).toEqual([]);
      expect(requestCapacityErrors).toEqual([]);
      passed = true;
    } catch (error) {
      let report: unknown;
      try { report = await fixture.control('report'); } catch (failure) { report = String(failure); }
      await test.info().attach('native-compaction-failure', {
        body: JSON.stringify({ ...fixture.diagnostics(), report }), contentType: 'application/json',
      });
      throw error;
    } finally { await stopDogfoodPage(page, fixture, passed); }
  });
}
