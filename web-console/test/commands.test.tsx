import { threadFor } from '../../protocol/app-server/testing.ts';
import { cfg3Effective } from './cfg3-data';
import { domainReceipt, compactReceipt, settingsReceipt } from './fixture';
import { localeController } from '../src/locale/controller';
import { translator } from '../src/locale/translation';
import { firstSubmitPort } from '../src/app/new-conversation/port';
import type { ProductHostWorkspaces } from '../shared/workspaces/host';
// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { commands, discoveryQuery, parseCommand, available } from '../src/app/commands/registry';
import { activeAttempt, executionIdle, lineageSwitchSafe } from '../src/bindings/projection';
import { matchCommands } from '../src/app/commands/matching';
import { AgentComposer } from '../src/app/agent/AgentComposer';
import { routeFixture } from './shell-navigation-fixture';
import { CommandSession } from '../src/app/commands/native';
import { CommandPanel } from '../src/app/commands/CommandPanel';
import { App } from '../src/app/App';
import { OutcomeUncertain, RpcFailure } from '../src/client/errors';
import type { MethodResult, Request, SessionNodeObservation, SessionUserMessageBoundaryObservation, UserInputBlock } from '../../protocol/app-server/v110';
import { readCut, Server, snapshot } from './fixture';

let server: Server;
beforeEach(() => {
  server = new Server();
  localStorage.clear();
});
afterEach(() => { cleanup(); server.client.disconnect(); vi.restoreAllMocks(); });
const methods = () => server.requests.map(item => item.request.method);

