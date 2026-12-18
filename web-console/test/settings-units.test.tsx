import { ToolCatalogReads } from '../src/client/tool-catalog';
import {AvailabilityDetail} from '../src/app/resources/shared/AvailabilityDetail';
import {ResourceAvailability} from '../src/app/resources/shared/ResourceAvailability';
import { changeJson, readJson, jsonValidity } from './json-editor-helpers';
import { sourceReceipt } from './fixture';
// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { cfg3Client } from './cfg3-fixture';
import { userSettingsTarget } from '../src/app/settings/projection';
import { ModelsPage } from '../src/app/settings/models/ModelsPage';
import { AgentPage } from '../src/app/settings/agent/AgentPage';
import { previewRoute } from '../src/app/settings/tools/ToolFields';
import { ToolsPage } from '../src/app/settings/tools/ToolsPage';
import { ChildToolFields } from '../src/app/settings/tools/ChildToolFields';
import { EffectiveTools } from '../src/app/settings/tools/EffectiveTools';
import { AgentResources } from '../src/app/resources/subagents/AgentResources';
import { Server } from '../src/app/resources/subagents/GrantServer';
import { AgentEditor } from '../src/app/resources/subagents/AgentEditor';
import { cfg3Effective, cfg3Source } from './cfg3-data';
import type { AgentInspection, ModelLayer, RuntimeLayer, SourceScope, SourceSettings } from '../../protocol/app-server/v100';
import { chooseOption, confirmAction, renderEditor, sameRevision } from './settings-harness';
import type { WriteOutcome } from '../src/app/settings/machines/port';
import { act } from '@testing-library/react';
import { localeController } from '../src/locale/controller';
import { translator } from '../src/locale/translation';
afterEach(cleanup);

const noop = () => {};
const modelProbeFixture = { client: cfg3Client().client, target: userSettingsTarget };

function workspaceSource(resolved: Record<string, unknown> = {}) {
  const source = cfg3Source();
  source.target = { kind: 'workspace', directory: '/workspace/A' };
  source.resolved = resolved as never;
  return source;
}
function catalogSource(scope: SourceScope, document: Record<string, unknown>) {
  const source = cfg3Source();
  source.target = scope === 'user' ? { kind: 'user' } : { kind: 'workspace', directory: '/workspace/A' };
  source[scope === 'user' ? 'user' : 'workspace']!.authored = document as never;
  source.resolved = document as never;
  return source;
}
const modelDetail = (source: SourceSettings, scope: SourceScope, revision: string, id: string) =>
  <ModelsPage {...modelProbeFixture} source={source} scope={scope} revision={revision} models={[]} profiles={{}} focus={{ kind: 'model', id }} onFocus={noop} onRefresh={noop} />;
const toolsPage = (source: SourceSettings, document: RuntimeLayer, scope: SourceScope, revision: string) =>
  <ToolsPage source={source} document={document} scope={scope} revision={revision} />;

it('configures a complete reasoning draft, preserves invalid JSON, and clears only the order', async () => {
  const original = cfg3Effective().document.models!.main;
  const { request_params: _, ...rest } = original;
  const main = { ...rest, default_profile: 'z-low', profiles: {
    'z-low': { max_output_tokens: 512, request_params: { effort: 'none' } },
    'a-high': { request_params: { effort: 'high' } },
  } };
  const source = catalogSource('user', { models: { main } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  expect(screen.getByText('Not configured')).toBeTruthy();
  expect(writes).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole('button', { name: 'Configure reasoning order' }));
  const list = () => screen.getByRole('list', { name: 'Reasoning order (low to high)' });
  const ids = () => [...list().children].map(row => row.getAttribute('data-profile-order'));
  expect(ids()).toEqual(['a-high', 'z-low']);
  const json = screen.getByLabelText('API parameters (JSON)');
  changeJson(json, '{"request_params":');
  const up = screen.getByRole('button', { name: 'Move z-low up' });
  fireEvent.click(up);
  expect(ids()).toEqual(['z-low', 'a-high']);
  expect(document.activeElement).toBe(up);
  expect(readJson(json)).toBe('{"request_params":');
  fireEvent.click(screen.getByRole('button', { name: 'Profile a-high' }));
  expect(readJson(screen.getByLabelText('API parameters (JSON)'))).toBe('{"request_params":');
  expect(jsonValidity(json).checkValidity()).toBe(false);
  changeJson(json, JSON.stringify(main.profiles['z-low'].request_params));
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(1));
  expect(writes.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...main, reasoning_profile_order: ['z-low', 'a-high'],
  } } });
  fireEvent.click(screen.getByRole('button', { name: 'Clear reasoning order' }));
  expect(screen.getByText('Not configured')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(2));
  expect(writes.mock.calls[1][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...main, reasoning_profile_order: undefined,
  } } });
});

it('keeps reasoning membership coherent on add, delete, final delete and reset', async () => {
  const { request_params: _, ...rest } = cfg3Effective().document.models!.main;
  const main = { ...rest, default_profile: 'b', profiles: { a: { request_params: {} }, b: { request_params: {} } }, reasoning_profile_order: ['b', 'a'] };
  const source = catalogSource('user', { models: { main } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  const long = 'custom-profile-with-a-long-identity-'.repeat(5);
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: long } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  expect(screen.getByRole('status').textContent).toContain(`Profile ${long} was placed last`);
  const ids = () => [...screen.getByRole('list', { name: 'Reasoning order (low to high)' }).children].map(row => row.getAttribute('data-profile-order'));
  expect(ids()).toEqual(['b', 'a', long]);
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile b' }));
  expect(ids()).toEqual(['a', long]);
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(1));
  expect(writes.mock.calls[0][0]).toMatchObject({ mutation: { authored: { default_profile: 'a', reasoning_profile_order: ['a', long] } } });
  fireEvent.click(screen.getByRole('button', { name: 'Reset form' }));
  expect(ids()).toEqual(['b', 'a']);
  expect(screen.queryByRole('button', { name: `Profile ${long}` })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile a' }));
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile b' }));
  expect(screen.queryByRole('list', { name: 'Reasoning order (low to high)' })).toBeNull();
  expect(screen.getByText('Add a profile to configure reasoning levels.')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledTimes(2));
  expect(writes.mock.calls[1][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...rest, profiles: undefined, default_profile: undefined, reasoning_profile_order: undefined,
  } } });
});

it('preserves source-authored protocol overrides when editing unrelated Model fields', async () => {
  const model = { ...cfg3Effective().document.models!.main, capabilities: { ...cfg3Effective().document.models!.main.capabilities }, default_profile: 'deep', reasoning_profile_order: ['quick', 'deep'], profiles: { deep: { max_output_tokens: 2048, request_params: { reasoning: { effort: 'high' }, stop: [null] } }, quick: { request_params: {} } }, compat: { chat_max_tokens_field: 'max_completion_tokens' as const, chat_stream_usage: 'supported' as const, chat_reasoning_replay: 'omit' as const, chat_tool_protocol: 'native' as const } };
  const source = catalogSource('workspace', { models: { main: model } });
  source.user.authored!.models = { main: model };
  const { writes: write, rerender } = await renderEditor(modelDetail(source, 'workspace', 'exact', 'main'), { source, context: source });
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'new-wire' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(write).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...model, id: 'new-wire' } } }, 'exact'));
  rerender(<ModelsPage {...modelProbeFixture} source={source} scope="workspace" revision="exact"
    models={['main']} profiles={{}} focus={{ kind: 'provider', id: 'transport' }} onFocus={noop} onRefresh={noop} />);
  await confirmAction('Use global default Model main', within(screen.getByRole('listitem', { name: 'main' })));
  await waitFor(() => expect((screen.getAllByRole('button', { name: 'Save' }).pop()! as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: null } }, 'exact'));
});

