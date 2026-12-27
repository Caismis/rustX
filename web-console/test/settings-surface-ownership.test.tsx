import { chooseOption } from './settings-harness';
import { providerAction } from './settings-harness';
import { waitForSettingsSave } from './settings-harness';
import {openResourceModule} from './settings-harness';
import { sourceReceipt } from './fixture';
// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { settingsTransactionOwners } from '../src/app/settings/Settings';
import { waitForSettingsRevision, observedRevision, openResourceRow, openSettingsPage, renderEditor, settingsReady, showSettings, enableWorkspaceCustomization, followGlobalSettings, SettingsSurface } from './settings-harness';
import { UnitForm } from '../src/app/settings/forms/bridge';
import type { WriteOutcome } from '../src/app/settings/machines/port';
import { SessionConfiguration } from '../src/app/SessionConfiguration';
import { userSettingsTarget, workspaceSettingsTarget } from '../src/app/settings/projection';
import { OutcomeUncertain } from '../src/client/errors';
import type { ConfigurationApplication, SourceSettings, SourceTarget } from '../../protocol/app-server/v105';
import { cfg3Application, cfg3Source } from './cfg3-data';
import { cfg3Client, cfg3Host, cfg3Session } from './cfg3-fixture';
afterEach(cleanup);

const sourcesReads = (s: ReturnType<typeof cfg3Client>) => s.request.mock.calls.filter(([op]) => op.method === 'configuration/sourcesRead');
const writes = (s: ReturnType<typeof cfg3Client>) => s.request.mock.calls.filter(([op]) => op.method === 'configuration/sourceWrite');
const readTarget = (op: { params: unknown }) => (op.params as { target: { kind: string; directory?: string } }).target;
const writeTarget = (op: { params: unknown }) => (op.params as { target: { kind: string; directory?: string } }).target;
const footerSave = () => screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
async function savePage(s: ReturnType<typeof cfg3Client>) {
  expect(writes(s)).toHaveLength(0);
  expect(footerSave().disabled).toBe(false);
  fireEvent.click(footerSave());
}

it('S1-01 User Settings opens with zero Sessions and zero Workspaces without hidden runtime allocation', async () => {
  const s = cfg3Client(); s.state.views = {}; s.state.sessions = [];
  render(<SettingsSurface client={s.client} target={userSettingsTarget} />);
  await waitForSettingsRevision('user-1');
  expect(sourcesReads(s)).toHaveLength(1);
  expect(sourcesReads(s)[0][0]).toEqual({ method: 'configuration/sourcesRead', params: { target: { kind: 'user' } } });
  const names = s.request.mock.calls.map(([op]) => op.method);
  expect(names.some(name => ['thread/start', 'thread/resume', 'session/effectiveConfiguration', 'turn/start', 'configuration/reconcile'].includes(name))).toBe(false);
  expect(screen.queryByLabelText('Configuration owner')).toBeNull();
});

it('S1-02 Workspace Settings stays bound to its exact target across Session focus and fences a revoked target without rerouting the draft', async () => {
  const s = cfg3Client(); const host = cfg3Host(s); const configure = host.configureWorkspace!;
  let revoked = false; host.configureWorkspace = (...args) => revoked ? Promise.reject(new Error('Workspace unregistered or unauthorized')) : configure(...args);
  const ui = render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'Workspace A')} host={host} />);
  await waitForSettingsRevision('workspace-1');
  expect(screen.getByRole('button', { name: /^A$/ })).toBeTruthy();
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  enableWorkspaceCustomization();
  await chooseOption('Exposure for read', 'Direct', screen);
  s.state.views = {};
  ui.rerender(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'Workspace A')} host={host} />);
  await waitFor(() => expect(screen.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('direct'));
  expect(sourcesReads(s).every(([op]) => readTarget(op).kind === 'workspace' && readTarget(op).directory === '/workspace/A')).toBe(true);
  revoked = true;
  fireEvent.click(screen.getByRole('button', { name: 'Reload configuration' }));
  await screen.findByRole('alert');
  expect(screen.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('direct');
  expect(writes(s)).toHaveLength(0);
  expect(s.request.mock.calls.every(([op]) => op.method !== 'configuration/sourceWrite' || writeTarget(op).kind === 'workspace')).toBe(true);
});

async function inheritedTools(s: ReturnType<typeof cfg3Client>) {
  s.source.user.authored = { agent: { tools: { native: { read: 'direct' } } } };
  s.source.resolved = s.source.user.authored as never;
  s.source.provenance = { 'agent.tools.native': { kind: 'user', document: '/bound/rustx.toml', base: '/bound' } };
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await waitForSettingsRevision('workspace-1');
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  enableWorkspaceCustomization();
  return within(screen.getByRole('form', { name: 'Built-in tools' }));
}