describe('one narrow browser command grammar', () => {
  it('offers Harness attachment and command icons in plus, preserves the draft, and keeps slash discovery command-only', () => {
    const send = vi.fn(async () => true), command = vi.fn();
    render(<AgentComposer disabled={false} busy={false} active={false} onCommand={command} onSend={send} onUpload={async () => []} onCancel={() => {}} />);
    const input = screen.getByLabelText('Message');
    const picker = screen.getByLabelText('Attach files');
    const pick = vi.spyOn(picker, 'click');
    fireEvent.change(input, { target: { value: 'Keep this draft' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    expect(screen.getAllByRole('option').every(row => row.querySelector('svg'))).toBe(true);
    expect(screen.queryByRole('button', { name: 'Add attachments' })).toBeNull();
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(pick).toHaveBeenCalledOnce();
    expect(screen.queryByRole('listbox')).toBeNull();
    expect((input as HTMLTextAreaElement).value).toBe('Keep this draft');
    expect(send).not.toHaveBeenCalled(); expect(command).not.toHaveBeenCalled();
    fireEvent.change(input, { target: { value: '/' } });
    expect(screen.queryByRole('option', { name: /file$/ })).toBeNull();
  });
  it('keeps file intake available through plus without a command handler', () => {
    render(<AgentComposer disabled={false} busy={false} active={false} onSend={async () => true} onUpload={async () => []} onCancel={() => {}} />);
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    expect(screen.getAllByRole('option')).toHaveLength(1);
    expect(screen.getByRole('option', { name: /file$/ })).toBeTruthy();
  });
  it('discovers slash, refuses unsupported input and arguments, and leaves ordinary text alone', () => {
    expect(discoveryQuery('/')).toBe(''); expect(discoveryQuery(' /mdl')).toBe('mdl');
    expect(discoveryQuery('Read /model')).toBeUndefined();
    expect(parseCommand('/not-a-command')).toEqual({ type: 'unsupported' });
    expect(parseCommand('/model anything')).toEqual({ type: 'unsupported' });
    for (const text of ['ordinary text', 'https://example.com/a', 'Read /tmp/file']) expect(parseCommand(text)).toEqual({ type: 'text' });
  });
  it('keeps stable exact identity across display labels and aliases; fuzzy ranking is deterministic', () => {
    expect(parseCommand('/model')).toEqual({ type: 'command', id: 'model' });
    expect(parseCommand('/模型')).toEqual(parseCommand('/model'));
    expect(parseCommand('/approval')).toEqual({ type: 'unsupported' });
    expect(matchCommands('')).toBe(commands);
    expect(matchCommands('mdl').map(item => item.id)).toEqual(['model']);
    expect(matchCommands('权限')).toEqual([]);
    const tied = [{ id: 'fork', labelKey: 'commands:command.fork', aliases: ['same'], availability: 'attached' }, { id: 'branch', labelKey: 'commands:command.fork', aliases: ['same'], availability: 'attached' }] as const;
    expect(matchCommands('same', tied)).toEqual(tied);
    expect(matchCommands('permission')).toEqual([]);
    expect(matchCommands('impossible-command')).toEqual([]);
  });
  it('supports keyboard highlight, Escape, outside dismissal and plus without losing drafts; unknown slash never sends', async () => {
    const send = vi.fn(async () => true), command = vi.fn();
    render(<AgentComposer disabled={false} busy={false} active={false} onCommand={command} onSend={send} onUpload={async () => []} onCancel={() => {}} />);
    const input = screen.getByLabelText('Message'); input.focus();
    fireEvent.change(input, { target: { value: '/' } });
    expect(screen.getByRole('listbox', { name: 'Commands' })).toBeTruthy();
    fireEvent.keyDown(input, { key: 'ArrowDown' }); fireEvent.keyDown(input, { key: 'Enter' });
    expect(command).toHaveBeenLastCalledWith('compact'); expect(document.activeElement).toBe(input);
    fireEvent.change(input, { target: { value: '/mdl' } }); fireEvent.keyDown(input, { key: 'Escape' });
    expect(screen.queryByRole('listbox')).toBeNull(); expect((input as HTMLTextAreaElement).value).toBe('/mdl');
    fireEvent.click(screen.getByRole('button', { name: 'Add' })); expect(screen.getByRole('listbox')).toBeTruthy();
    fireEvent.pointerDown(document.body); expect(screen.queryByRole('listbox')).toBeNull();
    fireEvent.change(input, { target: { value: '/not-a-command' } });
    await act(async () => fireEvent.keyDown(input, { key: 'Enter' }));
    expect(send).not.toHaveBeenCalled(); expect(screen.getByRole('alert').textContent).toContain('Unsupported');
    expect((input as HTMLTextAreaElement).value).toBe('/not-a-command');
    fireEvent.change(input, { target: { value: 'Read /model documentation' } });
    await act(async () => fireEvent.keyDown(input, { key: 'Enter' }));
    expect(send).toHaveBeenCalledWith('Read /model documentation', [], 'send', { acknowledged: expect.any(Function), rejected: expect.any(Function) });
  });
});

/** Scripted server owner. The browser only receives generated wire DTOs. */
function nativeFixture() {
  const original = snapshot('A');
  original.transcript.entries = [{ cursor: '1', completed_response: {closing_locator:{type:'by_message_id',message_id:'original-assistant'},deferred_fields:[],retry_locator:{type:'by_message_id',message_id:'user-cut'}, closing_message_id: 'original-assistant', origin: {attempt_id_source:null, conversation_id: 'origin-conversation', closing_message_id: 'original-assistant', attempt_id: 'original-attempt' }, completed_at: '2026-09-19T08:00:00Z', surface_revision: '9007199254740997', retry_message_id: 'user-cut' }, item: { type: 'message', message: { id: 'original-assistant', role: 'assistant', content: [{ type: 'text', text: 'Original assistant response' }] } } }];
  const originals = structuredClone(original);
  server.snapshots.set('A', original); server.nodeSnapshots.set('node-A', original);
  const content: UserInputBlock[] = [{ type: 'text', text: 'Try this' }, { type: 'upload', session_id: 'A', batch_id: 'batch', name: 'note.txt', token: 'native-receipt' }];
  const boundary: SessionUserMessageBoundaryObservation = { surface_revision: '9007199254740997', locator:{type:'by_message_id',message_id:'user-cut'},block_count:'2',content:[],collections:[], message: { id: 'user-cut', kind: 'message', source: 'human', content: [{ type: 'text', text: 'Try this' }, { type: 'uploaded_file', batch_id: 'batch', name: 'note.txt' }] } };
  const nodes: SessionNodeObservation[] = [{ id: 'node-A', conversation_id: 'conversation-A', ordinal: '1', origin: { type: 'new' } }];
  const committed: Extract<MethodResult, { type: 'session_transition' }>[] = [];
  let model = 'fixture/first';
  const modelView = () => { const base = cfg3Effective().effective_model!; return { ...base, configured: { model }, effective: { ...base.effective!, model } }; };
  server.handlers.set('session/model', () => (domainReceipt('model',[modelView()])));
  server.handlers.set('session/models', () => (domainReceipt('model_catalog.models',({ models: [{ model: 'fixture/first' }, { model: 'fixture/second' }] }).models??[])));
  server.handlers.set('session/setModel', request => { if (request.method !== 'session/setModel') throw new Error('wrong method'); model = request.params.config.model;
    const next = { ...server.snapshots.get('A')!, model: { ...modelView(), configured: request.params.config } };
    server.snapshots.set('A', next); server.nodeSnapshots.set('node-A', next);
    return {type:'model_set',settings_revision:'1'}; });
  server.handlers.set('session/boundaries', () => ({ type: 'boundaries', surface_revision: boundary.surface_revision, boundaries: [boundary] }));
  server.handlers.set('session/tree', request => ({ type: 'tree', nodes: request.method === 'session/tree' && request.params.session_id === 'B' ? [{ id: 'node-B', conversation_id: 'conversation-B', ordinal: '1', origin: { type: 'new' } }] : nodes }));
  const transition = (request: Request): MethodResult => {
    if (request.method !== 'thread/fork' && request.method !== 'session/branch' && request.method !== 'session/submitBranch') throw new Error('wrong method');
    if (request.params.surface_revision !== undefined && request.params.surface_revision !== boundary.surface_revision || !(request.params.boundary?.type==='by_message_id' && request.params.boundary.message_id === boundary.message!.id || request.method === 'thread/fork' && request.params.side === 'after' && request.params.boundary?.type==='by_message_id' && request.params.boundary.message_id === 'original-assistant')) throw new RpcFailure({ code: -32602, message: 'Invalid historical Surface revision or user boundary' });
    const id = request.method === 'thread/fork' ? 'child' : 'A';
    const nodeId = request.method === 'thread/fork' ? 'node-child' : 'branch-A';
    const conversation = request.method === 'thread/fork' ? 'conversation-child' : 'conversation-branch-A';
    nodes.push({ ordinal: String(nodes.length + 1), id: nodeId, parent: id === 'A' ? 'node-A' : null, conversation_id: conversation, origin: { type: 'fork', source_session: 'A', source_node: 'node-A', source_surface_revision: boundary.surface_revision, side: "before", source_message: boundary.message!.id } });
    if (id === 'child') server.snapshots.set(id, snapshot(id));
    server.nodeSnapshots.set(nodeId, { ...snapshot(), conversation_id: conversation });
    const result: Extract<MethodResult, { type: 'session_transition' }> = {  thread: threadFor({ id, active_node: nodeId, active_conversation_id: conversation, node_count: nodes.length, created_at: '0', updated_at: '0' }), type: 'session_transition', session: { id, active_node: nodeId, active_conversation_id: conversation, node_count: nodes.length, created_at: '0', updated_at: '0' }, editor:server.editor({ id, active_node: nodeId, active_conversation_id: conversation, node_count: nodes.length, created_at: '0', updated_at: '0' },content.map(block => block.type === 'upload' ? { ...block, session_id: id, token: id === 'child' ? 'native-destination-receipt' : block.token } : block)) };
    committed.push(result);
    if (request.method === 'session/submitBranch') {
      const receipt = { type: 'branch_accepted' as const, session: result.session, message_id: 'accepted-user', inbound_sequence: '1' };
      server.handlers.set('session/branchReceipt', () => receipt);
      return receipt;
    }
    if (request.method === 'thread/fork') {
      expect(request.params.numbered_title).toBe(true);
      server.summaries.set(id, { name: 'Session A (1)' });
      server.handlers.set('session/forkReceipt', read => {
        expect(read.params).toEqual({ session_id: 'A', correlation: request.params.correlation });
        return result;
      });
    }
    return result;
  };
  server.handlers.set('thread/fork', transition); server.handlers.set('session/branch', transition); server.handlers.set('session/submitBranch', transition);
  server.handlers.set('thread/start', () => {
    server.snapshots.set('child', snapshot('child'));
    const result: Extract<MethodResult, { type: 'session_transition' }> = {  thread: threadFor({ id: 'child', active_node: 'node-child', active_conversation_id: 'conversation-child', node_count: 1, created_at: '0', updated_at: '0' }), type: 'session_transition', session: { id: 'child', active_node: 'node-child', active_conversation_id: 'conversation-child', node_count: 1, created_at: '0', updated_at: '0' } };
    committed.push(result); return result;
  });
  server.handlers.set('context/compact', () => (compactReceipt({ compaction_in_progress: false, compaction_count: 1 })));
  return { original, originals, content, boundary, nodes, committed, model: () => model };
}
async function subject() {
  const fixture = nativeFixture(); await server.attached('A', 'B');
  const navigation = routeFixture(server.client);
  const scope = new CommandSession(server.client, 'A', navigation.capture());
  const selection = (await scope.boundaries()).selections[0];
  return { fixture, navigation, scope, selection };
}

describe('shared Fork naming', () => {
  it.each(['command', 'response'] as const)('%s Fork shows the server title without another source read', async entry => {
    server.summaries.set('A', { name: undefined, preview: '计划（9）' });
    const { fixture, scope, selection } = await subject();
    const boundary = entry === 'response' ? await scope.responseSelection(fixture.original.transcript.entries![0].completed_response!) : selection;
    const before = server.requests.length;
    await scope.transition('fork', boundary);
    expect(server.requests.slice(before).map(row => row.request.method)).not.toContain('session/read');
    expect(methods()).not.toContain('session/name');
    expect(server.client.getSnapshot().sessions.find(row => row.id === 'child')?.name).toBe('Session A (1)');
  });

  it('preserves a created child and source navigation on a durability warning', async () => {
    const { fixture, scope, selection, navigation } = await subject();
    server.held.add('thread/fork');
    const work = scope.transition('fork', selection);
    const response = server.commit(await server.waitFor('thread/fork', 1));
    if (!('result' in response) || response.result?.type !== 'session_transition') throw new Error('Wrong transition ACK');
    response.result.durability_diagnostic = 'fsync uncertainty';
    server.socket.deliver(response);
    await expect(work).rejects.toThrow('Session child was created with durability uncertainty: fsync uncertainty');
    expect(server.client.getSnapshot().uncertain).toMatchObject([{ sessionId: 'child', diagnostic: 'fsync uncertainty' }]);
    expect(fixture.committed).toHaveLength(1);
    expect(server.snapshots.has('child')).toBe(true);
    expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'A' });
    expect(server.client.getSnapshot().views.child?.target).toBeUndefined();
    expect(methods().filter(method => method === 'thread/fork')).toHaveLength(1);
  });
});

describe('successful command draft consumption', () => {
  async function open(draft: string) {
    await subject();
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    render(<App client={server.client} workspaceHost={server.workspaceHost} />);
    const input = screen.getByLabelText('Message'); input.focus();
    fireEvent.change(input, { target: { value: draft } });
    await act(async () => fireEvent.keyDown(input, { key: 'Enter' }));
    return input;
  }
  it('compact consumes the exact invocation without a confirmation modal or User input', async () => {
    server.held.add('context/compact');
    const input = await open('/compact');
    expect(input).toHaveProperty('value', '');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.getByText('Compacting context…')).toBeTruthy();
    fireEvent.change(input, { target: { value: '/compact' } });
    fireEvent.keyDown(input, { key: 'Enter' }); fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.change(input, { target: { value: 'next draft' } });
    expect(server.client.compact('A')).toBe(false);
    const pending = await server.waitFor('context/compact', 1);
    await act(async () => server.reply(pending));
    expect(input).toHaveProperty('value', 'next draft');
    expect(methods().filter(method => method === 'context/compact')).toHaveLength(1);
    expect(methods()).not.toContain('turn/start');
  });
  it.each([['Branch into a new Session', 'thread/fork', 'after'], ['Regenerate', 'session/submitBranch', 'before']] as const)('%s runs on the click without a chooser and locks the response actions until it settles', async (name, method, side) => {
    await subject();
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    render(<App client={server.client} workspaceHost={server.workspaceHost} />);
    server.held.add(method);
    await act(async () => fireEvent.click(screen.getByRole('button', { name })));
    const request = await server.waitFor(method, 1);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(request.params).toMatchObject(name === 'Regenerate' ? { correlation: expect.any(String) } : { side });
    if (name === 'Regenerate') {
      expect(screen.queryByText('Original assistant response')).toBeNull();
      expect(screen.queryByRole('button', { name })).toBeNull();
      expect(document.querySelector('[data-chat-running]')?.textContent).toContain('Deep diving');
    } else {
      expect(screen.getByRole('button', { name })).toHaveProperty('disabled', true);
      expect(screen.getByRole('button', { name }).getAttribute('aria-busy')).toBe('true');
      expect(screen.getByLabelText('Session status').textContent).toContain('Forking conversation…');
      fireEvent.click(screen.getByRole('button', { name }));
    }
    await act(async () => server.reply(request));
    await waitFor(() => expect((screen.queryByRole('button', { name }) as HTMLButtonElement | null)?.disabled ?? false).toBe(false));
    expect(methods().filter(item => item === method)).toHaveLength(1);
  });
  it('Retry shows progress throughout its intentional detach, attach and replay handoff', async () => {
    const { scope } = await subject();
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    render(<App client={server.client} workspaceHost={server.workspaceHost}/>);
    for (const method of ['session/submitBranch', 'thread/resume'] as const) server.held.add(method);
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Regenerate' })));
    for (const [method, count] of [['session/submitBranch', 1], ['thread/resume', 3]] as const) {
      const request = await server.waitFor(method, count);
      if (method === 'session/submitBranch') await act(async () => server.socket.deliver({ jsonrpc: '2.0', method: 'session/closed', params: { target: scope.target } }));
      expect(screen.getByLabelText('Session status').textContent).toContain('Preparing a new response…');
      expect(screen.queryByText('Connection interrupted')).toBeNull();
      expect(screen.queryByRole('button', { name: 'Open Session' })).toBeNull();
      expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty('disabled', true);
      await act(async () => server.reply(request));
    }
    expect(methods().filter(method => method === 'session/submitBranch')).toHaveLength(1);
    expect(methods().filter(method => method === 'turn/start')).toHaveLength(0);
  });
  it('repeated Fork gestures share the in-flight native transition', async () => {
    const { fixture, navigation } = await subject();
    server.held.add('thread/fork');
    const response = fixture.original.transcript.entries![0].completed_response!;
    const destination = { kind: 'transition' as const, sessionId: 'A', action: 'fork' as const, response };
    navigation.actor.send({ type: 'OPEN', destination });
    const request = await server.waitFor('thread/fork', 1), pending = navigation.actor.getSnapshot().context.pending;
    navigation.actor.send({ type: 'OPEN', destination: { ...destination, response: structuredClone(response) } });
    expect(navigation.actor.getSnapshot().context.pending).toBe(pending);
    server.reply(request);
    await waitFor(() => expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'child' }));
    expect(methods().filter(method => method === 'thread/fork')).toHaveLength(1);
  });
  it.each(['/model', '/mdl', '/', '/模型'])('%s is consumed only after successful selection', async draft => {
    const input = await open(draft);
    expect(input).toHaveProperty('value', draft);
    await act(async () => fireEvent.click(await screen.findByRole('option', { name: /fixture\/second/ })));
    expect(input).toHaveProperty('value', ''); expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(input);
  });
  it('a rejected Retry restores the original reply in the resident viewport and sends no replay', async () => {
    await subject();
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    render(<App client={server.client} workspaceHost={server.workspaceHost}/>);
    const surface = document.querySelector('.chat-reading-surface');
    server.held.add('session/submitBranch');
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Regenerate' })));
    const request = await server.waitFor('session/submitBranch', 1);
    expect(screen.queryByText('Original assistant response')).toBeNull();
    expect(document.querySelector('.chat-reading-surface')).toBe(surface);
    await act(async () => server.socket.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32602, message: 'Historical boundary refused' } }));
    expect(await screen.findByText('Original assistant response')).toBeTruthy();
    expect(document.querySelector('.chat-reading-surface')).toBe(surface);
    expect(document.querySelector('[data-chat-running]')).toBeNull();
    expect(methods()).not.toContain('turn/start');
    expect(methods()).not.toContain('session/switchNode');
  });
  it('leaving during Retry retires its reading prefix and a late commit cannot send input or replace the new route', async () => {
    await subject();
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A', 'B'], route: { kind: 'session', sessionId: 'A' } }));
    render(<App client={server.client} workspaceHost={server.workspaceHost}/>);
    server.held.add('session/submitBranch');
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Regenerate' })));
    const request = await server.waitFor('session/submitBranch', 1), response = server.commit(request);
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session B' })));
    await act(async () => server.socket.deliver(response));
    expect(screen.getByRole('button', { name: 'Open Session B', current: 'page' })).toBeTruthy();
    expect(document.querySelector('[data-chat-running]')).toBeNull();
    expect(methods()).not.toContain('turn/start'); expect(methods()).not.toContain('session/switchNode');
  });
  it('dismissal preserves a fuzzy invocation', async () => {
    const input = await open('/mdl');
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
    expect(input).toHaveProperty('value', '/mdl'); expect(document.activeElement).toBe(input);
  });
  it('known model refusal preserves its fuzzy invocation', async () => {
    const input = await open('/mdl');
    server.handlers.set('session/setModel', () => { throw new RpcFailure({ code: -32602, message: 'Model refused' }); });
    await act(async () => fireEvent.click(await screen.findByRole('option', { name: /fixture\/second/ })));
    expect(screen.getByRole('alert').textContent).toContain('Model refused');
    expect(input).toHaveProperty('value', '/mdl');
  });
  it('a draft edited while selection is pending survives successful completion', async () => {
    const input = await open('/mdl'); server.held.add('session/setModel');
    fireEvent.click(await screen.findByRole('option', { name: /fixture\/second/ }));
    const request = await server.waitFor('session/setModel', 1);
    fireEvent.change(input, { target: { value: 'new text' } });
    await act(async () => server.reply(request));
    expect(input).toHaveProperty('value', 'new text'); expect(screen.queryByRole('dialog')).toBeNull();
  });
  it.each([false, true])('/tools read failure=%s consumes only on successful load and keeps its panel open', async failure => {
    server.held.add('resources/read');
    server.handlers.set('resources/read', () => {
      if (failure) throw new RpcFailure({ code: -32000, message: 'Capability read refused' });
      return domainReceipt('capabilities',[{ revision: '0' }]);
    });
    const input = await open('/tools');
    expect(input).toHaveProperty('value', '/tools');
    await act(async () => server.reply(await server.waitFor('resources/read', 1)));
    expect(input).toHaveProperty('value', failure ? '/tools' : '');
    expect(screen.getByRole('dialog')).toBeTruthy();
    if (failure) expect(screen.getByRole('alert').textContent).toContain('Capability read refused');
  });
});

