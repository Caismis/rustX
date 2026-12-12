import { selectedCheckpoint, selectedSessionId } from './shell-actions';
import { wireProbe } from './wire-probe';
import { sameTarget } from '../../../protocol/app-server/attachment-identity';
import { connectRemote } from './shell-actions';
import { connectionAction, createBoundSession, returnHome, expectSettled } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';
import { test, expect, type Page } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { AppServerHost } from '../../../tui/src/app-server/host';

/** Detached trace reading offset clear of the ledger's top-edge auto-paging band. */
const DETACHED_TRACE_TOP = 300;

/** Explicit older gestures assemble a reading window from bounded native pages. */
async function loadOriginalHistory(page: Page) {
  const earlier = page.getByRole('button', { name: 'Load earlier', exact: true });
  for (let step = 0; step < 34; step++) {
    // Reconnection publishes Connected before assembling the initial reading
    // window. A temporarily absent pager is not proof that history is complete.
    await expect.poll(async () => await earlier.count() > 0 || await page.getByText('Answer 0', { exact: true }).count() > 0).toBe(true);
    if (await earlier.count() === 0) return;
    const before = await page.locator('[data-chat-anchor-key]').count();
    await expect(earlier).toBeEnabled();
    // Activate the pager without scrolling it into view. Scrolling to the top
    // can load the same page automatically and remove the control before a click.
    await earlier.evaluate(button => button.focus({ preventScroll: true }));
    await page.keyboard.press('Enter');
    await expect.poll(() => page.locator('[data-chat-anchor-key]').count()).toBeGreaterThan(before);
  }
  await expect(earlier).toHaveCount(0);
}