it('S1-04 an inherited unit displays the native effective value and authors nothing', async () => {
  const s = cfg3Client(); const form = await inheritedTools(s);
  expect(form.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('direct');
  expect(form.getByRole('combobox', { name: 'Exposure for write' }).getAttribute('data-value')).toBe('disabled');
  expect(screen.getByRole('form', { name: 'Built-in tools' }).dataset.authored).toBe('absent');
  expect(screen.getByRole('form', { name: 'Built-in tools' }).dataset.effective).toBe('available');
  expect((screen.getByRole('form', { name: 'Built-in tools' }) as HTMLFormElement).dataset.draft ?? '').toBe('');
});

it('S1-04 opening an inherited unit and saving without an edit writes nothing', async () => {
  const s = cfg3Client(); await inheritedTools(s);
  expect(footerSave().disabled).toBe(true);
  fireEvent.submit(screen.getByRole('form', { name: 'Built-in tools' }));
  await waitFor(() => expect(sourcesReads(s).length).toBeGreaterThanOrEqual(1));
  expect(writes(s)).toHaveLength(0);
});

it('S1-04 an explicit edit authors exactly the edited unit', async () => {
  const s = cfg3Client(); const form = await inheritedTools(s);
  await chooseOption('Exposure for write', 'Direct', form);
  expect((screen.getByRole('form', { name: 'Built-in tools' }) as HTMLFormElement).dataset.draft).toBe('true');
  await savePage(s);
  await waitFor(() => expect(writes(s)[0][0]).toMatchObject({ params: { target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'workspace-1', mutation: { kind: 'config', mutation: { unit: 'native_tools', authored: { write: 'direct' } } } } }));
  expect(writes(s)).toHaveLength(1);
});

it('S1-04 turning Follow global settings off then authoring an explicit denial writes disabled and never null', async () => {
  const s = cfg3Client(); const form = await inheritedTools(s);
  expect(form.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('direct');
  await chooseOption('Exposure for read', 'Disabled', form);
  expect(form.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('disabled');
  await savePage(s);
  await waitFor(() => expect(writes(s)[0][0]).toMatchObject({ params: { expected_revision: 'workspace-1', mutation: { kind: 'config', mutation: { unit: 'native_tools', authored: { read: 'disabled' } } } } }));
  expect((writes(s)[0][0].params as { mutation: { mutation: { authored: unknown } } }).mutation.mutation.authored).toEqual({ read: 'disabled' });
  expect(writes(s)).toHaveLength(1);
});

it('S1-04 an inherited unit offers no Use global default, because there is no Workspace override to remove', async () => {
  const s = cfg3Client(); const form = await inheritedTools(s);
  expect(form.queryByRole('button', { name: /Use global default/ })).toBeNull();
  expect(form.queryByRole('button', { name: /^Remove Built-in tools/ })).toBeNull();
  expect(screen.getByRole('switch', { name: 'Follow global settings' }).getAttribute('aria-checked')).toBe('false');
  expect(writes(s)).toHaveLength(0);
});

it('S1-04 Follow global settings removes a real Workspace override through exact CAS and returns to the native inherited value', async () => {
  const s = cfg3Client(async (op, source) => {
    if (op.method === 'configuration/sourceWrite') {
      delete source.workspace!.authored!.agent;
      source.user.authored = { agent: { tools: { native: { read: 'direct' } } } };
      source.resolved = source.user.authored as never;
      source.provenance = { 'agent.tools.native': { kind: 'user', document: '/bound/rustx.toml', base: '/bound' } };
    }
  });
  s.source.resolved = { agent: { tools: { native: { bash: 'direct' } } } } as never;
  s.source.provenance = { 'agent.tools.native': { kind: 'workspace', document: '/workspace/rustx.toml', base: '/workspace' } };
  s.source.workspace!.authored = { agent: { tools: { native: { bash: 'direct' } } } };
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await waitForSettingsRevision('workspace-1');
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  const before = within(screen.getByRole('form', { name: 'Built-in tools' }));
  expect(before.getByRole('combobox', { name: 'Exposure for bash' }).getAttribute('data-value')).toBe('direct');
  expect(screen.getByRole('form', { name: 'Built-in tools' }).dataset.authored).toBe('present');
  followGlobalSettings();
  fireEvent.click(screen.getByRole('button', { name: 'Clear workspace overrides' }));
  expect(screen.queryByRole('form', { name: 'Built-in tools' })).toBeNull();
  await waitFor(() => expect(writes(s)[0][0]).toMatchObject({ params: { target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'workspace-1', mutation: { kind: 'config', mutation: { unit: 'native_tools', authored: null } } } }));
  await waitForSettingsRevision('saved-2');
  expect(footerSave().disabled).toBe(true);
  expect(screen.getByRole('switch', { name: 'Follow global settings' }).getAttribute('aria-checked')).toBe('true');
  expect(writes(s)).toHaveLength(1);
  enableWorkspaceCustomization();
  const after = within(screen.getByRole('form', { name: 'Built-in tools' }));
  await waitFor(() => expect(after.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('direct'));
  expect(after.getByRole('combobox', { name: 'Exposure for bash' }).getAttribute('data-value')).toBe('disabled');
  expect(screen.getByRole('form', { name: 'Built-in tools' }).dataset.authored).toBe('absent');
});

it.each([
  ['an explicit empty map', { agent: { tools: { native: {} } } }, ['Tools & Permissions'], 'Built-in tools'],
  ['an explicit false', { agent: { context: { time: { enabled: false } } } }, ['Advanced'], 'Context'],
  ['an explicit empty object', { agent: { context: { time: {} } } }, ['Advanced'], 'Context'],
] as const)('S1-04 %s is an authored Workspace override, never an absent one', async (_label, authored, section, unit) => {
  const s = cfg3Client();
  s.source.workspace!.authored = authored as never;
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await waitForSettingsRevision('workspace-1');
  for (const tab of section) fireEvent.click(screen.getByRole('tab', { name: tab }));
  expect(screen.getByRole('switch', { name: 'Follow global settings' }).getAttribute('aria-checked')).toBe('false');
  expect(screen.getByRole('form', { name: unit }).dataset.authored).toBe('present');
  expect(writes(s)).toHaveLength(0);
});

it('S1-04 an explicitly empty global instructions file is still authored', async () => {
  const s = cfg3Client();
  s.source.global_guidance = { path: '/home/user/rustx/.agents/AGENTS.md', revision: 'guidance-1', authored: '' };
  render(<SettingsSurface client={s.client} target={userSettingsTarget} />);
  await waitForSettingsRevision('user-1');
  fireEvent.click(screen.getByRole('tab', { name: 'Agent' }));
  const form = screen.getByRole('form', { name: 'Global instructions' });
  expect(form.dataset.authored).toBe('present');
  expect(within(form).getByRole('textbox', { name: 'Global instructions' })).toHaveProperty('value', '');
  expect((form as HTMLElement).dataset.draft ?? '').toBe('');
  expect(writes(s)).toHaveLength(0);
});

it('S1-04 an invalid Workspace document offers no unit editor and no removal, because native cannot mutate a document it cannot parse', async () => {
  const s = cfg3Client();
  s.source.workspace = { path: '/workspace/rustx.toml', revision: 'workspace-1', authored: null, diagnostic: 'invalid rustx.toml' };
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await screen.findByText(/invalid rustx\.toml/);
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  expect(screen.queryByRole('form', { name: 'Built-in tools' })).toBeNull();
  expect(screen.queryByRole('button', { name: /Use global default/ })).toBeNull();
  expect(writes(s)).toHaveLength(0);
});

it('S1-04 an authored Workspace override is displayed and reported as an override, not as inheritance', async () => {
  const s = cfg3Client();
  s.source.resolved = { agent: { tools: { native: { bash: 'direct' } } } } as never;
  s.source.provenance = { 'agent.tools.native': { kind: 'workspace', document: '/workspace/rustx.toml', base: '/workspace' } };
  s.source.workspace!.authored = { agent: { tools: { native: { bash: 'direct' } } } };
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await waitForSettingsRevision('workspace-1');
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  const form = within(screen.getByRole('form', { name: 'Built-in tools' }));
  expect(form.getByRole('combobox', { name: 'Exposure for bash' }).getAttribute('data-value')).toBe('direct');
  expect(screen.getByRole('form', { name: 'Built-in tools' }).dataset.authored).toBe('present');
  expect(form.queryByRole('button', { name: 'Override Built-in tools' })).toBeNull();
  expect((screen.getByRole('form', { name: 'Built-in tools' }) as HTMLFormElement).dataset.draft ?? '').toBe('');
});

it('S1-13 an unresolvable configuration never presents the effective value as Unset or a default', async () => {
  const s = cfg3Client();
  s.source.resolved = null;
  s.source.prospective_diagnostic = 'Source cannot be resolved; repair the diagnosed authored document.';
  s.source.user = { path: '/bound/rustx.toml', revision: 'user-1', authored: null, diagnostic: 'invalid rustx.toml; source was not loaded' };
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await waitForSettingsRevision('workspace-1');
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  enableWorkspaceCustomization();
  const form = within(screen.getByRole('form', { name: 'Built-in tools' }));
  expect(screen.getByRole('form', { name: 'Built-in tools' }).dataset.effective).toBe('invalid');
  expect((await screen.findByText(/This setting could not be applied/)).textContent).toContain('Source cannot be resolved');
  expect(screen.getByRole('form', { name: 'Built-in tools' }).querySelector('pre')).toBeNull();
  await chooseOption('Exposure for read', 'Direct', form);
  await savePage(s);
  await waitFor(() => expect(writes(s)[0][0]).toMatchObject({ params: { expected_revision: 'workspace-1', mutation: { kind: 'config', mutation: { unit: 'native_tools', authored: { read: 'direct' } } } } }));
});

it('S1-06 a successful read clears only the relevant read error, never a distinct write failure', async () => {
  let failReads = false, failWrites = false;
  const s = cfg3Client(async op => {
    if (op.method === 'configuration/sourcesRead' && failReads) throw new Error('authoritative read unavailable');
    if (op.method === 'configuration/sourceWrite' && failWrites) throw new Error('native write rejected');
  });
  const host = cfg3Host(s);
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={host} />);
  await waitForSettingsRevision('workspace-1'); fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  enableWorkspaceCustomization();
  await chooseOption('Exposure for read', 'Direct', screen);
  failWrites = true;
  await savePage(s);
  await screen.findByText(/native write rejected/);
  failReads = true;
  fireEvent.click(screen.getByRole('button', { name: 'Reload configuration' }));
  await screen.findByText(/Could not load settings/);
  failReads = false;
  fireEvent.click(screen.getByRole('button', { name: 'Reload configuration' }));
  await waitFor(() => expect(screen.queryByText(/Could not load settings/)).toBeNull());
  expect(screen.getByText(/native write rejected/)).toBeTruthy();
  expect(observedRevision('workspace-1')).toBeTruthy();
});

it('S1-07 a committed save followed by a failed reread is saved plus uncertain, never unsaved', async () => {
  let failReads = false;
  const s = cfg3Client(async op => { if (op.method === 'configuration/sourcesRead' && failReads) throw new Error('authoritative read unavailable'); });
  const host = cfg3Host(s);
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={host} />);
  await waitForSettingsRevision('workspace-1'); fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  enableWorkspaceCustomization();
  await chooseOption('Exposure for read', 'Direct', screen);
  failReads = true;
  await savePage(s);
  await waitForSettingsSave();
  expect(screen.getByText(/Could not load settings/)).toBeTruthy();
  expect(document.querySelector('[data-lifecycle=stale]')).toBeTruthy();
  expect(writes(s)).toHaveLength(1);
});

it('S1-09 a lost write reply rereads authority once and never replays or leaks across targets', async () => {
  let lost = true;
  const s = cfg3Client(async (op, source) => {
    if (op.method === 'configuration/sourceWrite' && lost) { lost = false; source.workspace!.revision = 'committed-1'; throw new OutcomeUncertain(); }
  });
  const host = cfg3Host(s);
  const ui = render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={host} />);
  await waitForSettingsRevision('workspace-1'); fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  enableWorkspaceCustomization();
  await chooseOption('Exposure for read', 'Direct', screen);
  await savePage(s);
  await screen.findByText(/The save result is unknown/);
  await waitFor(() => expect(sourcesReads(s).length).toBeGreaterThanOrEqual(2));
  expect(writes(s)).toHaveLength(1);
  ui.rerender(<SettingsSurface client={s.client} target={userSettingsTarget} host={host} />);
  await waitForSettingsRevision('user-1'); fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  expect(screen.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('disabled');
});

it.each(['before', 'after'] as const)('S1-09 an uncertain save stays uncertain when the connection generation is replaced %s its outcome arrives', async order => {
  let fail!: () => void;
  const held = new Promise<never>((_, reject) => { fail = () => reject(new OutcomeUncertain()); });
  held.catch(() => {});
  const s = cfg3Client(async op => { if (op.method === 'configuration/sourceWrite') return held; });
  render(<SettingsSurface client={s.client} target={userSettingsTarget} />);
  await waitForSettingsRevision('user-1'); fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  await chooseOption('Exposure for read', 'Direct', screen);
  await savePage(s);
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  const outcome = async () => { await act(async () => { fail(); await held.catch(() => {}); }); await screen.findByText(/The save result is unknown/); };
  const replace = async () => {
    const reads = sourcesReads(s).length;
    act(() => s.publish({ generation: 2 }));
    await waitFor(() => expect(sourcesReads(s).length).toBeGreaterThan(reads));
    await waitForSettingsRevision('user-1');
  };
  if (order === 'before') { await replace(); await outcome(); } else { await outcome(); await replace(); }
  expect(screen.getByText(/The save result is unknown/)).toBeTruthy();
  expect(screen.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('direct');
  expect(screen.queryByText(/Source saved/)).toBeNull();
  expect(writes(s)).toHaveLength(1);
});

function failedSession(sources: readonly SourceTarget[]): ConfigurationApplication {
  return { ...cfg3Application(), scope: cfg3Session, sources: [...sources], units: { capabilities: { status: 'failed', diagnostic: 'resource failed' } } };
}

it('S1-10 a Session configuration failure offers one action per native source owner', async () => {
  const open = vi.fn();
  const s = cfg3Client();
  s.source.application = failedSession([{ kind: 'user' }, { kind: 'workspace', directory: '/workspace/A' }]);
  render(<SessionConfiguration client={s.client} view={s.state.views[cfg3Session]} openOwningSettings={open} />);
  await screen.findByText(/could not be applied/);
  expect(s.source.application.scope).toBe(cfg3Session);
  expect(screen.queryByRole('button', { name: /source:/ })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Open User Settings' }));
  expect(open).toHaveBeenLastCalledWith({ kind: 'user' });
  fireEvent.click(screen.getByRole('button', { name: 'Open Workspace Settings — /workspace/A' }));
  expect(open).toHaveBeenLastCalledWith({ kind: 'workspace', directory: '/workspace/A' });
});

it('S1-10 a User-owned Session application offers only User authoring', async () => {
  const open = vi.fn();
  const s = cfg3Client();
  s.source.application = failedSession([{ kind: 'user' }]);
  render(<SessionConfiguration client={s.client} view={s.state.views[cfg3Session]} openOwningSettings={open} />);
  await screen.findByText(/could not be applied/);
  expect(screen.queryByRole('button', { name: /Open Workspace Settings/ })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Open User Settings' }));
  expect(open).toHaveBeenCalledWith({ kind: 'user' });
});

it('S1-10 preparing and adopted states fabricate no candidate and no owner action', async () => {
  const open = vi.fn();
  const s = cfg3Client();
  s.source.application = { ...cfg3Application(), scope: cfg3Session, units: { capabilities: { status: 'preparing' } } };
  render(<SessionConfiguration client={s.client} view={s.state.views[cfg3Session]} openOwningSettings={open} />);
  await waitFor(() => expect(s.request.mock.calls.some(([op]) => op.method === 'session/configuration')).toBe(true));
  expect(screen.queryByLabelText('Session configuration')).toBeNull();
  expect(screen.queryByRole('button', { name: /^Open / })).toBeNull();
  expect(open).not.toHaveBeenCalled();
});

it('S1-12 invalid configuration stays repairable and is not presented as empty or default', async () => {
  const s = cfg3Client(); const host = cfg3Host(s);
  s.source.workspace = { path: '/workspace/rustx.toml', revision: 'workspace-1', authored: null, diagnostic: 'invalid rustx.toml' };
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={host} />);
  await screen.findByText(/invalid rustx\.toml/);
  expect(screen.getByRole('form', { name: 'Repair invalid source' })).toBeTruthy();
  fireEvent.click(screen.getByRole('tab', { name: 'Agent' }));
  expect(screen.getByText(/Structured editing is unavailable because \/workspace\/rustx\.toml violates the source contract/)).toBeTruthy();
  expect(screen.queryByText(/Inherited — no Workspace override/)).toBeNull();
  expect(screen.queryByText(/Native default — no authored value/)).toBeNull();
  const repair = screen.getByRole('form', { name: 'Repair invalid source' });
  fireEvent.change(repair.querySelector('textarea')!, { target: { value: '[agent]\n' } });
  fireEvent.click(within(repair).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)[0][0]).toMatchObject({ params: { expected_revision: 'workspace-1', mutation: { kind: 'repair_config', document: '[agent]\n' } } }));
});

const SECRET_SENTINEL = 'SECRET_SENTINEL';
const retained = (s: ReturnType<typeof cfg3Client>) => JSON.stringify(settingsTransactionOwners(s.client).map(owner => owner.retainedState()));

it('S1-14 a confirmed Provider literal-secret save drops the submitted payload even when the authoritative reread fails, and settles later without replay', async () => {
  let failReads = false;
  const s = cfg3Client(async (op, source) => {
    if (op.method === 'configuration/sourcesRead' && failReads) throw new Error('authoritative read unavailable');
    if (op.method === 'configuration/sourceWrite') {
      source.workspace!.authored = { providers: { secret: { protocol: 'openai_responses', base_url: 'https://native.invalid', credential: { type: 'literal' } } } };
    }
  });
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await waitForSettingsRevision('workspace-1');
  await openSettingsPage('Models');
  enableWorkspaceCustomization();
  fireEvent.click(screen.getByRole('button', { name: '+ Add Provider' }));
  fireEvent.change(screen.getByLabelText('New Provider identity'), { target: { value: 'secret' } });
  fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
  fireEvent.change(screen.getByLabelText('Base URL'), { target: { value: 'https://native.invalid' } });
  if (!screen.queryByLabelText('API Key')) await providerAction('Use an API Key');
  fireEvent.change(screen.getByLabelText('API Key'), { target: { value: SECRET_SENTINEL } });
  expect(retained(s)).toContain(SECRET_SENTINEL);
  failReads = true;
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitForSettingsSave();
  await screen.findAllByText(/Saved, but the authoritative reread failed/);
  expect(writes(s)).toHaveLength(1);
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  expect(retained(s)).not.toContain(SECRET_SENTINEL);
  expect(document.body.innerHTML).not.toContain(SECRET_SENTINEL);
  expect(retained(s)).toContain('"committed":"saved-2"');
  failReads = false;
  fireEvent.click(screen.getByRole('button', { name: 'Reload configuration' }));
  await waitFor(() => expect(retained(s)).not.toContain('"committed"'));
  expect(retained(s)).not.toContain(SECRET_SENTINEL);
  expect(writes(s)).toHaveLength(1);
  await openSettingsPage('Models');
  expect((screen.getByLabelText('API Key') as HTMLInputElement).placeholder).toContain('API Key saved');
  expect(screen.queryByRole('button', { name: 'Use latest setting' })).toBeNull();
});

it('S1-14 a confirmed MCP environment-reference save drops the submitted payload on the same terms', async () => {
  let failReads = false;
  const s = cfg3Client(async (op, source) => {
    if (op.method === 'configuration/sourcesRead' && failReads) throw new Error('authoritative read unavailable');
    if (op.method === 'configuration/sourceWrite') source.workspace_mcp!.revision = 'mcp-committed';
  });
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await waitForSettingsRevision('workspace-1');
  fireEvent.click(screen.getByRole('tab', { name: 'Extensions' }));
  await openResourceModule('mcp');
  fireEvent.click(screen.getByRole('button',{name:'＋ New MCP server'}));
  fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'search' } });
  fireEvent.change(screen.getByLabelText('Command'), { target: { value: 'search-server' } });
  fireEvent.click(screen.getByRole('button',{name:'Add variable'}));
 fireEvent.change(screen.getByLabelText('Variable name'),{target:{value:'TOKEN'}});
 fireEvent.change(screen.getByLabelText('Environment reference'),{target:{value:'$TOKEN'}});
  expect(retained(s)).toContain('$TOKEN');
  failReads=true;
  fireEvent.click(screen.getByRole('button',{name:'Save'}));
  await screen.findAllByText(/Saved, but the authoritative reread failed/);
  await showSettings();
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  fireEvent.click(await screen.findByRole('button', { name: 'Discard and leave' }));
  await screen.findByRole('tab', { name: 'Tools & Permissions', selected: true });
  expect(retained(s)).not.toContain('$TOKEN');
  expect(retained(s)).toContain('"committed":"mcp-committed"');
  failReads=false;
  fireEvent.click(screen.getByRole('button',{name:'Reload configuration'}));
  await waitFor(() => expect(retained(s)).not.toContain('"committed"'));
  expect(writes(s)).toHaveLength(1);
});

