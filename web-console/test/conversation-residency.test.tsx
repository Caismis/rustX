import { threadFor } from '../../protocol/app-server/testing.ts';
import { domainReceipt } from './fixture';
import { readCut, settingsReceipt } from './fixture';
import { RpcFailure } from '../src/client/errors';

import { AgentTranscript } from '../src/app/agent/AgentTranscript';
import { ConversationHeader } from '../src/app/agent/ConversationHeader';
import { HomeSidebar } from '../src/presentation/sidebar/HomeSidebar';
import { WorkspaceNavigation } from '../src/workspaces/WorkspaceNavigation';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../src/app/App';
import { PreviewWorkspaceOwner } from '../src/app/preview-workspace';
import { AgentComposer } from '../src/app/agent/AgentComposer';
import { AppFrame } from '../src/presentation/layout/AppFrame';
import { modelPreferences, NewSessionModelPreference, selectSessionModel } from '../src/app/model-preference';
import { inputTrigger } from '../src/app/composer/input-trigger';
import { cfg3Source, cfg3Effective } from './cfg3-data';
import { Server, snapshot, endpoint } from './fixture';
import type { CatalogModelView, ViewSnapshot, SessionModelConfig, SourceSettings } from '../../protocol/app-server/v109';
import { firstSubmissions } from '../src/app/new-conversation/first-submit';

vi.mock('../src/app/agent/AgentComposer', async original => {
  const module = await original<typeof import('../src/app/agent/AgentComposer')>();
  return { ...module, AgentComposer: vi.fn(module.AgentComposer) };
});
vi.mock('../src/presentation/layout/AppFrame', async original => {
  const module = await original<typeof import('../src/presentation/layout/AppFrame')>();
  return { ...module, AppFrame: vi.fn(module.AppFrame) };
});
let server: Server;
beforeEach(() => { localStorage.clear(); server = new Server(); });
afterEach(() => { cleanup(); server.client.disconnect(); vi.useRealTimers(); });
const input = () => screen.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement;
function live(text = 'first token'): ViewSnapshot {
  return { ...snapshot(), transcript: { entries: [], statistics: { turns: '1', steps: '2', completed_responses: '0', model_requests: '1', requests_with_usage: '0', latest_turn: { attempt_id_deferred:false, attempt_id_source:null, attempt_id: 'exact-attempt', started_at: '2026-09-25T00:00:00Z' } } },
    attempt: { attempt_id: 'exact-attempt', phase: { type: 'running' }, turn: 2, in_flight: { message_id: 'exact-message', blocks: [{ type: 'text', block_index: 0, text }] } } };
}
it('streaming publications update the transcript but do not render AppFrame or composer; local clock ticks stay local', async () => {
  await server.attached('A');
  server.durableUpdate('A', live(''));
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  const message = input(), seat = message.closest('[data-composer-seat]'), header = screen.getByLabelText('Session title').closest('header');
  fireEvent.change(message, { target: { value: 'untouched draft' } }); message.focus(); message.setSelectionRange(4, 7);
  const frameCalls = vi.mocked(AppFrame).mock.calls.length, composerCalls = vi.mocked(AgentComposer).mock.calls.length;
  const reads = server.requests.filter(row => row.request.method === 'session/checkpoint').length;
  for (let index = 0; index < 5; index++) await act(async () => {
    server.durableUpdate('A', live('01234'.slice(0, index + 1)));
  });
  expect(screen.getByText('01234')).toBeTruthy();
  expect(server.requests.filter(row => row.request.method === 'session/checkpoint')).toHaveLength(reads);
  expect(input()).toBe(message); expect(message.closest('[data-composer-seat]')).toBe(seat);
  expect(screen.getByLabelText('Session title').closest('header')).toBe(header);
  expect(vi.mocked(AppFrame).mock.calls.length).toBe(frameCalls);
  expect(vi.mocked(AgentComposer).mock.calls.length).toBe(composerCalls);
  expect(document.activeElement).toBe(message); expect([message.selectionStart, message.selectionEnd]).toEqual([4, 7]);
  expect(message.value).toBe('untouched draft'); expect(header?.textContent).not.toContain('/workspace');
  vi.useFakeTimers(); vi.setSystemTime(new Date('2026-09-25T00:00:00Z'));
  await act(async () => server.durableUpdate('A',{...snapshot(),attempt:{attempt_id:'clock-attempt',turn:0,phase:{type:'running'}}}));
  expect(vi.mocked(AgentComposer).mock.calls.length).toBeGreaterThan(composerCalls);
  expect(vi.mocked(AppFrame).mock.calls.length).toBe(frameCalls);
  const clock = live(); clock.transcript.statistics!.latest_turn!.attempt_id = 'clock-attempt';
  clock.attempt!.attempt_id = 'clock-attempt';
  await act(async () => server.durableUpdate('A',clock));
  const before = [vi.mocked(AppFrame).mock.calls.length, vi.mocked(AgentComposer).mock.calls.length];
  await act(async () => vi.advanceTimersByTime(5000));
  expect(screen.getByText('Deep diving for 5s ···')).toBeTruthy();
  expect([vi.mocked(AppFrame).mock.calls.length, vi.mocked(AgentComposer).mock.calls.length]).toEqual(before);
  expect(screen.queryByText('Working…')).toBeNull();
});