describe('inbound transport frontier', () => {
  it('counts inbound already in the bounded client pipeline before a socket slot is available', async () => {
    await subject(); server.held.add('resources/read'); server.held.add('turn/start');
    server.handlers.set('resources/read', () => (domainReceipt('capabilities',[{ revision: '0' }])));
    const reads = Array.from({ length: 6 }, () => server.client.request({ method: 'resources/read', params: { target: server.client.target('A') } }, 'domain_page'));
    const work = server.client.send('A', 'queued transport');
    expect(methods()).not.toContain('turn/start');
    expect(server.client.getSnapshot().views.A.inboundRequests).toBe(1);
    expect(lineageSwitchSafe(server.client.getSnapshot().views.A)).toBe(false);
    for (let index = 1; index <= 6; index++) server.reply(await server.waitFor('resources/read', index));
    server.reply(await server.waitFor('turn/start', 1));
    await Promise.all([...reads, work]);
    expect(server.client.getSnapshot().views.A.inboundRequests).toBe(0);
    expect(lineageSwitchSafe(server.client.getSnapshot().views.A)).toBe(false);
  });
  it.each(['send', 'steer'] as const)('%s commit without response delivery blocks lineage, then atomically hands off to acknowledged identity', async delivery => {
    const { scope, selection, fixture } = await subject();
    if(delivery==='steer')await server.update('A',{...fixture.original,attempt:{attempt_id:'attempt-A',turn:1,phase:{type:'running'}}});
    const view = () => server.client.getSnapshot().views.A;
    const method = delivery === 'send' ? 'turn/start' : 'turn/steer';
    server.held.add(method);
    const states: boolean[] = [];
    const unsubscribe = server.client.subscribe(() => states.push(lineageSwitchSafe(view())));
    const work = server.client.send('A', 'accepted task', [], delivery);
    expect(view().inboundRequests).toBe(1); expect(executionIdle(view())).toBe(delivery==='send');
    expect(lineageSwitchSafe(view())).toBe(false);
    expect(lineageSwitchSafe(server.client.getSnapshot().views.B)).toBe(true);
    const request = await server.waitFor(method, 1), response = server.commit(request);
    expect(view().submissions ?? []).toEqual([]);
    await expect(scope.transition('branch', selection)).rejects.toThrow('accepted inbound');
    await expect(scope.transition('retry', selection)).rejects.toThrow('accepted inbound');
    await expect(scope.openNode('other', 'other-conversation')).rejects.toThrow('accepted inbound');
    expect(methods()).not.toContain('session/branch'); expect(methods()).not.toContain('session/switchNode');
    expect(methods().filter(method => method === 'thread/resume')).toHaveLength(2);
    server.socket.deliver(response); await work;
    expect(view().inboundRequests).toBe(0);
    expect(view().submissions?.map(item => item.messageId)).toEqual(['accepted-user']);
    const message = { id: 'accepted-user', source: 'human' as const, content: [{ type: 'text' as const, text: 'accepted task' }] };
    await server.update('A', { ...fixture.original, inbound: { pending: [{ revision: '0', sequence: '1', message }] } });
    expect(view().submissions).toEqual([]); expect(lineageSwitchSafe(view())).toBe(false);
    unsubscribe(); expect(states.length).toBeGreaterThan(1); expect(states.every(safe => !safe)).toBe(true);
    await server.update('A', { ...fixture.original, messages: [{ role: 'user', ...message }], inbound: {} });
    expect(lineageSwitchSafe(view())).toBe(true);
  });
  it('concurrent known refusals decrement exact pending ownership without creating submissions', async () => {
    await subject(); server.held.add('turn/start'); server.held.add('turn/steer');
    const fail = () => { throw new RpcFailure({ code: -32602, message: 'Known native refusal' }); };
    server.handlers.set('turn/start', fail); server.handlers.set('turn/steer', fail);
    const first = server.client.send('A', 'one'), second = server.client.send('A', 'two');
    const rejectedFirst = expect(first).rejects.toBeInstanceOf(RpcFailure), rejectedSecond = expect(second).rejects.toBeInstanceOf(RpcFailure);
    const view = () => server.client.getSnapshot().views.A;
    expect(view().inboundRequests).toBe(2);
    server.reply(await server.waitFor('turn/start', 1)); await rejectedFirst;
    expect(view().inboundRequests).toBe(1); expect(lineageSwitchSafe(view())).toBe(false);
    server.reply(await server.waitFor('turn/start', 2)); await rejectedSecond;
    expect(view().inboundRequests).toBe(0); expect(view().submissions ?? []).toEqual([]);
    expect(lineageSwitchSafe(view())).toBe(true);
  });
  it('lost inbound response is uncertain, fences old commands, and reconnect clears only old transport ownership', async () => {
    const { scope, selection, fixture } = await subject(); server.held.add('turn/start');
    const work = server.client.send('A', 'possibly accepted'), rejected = expect(work).rejects.toBeInstanceOf(OutcomeUncertain);
    const response = server.commit(await server.waitFor('turn/start', 1)), oldSocket = server.socket;
    const generation = server.client.getSnapshot().generation;
    server.client.disconnect(); await rejected;
    expect(server.client.getSnapshot().generation).toBeGreaterThan(generation);
    expect(lineageSwitchSafe(server.client.getSnapshot().views.A)).toBe(false);
    await expect(scope.transition('branch', selection)).rejects.toThrow('Obsolete');
    const pending = { ...fixture.original, inbound: { pending: [{ revision: "0", sequence: '1', message: { id: 'accepted-user', source: 'human' as const, content: [{ type: 'text' as const, text: 'possibly accepted' }] } }] } };
    server.snapshots.set('A', pending); server.nodeSnapshots.set('node-A', pending);
    await server.connect();
    await server.client.waitForAttachment('A', () => true);
    expect(server.client.getSnapshot().views.A.inboundRequests ?? 0).toBe(0);
    expect(lineageSwitchSafe(server.client.getSnapshot().views.A)).toBe(false);
    const repaired = server.client.getSnapshot(); oldSocket.deliver(response); expect(server.client.getSnapshot()).toBe(repaired);
    expect(methods().filter(method => method === 'turn/start')).toHaveLength(1);
    expect(repaired.uncertain.some(item => item.method === 'turn/start')).toBe(false);
    expect(repaired.views.A.submissions??[]).toEqual([]);
    await server.update('A',{...fixture.original,messages:[...fixture.original.messages,{role:'user',id:'accepted-user',source:'human',content:[{type:'text',text:'possibly accepted'}]}]});
    expect(lineageSwitchSafe(server.client.getSnapshot().views.A)).toBe(true);
  });
  it('Fork and Compact remain allowed while source inbound acknowledgement is held', async () => {
    const { scope, selection } = await subject(); server.held.add('turn/start'); server.held.add('context/compact');
    const work = server.client.send('A', 'in transit');
    const request = await server.waitFor('turn/start', 1);
    server.client.compact('A');
    await server.waitFor('context/compact', 1);
    expect((await scope.transition('fork', selection))?.session.id).toBe('child');
    expect(methods()).not.toContain('session/switchNode');
    server.reply(request); await work;
    server.reply(await server.waitFor('context/compact', 1));
  });
  it.each(['branch'] as const)('%s committed before an unresolved inbound request stops before unload', async action => {
    const { scope, selection, fixture } = await subject(); server.held.add('session/branch'); server.held.add('turn/start');
    const branch = scope.transition(action, selection), rejected = expect(branch).rejects.toThrow('Branch branch-A committed');
    const branchResponse = server.commit(await server.waitFor('session/branch', 1));
    const send = server.client.send('A', 'racing inbound');
    const turn = await server.waitFor('turn/start', 1), turnResponse = server.commit(turn);
    server.socket.deliver(branchResponse); await rejected;
    expect(fixture.committed).toHaveLength(1); expect((await scope.tree()).nodes.some(node => node.id === 'branch-A')).toBe(true);
    expect(methods()).not.toContain('session/switchNode');
    expect(methods().filter(method => method === 'session/branch')).toHaveLength(1);
    server.socket.deliver(turnResponse); await send;
  });
});