function inheritedCatalog(s: ReturnType<typeof cfg3Client>) {
  s.source.resolved = {
    providers: { transport: { protocol: 'openai_responses', base_url: 'https://user.invalid', credential: { type: 'literal' } } },
    models: { main: { provider: 'transport', id: 'wire', context_window: '128000', max_output_tokens: 8192, capabilities: { input_modalities: ['text'], output_modalities: ['text'], json_schema_output: false } } },
  } as never;
  s.source.provenance = {
    'providers.transport': { kind: 'user', document: '/bound/rustx.toml', base: '/bound' },
    'models.main': { kind: 'user', document: '/bound/rustx.toml', base: '/bound' },
  };
  return render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
}

it('S1-15 an inherited User Provider and Model are discoverable in the Workspace catalog with native provenance', async () => {
  const s = cfg3Client(); inheritedCatalog(s);
  await openSettingsPage('Models');
  await settingsReady();
  enableWorkspaceCustomization();
  expect(screen.getByRole('button', { name: 'transport →' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: '+ Add Provider' }));
  fireEvent.change(screen.getByLabelText('New Provider identity'), { target: { value: 'transport' } });
  expect((screen.getByRole('button', { name: 'Continue' }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await openResourceRow('transport');
  expect(screen.getByText('Using global settings.')).toBeTruthy();
  expect(screen.getByRole('listitem', { name: 'main' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: /^(?:\+ )?Add Model$/ }));
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'wire' } });
  fireEvent.submit(screen.getByRole('form', { name: 'Add Model' }));
  await screen.findByText(/This configuration name already exists/);
  expect(writes(s)).toHaveLength(0);
});