it('never authors a protocol from the Model editor', async () => {
  const model = { ...cfg3Effective().document.models!.main, compat: { chat_reasoning_replay: 'reasoning' as const } };
  const source = catalogSource('user', { models: { main: model } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  expect(screen.queryByRole('button', { name: /protocol compatibility/i })).toBeNull();
  for (const label of ['Chat reasoning replay', 'Chat output field', 'Chat stream usage', 'Chat tool protocol', 'Responses storage']) {
    expect(screen.queryByLabelText(label)).toBeNull();
  }
  expect(within(screen.getByRole('dialog', { name: 'Model main' })).queryByLabelText('API format')).toBeNull();
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'changed-wire' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...model, id: 'changed-wire' } } }, 'r1'));
});

it('saves a Chat Model without authoring any protocol overrides', async () => {
  const model = { ...cfg3Effective().document.models!.main,  };
  delete model.compat;
  const source = catalogSource('user', { models: { main: model } });
  const { writes } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'plain-chat' } });
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...model, id: 'plain-chat' } } }, 'r1'));
});

it('authors general Model Profiles as complete presets, moving model parameters into the first one', async () => {
  const original = cfg3Effective().document.models!.main;
  const main = { ...original, capabilities: { ...original.capabilities }, request_params: { temperature: 0.2 } };
  const source = catalogSource('user', { models: { main } });
  const { writes: write } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: 'precise' } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  const precise = within(screen.getByRole('group', { name: 'Profile precise' }));
  expect(JSON.parse(readJson(precise.getByLabelText('API parameters (JSON)')))).toEqual({ temperature: 0.2 });
  expect(precise.getByRole('button', { name: 'Format JSON: API parameters (JSON)' })).toBeTruthy();
  expect(precise.getByLabelText('Profile output limit (optional)')).toHaveProperty('value', '');
  const preciseValue = { max_output_tokens: 1024, request_params: { temperature: 0.1, top_p: 0.5, stop: ['\n', null], metadata: { tier: null } } };
  changeJson(precise.getByLabelText('API parameters (JSON)'), JSON.stringify(preciseValue.request_params));
  fireEvent.change(precise.getByLabelText('Profile output limit (optional)'), { target: { value: '1024' } });
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: 'creative' } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  const creative = within(screen.getByRole('group', { name: 'Profile creative' }));
  expect(JSON.parse(readJson(creative.getByLabelText('API parameters (JSON)')))).toEqual({});
  changeJson(creative.getByLabelText('API parameters (JSON)'), '{"request_params":');
  fireEvent.click(screen.getByRole('button', { name: 'Profile precise' }));
  expect(readJson(screen.getByLabelText('API parameters (JSON)'))).toBe('{"request_params":');
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  expect(screen.queryByLabelText('New profile identity')).toBeNull();
  const creativeValue = { request_params: { temperature: 1.3 } };
  changeJson(creative.getByLabelText('API parameters (JSON)'), JSON.stringify(creativeValue.request_params));
  fireEvent.click(screen.getByRole('button', { name: 'Profile precise' }));
  expect(JSON.parse(readJson(screen.getByLabelText('API parameters (JSON)')))).toEqual(preciseValue.request_params);
  expect(screen.getByLabelText('Profile output limit (optional)')).toHaveProperty('value', '1024');
  fireEvent.click(screen.getByRole('button', { name: 'Profile creative' }));
  expect(JSON.parse(readJson(screen.getByLabelText('API parameters (JSON)')))).toEqual(creativeValue.request_params);
  expect(screen.getByLabelText('Profile output limit (optional)')).toHaveProperty('value', '');
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  const { request_params: _, ...rest } = main;
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...rest, default_profile: 'precise', profiles: {
    precise: preciseValue,
    creative: creativeValue,
  } } } });
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile precise' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save Model main' }));
  await waitFor(() => expect(write).toHaveBeenCalledTimes(2));
  expect(write.mock.calls[1][0]).toMatchObject({ mutation: { authored: { default_profile: 'creative', profiles: { creative: { request_params: { temperature: 1.3 } } } } } });
});

it.each(['all', 'none', 'exact'] as const)('changes one Skill from native %s membership without changing the others', async mode => {
 const source=workspaceSource();
 source.workspace!.authored={agent:{skills:mode==='all'?'all':mode==='none'?[]:['existing']}};
 const {writes}=await renderEditor(<ResourceAvailability source={source} scope="workspace" revision="s1" family="skill" name="review" valid={true}
  skillNames={['review','existing']} skillEnabledByDefault/>,{source,context:source});
 fireEvent.click(screen.getByRole('switch'));
 await waitFor(()=>expect(writes).toHaveBeenCalledWith({kind:'config',mutation:{unit:'skills',authored:mode==='all'?['existing']:mode==='none'?['review']:['existing','review']}},'s1'));
});

it('keeps automatically composed Agent controls out of settings', async () => {
  const controls = ['subagent', 'list_agents', 'send_message', 'wait_agent', 'interrupt_agent'];
  const source = workspaceSource();
  await renderEditor(toolsPage(source, {}, 'workspace', 'c1'), { source, context: source });
  expect(screen.queryByRole('checkbox')).toBeNull();
  for (const name of controls) expect(screen.queryByText(name)).toBeNull();
  // Issue #544 removed per-tool execution-policy authoring; Agent controls stay
  // out of both the whitelist and any obsolete policy card.
  expect(screen.queryByRole('button', { name: 'Advanced Tool policies' })).toBeNull();
  for (const name of controls) expect(screen.queryByRole('form', { name: `${name} policy` })).toBeNull();
  expect(screen.queryByRole('note', { name: 'Agent controls' })).toBeNull();
  cleanup();
  const composed = workspaceSource();
  composed.prospective_resources = {
    definitions: [], resource_diagnostics: [], agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [],
    main: {
      identity: { kind: 'main' }, tools: [], tool_selection: {}, routes: { native: {}, registered: {}, sources: {} }, skills: [], agents: ['reviewer'], workflows: [], plugins: [], diagnostics: [],
      agent_controls: controls.map(name => ({ id: `tool-${name}`, name, origin: 'builtin' as const })),
    },
  };
  await renderEditor(toolsPage(composed, {}, 'workspace', 'c2'), { source: composed, context: composed });
  expect(screen.queryByRole('note', { name: 'Agent controls' })).toBeNull();
});

it('does not expose obsolete native or MCP execution-policy authoring', async () => {
  const context = workspaceSource();
  await renderEditor(<>{toolsPage(context, {}, 'workspace', 'p1')}<AvailabilityDetail source={context} scope="workspace" revision="p1" family="mcp" name="search"/></>, { source: context, context });
  expect(screen.queryByRole('button', { name: 'Advanced Tool policies' })).toBeNull();
  expect(screen.queryByRole('form', { name: 'bash policy' })).toBeNull();
  expect(screen.queryByRole('form', { name: 'MCP policy search' })).toBeNull();
  expect(screen.getByRole('combobox', { name: 'Root Agent exposure for search' })).toBeTruthy();
});

it.each([
  ['Tool mode', 'Code Only', { unit: 'mode', authored: 'code_only' }],
  ['Exposure for read', 'Code Mode', { unit: 'native_tools', authored: { read: 'code_mode', bash: 'disabled' } }],
  ['Exposure for todo', 'Direct', { unit: 'native_tools', authored: { read: 'direct', bash: 'disabled', todo: 'direct' } }],
] as const)('edits only the selected tool setting for %s', async (label, option, mutation) => {
  const document: RuntimeLayer = { agent: { tools: { native: { read: 'direct', bash: 'disabled' } } } };
  const source = cfg3Source();
  source.user.authored = document;
  const { writes } = await renderEditor(toolsPage(source, document, 'user', 'user-1'), { source, context: source });
  await chooseOption(label, option);
  expect(writes).not.toHaveBeenCalled();
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' })[0]);
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation }, 'user-1'));
});