describe('restored native editor content', () => {
  const uploads: UserInputBlock[] = ['one', 'two'].map(token => ({ type: 'upload', session_id: 'A', batch_id: 'same-batch', name: 'same.txt', token }));
  it.each([0, 1])('same-batch receipts have independent stable identities; remove index %s', async index => {
    const errors = vi.spyOn(console, 'error');
    await server.attached('A');
    const send = vi.fn(async (text, receipts, delivery) => { await server.client.send('A', text, receipts, delivery); return true; });
    render(<AgentComposer disabled={false} busy={false} active={false} initialContent={[...uploads, { type: 'text', text: 'unchanged text' }]} onSend={send} onUpload={async () => []} onCancel={() => {}} />);
    expect(screen.getAllByText('same.txt')).toHaveLength(2);
    fireEvent.click(screen.getAllByRole('button', { name: 'Remove draft upload' })[index]);
    expect(screen.getAllByText('same.txt')).toHaveLength(1);
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
    const request = await server.waitFor('turn/start', 1);
    expect(request.params).toMatchObject({ content: [uploads[1 - index], { type: 'text', text: 'unchanged text' }] });
    expect(errors).not.toHaveBeenCalled();
  });
  it('a genuine Fork seeds once and sidebar reselect preserves authored text, native uploads, selection and incarnation', async () => {
    const f = nativeFixture(); f.content.splice(0, f.content.length, { type: 'upload', session_id: 'A', batch_id: 'seed-batch', name: 'seed.txt', token: 'seed-token' }, { type: 'text', text: 'Authorized Fork input' });
    await server.attached('A');
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    await act(async () => render(<App client={server.client} workspaceHost={server.workspaceHost}/>));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Branch into a new Session' })).toHaveProperty('disabled', false));
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Branch into a new Session' })));
    const input = await screen.findByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement;
    await act(async () => { await server.client.request({ method: 'server/info', params: {} }, 'server_info'); });
    await waitFor(() => expect(input.value).toBe('Authorized Fork input'));
    expect(screen.getByText('seed.txt')).toBeTruthy();
    fireEvent.change(input, { target: { value: 'Edited Fork input' } }); input.setSelectionRange(2, 8, 'backward'); fireEvent.select(input);
    const card = input.closest('[data-editor-incarnation]')!, incarnation = card.getAttribute('data-editor-incarnation'), revision = card.getAttribute('data-editor-revision');
    const target = server.client.target('child'), before = server.requests.length;
    for (let click = 0; click < 2; click++) await act(async () => fireEvent.click(await screen.findByRole('button', { name: 'Open Session A (1)' })));
    expect(input.value).toBe('Edited Fork input'); expect(screen.getByText('seed.txt')).toBeTruthy();
    expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([2, 8, 'backward']);
    expect(card.getAttribute('data-editor-incarnation')).toBe(incarnation); expect(card.getAttribute('data-editor-revision')).toBe(revision);
    expect(server.client.target('child')).toBe(target);
    expect(server.requests.slice(before).filter(row => /^(turn\/|thread\/(start|resume|fork)$|inbound\/(queue|edit|remove)$|session\/(detach|switchNode|uploadPrepare)$)/.test(row.request.method))).toEqual([]);
    expect(methods().filter(method => method === 'thread/fork')).toHaveLength(1);
  });
  it('supported restored input round-trips exact native order without changes', async () => {
    await server.attached('A');
    const content: UserInputBlock[] = [...uploads, { type: 'text', text: 'original\ntext' }];
    render(<AgentComposer disabled={false} busy={false} active={false} initialContent={content} onSend={async (text, receipts, delivery) => { await server.client.send('A', text, receipts, delivery); return true; }} onUpload={async () => []} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Send' })));
    expect((await server.waitFor('turn/start', 1)).params).toMatchObject({ content });
  });
  it.each([
    [{ type: 'text', text: 'before' }, uploads[0], { type: 'text', text: 'after' }],
    [{ type: 'text', text: 'one' }, { type: 'text', text: 'two' }],
    [uploads[0], { type: 'text', text: '' }],
  ] as UserInputBlock[][])('refuses an unrepresentable native shape without reordering: %j', async (...content) => {
    const original = structuredClone(content), send = vi.fn(async () => true);
    render(<AgentComposer disabled={false} busy={false} active={false} initialContent={content} onSend={send} onUpload={async () => []} onCancel={() => {}} />);
    expect(screen.getByRole('alert').textContent).toContain('Cannot restore this ordered native input');
    expect(screen.getByLabelText('Message')).toHaveProperty('disabled', true);
    expect(screen.queryByRole('button', { name: 'Remove draft upload' })).toBeNull();
    await act(async () => fireEvent.keyDown(screen.getByLabelText('Message'), { key: 'Enter' }));
    expect(send).not.toHaveBeenCalled(); expect(content).toEqual(original);
  });
});

describe('typed native operations and continuation fencing', () => {
  it.each(['acknowledgement', 'pending', 'pending-settled'] as const)('%s without an active Attempt blocks lineage until authoritative reconciliation reaches genuine idle', async source => {
    const { scope, selection, fixture } = await subject();
    const history = structuredClone(fixture.original);
    if (source === 'pending-settled') history.attempt = { attempt_id: 'settled-attempt', turn: 1, phase: { type: 'settled', outcome: { type: 'completed', finish_reason: { type: 'stop' } } } };
    history.transcript.entries!.unshift({ cursor: '0', item: { type: 'message', message: { role: 'user', source: 'human', id: 'user-cut', content: [{ type: 'text', text: 'Try this' }] } } });
    await server.update('A', history);
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
    render(<App client={server.client} workspaceHost={server.workspaceHost} />);
    const pending = { revision: "0", sequence: '1', message: { id: 'accepted-user', source: 'human' as const, content: [{ type: 'text' as const, text: 'Accepted task' }] } };
    if (source === 'acknowledgement') {
      server.held.add('turn/start');
      let work!: Promise<unknown>;
      act(() => { work = server.client.send('A', 'Accepted task'); });
      const request = await server.waitFor('turn/start', 1);
      expect(server.client.getSnapshot().views.A.submissions ?? []).toEqual([]);
      expectTailSwitching(true);
      fireEvent.click(screen.getByRole('button', { name: 'Session actions' }));
      expect(screen.getByRole('menuitem', { name: 'Session tree' })).toHaveProperty('disabled', true);
      fireEvent.keyDown(document, { key: 'Escape' });
      expect(screen.getByRole('button', { name: 'Regenerate' })).toHaveProperty('disabled', true);
      fireEvent.change(screen.getByLabelText('Message'), { target: { value: '/branch' } });
      expect(screen.queryByRole('option', { name: /Branch branch/ })).toBeNull();
      await act(async () => { server.reply(request); await work; });
      expect(server.client.getSnapshot().views.A.submissions?.map(item => item.messageId)).toEqual(['accepted-user']);
      expect(server.client.getSnapshot().views.A.snapshot?.inbound.pending ?? []).toEqual([]);
    } else await act(() => server.update('A', { ...history, inbound: { pending: [pending] } }));
    const view = () => server.client.getSnapshot().views.A;
    expect(activeAttempt(view().snapshot)).toBe(false);
    expect(executionIdle(view())).toBe(false);
    if (source !== 'acknowledgement') expect(view().submissions ?? []).toEqual([]);
    expectTailSwitching(true);
      fireEvent.click(screen.getByRole('button', { name: 'Session actions' }));
      expect(screen.getByRole('menuitem', { name: 'Session tree' })).toHaveProperty('disabled', true);
      fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.getByRole('button', { name: 'Regenerate' })).toHaveProperty('disabled', true);
    const input = screen.getByLabelText('Message');
    fireEvent.change(input, { target: { value: '/branch' } });
    expect(screen.queryByRole('option', { name: /Branch branch/ })).toBeNull();
    await act(async () => fireEvent.keyDown(input, { key: 'Enter' }));
    expect(screen.getByRole('alert').textContent).toContain('unavailable');
    await expect(scope.transition('branch', selection)).rejects.toThrow('accepted inbound');
    await expect(scope.transition('retry', selection)).rejects.toThrow('accepted inbound');
    await expect(scope.openNode('other-node', 'other-conversation')).rejects.toThrow('accepted inbound');
    expect(methods()).not.toContain('session/branch'); expect(methods()).not.toContain('session/switchNode');
    expect(available(commands.find(command => command.id === 'compact')!, false, false, executionIdle(view()))).toBe(true);
    await act(async () => { server.client.compact('A'); await server.waitFor('context/compact', 1); });
    expect(methods().filter(method => method === 'context/compact')).toHaveLength(1);
    await act(() => server.update('A', { ...history, inbound: { pending: [pending] } }));
    expect(view().submissions ?? []).toEqual([]);
    expect(executionIdle(view())).toBe(false);
    await act(() => server.update('A', { ...history, messages: [{ role: 'user', ...pending.message }], inbound: {} }));
    expect(executionIdle(view())).toBe(true);
    expectTailSwitching(false);
    fireEvent.click(screen.getByRole('button', { name: 'Session actions' }));
    expect(screen.getByRole('menuitem', { name: 'Session tree' })).toHaveProperty('disabled', false);
    fireEvent.keyDown(document, { key: 'Escape' });
    fireEvent.change(input, { target: { value: '/' } });
    expect(screen.getByRole('option', { name: /Branch branch/ })).toBeTruthy();
  });
  it.each(['branch'] as const)('%s committed before concurrent acknowledgement remains discoverable without unloading accepted work', async action => {
    const { scope, selection, fixture } = await subject();
    server.held.add('session/branch');
    const work = scope.transition(action, selection);
    const rejection = expect(work).rejects.toThrow('Branch branch-A committed');
    const request = await server.waitFor('session/branch', 1), response = server.commit(request);
    await server.client.send('A', 'Concurrent accepted task');
    expect(activeAttempt(server.client.getSnapshot().views.A.snapshot)).toBe(false);
    server.socket.deliver(response); await rejection;
    expect(fixture.committed).toHaveLength(1);
    expect((await scope.tree()).nodes.some(node => node.id === 'branch-A')).toBe(true);
    expect(methods().filter(method => method === 'session/branch')).toHaveLength(1);
    expect(methods()).not.toContain('session/switchNode');
    expect(methods().filter(method => method === 'turn/start')).toHaveLength(1);
    expect(server.client.target('A').conversation_id).toBe('conversation-A');
  });
  it('Retry keeps the source selected when the upload page lacks a receipt', async () => {
    const { scope, selection, fixture } = await subject();
    server.handlers.set('session/submitBranch', () => { throw new RpcFailure({code: -32602, message: 'Missing upload receipt'}); });
    await expect(scope.transition('retry', selection)).rejects.toThrow('Missing upload receipt');
    expect(scope.current()).toBe(true);

    expect(server.client.getSnapshot().views.A.nodeId).toBe('node-A');
    expect(server.client.target('A')).toEqual(scope.target);
    expect(methods()).not.toContain('session/switchNode');
    expect(methods()).not.toContain('turn/start');
    expect(methods()).not.toContain('turn/start');
    expect(fixture.committed).toHaveLength(0);
  });
  it('independent Fork remains safe with accepted source work', async () => {
    const { scope, selection } = await subject();
    await server.client.send('A', 'Accepted task');
    expect(executionIdle(server.client.getSnapshot().views.A)).toBe(false);
    expect((await scope.transition('fork', selection))?.session.id).toBe('child');
    expect(methods()).not.toContain('session/switchNode');
    expect(server.client.getSnapshot().views.A.submissions?.[0].messageId).toBe('accepted-user');
  });
  it.each(['branch', 'tree'] as const)('an already open %s selector tracks acknowledgement and authoritative reconciliation', async id => {
    const { navigation, fixture } = await subject();
    render(<CommandPanel request={{ id }} client={server.client} sessionId="A" current={navigation.capture()} close={() => {}} succeeded={() => {}} navigate={() => {}} />);
    const row = await screen.findByRole('option');
    expect(row).toHaveProperty('disabled', false);
    server.held.add('turn/start');
    let work!: Promise<unknown>;
    act(() => { work = server.client.send('A', 'accepted'); });
    const request = await server.waitFor('turn/start', 1), response = server.commit(request);
    expect(row).toHaveProperty('disabled', true);
    fireEvent.click(row);
    expect(methods()).not.toContain('session/branch'); expect(methods()).not.toContain('session/switchNode');
    await act(async () => { server.socket.deliver(response); await work; });
    expect(row).toHaveProperty('disabled', true);
    await act(() => server.update('A', { ...fixture.original, messages: [{ role: 'user', source: 'human', id: 'accepted-user', content: [{ type: 'text', text: 'accepted' }] }] }));
    expect(row).toHaveProperty('disabled', false);
  });
  it('holds dependent sends until a command confirms the deferred model once', async () => {
    const { scope } = await subject();
    const apply = server.handlers.get('session/setModel')!;
    server.handlers.set('session/setModel', request => {
      const result = apply(request), next = server.snapshots.get('A')!;
      next.model = undefined;
      next.model_status = { available: true, body_deferred: true, binding_revision: '2' };
      return result;
    });
    server.held.add('session/model');
    const work = scope.setModel('fixture/second');
    const body = await server.waitFor('session/model', 1);
    await expect(server.client.send('A', 'before confirmation')).rejects.toThrow('Reread');
    server.reply(body);
    expect((await work)?.current.configured.model).toBe('fixture/second');
    expect(methods().filter(method => method === 'session/model')).toHaveLength(1);
    expect(server.client.getSnapshot().views.A.modelMutation).toBeUndefined();
  });
  it('selects native model identities without any command-string RPC', async () => {
    const { scope, fixture } = await subject();
    expect((await scope.models()).catalog.models?.map(model => model.model)).toEqual(['fixture/first', 'fixture/second']);
    await scope.setModel('fixture/second');
    expect(fixture.model()).toBe('fixture/second');
    expect(methods()).toContain('session/models'); expect(methods()).toContain('session/model');
    expect(methods().some(method => method.includes('command'))).toBe(false);
    expect(JSON.stringify(server.requests.map(item => item.request.params))).not.toContain('/model');
  });
  it.each(['thread/start'] as const)('%s uses its native owner and cannot continue across lost responses', async method => {
    const { scope, fixture } = await subject(); server.held.add(method);
    const work = method === 'thread/start' ? firstSubmitPort(server.client, { ...server.workspaceHost, resolveWorkspace: async () => ({ cwd: '/workspace/A' }) } satisfies ProductHostWorkspaces, scope.current, () => (() => {})).create({ workspaceId: 'workspace-a', text: 'hello', files: [] }, () => {}) : Promise.reject(new Error('unreachable'));
    const rejected = expect(work).rejects.toBeInstanceOf(OutcomeUncertain);
    const request = await server.waitFor(method, 1); server.commit(request); server.client.disconnect(); await rejected;
    server.held.delete(method); await server.connect();
    await server.client.waitForAttachment('A', () => true);
    expect(methods().filter(item => item === method)).toHaveLength(1);
    if (method === 'thread/start') expect(fixture.committed).toHaveLength(1);
    expect(server.client.getSnapshot().uncertain.some(item => item.method === method)).toBe(true);
  });
  it('a new Session committed after navigation does not acquire a child attachment', async () => {
    const { scope, navigation, fixture } = await subject(); server.held.add('thread/start');
    const work = firstSubmitPort(server.client, { ...server.workspaceHost, resolveWorkspace: async () => ({ cwd: '/workspace/A' }) } satisfies ProductHostWorkspaces, scope.current, () => (() => {})).create({ workspaceId: 'workspace-a', text: 'hello', files: [] }, () => {}), request = await server.waitFor('thread/start', 1);
    const response = server.commit(request); navigation.invalidate(); server.socket.deliver(response);
    expect(await work).toMatchObject({ id: fixture.committed[0].session.id }); expect(fixture.committed).toHaveLength(1);
    expect(methods()).not.toContain('turn/start');
    expect(methods().filter(method => method === 'thread/resume')).toHaveLength(2);
  });
  it.each(['session/setModel'] as const)('late %s commits but cannot reread or affect the navigated UI', async method => {
    const { scope, navigation, fixture } = await subject(); server.held.add(method);
    const work = scope.setModel('fixture/second');
    const request = await server.waitFor(method, 1); const response = server.commit(request);
    navigation.invalidate(); const count = server.requests.length;
    server.socket.deliver(response); await work;
    expect(server.requests).toHaveLength(count);
    expect(server.client.getSnapshot().views.B.snapshot?.effective_approval_mode).toBe('plan');
    if (method === 'session/setModel') expect(fixture.model()).toBe('fixture/second');
  });
  it.each(['fork', 'branch'] as const)('%s commit/held response/navigation/release leaves the mutation valid without continuation', async action => {
    const { scope, selection, navigation, fixture } = await subject();
    const method = action === 'fork' ? 'thread/fork' : 'session/branch'; server.held.add(method);
    const work = scope.transition(action, selection); const request = await server.waitFor(method, 1);
    expect(request.params).toEqual({ ...(action === 'fork' ? { numbered_title: true, correlation: expect.stringMatching(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/) } : {}), side: 'before', session_id: 'A', node_id: 'node-A', surface_revision: fixture.boundary.surface_revision, boundary: {type:'by_message_id',message_id:'user-cut'} });
    const response = server.commit(request); expect(fixture.committed).toHaveLength(1);
    navigation.invalidate(); const count = server.requests.length;
    server.socket.deliver(response); expect(await work).toBeUndefined();
    expect(server.requests.slice(count).map(row => row.request.method)).toEqual(['session/list']); expect(fixture.original).toEqual(fixture.originals);
    expect(server.client.getSnapshot().views.A.target?.conversation_id).toBe('conversation-A');
  });
  it('rejects the exact invalid revision without refreshing or replacing it', async () => {
    const { scope, selection } = await subject();
    selection.boundary = { ...selection.boundary, surface_revision: '999999999999999999' };
    await expect(scope.transition('fork', selection)).rejects.toThrow('Invalid historical Surface');
    expect(methods().filter(method => method === 'thread/fork')).toHaveLength(1);
    expect(methods().filter(method => method === 'session/boundaries')).toHaveLength(1);
  });
  it('Fork attaches only after success and uses destination receipts supplied by the native owner', async () => {
    const { scope, selection, fixture } = await subject(); server.held.add('thread/fork');
    const work = scope.transition('fork', selection); const request = await server.waitFor('thread/fork', 1);
    expect(methods().filter(method => method === 'thread/resume')).toHaveLength(2);
    server.reply(request); const result = await work;
    expect(result?.session.id).toBe('child');
    expect(result?.content[1]).toMatchObject({ type: 'upload', session_id: 'child', token: 'native-destination-receipt' });
    expect(fixture.original).toEqual(fixture.originals); expect(methods()).not.toContain('session/uploadPrepare');
    expect(methods()).not.toContain('turn/start');
  });
  it('Fork publishes only after native checkpoint and subscription, without waiting for settings details', async () => {
    const { navigation, fixture } = await subject();
    server.held.add('session/settings'); server.held.add('session/checkpoint'); server.held.add('session/subscribe');
    const checkpoints = methods().filter(method => method === 'session/checkpoint').length;
    const subscriptions = methods().filter(method => method === 'session/subscribe').length;
    navigation.actor.send({ type: 'OPEN', destination: { kind: 'transition', sessionId: 'A', action: 'fork', response: fixture.original.transcript.entries![0].completed_response! } });
    const checkpoint = await server.waitFor('session/checkpoint', checkpoints + 1);
    expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'A' });
    server.reply(checkpoint);
    const subscription = await server.waitFor('session/subscribe', subscriptions + 1);
    expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'A' });
    server.reply(subscription);
    await waitFor(() => expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'child' }));
    expect(server.client.isAttachmentControlCurrent('child', server.client.getSnapshot().views.child.attachmentObservation)).toBe(true);
    expect(methods()).not.toContain('turn/start');
    server.held.delete('session/settings');
    for (const row of server.requests) if (row.request.method === 'session/settings' && row.request.params.session_id === 'child') server.reply(row.request);
  });
  it('Retry completes immediately after attachment readiness while supplementary settings remain held', async () => {
    const fixture = nativeFixture();
    await server.connect();
    const navigation = routeFixture(server.client);
    server.held.add('session/settings');
    let ready!: () => void;
    const observed = new Promise<void>(resolve => { ready = resolve; });
    const opening = server.client.attach('A', undefined, () => true, ready);
    try {
      await observed;
      const scope = new CommandSession(server.client, 'A', navigation.capture());
      expect(lineageSwitchSafe(server.client.getSnapshot().views.A)).toBe(true);
      const coldSettings = await server.waitFor('session/settings', 1);
      const oldSettings = await server.waitFor('session/settings', 2);
      const selection = (await scope.boundaries()).selections[0];
      const result = await scope.transition('retry', selection);
      expect(result?.session.active_node).toBe('branch-A');
      expect(fixture.committed).toHaveLength(1);
      expect(methods().filter(method => method === 'session/submitBranch')).toHaveLength(1);
      expect(methods().filter(method => method === 'session/switchNode')).toHaveLength(0);
      expect(methods().filter(method => method === 'turn/start')).toHaveLength(0);
      expect(server.client.getSnapshot().views.A.attachment).toBe('attached');
      expect(methods().filter(method => method === 'session/settings')).toHaveLength(2);
      server.reply(coldSettings);
      const newer = await server.waitFor('session/settings', 3);
      server.handlers.set('session/settings', () => settingsReceipt({ cwd: '/workspace/new-claim' }));
      server.reply(newer);
      await waitFor(() => expect(server.client.getSnapshot().views.A.settings?.cwd).toBe('/workspace/new-claim'));
      server.handlers.set('session/settings', () => settingsReceipt({ cwd: '/workspace/old-claim' }));
      await act(async () => server.reply(oldSettings));
      expect(server.client.getSnapshot().views.A.settings?.cwd).toBe('/workspace/new-claim');
    } finally {
      server.held.delete('session/settings');
      for (const row of server.requests) if (row.request.method === 'session/settings') server.reply(row.request);
      await opening;
    }
  });
  it.each(['branch'] as const)('%s creates a native node, unloads then attaches exactly and restores the editor', async action => {
    const { scope, selection, fixture } = await subject();
    server.held.add('session/branch'); server.held.add('session/switchNode'); server.held.add('thread/resume');
    const work = scope.transition(action, selection);
    const branch = await server.waitFor('session/branch', 1); server.reply(branch);
    const unload = await server.waitFor('session/switchNode', 1);
    expect(methods()).not.toContain('turn/start'); server.reply(unload);
    const attach = await server.waitFor('thread/resume', 3);
    expect(attach.params).toEqual({threadId:'conversation-branch-A'});
    expect(methods()).not.toContain('turn/start'); server.reply(attach);
    const result = await work;
    expect(result?.session.active_conversation_id).toBe('conversation-branch-A');
    expect(server.client.target('A').conversation_id).toBe('conversation-branch-A');
    expect(fixture.original).toEqual(fixture.originals);
    expect(server.client.getSnapshot().views.A.history?.page.entries).toEqual([]);
    expect(methods()).not.toContain('turn/start'); expect(result?.content).toEqual(fixture.content);

    expect(methods()).not.toContain('session/uploadPrepare');
  });
  it.each(['session/submitBranch', 'thread/resume'] as const)('retry stops after lost %s response and never repeats the branch or execution', async method => {
    const { scope, selection, fixture } = await subject(); server.held.add(method);
    const count = server.requests.filter(item => item.request.method === method).length + 1;
    const work = scope.transition('retry', selection); const rejection = expect(work).rejects.toBeInstanceOf(OutcomeUncertain);
    const request = await server.waitFor(method, count); server.commit(request); server.client.disconnect(); await rejection;
    expect(fixture.committed).toHaveLength(1);
    expect(methods().filter(item => item === 'turn/start')).toHaveLength(0);
    expect(server.client.getSnapshot().uncertain.some(item => item.method === method)).toBe(true);
    if (method === 'session/submitBranch') {
      server.held.delete(method);
      await server.connect();
      expect(methods().filter(item => item === 'session/branchReceipt')).toHaveLength(1);
      expect(methods().filter(item => item === 'session/submitBranch')).toHaveLength(1);
      expect(server.client.getSnapshot().uncertain).toEqual([]);
    }
  });
  it('attributes recovered durability uncertainty to the committed child without navigating or renaming', async () => {
    const { scope, selection, fixture, navigation } = await subject();
    server.held.add('thread/fork');
    const rejection = expect(scope.transition('fork', selection)).rejects.toBeInstanceOf(OutcomeUncertain);
    server.commit(await server.waitFor('thread/fork', 1));
    fixture.committed[0]!.durability_diagnostic = 'fsync uncertainty';
    server.client.disconnect(); await rejection;
    await server.connect();
    expect(server.client.getSnapshot().uncertain).toMatchObject([{ sessionId: 'child', diagnostic: 'fsync uncertainty' }]);
    expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'A' });
    expect(methods()).not.toContain('session/name');
    expect(methods().filter(item => item === 'thread/fork')).toHaveLength(1);
  });

  it('retains an unanswered fork when readback races publication and settles it on the next connection', async () => {
    const { scope, selection } = await subject();
    server.held.add('thread/fork');
    const rejection = expect(scope.transition('fork', selection)).rejects.toBeInstanceOf(OutcomeUncertain);
    const request = await server.waitFor('thread/fork', 1);
    server.client.disconnect();
    await rejection;
    server.handlers.set('session/forkReceipt', () => ({ type: 'fork_receipt_missing' }));
    await server.connect();
    expect(server.client.getSnapshot().uncertain).toMatchObject([{ method: 'thread/fork' }]);
    server.commit(request);
    server.client.disconnect();
    await server.connect();
    expect(server.client.getSnapshot().uncertain).toEqual([]);
    expect(methods().filter(item => item === 'session/forkReceipt')).toHaveLength(2);
    expect(methods().filter(item => item === 'thread/fork')).toHaveLength(1);
    expect(methods()).not.toContain('turn/start');
  });
  it.each(['thread/fork', 'session/branch', 'session/setModel'] as const)('%s response loss is uncertain, never replayed, and reconnect repairs authority', async method => {
    const { scope, selection, fixture } = await subject(); server.held.add(method);
    const work = method === 'session/setModel' ? scope.setModel('fixture/second') : scope.transition(method === 'thread/fork' ? 'fork' : 'branch', selection);
    const rejection = expect(work).rejects.toBeInstanceOf(OutcomeUncertain);
    const request = await server.waitFor(method, 1); const response = server.commit(request), oldSocket = server.socket;
    server.client.disconnect(); await rejection;
    expect(server.client.getSnapshot().uncertain.some(item => item.method === method)).toBe(true);
    server.held.delete(method); await server.connect();
    await server.client.waitForAttachment('A', () => true);
    const reread = server.client.getSnapshot(); oldSocket.deliver(response);
    expect(server.client.getSnapshot()).toBe(reread);
    expect(methods().filter(item => item === method)).toHaveLength(1); expect(scope.current()).toBe(false);
    const repaired = new CommandSession(server.client, 'A', () => true);
    expect((await repaired.models()).current.configured.model).toBe(fixture.model());
    if (method === 'session/branch') expect((await repaired.tree()).nodes).toHaveLength(2);
    if (method === 'thread/fork') {
      expect(methods().filter(item => item === 'session/forkReceipt')).toHaveLength(1);
      expect(reread.uncertain.some(item => item.method === method)).toBe(false);
      expect(reread.sessions.find(session => session.id === 'child')?.name).toBe('Session A (1)');
      expect(methods()).not.toContain('session/name');
      expect(methods()).not.toContain('turn/start');
    }
    await expect(scope.setModel('fixture/first')).rejects.toThrow('Obsolete');
  });
  it('Shell reports a rejected stale history mutation once and preserves the original attachment', async () => {
    const { navigation, selection } = await subject(); const original = server.client.target('A');
    server.handlers.set('thread/fork', () => { throw new RpcFailure({ code: -32602, message: 'Invalid historical Surface revision' }); });
    navigation.actor.send({ type: 'OPEN', destination: { kind: 'transition', sessionId: 'A', action: 'fork', selection } });
    await vi.waitFor(() => expect(navigation.actor.getSnapshot().context.error).toContain('Invalid historical Surface revision'));
    expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session', sessionId: 'A' });
    expect(server.client.target('A')).toBe(original); expect(methods().filter(method => method === 'thread/fork')).toHaveLength(1);
  });
  it.each(['before', 'after'] as const)('Retry retires its prefix when canonical adoption arrives %s the acknowledgement, with no mounted Chat', async order => {
    const { navigation, fixture } = await subject();
    const response = fixture.original.transcript.entries![0].completed_response!;
    server.held.add('session/submitBranch');
    navigation.actor.send({ type: 'OPEN', destination: { kind: 'transition', sessionId: 'A', action: 'retry', response } });
    const request = await server.waitFor('session/submitBranch', 1);
    expect(navigation.actor.getSnapshot().context.retry).toBeTruthy();
    const result = server.commit(request);
    const adopt = async () => {
      const node = 'branch-A';
      const state = structuredClone(server.nodeSnapshots.get(node)!);
      state.messages.push({ id: 'accepted-user', role: 'user', source: 'human', content: [{ type: 'text', text: 'Try this' }] });
      server.nodeSnapshots.set(node, state);
      if (order === 'after') await server.client.refresh('A');
    };
    if (order === 'before') await adopt();
    server.socket.deliver(result);
    await vi.waitFor(() => expect(navigation.actor.getSnapshot().matches('idle')).toBe(true));
    if (order === 'after') {
      expect(navigation.actor.getSnapshot().context.retry?.replay?.messageId).toBe('accepted-user');
      await adopt();
    }
    expect(navigation.actor.getSnapshot().context.retry).toBeUndefined();
    expect(methods().filter(method => method === 'session/submitBranch')).toHaveLength(1);
  });
  it('an unavailable historical message cannot be replaced with another displayed boundary', async () => {
    const { navigation } = await subject();
    render(<CommandPanel request={{ id: 'branch', messageId: 'missing-user' }} client={server.client} sessionId="A" current={navigation.capture()} close={() => {}} succeeded={() => {}} navigate={() => {}} />);
    expect((await screen.findByRole('alert')).textContent).toContain('not an available native user boundary');
    expect(screen.queryByRole('option')).toBeNull(); expect(methods()).not.toContain('session/branch');
  });
  it.each(['fork', 'branch'] as const)('App navigation after committed %s cannot be redirected by a late reply', async action => {
    const { fixture } = await subject();
    localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: 'ws://127.0.0.1:8080/', openViews: ['A', 'B'], route: { kind: 'session', sessionId: 'A' } }));
    render(<App client={server.client} workspaceHost={server.workspaceHost} />);
    const input = screen.getByLabelText('Message');
    fireEvent.change(input, { target: { value: `/${action}` } });
    await act(async () => fireEvent.keyDown(input, { key: 'Enter' }));
    const row = await screen.findByRole('option', { name: /Try this/ });
    const method = action === 'fork' ? 'thread/fork' : 'session/branch'; server.held.add(method);
    fireEvent.click(row);
    const request = await server.waitFor(method, 1), response = server.commit(request);
    expect(fixture.committed).toHaveLength(1);
    expect(screen.queryByRole('dialog')).toBeNull();
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Open Session B' })));
    const attachments = methods().filter(method => method === 'thread/resume').length;
    await act(async () => server.socket.deliver(response));
    expect(screen.getByRole('button', { name: 'Open Session B', current: 'page' })).toBeTruthy();
    expect(methods().filter(method => method === 'thread/resume')).toHaveLength(attachments);
    expect(methods()).not.toContain('session/switchNode');
    expect(fixture.committed).toHaveLength(1);
  });
});