it('S1-15 viewing an inherited identity authors nothing and writes nothing', async () => {
  const s = cfg3Client(); inheritedCatalog(s);
  await openSettingsPage('Models');
  await settingsReady();
  enableWorkspaceCustomization();
  await openResourceRow('transport');
  fireEvent.click(within(screen.getByRole('listitem', { name: 'main' })).getByRole('button', { name: 'Edit Model' }));
  const model = within(await screen.findByRole('form', { name: 'Model main' }));
  expect((screen.getByLabelText('Model ID') as HTMLInputElement).value).toBe('wire');
  expect(screen.getByRole('form', { name: 'Model main' }).dataset.authored).toBe('absent');
  expect((model.getByRole('button', { name: 'Save Model main' }) as HTMLButtonElement).disabled).toBe(true);
  expect(model.queryByRole('button', { name: /Use global default/ })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  const provider = within(screen.getByRole('form', { name: 'Provider transport' }));
  expect((provider.getByLabelText('Base URL') as HTMLInputElement).matches(':disabled')).toBe(true);
  expect((provider.getByLabelText('API Key') as HTMLInputElement).value).toBe('');
  expect(screen.queryByText(/Native effective Provider transport/)).toBeNull();
  expect(provider.queryByRole('button', { name: 'Save Provider transport' })).toBeNull();
  expect(writes(s)).toHaveLength(0);
});

it('S1-15 an explicit Workspace Provider override authors only that unit and never copies the inherited credential', async () => {
  const s = cfg3Client(); inheritedCatalog(s);
  await openSettingsPage('Models');
  await settingsReady();
  enableWorkspaceCustomization();
  await openResourceRow('transport');
  await providerAction('Customize');
  fireEvent.change(screen.getByLabelText('Base URL'), { target: { value: 'https://workspace.invalid' } });
  await providerAction('Use an environment variable');
  fireEvent.change(screen.getByLabelText('Environment variable'), { target: { value: 'WORKSPACE_KEY' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)[0][0]).toMatchObject({ params: { target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'workspace-1', mutation: { kind: 'config', mutation: { unit: 'provider', id: 'transport', authored: { protocol: 'openai_responses', base_url: 'https://workspace.invalid', credential: { kind: 'environment', variable: 'WORKSPACE_KEY' } } } } } }));
  expect(writes(s)).toHaveLength(1);
  expect(JSON.stringify(writes(s)[0][0])).not.toContain('retain');
  expect(JSON.stringify(writes(s)[0][0])).not.toContain('user.invalid');
  expect(JSON.stringify(writes(s)[0][0])).not.toContain('models');
});

it('S1-15 global MCP and named Agent cards are reachable from the Workspace and edit their authored scope', async () => {
  const s = cfg3Client();
  s.source.prospective_resources = {
    definitions: [
      { family: 'mcp', name: 'search', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/mcp.toml' } },
      { family: 'mcp', name: 'local', valid: true, location: { scope: 'workspace', path: '/workspace/.agents/mcp.toml' } },
      { family: 'agent', name: 'reviewer', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/agents/reviewer.toml' } },
    ],
    resource_diagnostics: [], agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [],
  } as never;
  s.source.workspace_mcp!.authored = { local: { definition: { type: 'stdio', command: 'local-server' }, retained_env: [], retained_headers: [] } };
  s.source.agents = [{ scope: 'user', name: 'reviewer', source: {
    path: '/home/user/rustx/.agents/agents/reviewer.toml', revision: 'reviewer-1', authored: { description: 'Global reviewer' },
  } }];
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await settingsReady();
  await openSettingsPage('Extensions');
  await openResourceModule('mcp');
  expect(within(screen.getByRole('group', { name: 'Workspace' })).getByRole('listitem', { name: 'local' })).toBeTruthy();
  expect(within(screen.getByRole('group',{name:'Available from Global'})).getByRole('listitem',{name:'search'})).toBeTruthy();
  await openSettingsPage('Extensions');
  await openResourceModule('subagents');
  await openResourceRow('reviewer');
  const reviewer = within(screen.getByRole('form', { name: 'Agent reviewer' }));
  expect((reviewer.getByLabelText('When to use') as HTMLInputElement).value).toBe('Global reviewer');
  expect((reviewer.getByLabelText('When to use') as HTMLInputElement).matches(':disabled')).toBe(false);
  expect(writes(s)).toHaveLength(0);
});

/** Author one Provider whose credential is a literal secret, and hold the whole
 * Product Host write response after native `sourceWrite` has definitively
 * committed. The barrier is a deferred promise, never a timer. */
async function heldSecretSave(s: ReturnType<typeof cfg3Client>) {
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  const host = cfg3Host(s);
  const configure = host.configureWorkspace!;
  host.configureWorkspace = async (id, endpoint, operation) => {
    const outcome = await configure(id, endpoint, operation);
    if (operation.kind === 'write') await held;
    return outcome;
  };
  const ui = render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'Workspace A')} host={host} />);
  await waitForSettingsRevision('workspace-1');
  await openSettingsPage('Models');
  enableWorkspaceCustomization();
  fireEvent.click(screen.getByRole('button', { name: '+ Add Provider' }));
  fireEvent.change(screen.getByLabelText('New Provider identity'), { target: { value: 'secret' } });
  fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
  fireEvent.change(screen.getByLabelText('Base URL'), { target: { value: 'https://native.invalid' } });
  if (!screen.queryByLabelText('API Key')) await providerAction('Use an API Key');
  fireEvent.change(screen.getByLabelText('API Key'), { target: { value: SECRET_SENTINEL } });
  expect(retained(s)).toContain(SECRET_SENTINEL);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  return { ui, host, release: async () => { await act(async () => { release(); await held; }); } };
}
const commitsProvider = async (op: { method: string }, source: SourceSettings) => {
  if (op.method === 'configuration/sourceWrite') source.workspace!.authored = { providers: { secret: { protocol: 'openai_responses', base_url: 'https://native.invalid', credential: { type: 'literal' } } } };
};