const model = (id: string): CatalogModelView => ({ model: id, protocol: 'openai_responses', contextWindow: 8192, maxOutputTokens: 1024, credentialSource: { type: 'environment', variable: 'KEY' }, declaredCapabilities: { inputModalities: ['text'], outputModalities: ['text'], jsonSchemaOutput: false }, effectiveCapabilities: { inputModalities: ['text'], outputModalities: ['text'], jsonSchemaOutput: false }, profiles: [] });
function host() {
  const source: SourceSettings = { ...cfg3Source(), target: { kind: 'workspace', directory: '/workspace/A' }, prospective_approval_mode: 'plan', session_models: { kind: 'available', default_model: { model: 'fixture/root' }, catalog: { models: [model('fixture/root'), model('fixture/chosen')] } } };
  return { ...server.workspaceHost, configureWorkspace: async () => ({ kind: 'read' as const, projection: source }), resolveWorkspace: async () => ({ cwd: '/workspace/A' }), classifyLocations: async (paths: string[]) => paths.map(() => ({ authorized: true as const, workspaceId: 'workspace-a' })) };
}
function nativeModel() {
  if(!server.snapshots.get('A')!.model) server.snapshots.set('A',{...server.snapshots.get('A')!,model:{configured:{model:'fixture/root'},effective:{model:'fixture/root'}} as NonNullable<ViewSnapshot['model']>});
  server.handlers.set('session/models', () => (domainReceipt('model_catalog.models',({ models: [model('fixture/root'), model('fixture/chosen')] }).models??[])));
  server.handlers.set('session/model', () => (domainReceipt('model',[server.snapshots.get('A')!.model!])));
  server.handlers.set('thread/start', request => {
    if (request.method !== 'thread/start') throw Error('wrong method');
    const selection = request.params.settings.model ?? { model: 'fixture/root' };
    server.snapshots.set('A', { ...snapshot(), model: { configured: selection, effective: { model: selection.model } } as NonNullable<ViewSnapshot['model']> });
    return {  thread: threadFor({ id: 'A', active_node: 'node-A', active_conversation_id: 'conversation-A', node_count: 1, created_at: '0', updated_at: '0' }), type: 'session_transition', session: { id: 'A', active_node: 'node-A', active_conversation_id: 'conversation-A', node_count: 1, created_at: '0', updated_at: '0' } };
  });
  server.handlers.set('session/setModel', request => {
    if (request.method !== 'session/setModel') throw Error('wrong request');
    const selection = request.params.config;
    const value = { configured: selection, effective: { model: selection.model, profile: selection.profile } } as NonNullable<ViewSnapshot['model']>;
    server.snapshots.set('A', { ...snapshot(), model: value });
    return {type:'model_set',settings_revision:'1'};
  });
}
it('hero and committed Session retain the exact composer card/input; internal phases add no layout rows', async () => {
  await server.connect(); nativeModel();
  modelPreferences().select(endpoint, { model: 'fixture/chosen' });
  server.held.add('thread/start'); server.held.add('thread/resume'); server.held.add('turn/start');
  await act(async () => { render(<App client={server.client} workspaceHost={host()}/>); });
  fireEvent.click(screen.getByRole('button', { name: 'Choose Workspace' }));
  await act(async () => fireEvent.click(screen.getByRole('menuitem', { name: 'Workspace A' })));
  const message = input(), card = message.closest('[data-composer-card]'), seat = message.closest('[data-composer-seat]');
  fireEvent.change(message, { target: { value: 'first task' } }); message.focus(); message.setSelectionRange(4, 4);
  await waitFor(() => expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty('disabled', false));
  fireEvent.keyDown(message, { key: 'Enter', isComposing: true });
  expect(server.requests.some(row => row.request.method === 'thread/start')).toBe(false);
  fireEvent.keyDown(message, { key: 'Enter' });
  const created = await server.waitFor('thread/start', 1);
  expect(input()).toBe(message); expect(document.activeElement).toBe(message);
  expect(screen.queryByText(/creating…|attaching…|creating_session|attaching_session/i)).toBeNull();
  await act(async () => server.reply(created));
  const attached = await server.waitFor('thread/resume', 1);
  expect(input()).toBe(message); expect(message.closest('[data-composer-card]')).toBe(card);
  expect(document.querySelector('#session-view')?.getAttribute('data-phase')).toBe('active');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
  await act(async () => server.reply(attached));
  const sent = await server.waitFor('turn/start', 1);
  expect(input()).toBe(message); expect(message.value).toBe('');
  expect(document.querySelector('[data-pending-message]')?.textContent).toContain('first task');
  await act(async () => server.reply(sent));
  expect(screen.getByLabelText('Session title')).toBeTruthy();
  expect(input()).toBe(message); expect(message.closest('[data-composer-seat]')).toBe(seat);
  expect(document.activeElement).toBe(message); expect(message.value).toBe('');
  expect(server.client.getSnapshot().views.A.snapshot?.model?.configured.model).toBe('fixture/chosen');
});