it('disables Scheduler as one group and warns that schedules keep running', async () => {
  const source = cfg3Source();
  source.user.authored = { agent: { tools: { native: { scheduler: 'direct' } } } };
  const { writes } = await renderEditor(toolsPage(source, source.user.authored!, 'user', 'user-1'), { source, context: source });
  await chooseOption('Exposure for scheduler', 'Disabled');
  expect(screen.getByText(/Existing schedules keep running/)).toBeTruthy();
  expect(writes).not.toHaveBeenCalled();
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' })[0]);
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: {
    unit: 'native_tools', authored: { scheduler: 'disabled' },
  } }, 'user-1'));
});

it.each(['search', 'plugin:cad:tools'])('clears an exact raw tool override on %s without broadening the selection', async id => {
  const source = cfg3Source();
  source.user.authored = { agent: { tools: { sources: { [id]: {
    exposure: 'code_mode', selection: ['A.b', 'a.b'], tool_exposure: { 'A.b': 'direct', 'a.b': 'disabled' },
  } } } } };
  const { writes } = await renderEditor(<AvailabilityDetail source={source} scope="user" revision="user-1" family="mcp" name={id} />, { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: `Tool selection for ${id}` }));
  await chooseOption('Exposure for A.b', 'Inherit (Code Mode)');
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'source_tools', id,
    authored: { exposure: 'code_mode', selection: ['A.b', 'a.b'], tool_exposure: { 'a.b': 'disabled' } },
  } }, 'user-1'));
});

function rootInspection(): AgentInspection {
  return {
    identity: { kind: 'main' }, tools: [], agent_controls: [], skills: [], agents: [], workflows: [], plugins: [], diagnostics: [],
    tool_selection: { mode: 'code_only', native: { read: 'direct', todo: 'code_mode', scheduler: 'direct', goal: 'direct' },
      sources: { search: { exposure: 'code_mode', selection: 'all', tool_exposure: { find: 'direct' } } } },
    routes: { native: {}, registered: {}, sources: {} },
  };
}

it('copies child-supported selections once and keeps the wrapper independent of presets', async () => {
  const main = rootInspection();
  const change = vi.fn();
  await renderEditor(<ChildToolFields resources={{ agents: {}, main: main.tool_selection }} value={{ mode: 'code_only' }} change={change} />);
  fireEvent.click(screen.getByRole('button', { name: 'Copy tools' }));
  expect(change).toHaveBeenCalledWith({ ...main.tool_selection, native: { read: 'direct', todo: 'code_mode' } });
  expect(change.mock.calls[0][0].sources).not.toBe(main.tool_selection.sources);
  expect(screen.queryByRole('combobox', { name: 'Agent controls' })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Read-only builtins' }));
  expect(change).toHaveBeenLastCalledWith({ mode: 'code_only', sources: {},
    native: { read: 'direct', grep: 'direct', find: 'direct', ls: 'direct' } });
  fireEvent.click(screen.getByRole('button', { name: 'Clear tools' }));
  expect(change).toHaveBeenLastCalledWith({ mode: 'code_only', sources: {}, native: {} });
});

it('shows native pending sources, helper exceptions and mode-specific permission origins', async () => {
  const inspection = rootInspection();
  const resources = { owner: 'mcp_resources', configured: null, origin: 'automatic', direct: 'hidden_by_only', script: 'allowed' } as const;
  inspection.routes.sources.search = {
    exposure: 'code_mode', demand: 'lazy', status: 'pending', script: 'pending', tools: {}, resources,
    resource_tools: { read_mcp_resource: { ...resources, permissions: { plan: 'deny', automatic: 'ask', full_access: 'allow' },
      permission_origins: { plan: 'exact_tool', automatic: 'source', full_access: 'mode_default' } } },
  };
  await renderEditor(<EffectiveTools inspection={inspection} mode="plan" />);
  fireEvent.click(screen.getByText('Available tools'));
  const section = screen.getByText('search').closest('section')!;
  expect(section.textContent).toContain('Catalog pending');
  expect(section.textContent).toContain('Direct · Hidden by Code Mode Only');
  expect(section.textContent).toContain('Code Mode · Available');
  expect(section.textContent).toContain('read_mcp_resource');
  expect(section.textContent).toContain('Plan · Deny (Tool override)');
  expect(section.textContent).toContain('Automatic · Ask (Server)');
  expect(section.textContent).toContain('Full Access · Allow (Mode default)');
});

it('round-trips an independent Agent profile with guidance and model', async () => {
  const source = cfg3Source();
  const authored = { description: 'Review', instructions: 'Inspect', model: { model: 'main', profile: 'deep', max_output_tokens: { mode: 'catalog_default' as const }, auxiliary: { mode: 'session' as const }, request_params: { temperature: .5, nested: [null] } }, tools: { native: { read: 'code_mode' as const }, mode: 'code_only' as const, sources: { 'python:analysis': { exposure: 'direct' as const, selection: 'all' as const }, search: { exposure: 'disabled' as const, selection: ['lookup'] as [string] } } }, skills: 'all' as const, agents_md: { inherit: false }, timeout_seconds: '30', context: { time: { enabled: false } } };
  source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/workspace/.agents/agents/reviewer.toml', revision: 'agent-r1', authored } }];
  const { writes: write } = await renderEditor(<AgentEditor source={source} target={{ kind: "workspace", id: "A", displayName: "A" }} onClose={() => {}} models={['main']} profiles={{}} name="reviewer" />, { source, context: source });
  expect((screen.getAllByRole('button', { name: 'Save' }).pop()! as HTMLButtonElement).disabled).toBe(true);
  fireEvent.change(screen.getByLabelText('When to use'), { target: { value: 'Review draft' } });
  fireEvent.change(screen.getByLabelText('When to use'), { target: { value: 'Review' } });
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenCalledWith({ kind: 'agent', name: 'reviewer', authored }, 'agent-r1'));
});

it.each(['search', 'python:analysis'])('Re-enables %s with the saved exact selection', async id => {
  const source = cfg3Source();
  const document: RuntimeLayer = { agent: { tools: { sources: { [id]: { exposure: 'disabled', selection: ['inspect'] } } } } };
  source.user.authored = document;
  const editor = id === 'search'
    ? <AvailabilityDetail source={source} scope="user" revision="tools-r1" family="mcp" name="search"/>
    : toolsPage(source, document, 'user', 'tools-r1');
  const { writes: write } = await renderEditor(editor, { source, context: source });
  await chooseOption(`Root Agent exposure for ${id}`, 'Code Mode');
  if (id.startsWith('python:')) fireEvent.click(screen.getAllByRole('button', { name: 'Save' })[0]);
  await waitFor(() => expect(write).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'source_tools', id,
    authored: { exposure: 'code_mode', selection: ['inspect'] } } }, 'tools-r1'));
});