it('S1-16 a definitive acknowledgement outlives the whole Settings surface and retires the submitted secret-bearing transaction', async () => {
  const s = cfg3Client(commitsProvider);
  const { ui, host, release } = await heldSecretSave(s);
  // The whole Settings surface unmounts, including its editor section, while
  // the definitive acknowledgement is still in flight.
  ui.unmount();
  await release();
  await waitFor(() => expect(retained(s)).toContain('"committed":"saved-2"'));
  expect(retained(s)).not.toContain(SECRET_SENTINEL);
  expect(retained(s)).not.toContain('"draft"');
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'Workspace A')} host={host} />);
  await waitForSettingsRevision('saved-2');
  await waitFor(() => expect(retained(s)).not.toContain('"committed"'));
  expect(retained(s)).not.toContain(SECRET_SENTINEL);
  expect(document.body.innerHTML).not.toContain(SECRET_SENTINEL);
  await openSettingsPage('Models');
  await openResourceRow('secret');
  expect((screen.getByLabelText('API Key') as HTMLInputElement).placeholder).toContain('API Key saved');
  expect(screen.queryByText(/Source revision changed/)).toBeNull();
  expect(screen.queryByRole('button', { name: 'Use latest setting' })).toBeNull();
  expect(writes(s)).toHaveLength(1);
});