it.each([false, true])('one launcher grammar preserves unrelated draft and caret (active=%s)', async active => {
  if (active) { await server.attached('A'); localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } })); }
  else await server.connect();
  await act(async () => { render(<App client={server.client} workspaceHost={host()}/>); });
  const message = input(); fireEvent.change(message, { target: { value: 'unrelated prose' } }); message.focus(); message.setSelectionRange(3, 6);
  fireEvent.mouseDown(screen.getByRole('button', { name: 'Add' })); fireEvent.click(screen.getByRole('button', { name: 'Add' }));
  const launcher = screen.getByRole('listbox');
  expect(message.value).toBe('unrelated prose'); expect(document.activeElement).toBe(message); expect([message.selectionStart, message.selectionEnd]).toEqual([3, 6]);
  const choices = [...launcher.querySelectorAll('[role=option]')].filter(row => row.id !== 'command-file').map(row => row.textContent);
  fireEvent.keyDown(message, { key: 'Escape' }); expect(screen.queryByRole('listbox')).toBeNull();
  fireEvent.change(message, { target: { value: '/' } });
  expect(screen.getAllByRole('option').map(row => row.textContent)).toEqual(choices);
  expect(inputTrigger(undefined, { type: 'toggle' })).toEqual({ source: 'launcher', query: '', highlight: 0 });
  expect(inputTrigger(undefined, { type: 'track', draft: '/' })).toEqual({ source: 'typed', query: '', highlight: 0 });
});

it('the durable preference is authority-scoped data, never an existing Session model or authored configuration', () => {
  const preference = new NewSessionModelPreference(localStorage);
  const existing: SessionModelConfig = { model: 'session-owned', profile: 'high' };
  preference.select(endpoint, { model: 'last-used', profile: 'low' });
  expect(new NewSessionModelPreference(localStorage).read(endpoint)).toEqual({ model: 'last-used', profile: 'low' });
  expect(preference.read('ws://other/')).toBeUndefined(); expect(existing).toEqual({ model: 'session-owned', profile: 'high' });
  expect(localStorage.getItem('rustx-console-view-v3')).toBeNull();
});

it.each(['/model', 'unrelated prose'])('hero model selection settles the command without consuming unrelated input (%s)', async draft => {
  await server.connect();
  await act(async () => { render(<App client={server.client} workspaceHost={host()}/>); });
  fireEvent.click(screen.getByRole('button', { name: 'Choose Workspace' }));
  await act(async () => fireEvent.click(screen.getByRole('menuitem', { name: 'Workspace A' })));
  const message = input();
  fireEvent.change(message, { target: { value: draft } });
  if (draft !== '/model') { fireEvent.click(screen.getByRole('button', { name: 'Add' })); fireEvent.keyDown(message, { key: 'ArrowDown' }); }
  if (draft !== '/model') fireEvent.keyDown(message, { key: 'Tab' });
  await act(async () => fireEvent.click(screen.getByRole('option', { name: 'fixture/chosen' })));
  await waitFor(() => expect(message.value).toBe(draft === '/model' ? '' : draft));
  expect(screen.queryByRole('menu')).toBeNull();
  expect(document.activeElement).toBe(message);
});

it.each([false, true])('a confirmed native model selection seeds the next Session without modifying other Sessions (navigate before acknowledgement=%s)', async navigate => {
  const projection = { configured: { model: 'fixture/root' }, effective: { model: 'fixture/root' } } as NonNullable<ViewSnapshot['model']>;
  server.snapshots.set('A', { ...snapshot('A'), model: projection });
  server.snapshots.set('B', { ...snapshot('B'), model: structuredClone(projection) });
  nativeModel();
  server.handlers.set('session/models', () => (domainReceipt('model_catalog.models',({ models: [model('fixture/root'), model('fixture/chosen')] }).models??[])));
  server.handlers.set('session/model', () => (domainReceipt('model',[server.snapshots.get('A')!.model!])));
  await server.attached('A', 'B');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A', 'B'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => { render(<App client={server.client} workspaceHost={host()}/>); });
  fireEvent.click(screen.getByRole('button', { name: 'Model and thinking effort' }));
  await waitFor(() => expect(screen.queryByText('Reading native models…')).toBeNull());
  fireEvent.click(screen.getByRole('menuitem', { name: 'Model' }));
  if (navigate) server.held.add('session/setModel');
  await act(async () => fireEvent.click(screen.getByRole('menuitemradio', { name: 'fixture/chosen' })));
  if (navigate) {
    const request = await server.waitFor('session/setModel', 1);
    server.commit(request);
    await act(async () => fireEvent.click(screen.getAllByRole('button', { name: 'New Conversation' })[0]));
    await act(async () => server.reply(request));
  }
  expect(modelPreferences().read(endpoint)).toEqual({ model: 'fixture/chosen' });
  expect(server.snapshots.get('B')!.model!.configured).toEqual({ model: 'fixture/root' });
  expect(server.client.getSnapshot().views.B.snapshot).toBeUndefined();
  if (!navigate) await act(async () => fireEvent.click(screen.getAllByRole('button', { name: 'New Conversation' })[0]));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Model and thinking effort' }).textContent).toContain('fixture/chosen'));
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(1);
  expect(server.requests.some(row => row.request.method === 'configuration/sourceWrite')).toBe(false);
});

