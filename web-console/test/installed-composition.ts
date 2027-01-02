import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { chromium, expect } from '@playwright/test';
import { chooseWorkspace, enableWorkspaceCustomization, openSettingsPage, openWorkspaceSettings, returnHome, savePage, selectedSessionId } from './e2e/shell-actions.ts';

const [url, runtime, workspace, mode, clientBinary, bootstrap, physical, scratch] = process.argv.slice(2);
if (!url || !runtime || !workspace || !clientBinary || !['local', 'resumed', 'fresh', 'remote'].includes(mode)) {
  throw new Error('Expected the startup URL, runtime path, Workspace and picker mode');
}
let remoteClient: ChildProcess | undefined;
if (mode === 'remote') {
  if (!clientBinary || !bootstrap || !physical || !scratch) throw new Error('Expected the isolated Client fixture paths');
  remoteClient = spawn('/usr/bin/bwrap', [
    '--die-with-parent', '--ro-bind', '/', '/', '--dev', '/dev', '--tmpfs', scratch,
    '--bind', physical, workspace, '--chdir', workspace,
    '--', clientBinary, '--binding-file', bootstrap,
  ], { env: { ...process.env, HOME: workspace, TMPDIR: scratch }, stdio: ['ignore', 'ignore', 'inherit'] });
}
async function stopRemoteClient() {
  if (!remoteClient || remoteClient.exitCode !== null || remoteClient.signalCode !== null) return;
  const exited = once(remoteClient, 'exit');
  remoteClient.kill('SIGTERM');
  await exited;
}
const rootLabel = 'workspace';
function clientProcesses(executable: string, instance: string): number[] {
  const processes: number[] = [];
  const rows = execFileSync('ps', ['-axww', '-o', 'pid=,command='], { encoding: 'utf8' }).split('\n');
  const prefix = `${executable} --binding-file `;
  for (const row of rows) {
    const match = /^\s*(\d+)\s+(.*)$/.exec(row);
    if (!match || !match[2].startsWith(prefix)) continue;
    const binding = match[2].slice(prefix.length).split(/ --(?:mcp-env|tls-ca-file) /, 1)[0];
    let record: Buffer;
    try {
      record = readFileSync(binding);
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
  if (mode === 'local' || mode === 'resumed') await expect(root).toBeVisible({ timeout: 20_000 });

  const path = dialog.getByRole('textbox', { name: 'Absolute path' });
  const clientHome = mode === 'remote' ? workspace : join(dirname(workspace), 'home');
  const state = join(dirname(runtime), 'browser-session.json');
  const machineMarker = join(runtime, 'execution-pending', createHash('sha256').update('ses_00000000-0000-7000-8000-000000000000').digest('hex') + '.json');
  const row = (id: string) => page.locator(`button[data-session-id="${id}"]`);
  function machine() {
    const { instance } = JSON.parse(readFileSync(machineMarker, 'utf8'));
    const processes = clientProcesses(clientBinary!, instance);
    expect(processes).toHaveLength(1);
    return { instance, processes };
  }
  async function registerDirectory() {
    const registration = page.waitForResponse(response =>
      new URL(response.url()).pathname === '/product-host/register-workspace'
      && response.request().method() === 'POST');
    await dialog.getByRole('button', { name: 'Add folder', exact: true }).click();
    const receipt = await registration;
    expect(receipt.ok(), await receipt.text()).toBe(true);
    await expect(dialog).toHaveCount(0);
  }
  async function addDirectory(directory: string) {
    await add.click();
    await page.getByRole('tab', { name: 'Existing folder' }).click();
    await expect(path).toHaveValue(clientHome);
    await path.fill(directory);
    await dialog.getByRole('button', { name: 'Go', exact: true }).click();
    await expect(dialog.getByRole('list', { name: directory, exact: true })).toBeVisible();
    await registerDirectory();
  }
  async function mkdir(name: string) {
    await dialog.getByRole('button', { name: 'New folder', exact: true }).click();
    await dialog.getByRole('textbox', { name: 'Folder name' }).fill(name);
    await dialog.getByRole('button', { name: 'Create folder', exact: true }).click();
  }
  async function toolTurn(name: string, cwd: string, physicalCwd = cwd) {
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill(`exercise ${name}`);
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText(`Installed tools complete for ${name}`, { exact: true })).toBeVisible({ timeout: 40_000 });
    await expect(page.getByRole('button', { name: 'Regenerate', exact: true }).last()).toBeEnabled();
    expect(readFileSync(join(physicalCwd, 'written.txt'), 'utf8')).toBe(`write-${name}\n`);
    expect(readFileSync(join(physicalCwd, 'bash-cwd.txt'), 'utf8').trim()).toBe(cwd);
  }
  async function remove(id: string) {
    await returnHome(page);
    await row(id).hover();
    await page.getByRole('treeitem').filter({has: row(id)}).getByRole('button', { name: 'Delete Session', exact: true }).click();
    await page.getByRole('dialog', { name: 'Delete this session?' }).getByRole('button', { name: 'Delete', exact: true }).click();
    await expect(row(id)).toHaveCount(0);
  }

  const project = join(workspace, 'project');
  if (mode === 'fresh' || mode === 'remote') {
    const remote = mode === 'remote';
    const name = remote ? 'web-isolated' : 'web-fresh';
    const start = join(clientHome, 'client-only');
    const realHome = remote ? physical! : clientHome;
    mkdirSync(join(realHome, 'client-only'));
    await expect(async () => {
      if (await dialog.isVisible()) await dialog.getByRole('button', { name: 'Close dialog' }).click();
      await add.click();
      await page.getByRole('tab', { name: 'Existing folder' }).click();
      await expect(path).toHaveValue(clientHome, { timeout: 1_000 });
    }).toPass({ timeout: 20_000 });
    await expect(dialog.getByRole('button', { name: 'server-only', exact: true })).toHaveCount(0);
    await dialog.getByRole('button', { name: 'client-only', exact: true }).click();
    await expect(path).toHaveValue(start);
    const parent = remote ? join(clientHome, 'shared') : start;
    const physicalParent = remote ? join(realHome, 'shared') : join(realHome, 'client-only');
    if (remote) {
      expect(existsSync(start)).toBe(false);
      await dialog.getByRole('button', { name: 'Up one level' }).click();
      await dialog.getByRole('button', { name: 'shared', exact: true }).click();
      await expect(path).toHaveValue(parent);
      await expect(dialog.getByRole('button', { name, exact: true })).toHaveCount(0);
    }
    await mkdir(name);
    const cwd = join(parent, name);
    const physicalCwd = join(physicalParent, name);
    await expect(path).toHaveValue(cwd);
    await registerDirectory();
    await expect(sidebar.getByRole('button', { name: `Select Workspace ${name}`, exact: true })).toBeVisible();
    await expect(page.locator('button[data-session-id]')).toHaveCount(0);
    await openWorkspaceSettings(page, name);
    const settings = page.getByRole('region', { name: 'Settings', exact: true });
    await openSettingsPage(page, 'Tools & Permissions');
    await settings.getByText('Available tools', { exact: true }).click();
    await expect(settings.getByText('grep', { exact: true })).toBeVisible();
    await openSettingsPage(page, 'Advanced');
    await enableWorkspaceCustomization(page);
    await settings.getByRole('switch', { name: 'Time contributor', exact: true }).check();
    await savePage(settings);
    expect(readFileSync(join(physicalCwd, 'rustx.toml'), 'utf8')).toMatch(/\[agent\.context\.time\]\s*enabled = true/);
    await expect(page.locator('button[data-session-id]')).toHaveCount(0);

    const skill = join(physicalCwd, '.agents/skills/installed-guide');
    mkdirSync(skill, { recursive: true });
    writeFileSync(join(skill, 'SKILL.md'), '---\nname: installed-guide\ndescription: Installed Workspace guide.\n---\nClient Workspace guide.\n');
    writeFileSync(join(physicalCwd, 'seed.txt'), `seed-${name}\n`);
    await chooseWorkspace(page, name);
    await toolTurn(name, cwd, physicalCwd);
    expect(await selectedSessionId(page)).toBeTruthy();
    await page.getByRole('button', { name: 'Skills', exact: true }).click();
    const skills = page.getByRole('region', { name: 'Skills', exact: true });
    await skills.getByRole('tab', { name: 'Workspace', exact: true }).click();
    await expect(skills.getByRole('listitem', { name: 'installed-guide', exact: true })).toBeVisible();
    await expect(skills).toHaveAttribute('data-catalog-authority', 'client');
    await skills.getByRole('button', { name: 'installed-guide', exact: true }).click();
    await expect(page.getByRole('dialog', { name: 'installed-guide', exact: true })).toContainText('Client Workspace guide.');
    await page.keyboard.press('Escape');

    if (remote) {
      const decoy = join(cwd, 'rustx.toml');
      expect(readFileSync(decoy, 'utf8')).toBe('server-decoy [\n');
      expect(existsSync(join(cwd, 'written.txt'))).toBe(false);
      await returnHome(page);
      await add.click();
      await page.getByRole('tab', { name: 'Existing folder' }).click();
      await expect(path).toHaveValue(clientHome);
      await stopRemoteClient();
      let mkdirRequests = 0;
      page.on('request', request => {
        if (new URL(request.url()).pathname === '/product-host/create-directory') mkdirRequests++;
      });
      const response = page.waitForResponse(reply =>
        new URL(reply.url()).pathname === '/product-host/create-directory'
        && reply.request().method() === 'POST', { timeout: 40_000 });
      await mkdir('disconnected');
      expect((await response).ok()).toBe(false);
      await expect(dialog.getByText('The execution Client is unavailable.', { exact: true })).toBeVisible({ timeout: 40_000 });
      await expect(dialog.getByRole('button', { name: 'Check folder', exact: true })).toBeEnabled();
      expect(mkdirRequests).toBe(1);
      expect(existsSync(join(workspace, 'disconnected'))).toBe(false);
      expect(existsSync(join(realHome, 'disconnected'))).toBe(false);
    }
  } else if (mode === 'resumed') {
    const original = JSON.parse(readFileSync(state, 'utf8'));
    expect(clientProcesses(clientBinary, original.instance)).toEqual([]);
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
    await expect(page.getByRole('dialog', { name: 'installed-guide', exact: true })).toContainText('Private Client catalog marker.');
    await page.keyboard.press('Escape');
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
  try { await browser.close(); }
  finally { await stopRemoteClient(); }
}