it.each([false, true])('keeps independent resource reads when clearing the last exact tool (missing: %s)', async missing => {
  const source = cfg3Source();
  const id = 'plugin:cad:tools';
  source.user_mcp.authored = { search: { definition: { type: 'stdio', command: 'search' }, retained_env: [], retained_headers: [] } };
  source.prospective_resources = { ...cfg3Effective().resources, definitions: [
    { family: 'mcp', name: id, valid: true, location: { scope: 'user', path: '/plugins/cad/mcp.toml' } },
  ] };
  source.agents = [{ name: 'reviewer', scope: 'user', source: { path: '/user/.agents/agents/reviewer.toml', revision: 'agent-r1',
    authored: { tools: { sources: { [id]: { exposure: 'code_mode', selection: ['measure'], ...(missing && { resources: true }) } } } } } }];
  const load = vi.fn(async () => ({ sources: [{ source_id: id, kind: 'mcp' as const, scope: 'user' as const, state: 'listed' as const,
    tools: [{ name: missing ? 'other' : 'measure', description: 'Measure a drawing', input_schema: { type: 'object' }, result: { type: 'text' as const } }] }] }));
  const reads = new ToolCatalogReads();
  const catalog = reads.scope('user', load);
  const mount = () => renderEditor(<AgentEditor source={source} target={userSettingsTarget} onClose={noop}
    models={[]} profiles={{}} name="reviewer" mcpCatalog={(_, name, owner) => catalog.source(name, owner)} />, { source, context: source });
  const { writes: write, view } = await mount();
  fireEvent.click(screen.getByRole('button', { name: 'Resources' }));
  const card = within(screen.getByRole('region', { name: id }));
  expect(load).not.toHaveBeenCalled();
  fireEvent.click(card.getByRole('button', { name: id }));
  expect(load).not.toHaveBeenCalled();
  fireEvent.click(card.getByRole('button', { name: 'Load tool catalog' }));
  await waitFor(() => expect(load).toHaveBeenCalledExactlyOnceWith(id, undefined, 'user', expect.any(AbortSignal), undefined));
  if (missing) fireEvent.click(await card.findByRole('button', { name: `Remove ${id} · measure on save` }));
  else fireEvent.click(await card.findByRole('switch', { name: `${id} · measure` }));
  fireEvent.click(screen.getAllByRole('button', { name: /^Save$/ }).find(button => button.closest('[data-settings-footer]'))!);
  await waitFor(() => expect(write).toHaveBeenCalledWith({ kind: 'agent', name: 'reviewer', authored: { tools: { sources: {
    [id]: missing
      ? { exposure: 'code_mode', resources: true, selection: ['measure'], tool_exposure: { measure: 'disabled' } }
      : { exposure: 'disabled', resume_code_mode: true, selection: ['measure'] },
  } } } }, 'agent-r1'));
  if (missing) {
    const saved = write.mock.calls[0][0];
    if (saved.kind !== 'agent' || !saved.authored) throw new Error('Expected saved agent');
    view.unmount();
    source.agents[0].source.authored = saved.authored;
    await mount();
    fireEvent.click(screen.getByRole('button', { name: 'Resources' }));
    const reopened = within(screen.getByRole('region', { name: id }));
    fireEvent.click(reopened.getByRole('button', { name: id }));
    expect(reopened.getByRole('switch', { name: 'Read resources' }).getAttribute('aria-checked')).toBe('true');
    expect(reopened.queryByText('measure')).toBeNull();
    expect(reopened.queryByRole('button', { name: /Remove .*measure/ })).toBeNull();
  }
});

it('replaces default model intent on the Models page', async () => {
  const auxiliary = { mode: 'explicit' as const, model: 'summary' };
  const main = cfg3Effective().document.models!.main;
  const source = catalogSource('workspace', {
    providers: cfg3Source().user.authored!.providers,
    models: { main, other: { ...main, id: 'other' }, plain: { ...main, id: 'plain' } },
    agent: { model: {
      model: 'main', profile: 'quick', request_params: { temperature: .4 },
      max_output_tokens: { mode: 'limit', tokens: 4096 }, auxiliary,
    } },
  });
  const { writes: write } = await renderEditor(
    <ModelsPage {...modelProbeFixture} source={source} scope="workspace" revision="root-r1" models={['main', 'other', 'plain']}
      profiles={{ main: ['deep', 'quick'], other: ['quick', 'high'] }} onFocus={noop} onRefresh={noop} />,
    { source, context: source });
  const model = within(screen.getByRole('form', { name: 'Default model' }));
  for (const label of ['Output limit', 'Request parameter overrides']) {
    expect(model.queryByLabelText(label, { exact: true })).toBeNull();
  }
  expect(model.getByRole('button', { name: 'Auxiliary models' })).toBeTruthy();
  await chooseOption('Profile', 'deep', model);
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'root_model',
    authored: { model: 'main', profile: 'deep', auxiliary },
  } }, 'root-r1'));
  await chooseOption('Profile', 'quick', model);
  await chooseOption('Model', 'other', model);
  expect(model.getByRole('combobox', { name: /Profile$/ }).textContent).toContain('Model default profile');
  fireEvent.click(model.getByRole('combobox', { name: /Profile$/ }));
  expect(screen.queryByRole('option', { name: 'deep' })).toBeNull();
  const high = screen.getByRole('option', { name: 'high' });
  fireEvent.pointerDown(high);
  fireEvent.click(high);
  await chooseOption('Model', 'plain', model);
  expect(model.queryByRole('combobox', { name: /Profile$/ })).toBeNull();
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'root_model',
    authored: { model: 'plain', auxiliary },
  } }, 'root-r1'));

  fireEvent.click(model.getByRole('button', { name: 'Auxiliary models' }));
  await chooseOption('Auxiliary model', 'other', model);
  await chooseOption('Auxiliary reasoning profile', 'Explicit profile', model);
  await chooseOption('Auxiliary profile', 'quick', model);
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'root_model',
    authored: { model: 'plain',
      auxiliary: { mode: 'explicit', model: 'other', profile: { mode: 'explicit', id: 'quick' } } },
  } }, 'root-r1'));
});

it('saves the automatic project guidance switch', async () => {
  const { writes: write } = await renderEditor(<AgentPage config={{ document: {}, revision: 'root-r1' }} />);
  const guidance = within(screen.getByRole('form', { name: 'Project guidance' }));
  const automatic = guidance.getByRole('switch', { name: 'Automatically load project guidance' });
  expect(automatic.getAttribute('aria-checked')).toBe('true');
  expect(guidance.queryByRole('button', { name: 'Advanced options' })).toBeNull();
  fireEvent.click(automatic);
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenLastCalledWith({ kind: 'config', mutation: { unit: 'project_guidance', authored: { inherit: false } } }, 'root-r1'));
});