it('a removed recent model yields to the native default for a new conversation', async () => {
  modelPreferences().select(endpoint, { model: 'removed/provider-model', profile: 'removed-profile' });
  await server.connect();
  await act(async () => { render(<App client={server.client} workspaceHost={host()}/>); });
  fireEvent.click(screen.getByRole('button', { name: 'Choose Workspace' }));
  await act(async () => fireEvent.click(screen.getByRole('menuitem', { name: 'Workspace A' })));
  fireEvent.change(input(), { target: { value: 'Use the Workspace default' } });
  expect(screen.getByRole('button', { name: 'Model and thinking effort' }).textContent).toContain('fixture/root');
  server.held.add('thread/start');
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
  const started = await server.waitFor('thread/start', 1);
  if (started.method !== 'thread/start') throw new Error('Expected thread/start.');
  expect(started.params).toMatchObject({ settings: { cwd: '/workspace/A' } });
  expect(started.params.settings).not.toHaveProperty('model');
  expect(modelPreferences().read(endpoint)!.model).toBe('removed/provider-model');
});

it('a lost model acknowledgement cannot seed the preference or replay the selection', async () => {
  await server.attached('A');
  modelPreferences().select(endpoint, { model: 'fixture/root' });
  server.held.add('session/setModel');
  const selection = selectSessionModel(server.client, 'A', { model: 'fixture/chosen' });
  const rejected = expect(selection).rejects.toThrow();
  await server.waitFor('session/setModel', 1);
  server.socket.close();
  await rejected;
  expect(modelPreferences().read(endpoint)).toEqual({ model: 'fixture/root' });
  await server.connect();
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(1);
});

vi.mock('../src/app/agent/ConversationHeader', async original => {
  const module = await original<typeof import('../src/app/agent/ConversationHeader')>();
  return { ...module, ConversationHeader: vi.fn(module.ConversationHeader) };
});

vi.mock('../src/presentation/sidebar/HomeSidebar', async original => {
  const module = await original<typeof import('../src/presentation/sidebar/HomeSidebar')>();
  return { ...module, HomeSidebar: vi.fn(module.HomeSidebar) };
});

vi.mock('../src/workspaces/WorkspaceNavigation', async original => {
  const module = await original<typeof import('../src/workspaces/WorkspaceNavigation')>();
  return { ...module, WorkspaceNavigation: vi.fn(module.WorkspaceNavigation) };
});

