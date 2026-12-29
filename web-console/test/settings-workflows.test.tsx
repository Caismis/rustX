import { standaloneEntries } from '../src/app/resources/shared/inventory';
import { providerAction } from './settings-harness';
import { waitForSettingsSave } from './settings-harness';
import {openResourceModule} from './settings-harness';
import { sourceReceipt } from './fixture';
// @vitest-environment jsdom
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { RuntimeClientSnapshot, Model, Request1, SourceSettings } from '../../protocol/app-server/v108';
type CapabilityInspection = NonNullable<NonNullable<RuntimeClientSnapshot['resources']>['inspection']>;
import { settingsTransactionOwners } from '../src/app/settings/Settings';
import { userSettingsTarget, workspaceSettingsTarget } from '../src/app/settings/projection';
import { OutcomeUncertain, RpcFailure } from '../src/client/errors';
import {
  chooseOption, confirmAction, selectMcpDetailTab, openResourceRow, openSettingsPage, settingsReady, SettingsSurface,
} from './settings-harness';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
afterEach(cleanup);

type Subject = ReturnType<typeof cfg3Client>;
type Write = Extract<Request1, { method: 'configuration/sourceWrite' }>;
const writes = (s: Subject) => s.request.mock.calls.filter(([op]) => op.method === 'configuration/sourceWrite').map(([op]) => op as Write);
const methods = (s: Subject) => s.request.mock.calls.map(([op]) => op.method);
const retained = (s: Subject) => JSON.stringify(settingsTransactionOwners(s.client).map(owner => owner.retainedState()));
const forms = () => screen.queryAllByRole('form').map(form => form.getAttribute('aria-label'));

function deferred<T>() {
  let resolve!: (value: T) => void, reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

const fullModel = (): Model => ({
  provider: 'transport', id: 'wire', context_window: '128000', max_output_tokens: 8192,
  capabilities: { input_modalities: ['text'], output_modalities: ['text'], json_schema_output: false },
  default_profile: 'deep', profiles: { deep: { request_params: { effort: 'high', unset: null } } },
  compat: { responses_storage: 'stateless' },
});

async function user(s: Subject, page?: string) {
  render(<SettingsSurface client={s.client} target={userSettingsTarget} host={cfg3Host(s)} />);
  await settingsReady();
  if (page) await openSettingsPage(page);
}
async function workspace(s: Subject, page?: string) {
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={cfg3Host(s)} />);
  await settingsReady();
  if (page) await openSettingsPage(page);
}

it('S2-02 an edit reached through Provider → Model drill-down replaces the complete typed Model', async () => {
  const s = cfg3Client();
  s.source.user.authored!.models = { main: fullModel() };
  await user(s, 'Models');
  await openResourceRow('transport');
  expect(screen.getByRole('heading', { name: 'transport' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Edit Model main' }));
  expect(screen.getByRole('dialog', { name: 'Model main' })).toBeTruthy();
  fireEvent.change(screen.getByLabelText('Context window'), { target: { value: '256000' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params.mutation).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...fullModel(), context_window: '256000' } } });
});

it('S2-02 a Model added from its Provider names that Provider and is authored as one complete unit', async () => {
  const s = cfg3Client();
  await user(s, 'Models');
  await openResourceRow('transport');
  fireEvent.click(screen.getByRole('button', { name: /^(?:\+ )?Add Model$/ }));
  fireEvent.click(screen.getByRole('button', { name: 'Advanced configuration' }));
  expect(screen.queryByLabelText('Provider identity')).toBeNull();
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'wire-2' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Add Model' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toMatchObject({ expected_revision: 'user-1', mutation: { kind: 'config', mutation: {
    unit: 'model', id: 'transport/wire-2', authored: { provider: 'transport', id: 'wire-2', context_window: '128000', max_output_tokens: 8192 },
  } } });
});

it('S2-02 deleting a Model removes exactly that authored unit after confirmation', async () => {
  const s = cfg3Client();
  s.source.user.authored!.models = { main: fullModel() };
  await user(s, 'Models');
  await openResourceRow('transport');
  fireEvent.click(screen.getByRole('button', { name: 'Edit Model main' }));
  const editor = within(screen.getByRole('dialog', { name: 'Model main' }));
  expect(editor.queryByRole('button', { name: 'Remove Model main' })).toBeNull();
  fireEvent.click(editor.getByRole('button', { name: 'Close' }));
  const row = within(screen.getByRole('listitem', { name: 'main' }));
  fireEvent.click(row.getByRole('button', { name: 'Remove Model main' }));
  fireEvent.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Cancel' }));
  expect(writes(s)).toHaveLength(0);
  await confirmAction('Remove Model main', row);
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params.mutation).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: null } });
});

it('S2-03 saving the default model writes the root_model source unit and sends no Session mutation', async () => {
  const s = cfg3Client();
  s.source.user.authored!.models = { main: fullModel() };
  await user(s, 'Agent');
  const before = methods(s).length;
  const form = screen.getByRole('form', { name: 'Default model' });
  await chooseOption('Model', 'main', within(form));
  expect(writes(s)).toHaveLength(0);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toMatchObject({ target: { kind: 'user' }, mutation: { kind: 'config', mutation: { unit: 'root_model', authored: { model: 'main' } } } });
  await waitForSettingsSave();
  expect(methods(s).slice(before).every(method => method === 'configuration/sourceWrite' || method === 'configuration/sourcesRead')).toBe(true);
  expect(methods(s).some(method => method.startsWith('session/'))).toBe(false);
});

it('S2-03 each setting has exactly one primary editor across settings', async () => {
  const s = cfg3Client();
  await user(s);
  const seen = new Map<string, string>();
  for (const page of ['Models', 'Agent', 'Tools & Permissions', 'Advanced']) {
    await openSettingsPage(page);
    for (const form of forms()) {
      expect(seen.get(form!), `${form} is edited on both ${seen.get(form!)} and ${page}`).toBeUndefined();
      seen.set(form!, page);
    }
  }
  expect(seen.get('Default model')).toBe('Agent');
  expect(seen.get('Global instructions')).toBe('Agent');
  expect(seen.get('Context')).toBe('Advanced');
});

it('S2-04 Agent holds guidance; Tools & Permissions holds what the Agent may do', async () => {
  const s = cfg3Client();
  await user(s, 'Agent');
  expect(forms()).toEqual(['Default model', 'Permission mode', 'Global instructions']);
  await openSettingsPage('Tools & Permissions');
  expect(forms()).toEqual([]);
  expect(screen.queryByRole('button', { name: 'Advanced Tool policies' })).toBeNull();
  for (const obsolete of ['Tool Policies', 'Skill access', 'Agents & Workflows', 'Plugins', 'Default model']) {
    expect(screen.queryByRole('tab', { name: obsolete })).toBeNull();
  }
});