it('a named Agent preserves and edits the complete explicit Auxiliary Model independently', async () => {
  const summary = { mode: 'explicit' as const, model: 'summary-a', profile: { mode: 'explicit' as const, id: 'deep' }, max_output_tokens: { mode: 'limit' as const, tokens: 2048 }, request_params: { temperature: .2 } };
  const model = { model: 'main', profile: 'fast', request_params: { temperature: .7 }, auxiliary: summary };
  const models = ['main', 'summary-a', 'summary-b'];
  const profiles = { main: ['fast'], 'summary-a': ['deep'], 'summary-b': ['deep', 'quick'] };
  const source = cfg3Source();
  source.target = { kind: 'workspace', directory: '/workspace/A' };
  source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/agent.toml', revision: 'r1', authored: { model } } }];
  const { writes: write } = await renderEditor(<AgentEditor source={source} target={{ kind: "workspace", id: "A", displayName: "A" }} onClose={() => {}} models={models} profiles={profiles} name="reviewer" />, { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Advanced' }));
  const commit = async (expected: ModelLayer) => {
    const before = write.mock.calls.length;
    const form = screen.getByRole('form', { name: 'Agent reviewer' }) as HTMLFormElement;
    expect(form.checkValidity()).toBe(true);
    fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
    await waitFor(() => expect(write).toHaveBeenCalledTimes(before + 1));
    expect(write.mock.calls.at(-1)).toEqual([{ kind: 'agent', name: 'reviewer', authored: { model: expected } }, 'r1']);
  };
  await chooseOption('Auxiliary model', 'summary-b');
  await commit({ ...model, auxiliary: { ...summary, model: 'summary-b' } });
  const nested = within(screen.getByRole('group', { name: 'Auxiliary model settings' }));
  await chooseOption('Auxiliary reasoning profile', 'Explicit profile');
  await chooseOption('Auxiliary profile', 'quick');
  fireEvent.change(nested.getByLabelText('Output limit (Auxiliary)'), { target: { value: '1024' } });
  changeJson(nested.getByLabelText('Request parameter overrides (Auxiliary)'), '{"temperature": 0.4, "seed": null}');
  await commit({ ...model, auxiliary: { ...summary, model: 'summary-b', profile: { mode: 'explicit', id: 'quick' }, max_output_tokens: { mode: 'limit', tokens: 1024 }, request_params: { temperature: .4, seed: null } } });
  await chooseOption('Auxiliary reasoning profile', 'Model default');
  fireEvent.change(nested.getByLabelText('Output limit (Auxiliary)'), { target: { value: '' } });
  const { profile: _, ...withoutProfile } = summary;
  await commit({ ...model, auxiliary: { ...withoutProfile, model: 'summary-b', profile: { mode: 'model_default' }, max_output_tokens: { mode: 'catalog_default' }, request_params: { temperature: .4, seed: null } } });
  await chooseOption('Auxiliary model', 'Follow selected model');
  await commit({ ...model, auxiliary: { mode: 'session', profile: { mode: 'lowest' } } });
  await chooseOption('Auxiliary model', 'summary-a');
  await commit({ ...model, auxiliary: { mode: 'explicit', model: 'summary-a', profile: { mode: 'lowest' } } });
}, 30000);

it('the explicit Auxiliary Model variant owns complete labels in each locale without changing native payloads', async () => {
  const summary = { mode: 'explicit' as const, model: 'summary-a', profile: { mode: 'explicit' as const, id: 'deep' }, max_output_tokens: { mode: 'limit' as const, tokens: 2048 }, request_params: { temperature: .2 } };
  const model = { model: 'main', profile: 'main-profile', max_output_tokens: { mode: 'limit' as const, tokens: 4096 }, request_params: { temperature: .7 }, auxiliary: summary };
  const source = cfg3Source();
  source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/agent.toml', revision: 'r1', authored: { model } } }];
  const { writes: write, context } = await renderEditor(<AgentEditor source={source} target={{ kind: "workspace", id: "A", displayName: "A" }} onClose={() => {}} models={['main', 'summary-a']} profiles={{ main: ['main-profile'], 'summary-a': ['deep', 'quick'] }} name="reviewer" />, { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Advanced' }));
  const labels = (locale: 'en' | 'zh') => {
    const tx = translator(locale);
    const group = screen.getByRole('group', { name: tx('settings:models-page.auxiliary-model-settings') });
    const nested = within(group);
    return {
      group,
      profile: screen.getByRole('combobox', { name: (name: string) => name.endsWith(tx('settings:models-page.auxiliary-profile')) }),
      limit: nested.getByLabelText(tx('settings:models-page.output-limit-auxiliary')) as HTMLInputElement,
      params: nested.getByLabelText(tx('settings:models-page.request-parameter-overrides-auxiliary')) as HTMLElement,
      outer: screen.getByLabelText(tx('settings:models-page.request-parameter-overrides')) as HTMLElement,
    };
  };
  const english = labels('en');
  expect([english.limit.value, readJson(english.params), readJson(english.outer)]).toEqual(['2048', '{\n  "temperature": 0.2\n}', '{\n  "temperature": 0.7\n}']);
  expect(english.profile.textContent).toContain('deep');
  expect(screen.getByLabelText('Output limit (Auxiliary)')).toBe(english.limit);
  const snapshot = context();

  act(() => localeController.setLocale('zh'));
  const chinese = labels('zh');
  expect([chinese.limit, chinese.params, chinese.outer]).toEqual([english.limit, english.params, english.outer]);
  expect(screen.getByLabelText('输出上限（辅助）')).toBe(english.limit);
  expect(screen.getByLabelText('请求参数覆盖（辅助）')).toBe(english.params);
  expect(screen.getByRole('combobox', { name: /辅助配置档$/ })).toBe(chinese.profile);
  expect(within(chinese.group).queryAllByRole('button', { name: /Summary|Auxiliary/ })).toEqual([]);
  expect(chinese.group.textContent).not.toMatch(/Summary|Profile|Output limit|Request parameter/);
  expect(write).not.toHaveBeenCalled();
  expect(context()).toBe(snapshot);

  fireEvent.change(chinese.limit, { target: { value: '1024' } });
  changeJson(chinese.params, '{"temperature": 0.4}');
  const zh = translator('zh');
  fireEvent.click(screen.getAllByRole('button', { name: zh('settings:bridge.save') }).pop()!);
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0]).toEqual([{ kind: 'agent', name: 'reviewer', authored: { model: {
    ...model, auxiliary: { ...summary, max_output_tokens: { mode: 'limit', tokens: 1024 }, request_params: { temperature: .4 } },
  } } }, 'r1']);
});

it.each([{}, { description: 'Review' }, { instructions: 'Inspect' }])('saves an Agent with optional profile text omitted: %j', async authored => {
  const source = cfg3Source();
  source.agents = [{ name: 'optional', scope: 'workspace', source: { path: '/agent.toml', revision: 'optional-r1', authored } }];
  const { writes: write } = await renderEditor(<AgentEditor source={source} target={{ kind: "workspace", id: "A", displayName: "A" }} onClose={() => {}} models={[]} profiles={{}} name="optional" />, { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Resources' }));
  fireEvent.click(screen.getByRole('switch', { name: 'read' }));
  expect((screen.getByRole('form', { name: 'Agent optional' }) as HTMLFormElement).checkValidity()).toBe(true);
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(write).toHaveBeenCalledWith({ kind: 'agent', name: 'optional', authored: { ...authored, tools: { native: { read: 'direct' } } } }, 'optional-r1'));
});

async function requestParameters() {
  const main = { ...cfg3Effective().document.models!.main, request_params: { temperature: 1, top_p: 0.5 } };
  const source = catalogSource('user', { models: { main } });
  const editor = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  return { ...editor, main, input: screen.getByLabelText('Model request parameters') as HTMLElement };
}
const invalidJson = 'Not valid JSON. Nothing is saved until the text is one complete JSON object.';
const save = () => screen.getByRole('button', { name: 'Save Model main' }) as HTMLButtonElement;

it('keeps invalid Model parameters mounted until repaired before creating the first profile', async () => {
  const { writes, main, input } = await requestParameters();
  changeJson(input, '{"temperature":');
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  expect(screen.queryByLabelText('New profile identity')).toBeNull();
  expect(screen.getByLabelText('Model request parameters')).toBe(input);
  expect(readJson(input)).toBe('{"temperature":');
  expect(jsonValidity(input).validity.valid).toBe(false);
  expect(screen.getByRole('alert').textContent).toBe(invalidJson);
  expect(writes).not.toHaveBeenCalled();
  changeJson(input, '{"temperature": 0.3}');
  fireEvent.click(screen.getByRole('button', { name: 'Add profile' }));
  fireEvent.change(screen.getByLabelText('New profile identity'), { target: { value: 'precise' } });
  fireEvent.keyDown(screen.getByLabelText('New profile identity'), { key: 'Enter' });
  expect(JSON.parse(readJson(screen.getByLabelText('API parameters (JSON)')))).toEqual({ temperature: 0.3 });
  fireEvent.click(save());
  const { request_params: _, ...rest } = main;
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: {
    ...rest, default_profile: 'precise', profiles: { precise: { request_params: { temperature: 0.3 } } },
  } } }, 'r1'));
});

it('a pasted object with nested values, arrays and null becomes the structured draft', async () => {
  const { writes: write, main, input } = await requestParameters();
  expect(readJson(input)).toBe('{\n  "temperature": 1,\n  "top_p": 0.5\n}');
  changeJson(input, '{"provider": {"order": ["a", "b"], "fallback": null}, "stop": [null, "\\n"], "seed": null}');
  expect(jsonValidity(input).validity.valid).toBe(true);
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main,
    request_params: { provider: { order: ['a', 'b'], fallback: null }, stop: [null, '\n'], seed: null } } } });
});