function expectTailSwitching(disabled: boolean) {
  expect(screen.queryByRole('button', { name: 'Lineage' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Regenerate' })).toHaveProperty('disabled', disabled);
  expect(screen.getByRole('button', { name: 'Branch into a new Session' })).toHaveProperty('disabled', false);

}

it('lineage origin labels stay deferred and bilingual without changing node IDs or reads', async () => {
  const fixture = nativeFixture();
  fixture.nodes.push(
    { id: 'projection-A', conversation_id: 'native-projection-conversation', ordinal: '2', origin: { type: 'projection_fork', source_session: 'A', source_node: 'node-A', source_surface_revision: '1' } },
    { id: 'fork-A', conversation_id: 'native-fork-conversation', ordinal: '3', origin: { type: 'fork', source_session: 'A', source_node: 'node-A', source_surface_revision: '1', source_message: 'native-message', side: 'before' } },
  );
  await server.attached('A');
  render(<CommandPanel request={{ id: 'tree' }} client={server.client} sessionId="A" current={() => true} close={() => {}} succeeded={() => {}} navigate={() => {}} />);
  await screen.findAllByRole('option');
  const before = [...server.requests];
  for (const [origin, id] of [['new', 'node-A'], ['projection_fork', 'projection-A'], ['fork', 'fork-A']] as const) {
    for (const language of ['en', 'zh'] as const) {
      fireEvent.change(screen.getByRole('textbox'), { target: { value: translator(language)(`commands:tree.origin.${origin}`) } });
      for (const active of ['en', 'zh'] as const) {
        act(() => localeController.setLocale(active));
        const row = screen.getAllByRole('option').find(option => option.getAttribute('data-choice-id') === id);
        expect(row).toBeDefined();
        expect(row?.textContent).toContain(translator(active)(`commands:tree.origin.${origin}`));
        expect(server.requests).toEqual(before);
      }
    }
  }
});

it('keeps file intake available without a command host and never dispatches a file slash command', async () => {
  const send = vi.fn(async () => true), upload = vi.fn(async () => []);
  render(<AgentComposer disabled={false} busy={false} active={false} onSend={send} onUpload={upload} onCancel={() => {}} />);
  const input = screen.getByLabelText('Message');
  fireEvent.change(input, { target: { value: 'retain this draft' } });
  fireEvent.click(screen.getByRole('button', { name: 'Add' }));
  expect(screen.getAllByRole('option')).toHaveLength(1);
  const picker = screen.getByLabelText('Attach files');
  const click = vi.spyOn(picker, 'click');
  fireEvent.keyDown(input, { key: 'Tab' });
  expect(click).toHaveBeenCalledOnce(); expect(screen.queryByRole('listbox')).toBeNull();
  expect(input).toHaveProperty('value', 'retain this draft');
  fireEvent.change(input, { target: { value: '/file' } });
  await act(async () => fireEvent.keyDown(input, { key: 'Enter' }));
  expect(send).not.toHaveBeenCalled(); expect(upload).not.toHaveBeenCalled();
});

// Publication retirement is independent of each admitted native transaction.
it.each(['before dispatch', 'after dispatch', 'after commit'] as const)('explicit Node Switch ownership survives UI supersession: %s', async phase => {
  const { scope, navigation } = await subject();
  server.nodeSnapshots.set('other-node', { ...snapshot('A'), conversation_id: 'other-conversation' });
  const original = server.client.target('A'), before = methods().filter(method => method === 'thread/resume').length;
  if (phase === 'before dispatch') {
    navigation.invalidate(); await expect(scope.openNode('other-node', 'other-conversation')).rejects.toThrow('Obsolete');
    expect(methods()).not.toContain('session/switchNode'); expect(server.client.target('A')).toBe(original); return;
  }
  server.held.add('session/switchNode'); const work = scope.openNode('other-node', 'other-conversation');
  const request = await server.waitFor('session/switchNode', 1);
  const response = phase === 'after commit' ? server.commit(request) : undefined;
  navigation.invalidate();
  if (response) server.socket.deliver(response); else server.reply(request);
  expect(await work).toBeUndefined();
  const view = server.client.getSnapshot().views.A;
  expect(view).toMatchObject({ attachment: 'detached', nodeId: 'other-node', nodeConversationId: 'other-conversation' });
  expect(view.target).toBeUndefined(); expect(methods().filter(method => method === 'session/switchNode')).toHaveLength(1);
  expect(methods().filter(method => method === 'thread/resume')).toHaveLength(before); expect(methods()).not.toContain('turn/start');
  server.held.delete('session/switchNode'); await server.client.attach('A');
  expect(server.client.target('A').conversation_id).toBe('other-conversation'); expect(methods().filter(method => method === 'session/switchNode')).toHaveLength(1);
});
it.each(['branch', 'retry'] as const)('%s admitted attachment settles after supersession without Retry execution or route publication', async action => {
  const { scope, selection, navigation } = await subject(); server.held.add('thread/resume');
  const work = scope.transition(action, selection); const request = await server.waitFor('thread/resume', 3);
  navigation.invalidate(); server.reply(request); expect(await work).toBeUndefined();
  expect(server.client.target('A').conversation_id).toBe('conversation-branch-A');
  expect(methods().filter(method => method === (action === 'retry' ? 'session/submitBranch' : 'session/branch'))).toHaveLength(1); expect(methods().filter(method => method === 'session/switchNode')).toHaveLength(action === 'retry' ? 0 : 1);
  expect(methods().filter(method => method === 'thread/resume')).toHaveLength(3); expect(methods()).not.toContain('turn/start');
});
it('Retry already dispatched input settles once after supersession and never replays', async () => {
  const { scope, selection, navigation } = await subject(); server.held.add('session/submitBranch');
  const work = scope.transition('retry', selection); const request = await server.waitFor('session/submitBranch', 1), response = server.commit(request);
  navigation.invalidate(); server.socket.deliver(response); expect(await work).toBeUndefined();
  expect(methods().filter(method => method === 'session/submitBranch')).toHaveLength(1); expect(methods()).not.toContain('turn/start');
  expect(server.client.getSnapshot().views.A.nodeId).toBe('branch-A');
});
it('late committed Branch durability evidence survives UI retirement without native replay', async () => {
  const { scope, selection, navigation } = await subject(); server.held.add('session/branch');
  const work = scope.transition('branch', selection), request = await server.waitFor('session/branch', 1), response = server.commit(request);
  if (!('result' in response) || response.result?.type !== 'session_transition') throw new Error('Wrong transition ACK');
  response.result.durability_diagnostic = 'fsync uncertainty'; navigation.invalidate(); server.socket.deliver(response);
  expect(await work).toBeUndefined(); expect(server.client.getSnapshot().uncertain).toMatchObject([{ method: 'session/branch', sessionId: 'A', committedNode: { sessionId: 'A', nodeId: 'branch-A' }, diagnostic: 'fsync uncertainty' }]);
  expect(methods().filter(method => method === 'session/branch')).toHaveLength(1); expect(methods()).not.toContain('session/switchNode'); expect(methods()).not.toContain('turn/start');
});
it('UI retirement after committed Switch and before follow-up admission leaves authoritative detached state', async () => {
  const { scope, selection, navigation } = await subject(), originalAttach = server.client.attach.bind(server.client);
  const before = methods().filter(method => method === 'thread/resume').length;
  const attach = vi.spyOn(server.client, 'attach').mockImplementation((...args) => {
    expect(server.client.getSnapshot().views.A).toMatchObject({ attachment: 'detached', nodeId: 'branch-A', nodeConversationId: 'conversation-branch-A' });
    navigation.invalidate(); return originalAttach(...args);
  });
  expect(await scope.transition('retry', selection)).toBeUndefined(); expect(attach).toHaveBeenCalledOnce();
  expect(methods().filter(method => method === 'thread/resume')).toHaveLength(before); expect(methods().filter(method => method === 'session/submitBranch')).toHaveLength(1); expect(methods()).not.toContain('turn/start');
});
it('Retry retires before dispatch when navigation changes during admission', async () => {
  const { scope, selection, navigation } = await subject();
  const work = scope.transition('retry', selection);
  navigation.invalidate();
  await expect(work).rejects.toThrow();
  expect(methods()).not.toContain('session/submitBranch');
  expect(server.client.target('A').conversation_id).toBe('conversation-A');
});

it.each([['0', 'accepted'], ['1', 'accepted'], ['1', 'refused']] as const)('edits an observed message with %s inherited entries and a %s Retry', async (inherited, outcome) => {
  const { original } = nativeFixture();
  original.transcript.source_cut = { read: readCut(), ledger_through: '1', transcript_total: '1', surface_revision: '0', inherited_through: inherited };
  original.transcript.entries!.unshift({ cursor: '0', item: { type: 'message', message: {
    role: 'user', source: 'human', kind: 'message', id: 'user-cut', content: [{ type: 'text', text: 'Try this' }],
  } } });
  server.idleHistory.add('A');
  server.handlers.set('session/historyPage', request => {
    if (request.method !== 'session/historyPage' || request.params.domain !== 'projections') throw Error('Unexpected history page');
    return { type: 'checkpoint_page', page: { domain: request.params.domain, total: '0', next_offset: null, items: [], collections: [],
      read_cut: { ...request.params.cut, source_cut: original.transcript.source_cut, domain_revisions: {}, collection_cuts: {} } } };
  });

  await server.connect();
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: server.client.getSnapshot().endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => render(<App client={server.client} workspaceHost={server.workspaceHost} />));
  const edit = await screen.findByRole('button', { name: 'Edit message' });
  if (inherited === '1') {
    expect(methods()).not.toContain('session/statistics');
    await act(async () => fireEvent.click(await screen.findByRole('button', { name: 'Session statistics' })));
    await server.waitFor('session/statistics', 1);
  } else {
    expect((await server.waitFor('session/history', 1)).params).toMatchObject({ statistics: true });
    expect(methods()).not.toContain('session/statistics');
  }
  await act(async () => fireEvent.click(edit));
  const input = await screen.findByRole('textbox', { name: 'Edit your message' });
  fireEvent.change(input, { target: { value: 'Only the replacement' } });
  expect(methods()).not.toContain('thread/resume');
  expect(methods()).not.toContain('session/branch');
  const retry = screen.getByRole('button', { name: 'Retry' });
  server.held.add('session/submitBranch');
  await act(async () => { fireEvent.click(retry); fireEvent.click(retry); });
  const sent = await server.waitFor('session/submitBranch', 1);
  expect(screen.queryByText('Original assistant response')).toBeNull();
  expect(screen.getAllByText('Only the replacement')).toHaveLength(1);
  expect(methods()).not.toContain('thread/resume');
  if (outcome === 'refused') {
    await act(async () => server.socket.deliver({ jsonrpc: '2.0', id: sent.id, error: { code: -32000, message: 'Source retired', data: { kind: 'invalid_state' } } }));
    expect(await screen.findByRole('textbox', { name: 'Edit your message' })).toHaveProperty('value', 'Only the replacement');
    expect(screen.getByText('Original assistant response')).toBeTruthy();
    expect(methods()).not.toContain('thread/resume');
    return;
  }
  await act(async () => server.reply(sent));
  expect(sent.params).toMatchObject({ ownership_generation: '1', replacement: 'Only the replacement' });
  if (sent.method !== 'session/submitBranch') throw new Error('Expected branch submission');
  expect(sent.params.target).toEqual({ session_id: 'A', node_id: 'node-A', conversation_id: 'conversation-A' });
  await waitFor(() => expect(methods().filter(method => method === 'thread/resume')).toHaveLength(1));
  expect(methods().filter(method => ['thread/resume', 'session/submitBranch', 'session/branch', 'session/switchNode', 'turn/start'].includes(method)))
    .toEqual(['session/submitBranch', 'thread/resume']);

  expect(original.transcript.entries![0]).toMatchObject({ item: { message: { content: [{ text: 'Try this' }] } } });
});

it('restores native uploads after /fork from observed history without resubmitting them', async () => {
  nativeFixture().content.reverse();
  server.idleHistory.add('A');
  await server.connect();
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: server.client.getSnapshot().endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  await act(async () => render(<App client={server.client} workspaceHost={server.workspaceHost}/>));
  await waitFor(() => expect(server.client.getSnapshot().views.A?.passiveHistory).toBe('observing'));
  expect(methods()).not.toContain('thread/resume');
  const message = () => screen.getByRole('textbox', { name: 'Message' });
  fireEvent.change(message(), { target: { value: '/fork' } });
  await act(async () => fireEvent.keyDown(message(), { key: 'Enter' }));
  await act(async () => fireEvent.click(await screen.findByRole('option', { name: /Try this/ })));
  await waitFor(() => expect(message()).toHaveProperty('value', 'Try this'));
  expect(screen.getByText('note.txt')).toBeTruthy();
  await waitFor(() => expect(server.requests.filter(({ request }) => request.method === 'session/detach' && request.params.target.session_id === 'A')).toHaveLength(1));
  expect(methods().filter(method => ['thread/fork', 'session/uploadPrepare', 'turn/start'].includes(method))).toEqual(['thread/fork']);
});