it.each(['cancelled', 'failed', 'timed_out', 'limit_exceeded'] as const)('execution transitions stay below real chrome functions (%s)', async outcome => {
  await server.attached('A');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  const calls = () => [AppFrame, HomeSidebar, WorkspaceNavigation, ConversationHeader].map(component => vi.mocked(component).mock.calls.length);
  const before = calls();
  const editor = input();
  expect(screen.getByRole('button', { name: 'Send' })).toBeTruthy();
  for (const phase of ['admitted', 'running'] as const) {
    const next = live(); next.attempt!.phase = { type: phase };
    await act(async () => server.update('A', next));
    expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy();
    expect(document.querySelector('[data-chat-running]')).toBeTruthy();
    expect(calls()).toEqual(before);
  }
  await act(async () => server.update('A', live('streamed transition')));
  expect(screen.getByText('streamed transition')).toBeTruthy();
  const terminal: ViewSnapshot = { ...snapshot(), transcript: { entries: [{ cursor: '1', item: { type: 'attempt_terminal', turn: {attempt_id_source:null, final_message_locator:null,final_message_id_deferred:false,final_message_id_source:null,
    conversation_id: 'conversation-A', attempt_id: 'exact-attempt', event_id: 'terminal-event', outcome, control_cursor: '1', message_count: 0, tool_call_count: 0,
    started_at: '2026-09-25T00:00:00Z', ended_at: '2026-09-25T00:00:07Z',
  } } }] } };
  terminal.attempt = { attempt_id: 'exact-attempt', turn: 2, phase: { type: 'settled', outcome:
    outcome === 'cancelled' ? { type: 'cancelled', reason: 'user_requested' } : outcome === 'limit_exceeded' ? { type: 'limit_exceeded', limit: 'max_turns' } : outcome === 'failed' ? { type: 'failed', error: { type: 'runtime', error: { type: 'internal', message: 'fixture' } } } : { type: 'timed_out' } } };
  await act(async () => server.update('A', terminal));
  expect(screen.getByRole('button', { name: outcome === 'cancelled' ? 'Cancelled' : 'Failed' })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Send' })).toBeTruthy();
  expect(calls()).toEqual(before);
  delete terminal.attempt;
  await act(async () => server.update('A', terminal));
  expect(screen.getByRole('button', { name: outcome === 'cancelled' ? 'Cancelled' : 'Failed' })).toBeTruthy();
  const next = live('next attempt'); next.attempt!.attempt_id = 'next-attempt'; next.transcript.entries = terminal.transcript.entries;
  await act(async () => server.update('A', next));
  expect(screen.getByText('next attempt')).toBeTruthy();
  expect(screen.getByRole('button', { name: outcome === 'cancelled' ? 'Cancelled' : 'Failed' })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy();
  expect(calls()).toEqual(before);
  expect(input()).toBe(editor); expect(editor.value).toBe('');
  const identity = screen.getByRole('button', { name: outcome === 'cancelled' ? 'Cancelled' : 'Failed' }).getAttribute('data-turn-process');
  await act(async () => { server.socket.close(); await server.connect(); });
  expect(screen.getByRole('button', { name: outcome === 'cancelled' ? 'Cancelled' : 'Failed' }).getAttribute('data-turn-process')).toBe(identity);
});

it('a settled live Attempt without a journal projection cannot manufacture terminal history', () => {
  const value = snapshot();
  value.attempt = { attempt_id: 'unprojected', turn: 1, phase: { type: 'settled', outcome: { type: 'cancelled', reason: 'user_requested' } } };
  render(<AgentTranscript snapshot={value}/>);
  expect(screen.queryByRole('button', { name: 'Stopped' })).toBeNull();
  expect(document.querySelector('[data-turn-process]')).toBeNull();
});

it('typing while attachment is held offers the model picker without calling native session commands', async () => {
  await server.connect(); nativeModel(); server.held.add('thread/resume');
  server.handlers.set('session/models',()=>(domainReceipt('model_catalog.models',({models:[model('fixture/root')]}).models??[])));
  server.handlers.set('session/model',()=>(domainReceipt('model',[cfg3Effective().effective_model])));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session A' })));
  const opening=await server.waitFor('thread/resume',1),message=input();
  expect(message.disabled).toBe(false);
  fireEvent.change(message,{target:{value:'/mdl'}});
  expect(screen.getByRole('option',{name:/Model/})).toBeTruthy();
  expect(server.requests.filter(row=>row.request.method==='session/model')).toHaveLength(0);
  await act(async()=>server.reply(opening));
  expect(screen.getByRole('option',{name:/Model/})).toBeTruthy();
  expect(input()).toBe(message);expect(message.value).toBe('/mdl');
  await act(async()=>fireEvent.keyDown(message,{key:'Enter'}));
  expect(screen.getByRole('combobox',{name:'Search models…'})).toBeTruthy();
});

it('files selected before first attachment retain exact draft identity and submit once after attachment', async () => {
  await server.connect(); nativeModel(); server.held.add('thread/resume');server.held.add('turn/start');
  const file=new File(['original bytes'],'note.txt',{type:'text/plain'});
  const upload=vi.spyOn(server.client,'upload').mockImplementation(async(session,files,_gate,operation)=>{
    expect(session).toBe('A');expect(files).toEqual([file]);
    return [{receipt:{session_id:session,batch_id:operation!,name: file.name, token:'file-0'},file:{name:file.name,batch_id:operation!},path:'/workspace/A/note.txt'}];
  });
  await act(async()=>{render(<App client={server.client} workspaceHost={server.workspaceHost}/>);});
  await act(async()=>fireEvent.click(screen.getByRole('button',{name:'Open Session A'})));
  const opening=await server.waitFor('thread/resume',1),message=input();
  fireEvent.change(message,{target:{value:'exact draft'}});
  await act(async()=>fireEvent.change(screen.getByLabelText('Attach files'),{target:{files:[file]}}));
  const owner=vi.mocked(AgentComposer).mock.calls.at(-1)![0].intakeOwner!,before=owner.snapshot()[0];
  expect(before.file).toBe(file);expect(before.status).toBe('draft');expect(upload).not.toHaveBeenCalled();
  await act(async()=>server.reply(opening));
  expect(vi.mocked(AgentComposer).mock.calls.at(-1)![0].intakeOwner).toBe(owner);
  expect(owner.snapshot()[0]).toBe(before);expect(input()).toBe(message);expect(message.value).toBe('exact draft');
  expect(upload).not.toHaveBeenCalled();
  await act(async()=>fireEvent.click(screen.getByRole('button',{name:'Send'})));
  const start=await server.waitFor('turn/start',1);expect(upload).toHaveBeenCalledOnce();
  expect(server.requests.filter(row=>row.request.method==='thread/start')).toHaveLength(0);
  expect(JSON.stringify(start.params)).toContain('exact draft');expect(JSON.stringify(start.params)).toContain('file-0');
  await act(async()=>server.reply(start));
  expect(owner.snapshot()).toHaveLength(0);upload.mockRestore();
});

it('cold sessions accept a prompt while initialization is held, then admit it exactly once', async () => {
  await server.connect(); nativeModel();
  server.held.add('thread/resume'); server.held.add('turn/start');
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session A' })));
  const opening = await server.waitFor('thread/resume', 1);
  const message = input();
  expect(message.disabled).toBe(false);
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
  fireEvent.change(message, { target: { value: 'send while connecting' } });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
  const intent = await server.waitFor('turn/start', 1);
  expect(intent.params).toMatchObject({target:{ session_id: 'A', node_id: 'node-A' }});
  expect(screen.getByText('send while connecting')).toBeTruthy();
  expect(document.querySelector('[data-first-submission="admitting"]')?.getAttribute('aria-label')).toBe('Sending…');
  expect(document.querySelector('[data-first-submission="admitting"]')?.textContent).toBe('');
  expect(message.value).toBe('');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(1);
  await act(async () => fireEvent.click(screen.getByRole('tab', { name: 'Trajectory' })));
  expect(screen.getByRole('searchbox')).toBeTruthy();
  await act(async () => fireEvent.click(screen.getByRole('tab', { name: 'Chat' })));
  expect(screen.getByText('send while connecting')).toBeTruthy();
  await act(async () => server.reply(opening));
  const start = await server.waitFor('turn/start', 1);
  expect(JSON.stringify(start.params)).toContain('send while connecting');
  await act(async () => server.reply(start));
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(1);
  expect(server.requests.filter(row => row.request.method === 'thread/start')).toHaveLength(0);
});

it('a cold connection failure keeps the unsent prompt recoverable without dispatching a turn', async () => {
  await server.connect(); nativeModel(); server.held.add('thread/resume');
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session A' })));
  const opening = await server.waitFor('thread/resume', 1);
  server.handlers.set('turn/start',()=>{throw new RpcFailure({code:-32000,message:'Runtime initialization failed'});});
  fireEvent.change(input(), { target: { value: 'retain on connection failure' } });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
  await act(async () => server.socket.deliver({ jsonrpc: '2.0', id: opening.id, error: { code: -32000, message: 'Runtime initialization failed' } }));
  expect(input().value).toBe('retain on connection failure');
  expect(firstSubmissions(server.client).session('A')?.phase).toBe('failed');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(1);
});

it('restoring a cold selected view does not retire its own in-flight admission', async () => {
  await server.connect(); nativeModel(); server.held.add('thread/resume');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  await server.waitFor('thread/resume', 1);
  expect(input().disabled).toBe(false);
  expect(server.client.getSnapshot().views.A.preview?.conversationId).toBe('conversation-A');
  expect(server.client.getSnapshot().views.A.tracePreview).toBeUndefined();
});

async function observedModel() {
  await server.connect(); nativeModel(); server.idleHistory.add('A');
  const saved = server.snapshots.get('A')!;
  saved.transcript.source_cut = { read: readCut(), ledger_through: '0', transcript_total: '0', surface_revision: '0', inherited_through: '0' };
  server.handlers.set('session/historyPage', () => ({ type: 'checkpoint_page', page: domainReceipt('projections', []).page }));
  return saved;
}

async function chooseReplacement(trigger: HTMLElement) {
  fireEvent.click(trigger);
  const drill = screen.queryByRole('menuitem', { name: 'Model' });
  if (drill) fireEvent.click(drill);
  await act(async () => fireEvent.click(screen.getByRole('menuitemradio', { name: 'fixture/chosen' })));
}

it.each(['confirm', 'reject'])('Send from observed history waits for the model choice made before resume (%s)', async outcome => {
  const saved = await observedModel();
  server.handlers.set('session/settings', () => settingsReceipt({ cwd: '/workspace/A', model: saved.model!.configured }));
  server.held.add('thread/resume');
  server.held.add('session/setModel');
  if (outcome === 'reject') server.handlers.set('session/setModel', () => { throw new RpcFailure({ code: -32000, message: 'Model removed' }); });
  await act(async () => { render(<App client={server.client} workspaceHost={host()}/>); });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session A' })));
  fireEvent.change(input(), { target: { value: 'Only with the chosen model' } });
  await chooseReplacement(screen.getByRole('button', { name: 'Model and thinking effort' }));
  const opening = await server.waitFor('thread/resume', 1);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
  expect(server.requests.filter(row=>row.request.method==='turn/start')).toEqual([]);
  await act(async () => server.reply(opening));
  const choice = await server.waitFor('session/setModel', 1);
  expect(choice.params).toMatchObject({ config: { model: 'fixture/chosen' } });
  const effects = () => server.requests.map(row => row.request.method).filter(method => ['thread/resume', 'session/setModel', 'turn/start'].includes(method));
  expect(effects()).toEqual(['thread/resume', 'session/setModel']);
  await act(async () => server.reply(choice));
  if (outcome === 'reject') {
    await waitFor(() => expect(firstSubmissions(server.client).session('A')?.phase).toBe('failed'));
    expect(input().value).toBe('Only with the chosen model');
    expect(effects()).toEqual(['thread/resume', 'session/setModel']);
  } else {
    expect(server.client.getSnapshot().views.A.snapshot?.model?.configured.model).toBe('fixture/chosen');
    expect(effects()).toEqual(['thread/resume', 'session/setModel', 'turn/start']);
    expect((await server.waitFor('turn/start', 1)).params).toMatchObject({ content: [{ type: 'text', text: 'Only with the chosen model' }] });
  }
});

it.each(['replace', 'reject', 'empty'])('gates a removed observed model until the replacement is confirmed (%s)', async outcome => {
  const saved = await observedModel();
  saved.attempt = { attempt_id: 'previous', turn: 1, phase: { type: 'settled', outcome: { type: 'cancelled', reason: 'user_requested' } } };
  saved.model_status = { available: false, body_deferred: false, binding_revision: '1' };
  const configured = { model: 'fixture/removed', auxiliary: { mode: 'explicit' as const, model: 'fixture/root' } };
  saved.model!.configured = configured;
  server.handlers.set('session/settings', () => settingsReceipt({ cwd: '/workspace/A', model: configured }));
  const workspace = host();
  if (outcome === 'empty') (await workspace.configureWorkspace()).projection.session_models = { kind: 'unavailable', diagnostic: 'No models' };
  await act(async () => { render(<App client={server.client} workspaceHost={workspace}/>); });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session A' })));
  const unavailable = 'This conversation’s model is unavailable. Choose another model to continue.';
  expect(await screen.findByText(unavailable)).toBeTruthy();
  const trigger = screen.getByRole('button', { name: 'Model and thinking effort' });
  expect(trigger.textContent).toContain(configured.model);
  fireEvent.change(input(), { target: { value: 'Keep this draft' } });
  const send = screen.getByRole('button', { name: 'Send' });
  expect(send).toHaveProperty('disabled', true);
  fireEvent.keyDown(input(), { key: 'Enter' });
  expect(server.requests.filter(row => ['thread/resume', 'turn/start'].includes(row.request.method))).toEqual([]);
  if (outcome === 'empty') return;
  if (outcome === 'reject') server.handlers.set('session/setModel', () => {
    throw new RpcFailure({ code: -32000, message: 'Operation rejected', data: { kind: 'model_unavailable', diagnostic: configured.model } });
  });
  if (outcome === 'replace') server.held.add('session/setModel');
  await chooseReplacement(trigger);
  if (outcome === 'reject') {
    expect(await screen.findByText('fixture/removed (model_unavailable)')).toBeTruthy();
    expect(screen.getByText(unavailable)).toBeTruthy();
    expect(send).toHaveProperty('disabled', true);
  } else {
    const selection = await server.waitFor('session/setModel', 1);
    server.held.add('session/checkpoint');
    server.held.add('session/subscribe');
    await act(async () => server.reply(selection));
    for (const method of ['session/checkpoint', 'session/subscribe'] as const) {
      const refreshing = await server.waitFor(method, 2);
      expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
      expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty('disabled', true);
      await act(async () => server.reply(refreshing));
    }
    await waitFor(() => expect(send).toHaveProperty('disabled', false));
    expect(screen.queryByText(unavailable)).toBeNull();
  }
  expect(input().value).toBe('Keep this draft');
  expect(server.requests.filter(row => row.request.method === 'session/setModel').map(row => row.request.params)).toMatchObject([
    { config: { model: 'fixture/chosen', auxiliary: configured.auxiliary } },
  ]);
});

it('cold composer reads native model and whole-conversation usage before runtime is ready', async () => {
  await server.connect(); nativeModel(); server.held.add('thread/resume');
  server.snapshots.get('A')!.transcript.statistics = { turns: '8', steps: '46', completed_responses: '8', model_requests: '46', requests_with_usage: '46', reported_usage: { input_tokens: "900000", output_tokens: "100000", total_tokens: "1000000" } };
  server.handlers.set('session/settings', () => (settingsReceipt({ cwd: '/workspace/A', model: { model: 'cold/native-model' } },'0')));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session A' })));
  await server.waitFor('thread/resume', 1);
  await waitFor(() => expect(document.querySelector('[data-model-select]')?.textContent).toContain('cold/native-model'));
  expect(document.querySelector('[data-composer-stat="activity"]')?.textContent).toContain('46');
  expect(document.querySelector('[data-composer-seat]')?.textContent).toContain('1M');
  expect(input().disabled).toBe(false);
  fireEvent.change(input(), { target: { value: 'send before ready' } });
  expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty('disabled', false);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
  expect(server.requests.filter(row=>row.request.method==='turn/start')).toHaveLength(1);
});

it('cold /model uses the workspace catalog and applies the last choice before the queued prompt', async () => {
  await server.connect(); nativeModel(); server.held.add('thread/resume'); server.held.add('session/setModel'); server.held.add('turn/start');
  await act(async () => { render(<App client={server.client} workspaceHost={host()}/>); });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session A' })));
  const opening = await server.waitFor('thread/resume', 1);
  await waitFor(() => expect(document.querySelector('[data-model-select]')).toHaveProperty('disabled', false));
  fireEvent.change(input(), { target: { value: '/model' } });
  await waitFor(() => expect(screen.getByRole('combobox', { name: 'Search models…' })).toBeTruthy());
  await act(async () => fireEvent.click(screen.getByRole('option', { name: 'fixture/chosen' })));
  expect(server.client.getSnapshot().views.A.modelIntent?.config.model).toBe('fixture/chosen');
  expect(server.requests.filter(row => row.request.method === 'session/setModel')).toHaveLength(0);
  fireEvent.change(input(), { target: { value: 'use my selected model' } });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
  expect(document.querySelector('[data-first-submission="admitting"]')).toBeTruthy();
  await act(async () => server.reply(opening));
  const selection = await server.waitFor('session/setModel', 1);
  expect(selection.params).toMatchObject({ config: { model: 'fixture/chosen' } });
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
  await act(async () => server.reply(selection));
  const start = await server.waitFor('turn/start', 1);
  expect(server.client.getSnapshot().views.A.snapshot?.model?.configured.model).toBe('fixture/chosen');
  expect(server.client.getSnapshot().views.A.modelIntent).toBeUndefined();
  await act(async () => server.reply(start));
});

it('leaves a retained preview idle while Settings hides Home and resumes once on return', async () => {
  const selected = vi.spyOn(PreviewWorkspaceOwner.prototype, 'selectSession');
  await server.connect();
  nativeModel();
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  const click = (name: string) => act(async () => fireEvent.click(screen.getByRole('button', { name })));
  await click('Open Session A');
  const owner = selected.mock.contexts.at(-1);
  selected.mockRestore();
  if (!(owner instanceof PreviewWorkspaceOwner)) throw new Error('Missing preview owner');
  const file = { scope: { conversation_id: 'original', device: '1', inode: '2' }, path: 'sub/file.md', name: 'file.md', description: 'Report', mime_type: 'text/markdown' };
  await act(async () => {
    owner.openPreview({ source: { kind: 'session_file', conversationId: 'conversation-A', locator: { type: 'by_message_id', message_id: 'canonical-tool' }, index: 0, file }, name: file.name, image: false });
  });
  await click('Open Session B');
  server.idleHistory.add('A');
  server.requests.length = 0;
  const admit = server.client.admitSessionOperation.bind(server.client);
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(server.client, 'admitSessionOperation').mockImplementation(async (id, current) => {
    if (id === 'A' && owner.getSnapshot().mode === 'preview') await gate;
    return admit(id, current);
  });
  await click('Open Session A');
  expect(server.client.isAttachmentPreparing('A')).toBe(true);
  await click('Settings');
  await act(async () => release());
  const resumes = () => server.requests.filter(row => row.request.method === 'thread/resume');
  expect(resumes()).toHaveLength(0);
  expect(server.client.getSnapshot().views.A.passiveHistory).toBe('observing');
  await click('Home');
  expect(resumes()).toHaveLength(1);
  expect(owner.getSnapshot().leases.size).toBe(1);
});

it.each(['release', 'switch'] as const)('Composer controls agree with synchronous %s revocation while the native reply is held', async transition => {
  await server.attached('A');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => { render(<App client={server.client} workspaceHost={server.workspaceHost}/>); });
  fireEvent.change(input(), { target: { value: 'preserved draft' } });
  const send = screen.getByRole('button', { name: 'Send' });
  expect(send).toHaveProperty('disabled', false);
  const method = transition === 'release' ? 'session/detach' : 'session/switchNode'; server.held.add(method);
  let work!: Promise<void>;
  await act(async () => { work = transition === 'release' ? server.client.release('A') : server.client.switchNode('A', 'node-A'); });
  expect(send).toHaveProperty('disabled', true); expect(input().value).toBe('preserved draft');
  await expect(server.client.send('A', 'not admitted')).rejects.toThrow('not authoritatively attached');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(0);
  await act(async () => { server.reply(await server.waitFor(method, 1)); await work; });
});
