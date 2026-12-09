/** The extracted Web bundle, with neither test routes nor a substitute Host. */
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { chromium, expect } from '@playwright/test';
import { chooseWorkspace, returnHome, selectedSessionId } from './e2e/shell-actions.ts';

const [url, runtime, workspace, mode] = process.argv.slice(2);
if (!url || !runtime || !workspace || (mode !== 'granted' && mode !== 'without-roots' && mode !== 'resumed')) {
  throw new Error('Expected the startup URL, runtime path, Workspace and picker mode');
}
const rootLabel = 'workspace';
function clientProcesses(instance: string): number[] {
  const processes: number[] = [];
  const rows = execFileSync('ps', ['-axww', '-o', 'pid=,command='], { encoding: 'utf8' }).split('\n');
  for (const row of rows) {
    const match = /^\s*(\d+)\s+.*\/rustx-execution-client --binding-file (.+?)(?: --(?:mcp-env|tls-ca-file) .*)?$/.exec(row);
    if (!match) continue;
    let record: Buffer;
    try {
      record = readFileSync(match[2]);
    } catch (error) {
      if (['ENOENT', 'EACCES'].includes((error as NodeJS.ErrnoException).code ?? '')) continue;
      throw error;
    }
    if (record.length < 4 || record.readUInt32BE(0) !== record.length - 4) continue;
    if (JSON.parse(record.toString('utf8', 4)).instance === instance) processes.push(Number(match[1]));
  }
  return processes;
}
const browser = await chromium.launch({ executablePath: process.env.RUSTX_INSTALLED_BROWSER_EXECUTABLE });
try {
  const page = await browser.newPage({ locale: 'en-US', viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(20_000);
  await page.addInitScript(() => localStorage.setItem('rustx-locale-v1', 'en'));
  const errors: string[] = [];
  const skillQueries: Array<{ target: { kind: string }; execution_session?: string }> = [];
  page.on('websocket', socket => socket.on('framesent', ({ payload }) => {
    if (typeof payload !== 'string') return;
    const request = JSON.parse(payload);
    if (request.method === 'skills/list' && request.params.target.kind === 'workspace') {
      skillQueries.push(request.params);
    }
  }));
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(url);
  const sidebar = page.getByRole('region', { name: 'Workspaces and Sessions' });
  const add = sidebar.getByRole('button', { name: 'Add Workspace', exact: true });
  const dialog = page.getByRole('dialog', { name: 'Add Workspace', exact: true });
  const root = sidebar.getByRole('button', { name: 'Select Workspace workspace', exact: true });
  await expect(root).toBeVisible({ timeout: 20_000 });

  const state = join(dirname(runtime), 'browser-session.json');
  const machineMarker = join(runtime, 'execution-pending', createHash('sha256').update('ses_00000000-0000-7000-8000-000000000000').digest('hex') + '.json');
  const row = (id: string) => page.locator(`button[data-session-id="${id}"]`);
  function machine() {
    const { instance } = JSON.parse(readFileSync(machineMarker, 'utf8'));
    const processes = clientProcesses(instance);
    expect(processes).toHaveLength(1);
    return { instance, processes };
  }
  async function addDirectory(directory: string) {
    await add.click();
    const path = dialog.getByRole('textbox', { name: 'Absolute path' });
    await expect(path).toHaveValue(join(dirname(workspace), 'home'));
    await path.fill(directory);
    await dialog.getByRole('button', { name: 'Go', exact: true }).click();
    await expect(dialog.getByRole('list', { name: directory, exact: true })).toBeVisible();
    const registration = page.waitForResponse(response =>
      new URL(response.url()).pathname === '/product-host/register-workspace'
      && response.request().method() === 'POST');
    await dialog.getByRole('button', { name: 'Add folder', exact: true }).click();
    const receipt = await registration;
    expect(receipt.ok(), await receipt.text()).toBe(true);
    await expect(dialog).toHaveCount(0);
  }
  async function toolTurn(name: string, cwd: string) {
    await page.getByRole('textbox', { name: 'Message' }).fill(`exercise ${name}`);
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText(`Installed tools complete for ${name}`, { exact: true })).toBeVisible({ timeout: 40_000 });
    await expect(page.getByRole('button', { name: 'Regenerate', exact: true }).last()).toBeEnabled();
    expect(readFileSync(join(cwd, 'written.txt'), 'utf8')).toBe(`write-${name}\n`);
    expect(readFileSync(join(cwd, 'bash-cwd.txt'), 'utf8').trim()).toBe(cwd);
  }
  async function remove(id: string) {
    await returnHome(page);
    await row(id).hover();
    await page.getByRole('treeitem').filter({has: row(id)}).getByRole('button', { name: 'Delete Session', exact: true }).click();
    await page.getByRole('dialog', { name: 'Delete this session?' }).getByRole('button', { name: 'Delete', exact: true }).click();
    await expect(row(id)).toHaveCount(0);
  }

  const project = join(workspace, 'project');
  if (mode === 'without-roots') {
    await root.hover();
    await sidebar.getByRole('button', { name: 'Workspace actions for workspace' }).click();
    await page.getByRole('menuitem', { name: 'Unregister Workspace', exact: true }).click();
    await page.getByRole('dialog', { name: 'Unregister workspace?' }).getByRole('button', { name: 'Unregister', exact: true }).click();
    await expect(root).toHaveCount(0);
    const owner = machine();
    await addDirectory(project);
    await expect(sidebar.getByRole('button', { name: 'Select Workspace project', exact: true })).toBeVisible();
    expect(machine()).toEqual(owner);
  } else if (mode === 'resumed') {
    const original = JSON.parse(readFileSync(state, 'utf8'));
    expect(clientProcesses(original.instance)).toEqual([]);
    const owner = machine();
    expect(owner.instance).not.toBe(original.instance);
    await row(original.id).click();
    await expect(page.getByText('Installed tools complete for web-root', { exact: true })).toBeVisible();
    await toolTurn('web-resume', workspace);
    expect(await selectedSessionId(page)).toBe(original.id);
    await remove(original.id);
    expect(machine()).toEqual(owner);
  } else {
    await addDirectory(project);
    const owner = machine();
    await chooseWorkspace(page, rootLabel);
    await toolTurn('web-root', workspace);
    const first = await selectedSessionId(page);

    // The Home catalog has a Workspace and a draft, with no Session identity.
    await chooseWorkspace(page, rootLabel);
    await expect(page.locator('button[data-session-id][aria-current="page"]')).toHaveCount(0);
    const earlierQueries = skillQueries.length;
    await page.getByRole('button', { name: 'Skills', exact: true }).click();
    const skills = page.getByRole('region', { name: 'Skills', exact: true });
    await skills.getByRole('tab', { name: 'Workspace', exact: true }).click();
    await expect(skills.getByRole('listitem', { name: 'installed-guide', exact: true })).toBeVisible({timeout: 20_000});
    await expect(skills).toHaveAttribute('data-catalog-authority', 'client');
    const queries = skillQueries.slice(earlierQueries);
    expect(queries.length).toBeGreaterThan(0);
    expect(queries.every(query => !query.execution_session)).toBe(true);
    await skills.getByRole('button', { name: 'installed-guide', exact: true }).click();
    const content = page.getByRole('dialog', { name: 'installed-guide', exact: true });
    await expect(content).toContainText('Private Client catalog marker.');
    await content.getByRole('button', { name: 'Close', exact: true }).click();
    expect(machine()).toEqual(owner);

    await chooseWorkspace(page, 'project');
    await toolTurn('web-child', project);
    const second = await selectedSessionId(page);
    expect(first).not.toBe(second);
    expect(machine()).toEqual(owner);

    await returnHome(page);
    await row(first).hover();
    await page.locator(`button[data-session-actions="${first}"]`).click();
    await page.getByRole('menuitem', { name: 'Fork session', exact: true }).click();
    const forkRow = page.locator(`button[data-session-id]:not([data-session-id="${first}"]):not([data-session-id="${second}"])`);
    await expect(forkRow).toBeVisible();
    const forkId = (await forkRow.getAttribute('data-session-id'))!;
    await forkRow.click();
    await toolTurn('web-fork', workspace);
    await remove(forkId);
    await expect(row(first)).toBeVisible();
    expect(machine()).toEqual(owner);
    await remove(second);
    expect(machine()).toEqual(owner);
    expect(readFileSync(join(project, 'written.txt'), 'utf8')).toBe('write-web-child\n');
    writeFileSync(state, JSON.stringify({ id: first, instance: owner.instance }));
  }
  expect(errors).toEqual([]);
} finally {
  await browser.close();
}