it('S1-16 an acknowledgement from the retired authority settles its own transaction and never reaches the replacement', async () => {
  const s = cfg3Client(commitsProvider);
  const { ui, host, release } = await heldSecretSave(s);
  const submitting = settingsTransactionOwners(s.client);
  expect(submitting).toHaveLength(1);
  ui.unmount();
  s.publish({ authorityRevision: (s.state.authorityRevision ?? 0) + 1 });
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'Workspace A')} host={host} />);
  await waitForSettingsRevision();
  const replacement = settingsTransactionOwners(s.client).filter(owner => !submitting.includes(owner));
  expect(replacement).toHaveLength(1);
  await release();
  await waitFor(() => expect(JSON.stringify(submitting[0].retainedState())).toContain('"committed"'));
  expect(replacement[0].retainedState()).toEqual([]);
  expect(JSON.stringify(replacement[0].retainedState())).not.toContain(SECRET_SENTINEL);
  expect(JSON.stringify(submitting[0].retainedState())).not.toContain(SECRET_SENTINEL);
  expect(writes(s)).toHaveLength(1);
});

function gate<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(res => { resolve = res; });
  return { promise, resolve };
}

it('S1-35 while the page save holds the target mutation barrier every other unit stays editable, and no further submission is available until the post-commit observation', async () => {
  const committed = cfg3Source(); committed.user.revision = 'user-2';
  const write = gate<WriteOutcome>(), reread = gate<SourceSettings>();
  const source = cfg3Source();
  const { writes: submitted } = await renderEditor(<>
    <UnitForm title="Tools" blank="" revision="user-1"
      mutation={value => ({ kind: 'config', mutation: { unit: 'native_tools', authored: value === null ? null : { [value]: 'direct' } } })}>
      {(value, change) => <label>Tool<input value={value} onChange={event => change(event.target.value)} /></label>}
    </UnitForm>
    <UnitForm title="Status" blank="" authored="off" revision="user-1"
      mutation={value => ({ kind: 'config', mutation: { unit: 'time', authored: value === null ? null : { enabled: value === 'on' } } })}>
      {(value, change) => <label>Status<input value={value} onChange={event => change(event.target.value)} /></label>}
    </UnitForm>
  </>, { source, context: source, write: () => write.promise, reread: () => reread.promise });
  const tools = within(screen.getByRole('form', { name: 'Tools' }));
  const status = within(screen.getByRole('form', { name: 'Status' }));
  const saveStatus = () => screen.getByRole('button', { name: /^(?:Save|Saving…)$/ }) as HTMLButtonElement;
  fireEvent.change(tools.getByLabelText('Tool'), { target: { value: 'read' } });
  fireEvent.change(status.getByLabelText('Status'), { target: { value: 'on' } });
  expect(saveStatus().disabled).toBe(false);
  fireEvent.click(saveStatus());
  await waitFor(() => expect(submitted).toHaveBeenCalledTimes(1));
  await waitFor(() => expect(saveStatus().disabled).toBe(true));
  const statusInput = status.getByLabelText('Status') as HTMLInputElement;
  expect(statusInput.disabled).toBe(false);
  fireEvent.change(statusInput, { target: { value: 'on!' } });
  expect(statusInput.value).toBe('on!');
  fireEvent.click(saveStatus());
  expect(submitted).toHaveBeenCalledTimes(1);
  await act(async () => { write.resolve({ acknowledgement: sourceReceipt(committed) }); });
  expect(screen.getByRole('button', { name: 'Saving…' })).toBeTruthy();
  await act(async () => { reread.resolve(structuredClone(committed)); });
  await waitFor(() => expect(submitted).toHaveBeenCalledTimes(2));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Save' })).toBeTruthy());
  expect(status.getByLabelText('Status')).toBe(statusInput);
});