it('an actor-owned reset replaces a mounted JSON buffer, its error and its validity, and a later edit starts from it', async () => {
  const { writes: write, main, input } = await requestParameters();
  changeJson(input, '{"temperature": 2}');
  changeJson(input, '{"temperature": 2');
  expect(readJson(input)).toBe('{"temperature": 2');
  expect(screen.getByText(invalidJson)).toBeTruthy();
  expect(jsonValidity(input).validity.valid).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: 'Reset form' }));
  await waitFor(() => expect((screen.getByRole('button', { name: 'Reset form' }) as HTMLButtonElement).disabled).toBe(true));
  expect(screen.getByLabelText('Model request parameters')).toBe(input);
  expect(readJson(input)).toBe('{\n  "temperature": 1,\n  "top_p": 0.5\n}');
  expect(screen.queryByText(invalidJson)).toBeNull();
  expect(jsonValidity(input).validity.valid).toBe(true);
  expect(jsonValidity(input).validationMessage).toBe('');
  expect(save().disabled).toBe(true);
  changeJson(input, readJson(input).replace('0.5', '0.25'));
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, request_params: { temperature: 1, top_p: 0.25 } } } });
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(settle => { resolve = settle; });
  return { promise, resolve };
}
const canonical = '{\n  "temperature": 1,\n  "top_p": 0.5\n}';
async function ownedRequestParameters() {
  const main = { ...cfg3Effective().document.models!.main, request_params: { temperature: 1, top_p: 0.5 } };
  const source = catalogSource('user', { models: { main } });
  const reads: Array<ReturnType<typeof deferred<SourceSettings>>> = [];
  const writes: Array<ReturnType<typeof deferred<WriteOutcome>>> = [];
  const editor = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), {
    source, context: source,
    write: () => { const next = deferred<WriteOutcome>(); writes.push(next); return next.promise; },
    reread: () => { const next = deferred<SourceSettings>(); reads.push(next); return next.promise; },
  });
  const input = screen.getByLabelText('Model request parameters') as HTMLElement;
  const revision = (name: string, models: Record<string, unknown>) => {
    const next = sameRevision(catalogSource('user', { models }), name);
    return next;
  };
  const observe = async (next: SourceSettings) => {
    await act(async () => { editor.actor.send({ type: 'REFRESH' }); });
    await waitFor(() => expect(reads.length).toBeGreaterThan(0));
    await act(async () => { reads.shift()!.resolve(structuredClone(next)); });
    await waitFor(() => expect(editor.context().observation?.user.revision).toBe(next.user.revision));
    editor.rerender(modelDetail(next, 'user', next.user.revision, 'main'));
  };
  return { ...editor, main, input, revision, observe, reads, nativeWrites: writes };
}
function restored(input: HTMLElement, text = canonical) {
  expect(screen.getByLabelText('Model request parameters')).toBe(input);
  expect(readJson(input)).toBe(text);
  expect(screen.queryByRole('alert')).toBeNull();
  expect(input.getAttribute('aria-invalid')).not.toBe('true');
  expect(jsonValidity(input).validity.valid).toBe(true);
  expect(jsonValidity(input).validationMessage).toBe('');
}
function unparsed(input: HTMLElement, text = '{"temperature": 2') {
  changeJson(input, text);
  expect(readJson(input)).toBe(text);
  expect(screen.getByText(invalidJson)).toBeTruthy();
  expect(input.getAttribute('aria-invalid')).toBe('true');
  expect(jsonValidity(input).validity.valid).toBe(false);
}
const contextWindow = () => screen.getByLabelText('Context window') as HTMLInputElement;
const discardButton = () => screen.queryAllByRole('button', { name: 'Reset form' }).find(button => !(button as HTMLButtonElement).disabled) ?? null;

it('Discard resets unparsed JSON even when the discarded draft never changed request_params', async () => {
  const { writes: write, main, input } = await requestParameters();
  fireEvent.change(contextWindow(), { target: { value: '64000' } });
  unparsed(input);
  fireEvent.click(discardButton()!);
  await waitFor(() => expect(discardButton()).toBeNull());
  restored(input);
  expect(contextWindow().value).toBe(String(main.context_window));
  expect(save().disabled).toBe(true);
  changeJson(input, '{"temperature": 0.3}');
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, request_params: { temperature: 0.3 } } } });
});

it('an unrelated source observation keeps unparsed JSON, and the explicit reviewed revision resets it', async () => {
  const { main, input, revision, observe, nativeWrites } = await ownedRequestParameters();
  unparsed(input);
  await observe(revision('r2', { main: { ...main, max_output_tokens: main.max_output_tokens - 1 } }));
  expect(readJson(input)).toBe('{"temperature": 2');
  expect(screen.getByText(invalidJson)).toBeTruthy();
  expect(jsonValidity(input).validity.valid).toBe(false);
  fireEvent.change(contextWindow(), { target: { value: '64000' } });
  unparsed(input, '{"top_p": ');
  await observe(revision('r3', { main: { ...main, max_output_tokens: main.max_output_tokens - 2 } }));
  expect(await screen.findByRole('button', { name: 'Use latest setting' })).toBeTruthy();
  expect(readJson(input)).toBe('{"top_p": ');
  fireEvent.click(screen.getByRole('button', { name: 'Use latest setting' }));
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Use latest setting' })).toBeNull());
  restored(input);
  expect(contextWindow().value).toBe('64000');
  expect(discardButton()).toBeTruthy();
  expect(nativeWrites).toHaveLength(0);
  changeJson(input, '{"temperature": 0.3}');
  fireEvent.click(save());
  await waitFor(() => expect(nativeWrites).toHaveLength(1));
});

it('the authoritative observation that settles a commit resets unparsed JSON even when request_params never changed', async () => {
  const { writes: write, main, input, revision, nativeWrites, reads, rerender } = await ownedRequestParameters();
  fireEvent.change(contextWindow(), { target: { value: '64000' } });
  fireEvent.click(save());
  await waitFor(() => expect(nativeWrites).toHaveLength(1));
  const committed = revision('r2', { main: { ...main, context_window: '64000' } });
  await act(async () => { nativeWrites[0]!.resolve({ acknowledgement: sourceReceipt(committed) }); });
  unparsed(input, '{"temperature": 3');
  await waitFor(() => expect(reads.length).toBeGreaterThan(0));
  await act(async () => { reads.shift()!.resolve(structuredClone(committed)); });
  rerender(modelDetail(committed, 'user', 'r2', 'main'));
  await waitFor(() => expect(readJson(input)).toBe(canonical));
  restored(input);
  expect(contextWindow().value).toBe('64000');
  expect(discardButton()).toBeNull();
  expect(write).toHaveBeenCalledTimes(1);
  changeJson(input, '{"temperature": 4}');
  fireEvent.click(save());
  await waitFor(() => expect(nativeWrites).toHaveLength(2));
  expect(write.mock.calls[1]).toEqual([{ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, context_window: '64000', request_params: { temperature: 4 } } } }, 'r2']);
});

it('an unrelated Model edit resubmits binary64-exact request parameters exactly as native emitted them', async () => {
  const emitted = '{"seed":9007199254740992,"floor":-9007199254740991,"big":10000000000000000000,"tiny":5.357830195732913e-76,"huge":1e300,"nested":{"list":[0.1,{"n":-2.5e-7}]}}';
  const main = { ...cfg3Effective().document.models!.main, request_params: JSON.parse(emitted) as Record<string, unknown> };
  const source = catalogSource('user', JSON.parse(JSON.stringify({ models: { main } })) as Record<string, unknown>);
  const { writes: write } = await renderEditor(modelDetail(source, 'user', 'r1', 'main'), { source, context: source });
  fireEvent.change(screen.getByLabelText('Context window'), { target: { value: '64000' } });
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  const sent = JSON.stringify(write.mock.calls[0][0]);
  const params = (JSON.parse(sent) as { mutation: { authored: { request_params: unknown } } }).mutation.authored.request_params;
  expect(JSON.stringify(params)).toBe(JSON.stringify(JSON.parse(emitted)));
  for (const literal of ['9007199254740992', '-9007199254740991', '10000000000000000000', '5.357830195732913e-76', '1e+300', '0.1', '-2.5e-7'])
    expect(sent).toContain(literal);
});

