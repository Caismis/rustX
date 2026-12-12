import { test, expect, type Locator } from '@playwright/test';
import { readFileSync, writeFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { connectRemote, createBoundSession, openExistingSession, expectSettled, choose } from './shell-actions';
import { wireProbe } from './wire-probe';

test('explicit native delivery, safe shared viewers, actual original-byte downloads, mutable reopen and both layouts/locales', async ({ page }, testInfo) => {
  const fixture = await startDogfood('web_file_delivery');
  let passed = false;
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  let remoteImages = 0;
  let relativeImages = 0;
  await page.route('https://example.org/tracker', route => {
    remoteImages++;
    return route.fulfill({ contentType: 'image/png', body: Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+kRuoAAAAASUVORK5CYII=', 'base64') });
  });
  await page.route('**/relative-delivery-image.png', route => {
    relativeImages++;
    return route.abort();
  });
  const wire = await wireProbe(page);
  let deliveryRead: any;
  page.on('request', request => { if (request.url().endsWith('/product-host/file-read')) deliveryRead = request.postDataJSON().read; });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.addInitScript(() => {
    const urls = new Set<string>(), create = URL.createObjectURL, revoke = URL.revokeObjectURL;
    URL.createObjectURL = blob => { const url = create(blob); urls.add(url); return url; };
    URL.revokeObjectURL = url => { urls.delete(url); revoke(url); };
    Object.assign(window, { deliveryUrls: urls });
  });
  const countUrls = () => page.evaluate(() => (window as any).deliveryUrls.size);
  const canonical = page.getByLabel(/^(Canonical conversation|规范对话)$/);
  const panel = page.getByRole('complementary', { name: 'Previews', exact: true });
  const card = (name: string) => canonical.locator('[data-delivery-card]').filter({ has: page.locator('[data-presented-name]', { hasText: name }) }).first();
  const close = async () => { await panel.getByRole('button', { name: /^Close preview / }).first().click(); await expect.poll(countUrls).toBe(0); };
  const download = async (link: Locator, name: string, expected: Buffer) => {
    const event = page.waitForEvent('download'); await link.click(); const file = await event;
    expect(file.suggestedFilename()).toBe(name); const path = testInfo.outputPath(`download-${encodeURIComponent(name)}`); await file.saveAs(path); expect(readFileSync(path)).toEqual(expected);
  };
  try {
    const session = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture); await page.goto('/'); await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, session);
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Deliver files explicitly');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    const approval = page.getByRole('region', { name: 'Approval', exact: true });
    await expect(approval.getByText('write', { exact: true })).toBeVisible();
    await expect(approval).toContainText('"path": "报告 file.md"');
    await expect(approval).toContainText('"content": "# Delivered report');
    await page.getByRole('button', { name: 'Allow once', exact: true }).click();
    await expect(approval.getByText('bash', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Allow once', exact: true }).click();
    await fixture.gate('delivery-before-declaration');
    await expect(canonical.getByText('I created report.md and 报告 file.md.', { exact: true })).toBeVisible();
    await expect(canonical.locator('[data-delivery-card]')).toHaveCount(0);
    await expect(canonical.locator('a[download]')).toHaveCount(0);
    await fixture.release('delivery-before-declaration');
    // Releasing the gate still leaves three native Tool/Request settlements;
    // allow their bounded completion before checking the rendered final reply.
    await expect(canonical.getByText('Delivery finished.', { exact: true })).toBeVisible({ timeout: 30_000 }); await expectSettled(page, wire);
    // Harness summary: one Turn row, latest declaration per path, four cards.
    await expect(canonical.locator('[data-delivery-card]')).toHaveCount(4);
    const all = canonical.getByRole('button', { name: 'Show all 6 delivered files', exact: true });
    await expect(all).toHaveAttribute('aria-expanded', 'false');
    await all.click();
    await expect(canonical.locator('[data-delivery-card]')).toHaveCount(6);
    expect(await canonical.locator('[data-delivery-card] [data-presented-name]').allTextContents()).toEqual(['报告 file.md', 'plain 空格.txt', 'source.rs', 'pixel.png', 'data.bin', 'large.txt']);
    expect(await canonical.evaluate(root => {
      const prose = [...root.querySelectorAll('p')].find(node => node.textContent === 'Delivery finished.')!;
      const cards = root.querySelector('[data-turn-deliveries]')!, actions = root.querySelector('[data-turn-tail]')!;
      return !!(prose.compareDocumentPosition(cards) & Node.DOCUMENT_POSITION_FOLLOWING) && !!(cards.compareDocumentPosition(actions) & Node.DOCUMENT_POSITION_FOLLOWING);
    })).toBe(true);
    // The present call rows report runtime-owned phases; cards come only from committed results.
    await expect(canonical.locator('[data-tool="present"][data-present-phase="error"]')).toHaveCount(1);
    await expect(canonical.locator('[data-tool="present"][data-present-phase="ok"]')).toHaveCount(2);
    expect(await canonical.innerText()).not.toContain('Duplicate discarded');
    // Cards remain visible while completed activity is folded.
    await expect(card('报告 file.md')).toBeVisible();
    const modelRequests = (await fixture.control('requests')).requests.length; expect(modelRequests).toBe(6);
    const original = readFileSync(join(fixture.workspaceA, '报告 file.md'));
    await card('报告 file.md').getByRole('button', { name: 'Preview 报告 file.md in sidebar', exact: true }).focus();
    await page.keyboard.press('Enter');
    await expect(panel.getByRole('heading', { name: 'Delivered report' })).toBeVisible();
    const contentReads: string[] = [];
    await expect(panel.locator('[data-document-markdown]')).toContainText('Delivered report');
    await expect(panel.getByRole('button', { name: 'View as' })).toHaveText('Markdown');
    const reading = (request: import('@playwright/test').Request) => { if (request.url().endsWith('/file-read') && request.postDataJSON()?.read?.read?.kind === 'text') contentReads.push(request.postData()!); };
    page.on('request', reading);
    writeFileSync(join(fixture.workspaceA, 'unrelated.txt'), 'Unrelated change');
    writeFileSync(join(fixture.workspaceA, '报告 file.md'), '# Automatically refreshed report\n');
    await expect(panel.getByRole('heading', { name: 'Automatically refreshed report', exact: true })).toBeVisible();
    expect(contentReads).toHaveLength(1);
    writeFileSync(join(fixture.workspaceA, '报告 file.md'), original);
    await expect(panel.getByRole('heading', { name: 'Delivered report', exact: true })).toBeVisible();
    expect(contentReads).toHaveLength(2); page.off('request', reading);
    await expect(panel.locator('strong', { hasText: 'Original' })).toBeVisible();
    expect(await page.evaluate(() => (window as any).PWNED)).toBeUndefined();
    await expect(panel.locator('script,iframe,object')).toHaveCount(0);
    await expect(panel.locator('img')).toHaveCount(1);
    const illustration = panel.getByRole('img', { name: 'Remote illustration' });
    await expect.poll(() => illustration.evaluate(image => (image as HTMLImageElement).naturalWidth)).toBe(1);
    await expect(panel.getByText('Local illustration', { exact: true })).toBeVisible();
    expect(remoteImages).toBeGreaterThan(0);
    expect(relativeImages).toBe(0);
    await download(panel.getByRole('button', { name: 'Download artifact', exact: true }), '报告 file.md', original);
    expect(deliveryRead).toBeDefined();
    const admission = await page.evaluate(({ endpoint, token, read, cwd }) => new Promise<{ deliveryAccess?: boolean; removedMethod?: number; copiedTarget?: string; ownDelivery?: any }>((resolve, reject) => {
      const observed: { deliveryAccess?: boolean; removedMethod?: number; copiedTarget?: string; ownDelivery?: any } = {};
      const socket = new WebSocket(endpoint, ['rustx.app-server.v90', `rustx-token.${btoa(token!).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'')}`]);
      socket.onerror = () => reject(new Error('Browser ordinary connection failed'));
      socket.onopen = () => socket.send(JSON.stringify({ jsonrpc: '2.0', id: 4191, method: 'initialize', params: { protocol_version: 90, client: { name: 'rustx-product-host-file-read', version: '1' }, presentation: { images: true, questionnaires: true, reviews: true } } }));
      socket.onmessage = event => {
        const reply = JSON.parse(event.data);
        if (reply.id === 4191) {
          observed.deliveryAccess = reply.result?.capabilities.delivery_access;
          socket.send(JSON.stringify({ jsonrpc: '2.0', id: 4192, method: 'session/fileRead', params: { ...read, allowed_roots: [cwd] } }));
        } else if (reply.id === 4192) {
          observed.removedMethod = reply.error?.code;
          socket.send(JSON.stringify({ jsonrpc: '2.0', id: 4193, method: 'delivery/read', params: read }));
        } else if (reply.id === 4193) {
          observed.copiedTarget = reply.error?.data?.kind;
          socket.send(JSON.stringify({ jsonrpc: '2.0', id: 4194, method: 'thread/resume', params: { threadId: read.target.conversation_id } }));
        } else if (reply.id === 4194) {
          if (reply.error) { socket.close(); reject(new Error('Ordinary Thread resume failed')); return; }
          socket.send(JSON.stringify({ jsonrpc: '2.0', id: 4195, method: 'delivery/read', params: { ...read, target: reply.result.target } }));
        } else if (reply.id === 4195) { observed.ownDelivery = reply.result; socket.close(); resolve(observed); }
      };
    }), { endpoint: fixture.endpoint, token: fixture.token, read: { target: deliveryRead.target, locator: deliveryRead.locator, delivery_index: deliveryRead.delivery_index }, cwd: fixture.workspaceA });
    // Ordinary API eligibility is shared. Attachment authority remains physical-
    // connection owned, and caller roots cannot revive the removed Host method.
    expect(admission.deliveryAccess).toBe(true);
    expect(admission.removedMethod).toBe(-32601);
    expect(admission.copiedTarget).toBe('stale_attachment');
    expect(admission.ownDelivery?.type).toBe('session_file_bytes');
    expect(Buffer.from(admission.ownDelivery.data, 'base64')).toEqual(original);
    await close();
    writeFileSync(join(fixture.workspaceA,'large.txt'),Array.from({length:12000},(_,index)=>`Preview line ${index} ${'x'.repeat(80)}`).join('\n'));
    for (const name of ['plain 空格.txt', 'source.rs', 'pixel.png', 'data.bin', 'large.txt']) {
      await card(name).getByRole('button', { name: `Preview ${name} in sidebar`, exact: true }).click();
      if (name === 'pixel.png') { const image = panel.getByRole('img', { name: 'pixel.png', exact: true }); await expect(image).toBeVisible(); expect(await image.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(1); }
      else if (name === 'data.bin') await expect(panel.getByText('This artifact has no supported inline viewer.')).toBeVisible();
      else await expect(panel.locator('pre')).toBeVisible();
      if (name === 'source.rs') {
        const wrap = panel.getByRole('button', { name: 'Wrap lines', exact: true });
        await expect(wrap).toHaveAttribute('aria-pressed', 'true'); await wrap.click();
        await expect(panel.locator('.line').first()).toHaveCSS('white-space', 'pre');
        await wrap.click(); await expect(panel.locator('.line').first()).toHaveCSS('white-space', 'pre-wrap');
      }
      if(name==='large.txt'){
        await expect(panel.locator('pre')).toContainText('Preview line 4999');
        await panel.getByRole('button',{name:'Load more',exact:true}).dispatchEvent('click');
        await expect(panel.locator('pre')).toContainText('Preview line 9999');
        await panel.locator('[data-preview-scroll="body"]').evaluate(element => { element.scrollTop = element.scrollHeight; });
        await expect(panel.locator('pre')).toContainText('Preview line 11999');
        await expect(panel.getByRole('button',{name:'Load more',exact:true})).toHaveCount(0);
        const restoredScroll = await panel.locator('[data-preview-scroll="body"]').evaluate(element => element.scrollTop);
        await card('source.rs').getByRole('button', { name: 'Preview source.rs in sidebar', exact: true }).click();
        await panel.getByRole('tab', { name: 'large.txt', exact: true }).click();
        await expect(panel.locator('pre')).toContainText('Preview line 11999');
        await expect.poll(() => panel.locator('[data-preview-scroll="body"]').evaluate(element => element.scrollTop)).toBeCloseTo(restoredScroll, 0);
        await panel.getByRole('tab', { name: 'source.rs', exact: true }).hover();
        await panel.getByRole('button', { name: 'Close preview source.rs', exact: true }).click();
      }
      await download(panel.getByRole('button', { name: 'Download artifact', exact: true }), name, readFileSync(join(fixture.workspaceA, name))); await close();
    }
    // A card's direct Download uses the same owner and the native current bytes.
    await download(card('plain 空格.txt').getByRole('button', { name: 'Download plain 空格.txt', exact: true }), 'plain 空格.txt', readFileSync(join(fixture.workspaceA, 'plain 空格.txt')));
    await expect(panel).not.toBeVisible();
    await expect.poll(countUrls).toBe(0);
    writeFileSync(join(fixture.workspaceA, '报告 file.md'), '# Current mutable report\n');
    await card('报告 file.md').getByRole('button', { name: 'Preview 报告 file.md in sidebar', exact: true }).click();
    await expect(panel.getByRole('heading', { name: 'Current mutable report' })).toBeVisible(); await close();
    unlinkSync(join(fixture.workspaceA, '报告 file.md'));
    await card('报告 file.md').getByRole('button', { name: 'Preview 报告 file.md in sidebar', exact: true }).click();
    await expect(panel.getByRole('alert')).toContainText('file is missing'); await expect(panel.getByRole('button', { name: 'Download artifact', exact: true })).toBeVisible();
    writeFileSync(join(fixture.workspaceA, '报告 file.md'), original);
    await expect(panel.getByRole('button', { name: 'Retry preview' })).toHaveCount(0);
    await panel.getByRole('button', { name: 'Refresh', exact: true }).click();
    await expect(panel.getByRole('heading', { name: 'Delivered report' })).toBeVisible(); await close();
    // The existing measured conversation and turn navigator remain the scroll owners.
    const viewport = page.locator('[data-conversation-scroll]').first();
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 1000 });
      await card('source.rs').scrollIntoViewIfNeeded();
      const before = await viewport.evaluate(el => el.scrollTop);
      await card('source.rs').getByRole('button', { name: 'Preview source.rs in sidebar', exact: true }).click();
      await expect(panel.locator('pre')).toBeVisible(); await close();
      await expect.poll(() => viewport.evaluate(el => el.scrollTop)).toBeCloseTo(before, 0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    }
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    await choose(page.getByRole('region', { name: 'Settings', exact: true }), 'Language', '中文');
    await page.getByRole('button', { name: '主页', exact: true }).click();
    await card('source.rs').getByRole('button', { name: '在侧边栏预览 source.rs', exact: true }).click();
    const chinese = page.getByRole('complementary', { name: '预览', exact: true });
    await expect(chinese.locator('pre')).toBeVisible();
    await download(chinese.getByRole('button', { name: '下载制品', exact: true }), 'source.rs', readFileSync(join(fixture.workspaceA, 'source.rs')));
    await chinese.getByRole('button', { name: /^关闭预览 / }).first().click(); await expect.poll(countUrls).toBe(0);
    const hostScope = await fixture.workspaceHost.host.listWorkspaces();
    const workspace = hostScope.workspaces.find(row => row.displayPath === fixture.workspaceA);
    expect(workspace).toBeDefined();
    await fixture.workspaceHost.host.removeWorkspace(hostScope, workspace!.id);
    await card('source.rs').getByRole('button', { name: '在侧边栏预览 source.rs', exact: true }).click();
    await expect(chinese.getByRole('alert')).toContainText('源文件授权已撤销');
    await expect(chinese.getByRole('button', { name: '下载制品', exact: true })).toBeVisible();
    await chinese.getByRole('button', { name: '下载制品', exact: true }).click();
    await expect(page.getByRole('alert').filter({ hasText: '无法下载已授权的原始文件' })).toBeVisible();
    await chinese.getByRole('button', { name: /^关闭预览 / }).first().click(); await expect.poll(countUrls).toBe(0);
    expect((await fixture.control('requests')).requests).toHaveLength(modelRequests);
    expect(wire.requests.filter(request => request.method === 'inbound/queue')).toHaveLength(1);
    expect(errors).toEqual([]); passed = true;
  } finally { await stopDogfoodPage(page, fixture, passed); }
});

test('managed Artifact Markdown/text/code previews download original bytes through artifact/read', async ({ page }, testInfo) => {
  await page.goto(`http://127.0.0.1:${process.env.RUSTX_E2E_FIXTURE_PORT ?? 5174}/test/fixtures/file-preview.html`);
  const bytes = Buffer.from('# Managed report\r\n\r\nOriginal **bytes**: 报告\r\n');
  for (const extension of ['md', 'txt', 'rs']) {
    const name = `报告 managed file.${extension}`;
    await page.getByRole('button', { name: `Preview ${name}`, exact: true }).click();
    if (extension === 'md') await expect(page.getByRole('heading', { name: 'Managed report' })).toBeVisible();
    else await expect(page.locator('pre')).toContainText('Original **bytes**');
    const event = page.waitForEvent('download'); await page.getByRole('button', { name: 'Download artifact', exact: true }).click(); const download = await event;
    expect(download.suggestedFilename()).toBe(name); const path = testInfo.outputPath(`download-${extension}`); await download.saveAs(path); expect(readFileSync(path)).toEqual(bytes);
    await page.getByRole('button', { name: 'Close preview', exact: true }).click();
  }
  const methods = await page.evaluate(() => (window as any).managedPreviewRequests.map((value: any) => value.request.method));
  expect(methods.filter((method: string) => method === 'artifact/read')).toHaveLength(6); // Preview and Download each authorize a fresh read.
  expect(methods.filter((method: string) => method === 'session/fileRead' || method === 'inbound/queue')).toHaveLength(0);
});