test('native history, rich settlement, real image previews, reconnect and native upload receipts', async ({ page }) => {
  const fixture = await startDogfood('web_chat_history');
  const wire = await wireProbe(page);
  const reconnectChat = async () => {
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    const target = await wire.attachedTarget(id);
    await expect.poll(() => wire.responses.some(row => row.method === 'session/subscribe' && sameTarget(row.result?.target, target))).toBe(true);
    // Released history survives this attachment. Wait for the executable UI
    // instead of requiring an unnecessary older-history read after the ACK.
    await expect(page.getByLabel('Message', { exact: true })).toBeEditable();
  };
  let id: string;
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.addInitScript(() => {
    const urls = new Set<string>();
    const create = URL.createObjectURL.bind(URL), revoke = URL.revokeObjectURL.bind(URL);
    URL.createObjectURL = value => { const url = create(value); urls.add(url); return url; };
    URL.revokeObjectURL = url => { urls.delete(url); revoke(url); };
    Object.defineProperty(window, 'acceptanceObjectUrls', { get: () => urls.size });
  });
  const urlCount = () => page.evaluate(() => (window as unknown as { acceptanceObjectUrls: number }).acceptanceObjectUrls);
  let passed = false;
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    // Build durable history via typed native admission before the browser attaches.
    id = await createBoundSession(fixture);
    const remote = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
    await remote.renameSession(id, 'New session');
    const attached = await remote.client.call('thread/resume', {threadId:(await remote.readSession(id)).active_conversation_id}, 'attached');
    await expect(remote.client.call('artifact/read', { target: attached.target, artifact_id: 'artifact_999' }, 'artifact_bytes')).rejects.toThrow();
    for (let i = 0; i < 34; i++) {
      await remote.client.call('inbound/queue', { inputId:crypto.randomUUID(), target: attached.target, content: [{ type: 'text', text: `History ${i}` }] }, 'inbound_accepted');
      await expect.poll(async () => {
        const current = await remote.client.call('session/checkpoint', { target: attached.target }, 'checkpoint');
        const history=await remote.client.call('session/transcript',{target:attached.target,at:{type:'latest'},limit:32},'transcript_window');
        return current.checkpoint.snapshot.attempt?.phase.type==='settled' && history.window.page.entries?.some(entry=>entry.item.type==='message' && entry.item.message.role==='assistant' && entry.item.message.content.some(block=>block.type==='text'&&block.text===`Answer ${i}`));
      }).toBe(true);
    }
    const traceBeforeBrowser = (await remote.client.call('session/trace', { target: attached.target, limit: 32 }, 'trace')).page;
    expect(traceBeforeBrowser.records).toHaveLength(32);
    await remote.client.call('session/detach', { target: attached.target }, 'detached');
    await remote.shutdown();
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await page.locator(`button[data-session-id="${id}"]`).click();
    // DSH automatically assembles at least 50 ordinary messages and two Turns
    // from bounded native pages. Explicit pagination reads the older remainder.
    await expect.poll(() => page.getByRole('article', { name: /^(Your message|Assistant response)$/ }).count()).toBeGreaterThanOrEqual(50);
    await expect.poll(() => page.getByLabel('Completed Turn', { exact: true }).count()).toBeGreaterThanOrEqual(2);
    await expect(page.getByText('Answer 33', { exact: true })).toBeAttached();
    await loadOriginalHistory(page);
    await expect(page.getByText('Answer 0', { exact: true })).toBeAttached();
    await expect(page.getByRole('button', { name: 'Load earlier', exact: true })).toHaveCount(0);
    // Historical tails retain native identity after paging; pointer reveal also
    // exposes equivalent keyboard controls without a permanent wide toolbar.
    await expect(page.getByLabel('Completed Turn', { exact: true })).toHaveCount(34);
    const oldTail = page.getByLabel('Completed Turn', { exact: true }).first();
    const oldActions = oldTail;
    await page.getByLabel('Message', { exact: true }).focus();
    await page.mouse.move(0, 0);
    await expect(oldActions).toHaveCSS('opacity', '0');
    await oldTail.getByRole('button', { name: 'Copy', exact: true }).focus();
    await expect(oldActions).toHaveCSS('opacity', '1');
    await oldTail.hover();
    await expect(oldActions).toHaveCSS('opacity', '1');
    await page.setViewportSize({ width: 390, height: 844 });
    await oldTail.getByRole('button', { name: 'Branch into a new Session', exact: true }).focus();
    await expect(oldTail.getByRole('button', { name: 'Branch into a new Session', exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: 'test-results/response-tail-mobile.png' });
    // The Harness ledger seats a Request on its output row, so two finite
    // pages need a shorter pane to overflow by a real scrolling extent.
    await page.setViewportSize({ width: 1440, height: 800 });
    // WEB-03 uses this same native Session, transcript and provider scenario.
    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    const trajectory = page.getByRole('region', { name: 'Trajectory', exact: true });
    const ledger = trajectory.getByRole('table', { name: 'Trace ledger' });
    await expect(trajectory.locator('[data-request-owner]').first()).toBeVisible();
    await expect(ledger.locator('[data-display-type="TurnHeader"], [data-display-type="GroupHeader"]')).toHaveCount(0);
    await expect.poll(() => ledger.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(2);
    // Compact summaries can fit the whole first page without scrolling. Load
    // one more page to establish a real scrolling viewport before asserting
    // prepend anchoring (a short viewport necessarily clamps scrollTop to 0).
    const olderTrace = trajectory.getByRole('region', { name: 'Trajectory timeline' }).getByRole('button', { name: 'Load earlier history', exact: true });
    if (await ledger.evaluate(el => el.scrollHeight - el.clientHeight <= 200) && await olderTrace.count()) await olderTrace.click();
    await expect.poll(() => ledger.evaluate(el => el.scrollHeight - el.clientHeight)).toBeGreaterThan(200);
    await ledger.evaluate(el => { el.scrollTop = 100; el.dispatchEvent(new Event('scroll')); });
    const traceAnchorId = await ledger.evaluate(el => Array.from(el.querySelectorAll<HTMLElement>('[data-request-owner]')).find(marker => marker.getBoundingClientRect().top >= el.getBoundingClientRect().top)!.dataset.requestOwner!);
    const traceAnchor = trajectory.locator(`[data-request-owner="${traceAnchorId}"]`);
    const traceAnchorTop = await traceAnchor.evaluate(el => el.getBoundingClientRect().top);
    for (let pageNumber = 0; pageNumber < 4 && await olderTrace.count(); pageNumber++) {
      const before = Number(await ledger.getAttribute('aria-rowcount'));
      await olderTrace.click();
      await expect.poll(async () => Number(await ledger.getAttribute('aria-rowcount'))).toBeGreaterThan(before);
    }
    const capacity = await ledger.evaluate(el => Math.ceil(el.clientHeight / 10) + 2 * 12 + 1);
    expect(await ledger.getByRole('row').count()).toBeLessThanOrEqual(capacity);
    await expect.poll(async () => Math.abs(await trajectory.locator(`[data-request-owner="${traceAnchorId}"]`).evaluate(el => el.getBoundingClientRect().top) - traceAnchorTop)).toBeLessThan(2);
    const requestRecord = traceBeforeBrowser.records.find(record => record.request)!;
    const requestModel = requestRecord.request!.model;
    expect(typeof requestModel).toBe('string');
    if (typeof requestModel !== 'string') throw new Error('Native fixture request model is deferred.');
    await trajectory.getByLabel('Search trajectory').fill(requestModel);
    await trajectory.locator(`[data-request-owner="${requestRecord.id}"]`).click();
    const inspector = trajectory.getByRole('complementary', { name: 'Event details' });
    await expect(inspector.getByRole('tab')).toHaveText(['Summary', 'Request input', 'Options', 'Usage', 'Timing']);
    await inspector.getByRole('tab', { name: 'Options', exact: true }).click();
    await expect(inspector).toContainText(requestModel);
    await page.screenshot({ path: '/tmp/rustx-364-trajectory-desktop.png' });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(inspector).toBeVisible();
    await page.screenshot({ path: '/tmp/rustx-364-trajectory-mobile.png' });
    await page.setViewportSize({ width: 1440, height: 1000 });
    await inspector.getByRole('tab', { name: 'Options', exact: true }).click();
    await expect(inspector).toContainText(requestModel);
    // Infrastructure authority still does not cross the boundary.
    expect(await inspector.innerText()).not.toContain(fixture.workspaceA);
    await trajectory.getByLabel('Search trajectory').fill('');
    await inspector.getByRole('button', { name: 'Close details' }).click();
    await returnHome(page); await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    await page.getByLabel('Message', { exact: true }).fill('Rich reply');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await fixture.gate('settle-chat');
    await expect(page.getByRole('heading', { name: 'Rich reply' })).toHaveCount(1);
    // Reconnect while the same native attempt is held mid-stream, retaining
    // its loaded history without changing live ownership.
    await reconnectChat();
    await loadOriginalHistory(page);
    await expect(page.getByText('Answer 0', { exact: true })).toHaveCount(1);
    await expect(page.getByLabel('Session status')).toHaveCount(0);
    await expect(page.getByRole('status').filter({ hasText: 'Reading a history window.' })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Stop', exact: true })).toBeEnabled();

    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    // Reconnection first exposes a short native head. Wait for initial history
    // assembly to create a real reading range before testing detached intent.
    await expect.poll(() => ledger.evaluate(el => el.scrollHeight - el.clientHeight)).toBeGreaterThan(200);
    await expect.poll(() => ledger.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(2);
    await expect(trajectory.locator('[data-request-owner][data-state="running"]').first()).toBeVisible();
    // A reader away from the tail owns their position while live repair runs.
    // Stay clear of the top edge: the ledger pages in older history within 48px
    // of it, and that prepend raises scrollTop by the inserted height while the
    // anchored row stays in place.
    await ledger.evaluate((el, top) => { el.scrollTop = top; el.dispatchEvent(new Event('scroll')); }, DETACHED_TRACE_TOP);
    const previousTraceTarget = await wire.attachedTarget(id);
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    // The retained ledger can stay mounted. The fresh attachment and
    // subscription prove that the live view has a new native read owner.
    const traceTarget = await wire.attachedTarget(id);
    expect(sameTarget(traceTarget, previousTraceTarget)).toBe(false);
    await expect.poll(() => wire.responses.some(row => row.method === 'session/subscribe' && sameTarget(row.result?.target, traceTarget))).toBe(true);
    await expect(page.getByRole('button', { name: 'Stop', exact: true })).toBeEnabled();
    await expect.poll(() => ledger.evaluate(el => el.scrollHeight - el.clientHeight)).toBeGreaterThan(200);
    await ledger.evaluate(el => { el.scrollTop = el.scrollHeight; el.dispatchEvent(new Event('scroll')); });
    await expect(trajectory.locator('[data-request-owner][data-state="running"]').first()).toBeVisible();
    await ledger.evaluate((el, top) => { el.scrollTop = top; el.dispatchEvent(new Event('scroll')); }, DETACHED_TRACE_TOP);
    // Settlement appends the running Request's Assistant output, which then
    // hosts its marker in place of the Request's own seat.
    const running = trajectory.locator('[data-request-owner][data-state="running"]');
    await expect(running).toHaveCount(1);
    const settling = trajectory.locator(`[data-request-owner="${await running.getAttribute('data-request-owner')}"]`);
    await fixture.release('settle-chat');
    await expect(settling).toHaveAttribute('data-state', 'completed');
    await expect(settling.locator('xpath=ancestor::*[@role="row"]')).toHaveAttribute('data-kind', 'assistant');
    expect(await ledger.evaluate(el => el.scrollTop)).toBe(DETACHED_TRACE_TOP);
    await returnHome(page); await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    await expect(page.getByText('Settled', { exact: true })).toHaveCount(1);
    await expect(page.locator('[aria-label="Streaming response"]')).toHaveCount(0);
    await expect(page.getByRole('table')).toHaveCount(1);
    await reconnectChat();
    await expect(page.getByRole('heading', { name: 'Rich reply' })).toHaveCount(1);
    await loadOriginalHistory(page);
    await expect(page.getByText('Answer 0', { exact: true })).toHaveCount(1);
    await page.getByLabel('Message', { exact: true }).fill('Keep this draft');
    // Retained history and Connected precede this socket's executable controls.
    // setInputFiles can inject into a disabled hidden input, which rejects pick.
    const uploadTarget = await wire.attachedTarget(id);
    await expect.poll(() => wire.responses.some(row => row.method === 'session/subscribe' && sameTarget(row.result?.target, uploadTarget))).toBe(true);
    const picker = page.getByLabel('Attach files');
    await expect(picker).toBeEnabled();
    await picker.setInputFiles({ name: 'note.txt', mimeType: 'text/plain', buffer: Buffer.from('file content') });
    await expect(page.locator('[data-attachment-state=ready]')).toContainText('note.txt');
    await expect.poll(() => wire.responses.filter(row => row.method === 'session/uploadStatus').at(-1)?.result.outcome)
      .toMatchObject({ state: 'ready', files: [{ file: { name: 'note.txt' }, receipt: { session_id: id } }] });
    const receipt = wire.responses.filter(row => row.method === 'session/uploadStatus').at(-1)!.result.outcome.files[0].receipt;
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('Uploaded workspace file received.', { exact: true })).toBeVisible();
    await expectSettled(page, wire);
    expect(wire.requests.filter(row => row.method === 'inbound/queue').at(-1)!.params.content.filter((block: any) => block.type === 'upload')).toEqual([{ type: 'upload', ...receipt }]);
    await expect(page.getByLabel('Message', { exact: true })).toHaveValue('');
    await expect(page.getByLabel('Canonical conversation').getByText('note.txt', { exact: true })).toBeVisible();
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    await expect(page.getByLabel('Canonical conversation').getByText('note.txt', { exact: true })).toBeVisible();
    await expectSettled(page, wire);
    await page.getByLabel('Message', { exact: true }).fill('Image please');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    const canonical = page.getByLabel('Canonical conversation');
    const load = canonical.getByRole('button', { name: 'Load attachment' });
    // Text-only continuation keeps a useful artifact reference while durable
    // image content remains available to the managed preview.
    await expect(canonical.locator('[data-tool-call-id="chat-image"]')).toHaveCount(1);
    await expectSettled(page, wire);
    expect((await selectedCheckpoint(page, wire)).snapshot.attempt?.phase).toMatchObject({ type: 'settled', outcome: { type: 'completed' } });
    const expandImage = async () => {
      // A settled Turn is first drawn from its canonical head, its process
      // shown directly without a disclosure; the durable transcript entry then
      // replaces those seats with a collapsed Turn disclosure (turn-process
      // test). Act only on that durable presentation, through visible controls.
      const process = canonical.locator('[data-turn-process][aria-expanded]').last();
      await expect(process).toBeVisible();
      if (await process.getAttribute('aria-expanded') === 'false') await process.click();
      await expect(process).toHaveAttribute('aria-expanded', 'true');
      // The tool row sits in its step group, collapsed once the Turn settles.
      const tool = canonical.locator('[data-tool-call-id="chat-image"]').last();
      const step = canonical.locator('[data-step-process]').filter({ has: page.locator('[data-tool-call-id="chat-image"]') }).last().locator(':scope > button');
      await expect(step).toBeVisible();
      if (await step.getAttribute('aria-expanded') === 'false') await step.click();
      await expect(step).toHaveAttribute('aria-expanded', 'true');
      await expect(tool).toBeVisible();
      const disclosure = tool.getByRole('button', { expanded: false });
      if (await disclosure.count()) await disclosure.click();
    };
    await expandImage();
    await expect(load).toHaveCount(1);
    const decode = async () => {
      if (await load.count()) await load.click();
      const image = canonical.locator('img');
      await expect(image).toBeVisible();
      await expect.poll(() => image.evaluate((node: HTMLImageElement) => node.complete && node.naturalWidth > 0 && node.naturalHeight > 0)).toBe(true);
      await image.click();
      // Both the thumbnail and filename open the retained preview workspace.
      const preview = page.getByRole('complementary', { name: 'Previews', exact: true });
      const original = preview.getByRole('img', { name: 'artifact_1', exact: true });
      await expect(original).toBeVisible();
      await expect.poll(() => original.evaluate((node: HTMLImageElement) => node.complete && node.naturalWidth > 0)).toBe(true);
      expect(await urlCount()).toBe(2);
      await preview.getByRole('button', { name: 'Close preview artifact_1', exact: true }).click();
      await expect(preview).toHaveCount(0);
      await expect.poll(urlCount).toBe(1);
    };
    await decode();
    expect(await urlCount()).toBe(1);
    const previousImageUrl = await canonical.locator('img').getAttribute('src');
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    await expandImage();
    // The hydrated history retains this component and its explicit load intent.
    // Reconnection still replaces its byte lease and reads under fresh authority.
    await expect(load).toHaveCount(0);
    await expect(canonical.locator('img')).not.toHaveAttribute('src', previousImageUrl!);
    await expect.poll(urlCount).toBe(1);
    await decode();
    expect(await urlCount()).toBe(1);
    await canonical.getByRole('button', { name: /^Preview / }).click();
    const preview = page.getByRole('complementary', { name: 'Previews', exact: true });
    const previewImage = preview.getByRole('img', { name: 'artifact_1', exact: true });
    await expect(previewImage).toBeVisible();
    await expect.poll(() => previewImage.evaluate((image: HTMLImageElement) => image.complete && image.naturalWidth > 0)).toBe(true);
    expect(await urlCount()).toBe(2);
    expect(await preview.evaluate(el => el.getBoundingClientRect().right <= innerWidth && el.getBoundingClientRect().left >= 0)).toBe(true);
    await page.screenshot({ path: 'test-results/native-artifact-preview.png' });
    await preview.getByRole('button', { name: /^Close preview / }).first().click();
    await expect.poll(urlCount).toBe(1);
    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    await expect.poll(urlCount).toBe(0);
    await trajectory.getByLabel('Search trajectory').fill('chat-image');
    const tool = trajectory.locator('[data-trace-id][data-kind="tool"]');
    await expect(tool).toHaveCount(1);
    const stableToolId = await tool.getAttribute('data-trace-id');
    await tool.click();
    // The selected native Tool owns the result; opaque call IDs are searchable
    // identity, not human-facing Inspector labels.
    await expect(inspector).toContainText('render_image');
    await expect(inspector.getByRole('button', { name: 'Preview artifact_1', exact: true })).toBeVisible();
    // The actual canonical Assistant goes through the same Harness preview as the reference fixtures.
    const originalAssistant=inspector.getByRole('button',{name:'Assistant Message',exact:true});
    await expect(originalAssistant).toBeVisible();await originalAssistant.click();
    await expect(inspector.getByRole('combobox')).toHaveCount(0);
    const originalCall=inspector.getByRole('button',{name:/render_image/});
    await expect(originalCall).toBeVisible();
    await page.screenshot({path:'/tmp/rustx-dsh-native-assistant.png',fullPage:true});
    await originalCall.click();
    await expect(inspector).toContainText('render_image');
    // Opening the normal detail tab owns automatic bounded reads at its retained cut.
    await inspector.getByRole('tab', { name: 'Payload', exact: true }).click();
    let selectedField = inspector.getByRole('tabpanel');
    // Original Tool payloads retain the wire envelope, including an empty
    // business arguments object; business cards alone unpack that object.
    await expect(selectedField.getByRole('tree',{name:'Payload JSON'})).toBeAttached();
    await expect(selectedField).toHaveText(/^\{\s*arguments:\s*\{\s*\}\s*\}$/);
    await inspector.getByRole('tab', { name: 'Result', exact: true }).click();
    selectedField = inspector.getByRole('tabpanel');
    await expect(selectedField.getByRole('button',{name:'Preview artifact_1',exact:true})).toBeVisible();
    await expect(selectedField).not.toContainText('tool_call_id');
    await expect(selectedField).not.toContainText('iVBORw0KGgo');
    await expect(selectedField.getByRole('combobox', { name: 'Collection', exact: true })).toHaveCount(0);
    await inspector.getByRole('tab', { name: 'Schema', exact: true }).click();
    selectedField = inspector.getByRole('tabpanel');
    await expect(selectedField.getByRole('heading',{name:'render_image',exact:true})).toBeVisible();
    await expect(selectedField.getByRole('tree',{name:'render_image parameters JSON'})).toBeVisible();
    await expect(page.getByRole('button', { name: /Read content|Read original value|Read next chunk|Read first page/ })).toHaveCount(0);
    await expect(page.getByText('Content deferred', { exact: true })).toHaveCount(0);
    await page.screenshot({ path: 'test-results/trajectory-inspector.png', fullPage: true });
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    await expect(trajectory.locator(`[data-trace-id="${stableToolId}"]`)).toHaveCount(1);
    expect(await trajectory.innerText()).not.toContain(fixture.workspaceA);
    await returnHome(page); await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    expect((await fixture.control('requests')).requests).toHaveLength(38);
    await page.screenshot({ path: 'test-results/chat-history.png', fullPage: true });
    // A Fork preserves independently readable managed images.
    const copiedImage = async () => {
      await expandImage();
      await expect(load).toHaveCount(1);
      await decode();
    };
    const sourceSession = await selectedSessionId(page);
    const sourceTarget = await wire.attachedTarget(sourceSession);
    await page.getByRole('button', { name: 'Branch into a new Session', exact: true }).last().click();
    await expect.poll(() => selectedSessionId(page)).not.toBe(sourceSession);
    const forkSession = await selectedSessionId(page);
    const forkTarget = await wire.attachedTarget(forkSession);
    const forkCheckpoint = await selectedCheckpoint(page, wire);
    expect(forkTarget.conversation_id).not.toBe(sourceTarget.conversation_id);
    expect(forkCheckpoint.snapshot.conversation_id).toBe(forkTarget.conversation_id);
    expect(forkCheckpoint.snapshot.transcript.inherited_through).toBeTruthy();
    expect(BigInt(forkCheckpoint.snapshot.transcript.inherited_through!)).toBeGreaterThan(0n);
    await expect(page.getByRole('group', { name: 'Fork point', exact: true })).toHaveCount(0);
    await copiedImage();
    expect(errors).toEqual([]); passed = true;
  } catch (error) {
    // Native history preparation precedes navigation. Preserve its original
    // failure without waiting for Inspector controls on an empty page.
    const native = fixture.diagnostics();
    const diagnostics = {
      error: (error instanceof Error ? error.stack ?? error.message : String(error)).slice(0, 2048),
      stage: page.isClosed() ? 'page-closed' : page.url() === 'about:blank' ? 'native-history-preparation' : 'browser',
      providerErrors: native.providerErrors.slice(-2048),
      appErrors: native.appErrors.slice(-4096),
      traceView: page.isClosed() ? undefined : await page.getByRole('tabpanel', { name: 'Trajectory', exact: true }).innerText({ timeout: 1000 }).catch(() => undefined),
      traceReads: wire.responses.filter(row => row.method === 'session/trace').slice(-6).map(row => ({ type: row.result?.type, records: row.result?.page?.records?.length, cursor: row.result?.page?.next_cursor, cut: row.result?.page?.read_cut })),
    };
    console.error('Chat failure diagnostics:', JSON.stringify(diagnostics));
    try {
      await test.info().attach('native-image-diagnostics', { body: JSON.stringify(diagnostics), contentType: 'application/json' });
    } catch (diagnosticError) {
      console.error('Chat diagnostic attachment failed:', String(diagnosticError).slice(0, 512));
    }
    throw error;
  } finally { await page.close(); await fixture.stop(passed); }
});