const duplicate = (line: number, column: number) => `The JSON text repeats an object key at line ${line}, column ${column}.`;
const inexact = (line: number, column: number) => `The number at line ${line}, column ${column} cannot be kept exactly: rustX, the browser and providers read JSON numbers as IEEE 754 binary64 values, and this one would be rounded. Nothing is saved until it is changed.`;

it.each([
  ['{"budget":', invalidJson],
  ['[1, 2]', 'Request parameters must be a JSON object.'],
  ['null', 'Request parameters must be a JSON object.'],
  ['{"a": 1, "a": 2}', duplicate(1, 10)],
  ['{"outer": {"list": [{"k": 1, "k": 1}]}}', duplicate(1, 30)],
  ['{"sk-SECRET [x] \\"q\\"": 1, "sk-SECRET [x] \\"q\\"": 2}', duplicate(1, 28)],
  ['{"seed": 9007199254740993}', inexact(1, 10)],
  ['{\n  "a": [1.5, {"b": -9007199254740993}]\n}', inexact(2, 20)],
  ['{"t": 0.12345678901234567890}', inexact(1, 7)],
])('invalid text %s stays visible and diagnosed locally and never reaches the draft', async (text, diagnostic) => {
  const { writes: write, main, input } = await requestParameters();
  changeJson(input, text);
  expect(readJson(input)).toBe(text);
  expect(screen.getByText(diagnostic)).toBeTruthy();
  expect(jsonValidity(input).validationMessage).toBe(diagnostic);
  expect(jsonValidity(input).validity.valid).toBe(false);
  expect(save().disabled).toBe(true);
  expect((screen.getByRole('button', { name: 'Reset form' }) as HTMLButtonElement).disabled).toBe(true);
  changeJson(input, '{"budget": 32}');
  expect(readJson(input)).toBe('{"budget": 32}');
  expect(screen.queryByText(diagnostic)).toBeNull();
  expect(jsonValidity(input).validity.valid).toBe(true);
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: { ...main, request_params: { budget: 32 } } } });
});

it('whitespace and key order alone are not an edit and begin no draft', async () => {
  const { writes: write, input } = await requestParameters();
  changeJson(input, '{ "top_p" : 0.5,\n\n   "temperature":1 }');
  expect(readJson(input)).toBe('{ "top_p" : 0.5,\n\n   "temperature":1 }');
  expect(jsonValidity(input).validity.valid).toBe(true);
  expect(save().disabled).toBe(true);
  expect((screen.getByRole('button', { name: 'Reset form' }) as HTMLButtonElement).disabled).toBe(true);
  expect(write).not.toHaveBeenCalled();
});

it.each([['  ', false], ['{}', true]] as const)('blank optional parameters are absent, while an explicit empty object is authored: %j', async (text, present) => {
  const { writes: write, main, input } = await requestParameters();
  const { request_params: _, ...absent } = main;
  changeJson(input, text);
  fireEvent.click(save());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(write.mock.calls[0][0]).toEqual({ kind: 'config', mutation: { unit: 'model', id: 'main', authored: present ? { ...absent, request_params: {} } : absent } });
});

it('a portaled Model editor closes its native fields when transport is lost, while its close control remains available', async () => {
  const source = catalogSource('user', { models: { main: cfg3Effective().document.models!.main } });
  const { actor, writes: write } = await renderEditor(modelDetail(source,'user','r1','main'), {source,context:source});
  const input = screen.getByLabelText('Model ID') as HTMLInputElement;
  fireEvent.change(input,{target:{value:'preserved-wire-id'}});
  await act(async () => actor.send({type:'TRANSPORT',connection:'disconnected',generation:1,publication:undefined}));
  expect(input.matches(':disabled')).toBe(true);
  expect(screen.getByText('Disconnected. Reconnect to edit or save.')).toBeTruthy();
  expect((screen.getByRole('button',{name:'Close'}) as HTMLButtonElement).disabled).toBe(false);
  expect(input.value).toBe('preserved-wire-id');
  expect(write).not.toHaveBeenCalled();
});


it.each([
  ['direct', 'direct', 'direct'], ['direct', 'disabled', 'disabled'], ['direct', 'code_mode', 'conflict'],
  ['hybrid', 'direct', 'both'], ['hybrid', 'disabled', 'disabled'], ['hybrid', 'code_mode', 'script'],
  ['code_only', 'direct', 'script'], ['code_only', 'disabled', 'disabled'], ['code_only', 'code_mode', 'script'],
] as const)('previews %s mode and %s exposure as %s', (mode, exposure, route) => {
  expect(previewRoute(mode, exposure)).toBe(route);
});

it('distinguishes actual declarations, pending routes and missing session evidence', async () => {
  const inspection = rootInspection();
  inspection.declared_direct = ['read'];
  for (const name of ['read', 'write', 'edit']) inspection.routes.native[name] = {
    owner: 'builtin', origin: 'configured', configured: 'direct', direct: 'allowed', script: name === 'edit' ? 'code_mode_off' : 'allowed',
  };
  await renderEditor(<EffectiveTools context="instance" inspection={inspection} />);
  expect(screen.getByText(/^Available through Code Mode now/)).toBeTruthy();
  expect(screen.getByText(/^Direct calls start/)).toBeTruthy();
  expect(screen.getByText('Direct calls available')).toBeTruthy();
  await renderEditor(<EffectiveTools context="instance" inspection={rootInspection()} />);
  expect(screen.getByText(/Direct call availability unknown/)).toBeTruthy();
});


it('resets a single Workspace group to Global and preserves unrelated overrides through filtering', async () => {
  const source = cfg3Source();
  source.user.authored = { agent: { tools: { native: { scheduler: 'code_mode', read: 'direct' } } } };
  const document: RuntimeLayer = { agent: { tools: { native: { scheduler: 'disabled', write: 'direct' } } } };
  source.workspace!.authored = document;
  const { writes } = await renderEditor(toolsPage(source, document, 'workspace', 'workspace-1'), { source, context: source });
  const search = screen.getByRole('searchbox');
  fireEvent.change(search, { target: { value: 'schedule_view' } });
  expect(screen.queryByRole('combobox', { name: 'Exposure for read' })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Reset scheduler to Code Mode' }));
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Reset' }));
  expect(screen.getByRole('combobox', { name: 'Exposure for scheduler' }).getAttribute('data-value')).toBe('code_mode');
  fireEvent.change(search, { target: { value: 'no-such-member' } });
  expect(screen.getByText(/No matching tools/)).toBeTruthy();
  fireEvent.change(search, { target: { value: '' } });
  expect(screen.getByRole('combobox', { name: 'Exposure for read' }).getAttribute('data-value')).toBe('direct');
  expect(writes).not.toHaveBeenCalled();
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' })[0]);
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'config', mutation: { unit: 'native_tools', authored: { write: 'direct' } } }, 'workspace-1'));
});

it('compares saved and draft routes when mode and inherited tool exposures change together', async () => {
  const source = cfg3Source();
  source.user.authored = { agent: { tools: { mode: 'hybrid', native: { todo: 'disabled' } } } };
  const document: RuntimeLayer = { agent: { tools: { sources: {
    search: { exposure: 'direct', selection: ['lookup'], tool_exposure: { lookup: 'code_mode' } },
  } } } };
  source.workspace!.authored = document;
  const { writes } = await renderEditor(toolsPage(source, document, 'workspace', 'r1'), { source, context: source });
  await chooseOption('Tool mode', 'Direct');
  await chooseOption('Exposure for todo', 'Direct');
  expect(within(window.document.getElementById('tool-todo')!).getByText('Disabled → Direct only')).toBeTruthy();
  await chooseOption('Root Agent exposure for search', 'Disabled');
  const search = window.document.getElementById('tool-search')!;
  expect(search.textContent).toContain('Direct and through Code Mode → Disabled');
  expect(search.textContent).toContain('lookup · Through Code Mode only → Disabled');
  expect(writes).not.toHaveBeenCalled();
});