function inventory(): CapabilityInspection {
  return {
    definitions: [
      { family: 'mcp', name: 'search', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/mcp.toml' } },
      { family: 'mcp', name: 'broken', valid: false, location: { scope: 'user', path: '/home/user/rustx/.agents/mcp.toml' } },
      { family: 'skill', name: 'docs', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/skills/docs' } },
      { family: 'workflow', name: 'nightly', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/workflows/nightly' } },
      { family: 'managed_python', name: 'analysis', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/python/analysis' } },
    ],
    resource_diagnostics: [{ subject: { kind: 'resource', family: 'mcp', name: 'broken' }, file: '/home/user/rustx/.agents/mcp.toml', field: 'mcp_servers.broken', reason: 'missing command' }],
    main: {
      identity: 'main', tools: [], skills: [{ name: 'docs' }], agents: [], workflows: [], plugins: [], diagnostics: [],
      tool_selection: { sources: { search: { exposure: 'direct', selection: 'all' } } }, terminal: 'background', routes: { native: {}, registered: {}, sources: {} },
    },
    agents: {}, workflows: { nightly: { status: 'disabled', diagnostics: [] } },
    sources: { search: { status: 'ready' }, broken: { status: 'unprepared' }, 'python:analysis': { status: 'unavailable' } },
    skills: [], skill_diagnostics: [],
  } as never;
}

it('S2-05 resource details show actual errors without healthy inspection metadata', async () => {
  const s = cfg3Client();
  s.source.prospective_resources = inventory();
  await user(s, 'Tools & Permissions');
  const facts = async (name: string) => {
    if (['search','broken'].includes(name) || name.endsWith('-mcp')) await openResourceModule('mcp');
    else if(name==='docs') await openResourceModule('skills');
    else throw new Error('Unexpected resource');
    await openResourceRow(name);
    const values = screen.getAllByText(/./).map(node => node.textContent);
    fireEvent.click(screen.getByRole('button', {name: name === 'docs' ? 'Close' : 'MCP servers'}));
    return values;
  };
  expect(await facts('search')).toContain('Edit MCP server');
  expect(await facts('search')).not.toContain('Valid definition');
  expect(await facts('broken')).toEqual(expect.arrayContaining(['Edit MCP server', 'missing command']));
  expect(await facts('search')).not.toContain('missing command');
  expect(await facts('docs')).toEqual(expect.arrayContaining(['docs']));
  expect(standaloneEntries(s.source,'user','managed_python').find(e => e.name === 'analysis')?.preparation).toBe('unavailable');
  expect(methods(s).every(method => ['configuration/sourcesRead','skills/list','skills/read'].includes(method))).toBe(true);
});

function siblingInventory(): CapabilityInspection {
  const mcp = '/home/user/rustx/.agents/mcp.toml';
  return {
    definitions: [
      { family: 'mcp', name: 'search', valid: true, location: { scope: 'user', path: mcp } },
      { family: 'mcp', name: 'broken', valid: false, location: { scope: 'user', path: mcp } },
    ],
    resource_diagnostics: [
      { subject: { kind: 'resource', family: 'mcp', name: 'broken' }, file: mcp, field: 'search', reason: 'broken: missing command' },
      // A failure of the document as a whole, which no identity owns.
      { subject: { kind: 'collection', family: 'mcp' }, file: mcp, field: 'mcp_servers', reason: 'MCP document cannot be parsed' },
    ],
    main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [],
  } as never;
}

it('S2-05 a resource diagnostic stays on the identity native attributes it to, never on a same-file sibling', async () => {
  const s = cfg3Client();
  s.source.prospective_resources = siblingInventory();
  await user(s, 'Tools & Permissions');
  await openResourceModule('mcp');
  const row = (name: string) => within(screen.getByRole('listitem', { name }));
  expect(row('broken').getByText('broken: missing command')).toBeTruthy();
  expect(row('search').queryByText('broken: missing command')).toBeNull();
  expect(screen.queryByRole('region', { name: 'Source diagnostics' })).toBeNull();
  expect(screen.queryByText(/MCP document cannot be parsed/)).toBeNull();
  await openResourceRow('search');
  expect(screen.getByRole('heading', { name: 'search' })).toBeTruthy();
  expect(screen.queryByText(/missing command|MCP document cannot be parsed/)).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'MCP servers' }));
  await openResourceRow('broken');
  expect(screen.getByRole('heading', { name: 'broken' })).toBeTruthy();
  expect(screen.getByText('broken: missing command')).toBeTruthy();
  expect(screen.queryByText(/MCP document cannot be parsed/)).toBeNull();
});

function observationInventory(): CapabilityInspection {
  const at = (path: string) => ({ scope: 'user' as const, path: `/home/user/rustx/.agents/${path}` });
  return {
    definitions: [
      { family: 'mcp', name: 'ready-mcp', valid: true, location: at('mcp.toml') },
      { family: 'mcp', name: 'idle-mcp', valid: true, location: at('mcp.toml') },
      { family: 'mcp', name: 'down-mcp', valid: true, location: at('mcp.toml') },
      { family: 'mcp', name: 'unseen-mcp', valid: true, location: at('mcp.toml') },
      { family: 'managed_python', name: 'analysis', valid: true, location: at('tools/analysis') },
      { family: 'managed_python', name: 'unseen-python', valid: true, location: at('tools/unseen-python') },
      { family: 'workflow', name: 'admitted', valid: true, location: at('workflows/admitted.yaml') },
      { family: 'workflow', name: 'refused', valid: true, location: at('workflows/refused.yaml') },
      { family: 'workflow', name: 'unseen-workflow', valid: true, location: at('workflows/unseen-workflow.yaml') },
    ],
    resource_diagnostics: [], main: null, agents: {}, skills: [], skill_diagnostics: [],
    sources: { 'ready-mcp': { status: 'ready' }, 'idle-mcp': { status: 'unprepared' }, 'down-mcp': { status: 'unavailable' }, 'python:analysis': { status: 'ready' } },
    workflows: { admitted: { status: 'enabled' }, refused: { status: 'disabled', diagnostics: [] } },
  } as never;
}

it('S2-05 an identity native published no preparation or admission for is unobserved, never a negative status', async () => {
  const s = cfg3Client();
  s.source.prospective_resources = observationInventory();
  await user(s, 'Tools & Permissions');
  const facts = async (name: string) => {
    await openResourceModule('mcp');
    await openResourceRow(name);
    const values = screen.getAllByText(/./).map(node => node.textContent);
    fireEvent.click(screen.getByRole('button', {name:'MCP servers'}));
    return values;
  };
  const negative = ['Not prepared', 'Preparation unavailable', 'Not admitted', 'Prepared', 'Admitted'];
  expect(await facts('ready-mcp')).not.toContain('Prepared');
  expect(await facts('idle-mcp')).not.toContain('Not prepared');
  expect(await facts('down-mcp')).not.toContain('Preparation unavailable');
  const python = standaloneEntries(s.source, 'user', 'managed_python');
  expect(python.find(entry => entry.name === 'analysis')?.preparation).toBe('ready');
  expect(python.find(entry => entry.name === 'unseen-python')).toMatchObject({ preparation: undefined });
  const observed = await facts('unseen-mcp');
  expect(observed).not.toContain('Preparation not observed');
  for (const status of negative) expect(observed).not.toContain(status);
});

it('S2-05 collection and Skill discovery diagnostics stay out of resource pages', async () => {
  const s = cfg3Client();
  const resources = inventory();
  resources.resource_diagnostics.push(
    { subject: { kind: 'collection', family: 'agent' }, field: 'agents', reason: 'Agent source collection diagnostic' },
    { subject: { kind: 'collection', family: 'managed_python' }, field: 'tools', reason: 'Python source collection diagnostic' },
  );
  resources.skill_diagnostics = [
    { kind: 'source_root_missing', source: 'workspace', root: '/workspace/.agents/skills' },
  ];
  s.source.prospective_resources = resources;
  await user(s, 'Tools & Permissions');
  expect(screen.queryByRole('tab', { name: 'Python' })).toBeNull();
  expect(screen.queryByText(/Python source collection diagnostic/)).toBeNull();
  await openResourceModule('subagents');
  expect(screen.getByRole('region', { name: 'Subagents' })).toBeTruthy();
  expect(screen.queryByText(/Agent source collection diagnostic/)).toBeNull();
  await openResourceModule('skills');
  expect(screen.getByRole('listitem', { name: 'docs' })).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Source diagnostics' })).toBeNull();
  expect(screen.queryByRole('button', { name: /Skill discovery diagnostics/ })).toBeNull();
});

async function mcpDetail(s: Subject) {
  s.source.user_mcp!.authored = { search: { definition: { type: 'stdio', command: 'search-server', args: [] }, retained_env: [], retained_headers: [] } };
  s.source.prospective_resources = inventory();
  await user(s, 'Tools & Permissions');
  await openResourceModule('mcp');
  await openResourceRow('search');
  fireEvent.change(screen.getByLabelText('Command'), { target: { value: 'search-server-2' } });
  selectMcpDetailTab('Permissions');
  await chooseOption('Tool selection', 'Selected tools only');
  selectMcpDetailTab('Connection');
}

it('S2-06 an uncertain save never replays the combined MCP changes', async () => {
  const held = deferred<never>();
  held.promise.catch(() => {});
  const s = cfg3Client(async op => { if (op.method === 'configuration/sourceWrite' && op.params.mutation.kind === 'mcp') return held.promise; });
  await mcpDetail(s);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  await act(async () => { held.reject(new OutcomeUncertain()); await held.promise.catch(() => {}); });
  await screen.findByText(/The save result is unknown/);
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s).filter(op => op.params.mutation.kind === 'mcp')).toHaveLength(1);
  expect(screen.queryByText(/Tools: search saved/)).toBeNull();
  await waitFor(() => expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(false));
});

it('S2-06 rejection keeps the combined MCP draft for an explicit retry', async () => {
  const s = cfg3Client(async op => {
    if (op.method === 'configuration/sourceWrite' && op.params.mutation.kind === 'mcp') throw new Error('native rejected the MCP definition');
  });
  await mcpDetail(s);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  await screen.findByText(/native rejected the MCP definition/);
  await waitFor(() => expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(false));
  expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('search-server-2');
  expect(screen.queryByText(/MCP search saved/)).toBeNull();
  expect(writes(s).map(op => op.params.mutation.kind)).toEqual(['mcp']);
  expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(2));
  expect(writes(s)[1].params.mutation.kind).toBe('mcp');
});

it('saves server permissions opened directly from the catalog', async () => {
  const s = cfg3Client();
  s.source.user_mcp!.authored = { search: { definition: { type: 'stdio', command: 'search-server' }, retained_env: [], retained_headers: [] } };
  s.source.prospective_resources = inventory();
  await user(s, 'Tools & Permissions');
  await openResourceModule('mcp');
  fireEvent.click(screen.getByRole('button', { name: 'Actions for search' }));
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Permissions' }));
  await chooseOption('Automatic', 'Allow', within(screen.getByRole('form', { name: 'Permissions' })));
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params.mutation).toMatchObject({ kind: 'mcp', id: 'search', authored: { definition: { command: 'search-server', permissions: { automatic: 'allow' } } } });
});

it('S2-06 connection and permission edits land in a single definition write', async () => {
  const s = cfg3Client();
  await mcpDetail(s);
  selectMcpDetailTab('Permissions');
  await chooseOption('Automatic', 'Allow', within(screen.getByRole('form', { name: 'Permissions' })));
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  const mcp = writes(s).filter(op => op.params.mutation.kind === 'mcp');
  expect(mcp).toHaveLength(1);
  expect(mcp[0].params.mutation).toEqual({
    kind: 'mcp', id: 'search',
    authored: {
      definition: { type: 'stdio', command: 'search-server-2', args: [], selection: [], permissions: { plan: 'default', automatic: 'allow', full_access: 'default' } },
      retained_env: [], retained_headers: [],
    },
  });
});

it('S2-06 a conflicted write keeps the draft; Adopt latest abandons it without another write', async () => {
  const s = cfg3Client(async op => {
    if (op.method === 'configuration/sourceWrite' && op.params.mutation.kind === 'mcp')
      throw new RpcFailure({ code: -32000, message: 'source changed', data: { kind: 'source_conflict', scope: 'user', expected: 'mcp-1', actual: 'mcp-9' } });
  });
  await mcpDetail(s);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  await screen.findByText(/was not saved because it changed elsewhere/);
  expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('search-server-2');
  const alert = (await screen.findAllByRole('alert')).find(el => el.textContent?.includes('A setting was not saved because the source changed'))!;
  fireEvent.click(within(alert).getByRole('button', { name: 'Adopt latest' }));
  await waitFor(() => expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('search-server'));
  expect(writes(s)).toHaveLength(1);
});

it('S2-06 Retry save resubmits a conflicted intent with a fresh CAS base', async () => {
  const s = cfg3Client(async op => {
    if (op.method === 'configuration/sourceWrite' && op.params.mutation.kind === 'mcp')
      throw new RpcFailure({ code: -32000, message: 'source changed', data: { kind: 'source_conflict', scope: 'user', expected: 'mcp-1', actual: 'mcp-9' } });
  });
  await mcpDetail(s);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  const alert = (await screen.findAllByRole('alert')).find(el => el.textContent?.includes('A setting was not saved because the source changed'))!;
  fireEvent.click(within(alert).getByRole('button', { name: 'Retry save with latest settings' }));
  await waitFor(() => expect(writes(s)).toHaveLength(2));
  expect(writes(s)[1].params.mutation.kind).toBe('mcp');
  expect(writes(s)[1].params.expected_revision).toBe('mcp-1');
  expect((screen.getByLabelText('Command') as HTMLInputElement).value).toBe('search-server-2');
});