it('stages exceptions, removes missing grants and snapshots only the group switched to independent', async () => {
  const source = workspaceSource();
  source.agent_resources = {
    hooks: [{ id: 'user:audit', workspace: false, enabled: true }, { id: 'workspace:check', workspace: true, enabled: false }],
    plugins: [{ binding: 'docs', workspace: false, enabled: true, mcp: ['repository'], skills: ['review'], hooks: ['check'] }],
    skills: [],
  };
  const inherit = { native: true, mcp: true, skills: true, plugins: true, hooks: true };
  source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/agent.toml', revision: 'r1',
    authored: { inherit, exceptions: { plugins: { stale: 'disabled' }, hooks: { 'workspace:check': true } } } } }];
  const { writes } = await renderEditor(<AgentEditor source={source} target={{ kind: 'workspace', id: 'A', displayName: 'A' }}
    onClose={noop} models={[]} profiles={{}} name="reviewer" />, { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Resources' }));
  expect(screen.queryByText('0 exceptions')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Remove stale on save' }));
  fireEvent.click(screen.getByRole('switch', { name: 'Hooks inherit from main agent' }));
  for (const name of ['audit', 'check']) expect(screen.getByRole('switch', { name }).getAttribute('aria-checked')).toBe('true');
  fireEvent.click(screen.getByRole('button', { name: 'Add Plugins exception' }));
  const dialog = within(await screen.findByRole('dialog', { name: 'Plugins exceptions' }));
  fireEvent.change(dialog.getByRole('searchbox'), { target: { value: 'repository' } });
  fireEvent.click(dialog.getByRole('button', { name: /docs/ }));
  expect(dialog.getByText('review')).toBeTruthy();
  expect(dialog.queryAllByRole('switch')).toHaveLength(0);
  await chooseOption('docs', 'Always off', dialog);
  fireEvent.click(dialog.getByRole('button', { name: 'Done' }));
  expect(writes).not.toHaveBeenCalled();
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'agent', name: 'reviewer', authored: {
    inherit: { ...inherit, hooks: false }, hooks: ['user:audit', 'workspace:check'], exceptions: { plugins: { docs: 'disabled' } },
  } }, 'r1'));
});

it('keeps unavailable independent choices reversible until Save, including disabled exact MCP policies', async () => {
  const source = workspaceSource();
  source.agent_resources = { hooks: [], plugins: [], skills: [] };
  const tools = { sources: {
    'plugin:cad:docs': { exposure: 'direct' as const, selection: 'all' as const },
    retired: { exposure: 'disabled' as const, selection: ['run'] as [string], tool_exposure: { run: 'code_mode' as const } } } };
  source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/agent.toml', revision: 'r1',
    authored: { hooks: ['user:gone'], tools } } }];
  const { writes } = await renderEditor(<AgentEditor source={source} target={{ kind: 'workspace', id: 'A', displayName: 'A' }}
    onClose={noop} models={[]} profiles={{}} name="reviewer" />, { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Resources' }));
  const toggle = (name: string) => screen.getByRole('switch', { name });
  for (const name of ['retired', 'plugin:cad:docs', 'user:gone']) {
    expect(toggle(name).getAttribute('aria-checked')).toBe('true');
    fireEvent.click(toggle(name));
    expect(toggle(name).getAttribute('aria-checked')).toBe('false');
    expect(screen.getByText('Removed on save')).toBeTruthy();
    fireEvent.click(toggle(name));
    expect(screen.queryByText('Removed on save')).toBeNull();
  }
  fireEvent.click(toggle('user:gone'));
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(writes).toHaveBeenCalledWith({ kind: 'agent', name: 'reviewer', authored: { hooks: [], tools } }, 'r1'));
});

it('can re-enable a native tool saved as disabled', () => {
  const value = { tools: { native: { read: 'disabled' } } } as const;
  const change = vi.fn();
  render(<AgentResources source={cfg3Source()} scope="user" active={false} disabled={false}
    initialDraft={value} value={value} change={change} />);
  fireEvent.click(screen.getByRole('switch', { name: 'read' }));
  expect(change).toHaveBeenCalledWith({ tools: { native: { read: 'direct' } } });
});

it('keeps only the selected MCP tool’s exposure when leaving all tools', async () => {
  const value = { tools: { sources: { docs: { exposure: 'direct', selection: 'all',
    tool_exposure: { old: 'disabled', inspect: 'code_mode' } } } } } as const;
  const change = vi.fn();
  render(<Server item={{ id: 'docs', root: true }} panel={{ source: cfg3Source(), scope: 'user',
    active: false, disabled: false, value, change }} query="" setRules={noop} />);
  fireEvent.click(screen.getByRole('button', { name: 'docs' }));
  await chooseOption('Selection', 'Selected tools');
  fireEvent.change(screen.getByLabelText('Tool name'), { target: { value: 'inspect' } });
  fireEvent.click(screen.getByRole('button', { name: 'Add tool' }));
  expect(change).toHaveBeenCalledWith({ tools: { sources: { docs: {
    exposure: 'direct', resources: true, selection: ['inspect'], tool_exposure: { inspect: 'code_mode' },
  } } } });
});

it('restores a missing MCP tool selected by an exception after detaching', async () => {
  const source = workspaceSource();
  source.agents = [{ name: 'reviewer', scope: 'workspace', source: { path: '/agent.toml', revision: 'r1',
    authored: { inherit: { mcp: true }, exceptions: { mcp_tools: { gone: { log: 'direct' } } } } } }];
  const { writes } = await renderEditor(<AgentEditor source={source} target={{ kind: 'workspace', id: 'A', displayName: 'A' }}
    onClose={noop} models={[]} profiles={{}} name="reviewer" />, { source, context: source });
  fireEvent.click(screen.getByRole('button', { name: 'Resources' }));
  fireEvent.click(screen.getByRole('switch', { name: /MCP.*inherit/ }));
  const gone = screen.getByRole('switch', { name: 'gone' });
  fireEvent.click(gone);
  fireEvent.click(gone);
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' }).pop()!);
  await waitFor(() => expect(writes).toHaveBeenCalledWith(expect.objectContaining({
    authored: expect.objectContaining({ tools: { sources: { gone: { exposure: 'direct', selection: ['log'] } } } }),
  }), 'r1'));
});

it('removes a single managed Python grant without clearing other sources', () => {
  const policy = { exposure: 'direct', selection: 'all' } as const;
  const value = { tools: { sources: { 'python:plot': policy, 'python:math': policy, docs: policy } } };
  const change = vi.fn();
  render(<AgentResources source={cfg3Source()} scope="user" active={false} disabled={false} value={value} change={change} />);
  fireEvent.click(screen.getByRole('button', { name: 'Remove python:plot on save' }));
  expect(change).toHaveBeenCalledWith({ tools: { sources: { 'python:math': policy, docs: policy } } });
});

it('keeps resource reads and restores a script-only tool after reopening a subagent', () => {
  const change = vi.fn();
  const initial = { exposure: 'direct' as const, selection: ['write'] as [string], resources: true,
    tool_exposure: { write: 'code_mode' as const } };
  const click = (policy: typeof initial) => {
    const view = render(<Server item={{ id: 'docs', root: false }} panel={{ source: cfg3Source(), scope: 'user',
      active: false, disabled: false, value: { tools: { sources: { docs: policy } } }, change }} query="" setRules={noop} />);
    fireEvent.click(screen.getByRole('button', { name: 'docs' }));
    fireEvent.click(screen.getByRole('switch', { name: 'docs · write' }));
    view.unmount();
    return JSON.parse(JSON.stringify(change.mock.calls.at(-1)?.[0])).tools.sources.docs;
  };
  const paused = click(initial);
  expect(paused).toMatchObject({ exposure: 'direct', resources: true, tool_exposure: { write: 'disabled' } });
  expect(click(paused)).toEqual(initial);
});