it('S2-07 Workspace Settings offers only Workspace overrides, with inheritance removal instead of deletion', async () => {
  const s = cfg3Client();
  s.source.workspace!.authored = { providers: { transport: { protocol: 'openai_responses', base_url: 'https://workspace.invalid', credential: { type: 'environment', variable: 'WS_KEY' } } } };
  await workspace(s, 'Models');
  expect(screen.getAllByRole('tab', { selected: false }).concat(screen.getAllByRole('tab', { selected: true }))
    .filter(tab => tab.closest('[aria-label="Settings pages"]')).map(tab => tab.textContent).sort())
    .toEqual(['Advanced', 'Agent', 'Models', 'Tools & Permissions']);
  await openResourceRow('transport');
  expect(screen.queryByRole('button', { name: 'Remove Provider transport' })).toBeNull();
  await providerAction('Use global default');
  const restore = await screen.findByRole('dialog', { name: 'Use the global default for Provider transport?' });
  expect(screen.queryByRole('alertdialog')).toBeNull();
  fireEvent.click(within(restore).getByRole('button', { name: 'Use global default Provider transport' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toMatchObject({ target: { kind: 'workspace', directory: '/workspace/A' }, mutation: { kind: 'config', mutation: { unit: 'restore_provider', id: 'transport' } } });
  await openSettingsPage('Advanced');
  expect(screen.queryByRole('form', { name: 'App Server policy' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Connection' })).toBeNull();
  expect(methods(s).some(method => method.startsWith('session/'))).toBe(false);
});

const INHERITED_SECRET = 'inherited-user-literal-value';

function inheritingWorkspace() {
  const s = cfg3Client(async (op, source) => {
    if (op.method !== 'configuration/sourceWrite' || op.params.target.kind !== 'workspace') return;
    const mutation = op.params.mutation;
    if (mutation.kind === 'mcp') {
      const authored = { ...source.workspace_mcp!.authored };
      if (mutation.authored) {
        const { env, headers, ...definition } = mutation.authored.definition;
        authored[mutation.id] = { definition, retained_env: Object.keys(env ?? {}), retained_headers: Object.keys(headers ?? {}) };
      } else delete authored[mutation.id];
      source.workspace_mcp = { ...source.workspace_mcp!, revision: `${source.workspace_mcp!.revision}+`, authored };
    }
    if (mutation.kind === 'agent') {
      source.agents = source.agents.filter(agent => !(agent.scope === 'workspace' && agent.name === mutation.name));
      if (mutation.authored) source.agents.push({ scope: 'workspace', name: mutation.name, source: { path: `/workspace/.agents/agents/${mutation.name}.md`, revision: 'agent-ws-1', authored: mutation.authored } });
    }
  });
  s.source.user_mcp!.authored = { search: {
    definition: { type: 'stdio', command: 'search-server', args: ['--index'], sensitive_env: { API_TOKEN: '$SEARCH_TOKEN' }, env: { LITERAL_TOKEN: INHERITED_SECRET } },
    retained_env: ['LITERAL_TOKEN'], retained_headers: [],
  } } as never;
  s.source.agents = [{ scope: 'user', name: 'reviewer', source: { path: '/home/user/rustx/.agents/agents/reviewer.md', revision: 'agent-user-1', authored: { description: 'User reviewer', instructions: 'Review carefully.' } } }];
  s.source.prospective_resources = {
    definitions: [
      { family: 'mcp', name: 'search', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/mcp.toml' } },
      { family: 'agent', name: 'reviewer', valid: true, location: { scope: 'user', path: '/home/user/rustx/.agents/agents/reviewer.md' } },
    ],
    resource_diagnostics: [], agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [],
  } as never;
  return s;
}
const definition = (title: string) => screen.getByRole('form', { name: title });
const definitionState = (title: string) => definition(title).getAttribute('data-definition');
const field = (label: string) => screen.getByLabelText(label) as HTMLInputElement;
const disabled = (element: HTMLElement) => element.matches(':disabled');

async function openWorkspaceDefinition(name: string, module: 'mcp' | 'subagents') {
  const listHeading = module === 'mcp' ? 'MCP servers' : 'Subagents';
  if (!screen.queryByRole('heading', { name: listHeading })) {
    fireEvent.click(screen.getByRole('button', { name: module === 'mcp' ? 'MCP servers' : 'Subagents' }));
  }
  await screen.findByRole('heading', { name: listHeading });
  const ownGroup = screen.queryByRole('group', { name: module === 'mcp' ? 'Workspace' : 'Installed' });
  const owned = ownGroup && within(ownGroup).queryByRole('listitem', { name });
  if (owned) {
    if (module === 'mcp') {
      fireEvent.click(within(owned).getByRole('button', { name: `Actions for ${name}` }));
      fireEvent.click(await screen.findByRole('menuitem', { name: 'Edit info' }));
    } else fireEvent.click(within(owned).getByRole('button', { name }));
  } else {
    const global = await screen.findByRole('group', { name: 'Available from Global' });
    fireEvent.click(within(global).getByRole('button', { name: `Actions for ${name}` }));
    fireEvent.click(await screen.findByRole('menuitem', { name: 'Override in Workspace' }));
  }
}

it('preserves workspace restrictions when overriding an inherited MCP connection', async () => {
  const s = inheritingWorkspace();
  s.source.workspace_mcp!.authored = { search: {
    definition: { inherit: true, paused: true, resources: false, selection: [] },
    retained_env: [], retained_headers: [],
  } };
  await workspace(s, 'Tools & Permissions');
  await openResourceModule('mcp');
  await openWorkspaceDefinition('search', 'mcp');
  expect(definitionState('Edit MCP server')).toBe('inherited');
  expect(field('Command').value).toBe('search-server');
  expect(disabled(field('Command'))).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'Override' }));
  fireEvent.change(field('Command'), { target: { value: 'search-workspace' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params.mutation).toMatchObject({
    kind: 'mcp', id: 'search', authored: { definition: {
      command: 'search-workspace', paused: true, resources: false, selection: [],
    } },
  });
  expect(JSON.stringify(writes(s))).not.toContain(INHERITED_SECRET);
});

it('S2-07 an inherited MCP definition is inspected read-only; only Override begins a Workspace draft, and Save writes it once', async () => {
  const s = inheritingWorkspace();
  await workspace(s, 'Tools & Permissions');
  await openResourceModule('mcp');
  await openWorkspaceDefinition('search', 'mcp');
  expect(definitionState('Edit MCP server')).toBe('inherited');
  expect(within(definition('Edit MCP server')).getByText('Using global settings.')).toBeTruthy();
  expect(field('Command').value).toBe('search-server');
  expect(disabled(field('Command'))).toBe(true);
  expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(true);
  expect(screen.queryByRole('button', { name: /Use global default MCP search|Remove MCP search/ })).toBeNull();
  fireEvent.change(field('Command'), { target: { value: 'sneaked-edit' } });
  await waitFor(() => expect(field('Command').value).toBe('search-server'));
  expect(retained(s)).not.toContain('search-server');
  expect(retained(s)).not.toContain('sneaked-edit');
  expect(within(definition('Edit MCP server')).getByText(/Re-enter these credentials.*LITERAL_TOKEN/)).toBeTruthy();
  expect(document.body.innerHTML).not.toContain(INHERITED_SECRET);
  expect(writes(s)).toHaveLength(0);

  fireEvent.click(screen.getByRole('button', { name: 'Override' }));
  expect(definitionState('Edit MCP server')).toBe('overriding');
  expect(disabled(field('Command'))).toBe(false);
  expect(retained(s)).toContain('search-server');
  expect(retained(s)).not.toContain(INHERITED_SECRET);
  expect(retained(s)).not.toContain('LITERAL_TOKEN');
  expect(writes(s)).toHaveLength(0);

  fireEvent.change(field('Command'), { target: { value: 'search-workspace' } });
  fireEvent.click(screen.getByRole('button', { name: 'MCP servers' }));
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Keep editing' }));
  expect(field('Command').value).toBe('search-workspace');
  expect(retained(s)).toContain('search-workspace');
  expect(definitionState('Edit MCP server')).toBe('overriding');


  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toEqual({
    target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'mcp-2',
    mutation: { kind: 'mcp', id: 'search', authored: {
      definition: { type: 'stdio', command: 'search-workspace', args: ['--index'], sensitive_env: { API_TOKEN: '$SEARCH_TOKEN' } },
      retained_env: [], retained_headers: [],
    } },
  });
  expect(JSON.stringify(writes(s))).not.toContain(INHERITED_SECRET);
  await openWorkspaceDefinition('search', 'mcp');
  expect(definitionState('Edit MCP server')).toBe('authored');

  expect(screen.getByRole('button', { name: 'Use global default MCP search' }).closest('[data-removal]')!.getAttribute('data-removal')).toBe('override-removal');
  await confirmAction('Use global default MCP search');
  await waitFor(() => expect(writes(s)).toHaveLength(2));
  expect(writes(s)[1].params).toMatchObject({ target: { kind: 'workspace', directory: '/workspace/A' }, mutation: { kind: 'mcp', id: 'search', authored: null } });
  await openWorkspaceDefinition('search', 'mcp');
  expect(definitionState('Edit MCP server')).toBe('inherited');
  expect(s.source.user_mcp!.authored!.search).toBeTruthy();
  expect(field('Command').value).toBe('search-server');
  expect(writes(s).filter(op => op.params.target.kind === 'user')).toHaveLength(0);
});

it('S2-07 discarding a Workspace MCP override writes nothing and returns to inspection', async () => {
  const s = inheritingWorkspace();
  await workspace(s, 'Tools & Permissions');
  await openResourceModule('mcp');
  await openWorkspaceDefinition('search', 'mcp');
  fireEvent.click(screen.getByRole('button', { name: 'Override' }));
  fireEvent.change(field('Command'), { target: { value: 'abandoned' } });
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(definitionState('Edit MCP server')).toBe('inherited'));
  expect(field('Command').value).toBe('search-server');
  expect(disabled(field('Command'))).toBe(true);
  expect(retained(s)).not.toContain('abandoned');
  expect(writes(s)).toHaveLength(0);
});

async function reopenReviewer(scope: 'user' | 'workspace' = 'user') {
  if (scope === 'workspace') await openWorkspaceDefinition('reviewer', 'subagents');
  else await openResourceRow('reviewer');
}

it('S2-07 an inherited named Agent is inspected read-only; Override, Save and Use global default are each one explicit Workspace mutation', async () => {
  const s = inheritingWorkspace();
  await workspace(s, 'Tools & Permissions');
  await openResourceModule('subagents');
  await openWorkspaceDefinition('reviewer', 'subagents');
  expect(definitionState('Agent reviewer')).toBe('inherited');
  expect(field('When to use').value).toBe('User reviewer');
  expect(disabled(field('When to use'))).toBe(true);
  fireEvent.change(field('When to use'), { target: { value: 'sneaked-edit' } });
  await waitFor(() => expect(field('When to use').value).toBe('User reviewer'));
  expect(methods(s)).not.toContain('tools/catalog');
  expect(retained(s)).not.toContain('User reviewer');
  expect(writes(s)).toHaveLength(0);

  fireEvent.click(screen.getByRole('button', { name: 'Override Agent reviewer in this Workspace' }));
  expect(definitionState('Agent reviewer')).toBe('overriding');
  expect(retained(s)).toContain('User reviewer');
  expect(writes(s)).toHaveLength(0);
  fireEvent.change(field('When to use'), { target: { value: 'Workspace reviewer' } });
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await openWorkspaceDefinition('reviewer', 'subagents');
  expect(field('When to use').value).toBe('User reviewer');
  fireEvent.click(screen.getByRole('button', { name: 'Override Agent reviewer in this Workspace' }));
  fireEvent.change(field('When to use'), { target: { value: 'Workspace reviewer' } });

  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toEqual({
    target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'missing',
    mutation: { kind: 'agent', name: 'reviewer', authored: { description: 'Workspace reviewer', instructions: 'Review carefully.' } },
  });
  await reopenReviewer('workspace');
  expect(definitionState('Agent reviewer')).toBe('authored');
  expect(writes(s).some(op => op.params.mutation.kind === 'config')).toBe(false);

  await openWorkspaceDefinition('reviewer', 'subagents');
  await confirmAction('Use global default Agent reviewer');
  await waitFor(() => expect(writes(s)).toHaveLength(2));
  expect(writes(s)[1].params).toMatchObject({ target: { kind: 'workspace', directory: '/workspace/A' }, mutation: { kind: 'agent', name: 'reviewer', authored: null } });
  await reopenReviewer('workspace');
  expect(definitionState('Agent reviewer')).toBe('inherited');
  expect(s.source.agents.filter(agent => agent.scope === 'user').map(agent => agent.name)).toEqual(['reviewer']);
});

it('S2-07 a new Workspace resource and a Workspace-only definition are worded as creation and deletion, never inheritance', async () => {
  const s = inheritingWorkspace();
  s.source.workspace_mcp!.authored = { local: { definition: { type: 'stdio', command: 'local-server', args: [] }, retained_env: [], retained_headers: [] } };
  await workspace(s, 'Tools & Permissions');
  await openResourceModule('mcp');
  fireEvent.click(screen.getByRole('button', { name: '＋ New MCP server' }));
  fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'fresh' } });
  expect(definitionState('New MCP server')).toBe('new');
  expect(disabled(field('Command'))).toBe(false);
  expect(screen.queryByRole('button', { name: /^Override MCP fresh/ })).toBeNull();
  expect(writes(s)).toHaveLength(0);
  fireEvent.click(screen.getByRole('button', { name: /^(Extensions|MCP servers|Back to list)$/ }));
  const guard = screen.queryByRole('dialog');
  if (guard) fireEvent.click(within(guard).getByRole('button', { name: 'Discard and leave' }));
  await openResourceRow('local');
  expect(definitionState('Edit MCP server')).toBe('authored');
  expect(screen.queryByRole('button', { name: 'Use global default' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Remove MCP local' }).closest('[data-removal]')!.getAttribute('data-removal')).toBe('authored-removal');
});

const USER_REVIEWER = '/home/user/rustx/.agents/agents/reviewer.md';
const WORKSPACE_REVIEWER = '/workspace/.agents/agents/reviewer.md';
const INVALID_AGENT = 'invalid named Agent definition';

function agentFiles(files: { user?: 'valid' | 'malformed'; workspace?: 'valid' | 'malformed' }) {
  type Scope = 'user' | 'workspace';
  const path = (scope: Scope) => scope === 'user' ? USER_REVIEWER : WORKSPACE_REVIEWER;
  let commits = 0;
  const resolve = (source: SourceSettings) => {
    const file = (scope: Scope) => source.agents.find(agent => agent.scope === scope && agent.name === 'reviewer');
    const user = file('user'), workspace = file('workspace'), winner = workspace ?? user;
    source.prospective_resources = {
      definitions: winner ? [{ family: 'agent', name: 'reviewer', valid: !!winner.source.authored, location: {
        scope: winner.scope, path: winner.source.path, ...(workspace && user ? { shadowed: user.source.path } : {}),
      } }] : [],
      resource_diagnostics: winner && !winner.source.authored
        ? [{ subject: { kind: 'resource', family: 'agent', name: 'reviewer' }, file: winner.source.path, field: 'agents.reviewer', reason: 'reviewer: expected a table' }] : [],
      agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [],
    } as never;
  };
  const s = cfg3Client(async (op, source) => {
    if (op.method !== 'configuration/sourceWrite' || op.params.mutation.kind !== 'agent') return;
    const { target: { kind: scope }, mutation } = op.params;
    source.agents = source.agents.filter(agent => !(agent.scope === scope && agent.name === mutation.name));
    if (mutation.authored) source.agents.push({ scope, name: mutation.name, source: { path: path(scope), revision: `agent-${scope}-${++commits}`, authored: mutation.authored } });
    resolve(s.source);
  });
  s.source.agents = (['user', 'workspace'] as const).flatMap(scope => {
    const state = files[scope];
    if (!state) return [];
    return [{ scope, name: 'reviewer', source: state === 'valid'
      ? { path: path(scope), revision: `agent-${scope}-valid`, authored: { description: `${scope === 'user' ? 'User' : 'Workspace'} reviewer`, instructions: 'Review carefully.' } }
      : { path: path(scope), revision: `agent-${scope}-bad`, diagnostic: INVALID_AGENT } }];
  });
  resolve(s.source);
  return s;
}
async function openReviewer(s: Subject, scope: 'user' | 'workspace') {
  await (scope === 'user' ? user : workspace)(s, 'Tools & Permissions');
  await openResourceModule('subagents');
  await reopenReviewer(scope);
}
const authoredValue = (title: string) => definition(title).getAttribute('data-authored-value');
const enabled = (name: string) => !(screen.getByRole('button', { name }) as HTMLButtonElement).disabled;

it('S2-07 a User named-Agent file that does not parse is an existing invalid User definition, replaced on its real revision', async () => {
  const s = agentFiles({ user: 'malformed' });
  await openReviewer(s, 'user');
  expect(definitionState('Agent reviewer')).toBe('authored');
  expect(authoredValue('Agent reviewer')).toBe('unparsed');
  expect(screen.queryByText(/New User definition/)).toBeNull();
  expect(within(definition('Agent reviewer')).getByText(/This configuration could not be read/)).toBeTruthy();
  expect(screen.getAllByText(INVALID_AGENT).length).toBeGreaterThan(0);
  expect(screen.getByRole('button', { name: 'Remove Agent reviewer' }).closest('[data-removal]')!.getAttribute('data-removal')).toBe('authored-removal');
  expect(field('When to use').value).toBe('');
  expect(disabled(field('When to use'))).toBe(false);
  expect(enabled('Save')).toBe(false);
  expect(retained(s)).not.toContain('agent-user-bad');
  expect(writes(s)).toHaveLength(0);

  fireEvent.change(field('When to use'), { target: { value: 'Repaired reviewer' } });
  fireEvent.change(field('Instructions'), { target: { value: 'Check changes.' } });
  expect(retained(s)).toContain('"base":"agent-user-bad"');
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toEqual({
    target: { kind: 'user' }, expected_revision: 'agent-user-bad',
    mutation: { kind: 'agent', name: 'reviewer', authored: { description: 'Repaired reviewer', instructions: 'Check changes.' } },
  });
  await reopenReviewer();
  expect(authoredValue('Agent reviewer')).toBe('parsed');
  expect(definitionState('Agent reviewer')).toBe('authored');
  expect(field('When to use').value).toBe('Repaired reviewer');
  expect(writes(s)).toHaveLength(1);
});

it('S2-07 removing a malformed User named Agent deletes exactly that file through its real revision', async () => {
  const s = agentFiles({ user: 'malformed' });
  await openReviewer(s, 'user');
  await confirmAction('Remove Agent reviewer');
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toEqual({
    target: { kind: 'user' }, expected_revision: 'agent-user-bad',
    mutation: { kind: 'agent', name: 'reviewer', authored: null },
  });
  await waitFor(() => expect(screen.queryByRole('form', { name: 'Agent reviewer' })).toBeNull());
  expect(screen.queryByRole('listitem', { name: 'reviewer' })).toBeNull();
  expect(s.source.agents).toEqual([]);
  expect(writes(s)).toHaveLength(1);
});



it('S2-07 a malformed Workspace named Agent is the Workspace definition shadowing the User one, replaced on its own revision', async () => {
  const s = agentFiles({ user: 'valid', workspace: 'malformed' });
  await openReviewer(s, 'workspace');
  expect(definitionState('Agent reviewer')).toBe('authored');
  expect(authoredValue('Agent reviewer')).toBe('unparsed');
  expect(within(definition('Agent reviewer')).getByText(/This configuration could not be read/)).toBeTruthy();
  expect(screen.getAllByText(INVALID_AGENT).length).toBeGreaterThan(0);
  expect(screen.queryByText(/Inherited from User/)).toBeNull();
  expect(screen.queryByRole('button', { name: /^Override Agent reviewer/ })).toBeNull();
  expect(disabled(field('When to use'))).toBe(false);
  expect(field('When to use').value).toBe('');
  expect(retained(s)).not.toContain('User reviewer');
  expect(writes(s)).toHaveLength(0);
  expect(screen.queryByRole('button', { name: 'Remove Agent reviewer' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Use global default Agent reviewer' }).closest('[data-removal]')!.getAttribute('data-removal')).toBe('override-removal');

  fireEvent.change(field('When to use'), { target: { value: 'Workspace reviewer' } });
  fireEvent.change(field('Instructions'), { target: { value: 'Check changes.' } });
  expect(retained(s)).toContain('"base":"agent-workspace-bad"');
  fireEvent.click(within(screen.getByRole('navigation', { name: 'Back navigation' })).getByRole('button', { name: 'Subagents' }));
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Keep editing' }));
  expect(field('When to use').value).toBe('Workspace reviewer');
  expect(writes(s)).toHaveLength(0);

  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toEqual({
    target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'agent-workspace-bad',
    mutation: { kind: 'agent', name: 'reviewer', authored: { description: 'Workspace reviewer', instructions: 'Check changes.' } },
  });
  await reopenReviewer('workspace');
  expect(authoredValue('Agent reviewer')).toBe('parsed');
  expect(screen.queryByText('Invalid definition')).toBeNull();
  expect(writes(s).filter(op => op.params.target.kind === 'user')).toHaveLength(0);
  expect(writes(s)).toHaveLength(1);
});

it('S2-07 using the global default in place of a malformed Workspace named Agent removes it on its revision and the User one takes effect', async () => {
  const s = agentFiles({ user: 'valid', workspace: 'malformed' });
  await openReviewer(s, 'workspace');
  await confirmAction('Use global default Agent reviewer');
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toEqual({
    target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'agent-workspace-bad',
    mutation: { kind: 'agent', name: 'reviewer', authored: null },
  });
  await reopenReviewer('workspace');
  expect(definitionState('Agent reviewer')).toBe('inherited');
  expect(screen.getByText('Using global settings.')).toBeTruthy();
  expect(field('When to use').value).toBe('User reviewer');
  expect(disabled(field('When to use'))).toBe(true);
  expect(s.source.agents.map(agent => agent.scope)).toEqual(['user']);
  expect(writes(s)).toHaveLength(1);
});

it('S2-07 a malformed Workspace-only named Agent is authored by the Workspace and removed as a real deletion', async () => {
  const s = agentFiles({ workspace: 'malformed' });
  await openReviewer(s, 'workspace');
  expect(definitionState('Agent reviewer')).toBe('authored');
  expect(authoredValue('Agent reviewer')).toBe('unparsed');
  expect(within(definition('Agent reviewer')).getByText(/This configuration could not be read/)).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Use global default' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Remove Agent reviewer' }).closest('[data-removal]')!.getAttribute('data-removal')).toBe('authored-removal');
  await confirmAction('Remove Agent reviewer');
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params).toEqual({
    target: { kind: 'workspace', directory: '/workspace/A' }, expected_revision: 'agent-workspace-bad',
    mutation: { kind: 'agent', name: 'reviewer', authored: null },
  });
  await waitFor(() => expect(screen.queryByRole('form', { name: 'Agent reviewer' })).toBeNull());
  expect(screen.queryByRole('listitem', { name: 'reviewer' })).toBeNull();
  expect(s.source.agents).toEqual([]);
});

it('S2-08 Skills offer read-only instructions and no definition mutation',async()=>{
  const s=cfg3Client();s.source.prospective_resources=inventory();
  await user(s);await openResourceModule('skills');await openResourceRow('docs');
  expect(screen.getByRole('heading',{name:'docs'})).toBeTruthy();
  expect(forms()).toEqual([]);
  expect(screen.queryByRole('textbox')).toBeNull();
  expect(screen.queryByRole('button',{name:/^(Edit|Remove|Delete|Save)/})).toBeNull();
  expect(writes(s)).toHaveLength(0);
});
it('S2-08 Python is managed outside native extension settings',async()=>{
  const s=cfg3Client();s.source.prospective_resources=inventory();await user(s,'Tools & Permissions');
  expect(screen.queryByRole('tab',{name:'Python'})).toBeNull();
  expect(screen.queryByText('analysis')).toBeNull();
  expect(writes(s)).toHaveLength(0);
});
it('S2-08 Workflows are no longer listed in Settings',async()=>{
  const s=cfg3Client();s.source.prospective_resources=inventory();await user(s,'Tools & Permissions');
  expect(screen.queryByRole('tab',{name:'Workflows'})).toBeNull();
  expect(screen.queryByText('nightly')).toBeNull();expect(writes(s)).toHaveLength(0);
});

it('S2-09 an incomplete Provider draft survives navigation and needs review after an external edit', async () => {
  let reject = false;
  const s = cfg3Client(async op => { if (op.method === 'configuration/sourceWrite' && reject) throw new Error('native rejected the Provider'); });
  await user(s, 'Models');
  await openResourceRow('transport');
  const endpoint = () => screen.getByLabelText('Base URL') as HTMLInputElement;
  fireEvent.change(endpoint(), { target: { value: 'incomplete' } });
  expect(retained(s)).toContain('incomplete');
  fireEvent.click(screen.getByRole('button', { name: 'Model Settings' }));
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Keep editing' }));
  expect(endpoint().value).toBe('incomplete');
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Keep editing' }));
  expect(screen.getByRole('heading', { name: 'transport' })).toBeTruthy();
  expect(endpoint().value).toBe('incomplete');
  s.source.user.revision = 'user-external';
  fireEvent.click(screen.getByRole('button', { name: 'Reload configuration' }));
  const review = await screen.findByRole('button', { name: 'Review latest provider' });
  expect(endpoint().value).toBe('incomplete');
  fireEvent.change(endpoint(), { target: { value: 'https://draft.invalid' } });
  reject = true;
  fireEvent.click(review);
  expect(writes(s)).toHaveLength(0);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await screen.findByText(/native rejected the Provider/);
  expect(endpoint().value).toBe('https://draft.invalid');
  expect(writes(s)).toHaveLength(1);
  expect(writes(s)[0].params.expected_revision).toBe('user-external');
});

it('S2-09 a Provider save waits for the committed Model reread and uses its revision', async () => {
  let revision = 1;
  let reread: ReturnType<typeof deferred<void>> | undefined;
  const s = cfg3Client(async (op, source) => {
    if (op.method === 'configuration/sourceWrite') {
      const { mutation } = op.params.mutation as Extract<Write['params']['mutation'], { kind: 'config' }>;
      if (mutation.unit === 'model') source.user.authored!.models![mutation.id] = mutation.authored!;
      if (mutation.unit === 'provider') source.user.authored!.providers![mutation.id].base_url = mutation.authored!.base_url;
      source.user.revision = `user-${++revision}`;
      reread = deferred<void>();
      return {type:'sources_written',revision:sourceReceipt(structuredClone(source)).revision,configuration_revision:null};
    }
    if (op.method === 'configuration/sourcesRead' && reread) await reread.promise;
  });
  s.source.user.authored!.models = { main: fullModel() };
  s.source.user.revision = 'user-1';
  await user(s, 'Models');
  await openResourceRow('transport');
  fireEvent.click(screen.getByRole('button', { name: 'Edit Model main' }));
  const wire = () => screen.getByLabelText('Model ID') as HTMLInputElement;
  const contextWindow = () => screen.getByLabelText('Context window') as HTMLInputElement;
  const save = (name: string) => screen.getByRole('button', { name: `Save ${name}` }) as HTMLButtonElement;
  // D1 changes one field of the whole Model and commits at user-2.
  fireEvent.change(wire(), { target: { value: 'wire-new' } });
  fireEvent.click(save('Model main'));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params.expected_revision).toBe('user-1');
  expect(writes(s)[0].params.mutation).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...fullModel(), id: 'wire-new' } } });
  await waitFor(() => expect(save('Model main').getAttribute('aria-busy')).toBe('true'));
  expect(wire().value).toBe('wire');
  expect(wire().closest('fieldset')!.disabled).toBe(true);
  expect(contextWindow().closest('fieldset')!.disabled).toBe(true);
  fireEvent.change(contextWindow(), { target: { value: '256000' } });
  expect(contextWindow().value).toBe('128000');
  expect(retained(s)).not.toContain('256000');
  expect(save('Model main').disabled).toBe(true);
  expect(writes(s)).toHaveLength(1);
  fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  fireEvent.change(screen.getByLabelText('Base URL'), { target: { value: 'https://draft.invalid' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  expect(retained(s)).toContain('https://draft.invalid');
  expect(writes(s)).toHaveLength(1);
  await act(async () => reread!.resolve());
  await waitFor(() => expect(writes(s)).toHaveLength(2));
  expect(writes(s)[1].params).toMatchObject({ expected_revision: 'user-2', mutation: {
    kind: 'config', mutation: { unit: 'provider', id: 'transport', authored: { base_url: 'https://draft.invalid' } },
  } });
  await act(async () => reread!.resolve());
  await waitForSettingsSave();
  expect(screen.queryByRole('button', { name: 'Review latest provider' })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Edit Model main' }));
  await waitFor(() => expect(wire().value).toBe('wire-new'));
  expect(contextWindow().closest('fieldset')!.disabled).toBe(false);
  fireEvent.change(contextWindow(), { target: { value: '256000' } });
  fireEvent.click(save('Model main'));
  await waitFor(() => expect(writes(s)).toHaveLength(3));
  expect(writes(s)[2].params.expected_revision).toBe('user-3');
  expect(writes(s)[2].params.mutation).toEqual({ kind: 'config', mutation: {
    unit: 'model', id: 'main', authored: { ...fullModel(), id: 'wire-new', context_window: '256000' },
  } });
  await act(async () => reread!.resolve());
  await waitForSettingsSave();
  fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  expect((screen.getByLabelText('Base URL') as HTMLInputElement).value).toBe('https://draft.invalid');
  expect(screen.queryByRole('button', { name: 'Review latest provider' })).toBeNull();
  expect(screen.queryByText('Provider transport saved.')).toBeNull();
});

it('S2-10 cancelling a deletion writes nothing and returns focus; confirming performs exactly one removal', async () => {
  const s = cfg3Client();
  await user(s, 'Models');
  await openResourceRow('transport');
  const trigger = screen.getByRole('button', { name: 'Provider actions' });
  trigger.focus();
  await providerAction('Delete');
  const dialog = await screen.findByRole('alertdialog', { name: 'Remove Provider transport from User configuration?' });
  fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(writes(s)).toHaveLength(0);
  await waitFor(() => expect(document.activeElement).toBe(trigger));
  await providerAction('Delete');
  fireEvent.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Remove Provider transport' }));
  await waitFor(() => expect(writes(s)).toHaveLength(1));
  expect(writes(s)[0].params.mutation).toEqual({ kind: 'config', mutation: { unit: 'provider', id: 'transport', authored: null } });
});

it('S2-11 source revisions, process budgets and raw projections are absent from all settings pages', async () => {
  const s = cfg3Client();
  await user(s);
  const text = () => screen.getByRole('region', { name: 'Settings' }).textContent!;
  for (const page of ['General', 'Models', 'Agent', 'Tools & Permissions', 'Advanced']) {
    await openSettingsPage(page);
    expect(text().includes('/bound/rustx.toml'), page).toBe(page === 'Agent');
    expect(text(), page).not.toMatch(/Revision: user-1/);
    expect(screen.queryByLabelText('Source and application projection'), page).toBeNull();
    expect(text(), page).not.toMatch(/\b(root_model|native_tools|source_tools|expected_revision|sourceWrite)\b/);
    for (const disclosure of screen.queryAllByRole('button', { name: 'Configuration details' })) {
      expect(disclosure.getAttribute('aria-expanded')).toBe('false');
    }
  }
  await openSettingsPage('Advanced');
  expect(screen.queryByText(/Revision: user-1/)).toBeNull();
  expect(screen.queryByLabelText('Source and application projection')).toBeNull();
  expect(screen.queryByRole('form', { name: 'App Server policy' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Configuration details' })).toBeNull();
});

const root = join(__dirname, '..');
function sources(dir: string): string[] {
  return readdirSync(dir).flatMap(name => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? sources(path) : /\.(ts|tsx)$/.test(name) ? [path] : [];
  });
}
const sourceImports = sources(join(root, 'src')).map(path => ({ path, text: readFileSync(path, 'utf8') }));
const importers = (module: string) => sourceImports
  .filter(source => new RegExp(`from ['"]${module}['"]`).test(source.text))
  .map(source => relative(root, source.path)).sort();

it('S2-12 no global state framework, router, second design system or form devtools is a dependency', () => {
  const pkg = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8')) as { dependencies: Record<string, string>; devDependencies: Record<string, string> };
  const names = Object.keys({ ...pkg.dependencies, ...pkg.devDependencies });
  const forbidden = /^(zustand|redux|@reduxjs\/.*|mobx.*|@tanstack\/react-query|@tanstack\/.*devtools.*|@radix-ui\/.*|radix-ui|cmdk|react-router.*|@tanstack\/react-router|@mui\/.*|antd|valibot|@react-spectrum\/.*|@adobe\/react-spectrum)$/;
  expect(names.filter(name => forbidden.test(name))).toEqual([]);
  for (const module of ['zod']) {
    expect(importers(module).filter(path => !path.startsWith('src/presentation/markdown/vendor/playground/'))).toEqual([]);
  }
  expect(pkg.dependencies['react-aria-components']).toBeDefined();
  expect(pkg.dependencies['@tanstack/react-form']).toBeDefined();
});

it('S2-12 React Aria is removed and Base UI / TanStack Form stay bounded to their declared interaction owners', () => {
  expect(importers('react-aria-components')).toEqual([]);
  expect(importers('@base-ui/react/dialog')).toEqual([
    'src/presentation/primitives/DialogSurface.tsx',
  ]);
  expect(importers('@base-ui/react/alert-dialog')).toEqual([
    'src/presentation/primitives/DialogSurface.tsx',
  ]);
  expect(importers('@tanstack/react-form')).toEqual(['src/app/settings/forms/bridge.tsx']);
  const pageRoots = sourceImports.filter(source => source.text.includes('data-settings-page'));
  expect(pageRoots.map(source => relative(root, source.path))).toEqual(['src/presentation/settings/SettingsRoot.tsx']);
  for (const source of sourceImports.filter(candidate => candidate.path.includes('src/app/settings'))) {
    expect(source.text, relative(root, source.path)).not.toMatch(/localStorage|sessionStorage|history\.pushState|location\.hash|console\.log/);
  }
});

it('S2-12 no compatibility alias for a removed route survives', () => {
  const settings = sources(join(root, 'src/app/settings')).map(path => readFileSync(path, 'utf8')).join('\n');
  expect(settings).not.toMatch(/'overview'|SettingsSection\b|CatalogEditor|RootEditor|RuntimeEditor|ResourceInventory|Integrations\b/);
});

it('every scoped coss primitive in src/components/ui is reachable from product code', () => {
  const uiDir = join(root, 'src/components/ui');
  const uiFiles = readdirSync(uiDir).filter(name => name.endsWith('.tsx')).map(name => `src/components/ui/${name}`);
  const resolveImport = (fromPath: string, specifier: string): string | undefined => {
    const unresolved = specifier.startsWith('@/')
      ? join(root, 'src', specifier.slice(2))
      : specifier.startsWith('.')
        ? join(fromPath, '..', specifier)
        : undefined;
    if (!unresolved) return undefined;
    for (const candidate of [`${unresolved}.tsx`, `${unresolved}.ts`, join(unresolved, 'index.tsx'), join(unresolved, 'index.ts')]) {
      if (existsSync(candidate)) return relative(root, candidate);
    }
    return undefined;
  };
  const graph = new Map(sourceImports.map(source => [relative(root, source.path),
    Array.from(source.text.matchAll(/from\s+['"]([^'"]+)['"]|import\s*\(\s*['"]([^'"]+)['"]/g))
      .map(match => resolveImport(source.path, match[1] ?? match[2]))
      .filter((dep): dep is string => dep !== undefined)]));
  const entries = [...graph.keys()].filter(path => !path.startsWith('src/components/ui/') && !path.includes('/vendor/'));
  const reached = new Set(entries);
  const queue = [...entries];
  while (queue.length) {
    for (const dep of graph.get(queue.pop()!) ?? []) {
      if (!reached.has(dep)) { reached.add(dep); queue.push(dep); }
    }
  }
  expect(uiFiles.filter(file => !reached.has(file))).toEqual([]);
});

it('CSS module keys orphaned by the refactor stay deleted', () => {
  const legacyDeadKeys: Record<string, string[]> = {
    'src/presentation/settings/settingsContentCss.ts': ['context', 'contextTitle', 'lifecycle'],
    'src/presentation/settings/settingsWorkflowCss.ts': ['list', 'row', 'rowTop', 'rowName', 'rowFacts', 'empty', 'selectTrigger', 'popover', 'option', 'menuItem', 'detail', 'detailHead', 'breadcrumb', 'toolbar', 'switchTrack'],
    'src/presentation/settings/settingsPageShellCss.ts': [],
    'src/presentation/catalog/catalogCss.ts': [],
  };
  for (const [file, legacy] of Object.entries(legacyDeadKeys)) {
    const moduleName = file.match(/(\w+)\.ts$/)![1];
    const source = sourceImports.find(candidate => relative(root, candidate.path) === file)!;
    const keys = Array.from(source.text.matchAll(/^  (\w+):/gm)).map(match => match[1]);
    const dead = keys.filter(key =>
      !legacy.includes(key) &&
      !sourceImports.some(other => relative(root, other.path) !== file && other.text.includes(`${moduleName}.${key}`)));
    expect(dead, `${file} has newly orphaned keys`).toEqual([]);
  }
});
