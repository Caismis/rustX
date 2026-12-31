import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { App } from '../src/app/App';
import { ComposerDraft, type ComposerSubmission } from '../src/app/composer/draft';
import { RpcFailure } from '../src/client/errors';
import { firstSubmissions } from '../src/app/new-conversation/first-submit';
import { PreviewWorkspaceOwner } from '../src/app/preview-workspace';
import { readCut, Server, snapshot } from './fixture';

let server: Server;
afterEach(() => { cleanup(); server?.client.disconnect(); localStorage.clear(); vi.restoreAllMocks(); });

async function fixture() {
  const activation = vi.spyOn(ComposerDraft.prototype, 'activate');
  server = new Server();
  server.handlers.set('workflow/list', request => {
    if (request.method !== 'workflow/list') throw new Error('Expected Workflow library read');
    return { type: 'workflow_library', library: { target: request.params.target, directory: '/workflows', absent_revision: 'empty', files: [], diagnostic: null } };
  });
  const origin = { type: 'fork' as const, source_session: 'B', source_node: 'source-node', source_message: 'source-message', source_surface_revision: '1', side: 'after' as const };
  const history = snapshot('B');
  history.transcript.entries = [{ cursor: '12', item: { type: 'message', message: { role: 'assistant', id: 'source-message', content: [{ type: 'text', text: 'Exact historical source' }] } } }];
  server.nodeSnapshots.set('source-node', history);
  server.handlers.set('session/node', request => {
    if (request.method !== 'session/node') throw new Error('Expected Node read');
    return { type: 'node', node: { id: request.params.node_id, ordinal: '1', conversation_id: request.params.node_id === 'source-node' ? history.conversation_id : server.snapshots.get(request.params.session_id)!.conversation_id, origin: request.params.session_id === 'A' ? origin : { type: 'new' } } };
  });
  const source = snapshot('A'); source.transcript = { inherited_through: '0', entries: [] }; source.attempt = { attempt_id: 'running-A', phase: { type: 'running' }, turn: 1 };
  server.snapshots.set('A', source);
  await server.attached('A');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: server.client.getSnapshot().endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  const ui = await act(async () => render(<App client={server.client} workspaceHost={server.workspaceHost}/>));
  const editor = () => ui.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement;
  await waitFor(() => expect(editor().disabled).toBe(false));
  const sourceOwner = activation.mock.contexts.at(-1) as ComposerDraft;
  const sourceKey = JSON.stringify([server.client.getSnapshot().endpoint, server.client.getSnapshot().authorityId, '0']);
  const sourceIntake = server.client.attachmentIntakes.lookup(sourceKey)!;
  return { ui, editor, sourceOwner, sourceKey, sourceIntake, target: server.client.target('A'), attempt: server.client.getSnapshot().views.A.snapshot?.attempt };
}

for (const origin of ['session', 'workflows'] as const) for (const settlement of ['upload', 'A-before-B', 'B-before-A'] as const) {
  it(`cold B accepts its own explicit Send from ${origin}; A ${settlement} remains independently owned`, async () => {
    const f = await fixture();
    fireEvent.change(f.editor(), { target: { value: 'Only Session A owns this draft' } });
    if (settlement === 'upload') server.held.add('session/uploadPrepare');
    await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['A'], 'A-owned.txt')] } }));
    const sourceUpload = await server.waitFor('session/uploadPrepare', 1);
    let sourceInput: Awaited<ReturnType<Server['waitFor']>> | undefined, ticket: ComposerSubmission | undefined;
    if (settlement !== 'upload') {
      await waitFor(() => expect(f.sourceIntake.snapshot()[0]?.status).toBe('ready'));
      server.held.add('turn/start');
      server.held.add('inbound/queue');
      await act(async () => fireEvent.keyDown(f.editor(), { key: 'Enter' }));
      sourceInput = await server.waitFor('inbound/queue', 1);
      ticket = f.sourceOwner.snapshot()!.submission;
      expect(ticket?.outcome).toBe('pending');
    }
    const sourceFiles = f.sourceIntake.snapshot();
    if (origin === 'workflows') {
      await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Workflows' })));
      await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Home' })));
    }
    server.held.add('thread/resume');
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
    const attached = await server.waitFor('thread/resume', 2);
    expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session-draft');
    expect(f.editor().disabled).toBe(false); expect(f.editor().value).toBe('');
    expect(f.ui.queryByText('A-owned.txt')).toBeNull();
    expect(server.client.attachmentIntakes.lookup(f.sourceKey)).toBe(f.sourceIntake);
    expect(f.sourceIntake.snapshot()).toBe(sourceFiles);
    expect(server.client.target('A')).toBe(f.target);
    expect(server.client.getSnapshot().views.A.snapshot?.attempt).toBe(f.attempt);
    expect(server.requests.filter(row => row.request.method === 'session/submissionIntent')).toHaveLength(0);
    expect(server.requests.filter(row => ['session/detach', 'turn/interrupt', 'session/switchNode'].includes(row.request.method))).toEqual([]);

    fireEvent.change(f.editor(), { target: { value: 'Only Session B receives this new input' } });
    await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['B'], 'B-owned.txt')] } }));
    expect(server.requests.filter(row => row.request.method === 'session/uploadPrepare')).toHaveLength(1);
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Send' })));
    const intent = await server.waitFor('session/submissionIntent', 1);
    expect(intent.params).toEqual({ session_id: 'B', node_id: 'node-B' });
    expect(server.requests.filter(row => row.request.method === 'inbound/queue')).toHaveLength(sourceInput ? 1 : 0);
    expect(server.requests.filter(row => row.request.method === 'session/uploadPrepare')).toHaveLength(1);
    expect(f.sourceIntake.snapshot()).toBe(sourceFiles);
    expect(f.editor().readOnly).toBe(true);

    if (settlement !== 'B-before-A') {
      await act(async () => server.reply(sourceInput ?? sourceUpload));
      if (settlement === 'upload') server.held.delete('session/uploadPrepare');
      if (ticket) expect(ticket.outcome).toBe('accepted');
      else await waitFor(() => expect(f.sourceIntake.snapshot()[0]?.status).toBe('ready'));
      expect(f.editor().value).toBe('');
      expect(firstSubmissions(server.client).session('B')?.phase ?? firstSubmissions(server.client).draft('1')?.phase).toBe('attaching');
      expect(f.sourceIntake.snapshot()).toHaveLength(ticket ? 0 : 1);
    }
    if (settlement === 'B-before-A') server.commit(sourceInput!);
    await act(async () => server.reply(attached));
    const sent = await server.waitFor('turn/start', 1);
    if (sent.method !== 'turn/start') throw new Error('Expected B input');
    expect(sent.params.target.session_id).toBe('B');
    expect(sent.params.content.filter(block => block.type === 'text')).toEqual([{ type: 'text', text: 'Only Session B receives this new input' }]);
    const uploaded = server.requests.filter(row => row.request.method === 'session/uploadPrepare').map(row => row.request.params);
    expect(uploaded).toMatchObject([{ target: f.target, files: [{ name: 'A-owned.txt' }] }, { target: { session_id: 'B' }, files: [{ name: 'B-owned.txt' }] }]);
    if (ticket) {
      await act(async () => server.reply(sent));
      if (settlement === 'B-before-A') {
        await waitFor(() => expect(firstSubmissions(server.client).session('B')?.phase).toBe('admitted'));
        fireEvent.change(f.editor(), { target: { value: 'Later B typing is independent of every ACK' } });
        expect(ticket.outcome).toBe('pending');
        await act(async () => server.reply(sourceInput!));
        expect(ticket.outcome).toBe('accepted');
      }
    }
    await waitFor(() => expect(firstSubmissions(server.client).session('B')?.phase).toBe('admitted'));
    if (settlement !== 'B-before-A') fireEvent.change(f.editor(), { target: { value: 'Later B typing is independent of every ACK' } });
    expect(f.editor().value).toBe('Later B typing is independent of every ACK');
    expect(f.sourceIntake.snapshot()).toHaveLength(ticket ? 0 : 1);
    expect(server.claims()).toEqual([server.client.target('B')]);
    expect(server.client.getSnapshot().views.A.snapshot).toBeUndefined();
    expect(server.snapshots.get('A')?.attempt).toEqual(f.attempt);
    expect(server.requests.filter(row => row.request.method === 'turn/interrupt')).toEqual([]);
    expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(2);
  });
}

it.each(['failure', 'cancel'] as const)('cold navigation %s retains B local files without retiring or transferring A intake', async outcome => {
  const f = await fixture();
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['A'], 'A-owned.txt')] } }));
  await waitFor(() => expect(f.sourceIntake.snapshot()[0]?.status).toBe('ready'));
  const sourceFiles = f.sourceIntake.snapshot();
  server.held.add('thread/resume');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  const attached = await server.waitFor('thread/resume', 2);
  fireEvent.change(f.editor(), { target: { value: 'B local draft' } });
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['B'], 'B-local.txt')] } }));
  if (outcome === 'failure') await act(async () => server.socket.deliver({ jsonrpc: '2.0', id: attached.id, error: { code: -32000, message: 'B preparation failed', data: { kind: 'operation_failed' } } }));
  else await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Settings' })));
  if (outcome === 'cancel') await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Home' })));
  expect(server.client.attachmentIntakes.lookup(f.sourceKey)).toBe(f.sourceIntake);
  expect(f.sourceIntake.snapshot()).toBe(sourceFiles);
  expect(f.editor().value).toBe('B local draft');
  expect(f.ui.getByText('B-local.txt')).toBeTruthy();
  expect(server.client.getSnapshot().views.A.target).toBeUndefined();
  server.held.delete('thread/resume');
  expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start', 'inbound/queue', 'turn/steer'].includes(row.request.method))).toEqual([]);
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session A' })));
  expect(f.editor().value).toBe(''); expect(f.ui.queryByText('B-local.txt')).toBeNull();
  expect(server.client.attachmentIntakes.size).toBe(1);
  if (outcome === 'cancel') {
    fireEvent.change(f.editor(), { target: { value: 'A explicit replacement editor' } });
    await act(async () => server.reply(attached));
    await waitFor(() => expect(server.client.getSnapshot().views.B.target).toBeUndefined());
    expect(f.editor().value).toBe('A explicit replacement editor');
    expect(server.claims()).toEqual([server.client.target('A')]);
    expect(f.ui.queryByText('B-local.txt')).toBeNull();
    expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start', 'inbound/queue', 'turn/steer'].includes(row.request.method))).toEqual([]);
  }
});

it('a Server refusal of the cold Session submission intent preserves the unsent draft', async () => {
  const f = await fixture();
  server.held.add('thread/resume');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  await server.waitFor('thread/resume', 2);
  server.handlers.set('session/submissionIntent', () => { throw new RpcFailure({ code: -32000, message: 'Workspace is unavailable' }); });
  fireEvent.change(f.editor(), { target: { value: 'Must remain an unsent B draft' } });
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Send' })));
  await waitFor(() => expect(firstSubmissions(server.client).draft('1')?.phase).toBe('failed'));
  expect(server.requests.filter(row => row.request.method === 'session/submissionIntent')).toHaveLength(1);
  expect(server.requests.filter(row => ['turn/start', 'inbound/queue', 'turn/steer', 'session/uploadPrepare'].includes(row.request.method))).toEqual([]);
  expect(server.client.target('A')).toBe(f.target);
  expect(f.editor().value).toBe('Must remain an unsent B draft');
});

it.each(['immediate reconnect', 'settled disconnect and reopened Settings', 'reconnect before returning Home'] as const)('same-authority reconnect renews cold B publication after held metadata without sending input (%s)', async recovery => {
  const f = await fixture();
  fireEvent.change(f.editor(), { target: { value: 'A keeps its own unsent draft' } });
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['A'], 'A-owned.txt')] } }));
  await waitFor(() => expect(f.sourceIntake.snapshot()[0]?.status).toBe('ready'));
  const sourceFiles = f.sourceIntake.snapshot();
  const reads = server.requests.filter(row => row.request.method === 'session/read').length;
  server.held.add('session/read');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  const metadata = await server.waitFor('session/read', reads + 1);
  expect(metadata.params).toEqual({ session_id: 'B' });
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session-draft');
  expect(f.editor().disabled).toBe(false);
  fireEvent.change(f.editor(), { target: { value: 'B draft survives its connection generation' } });
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['B'], 'B-local.txt')] } }));
  expect(server.client.attachmentIntakes.lookup(f.sourceKey)).toBe(f.sourceIntake);
  expect(f.sourceIntake.snapshot()).toBe(sourceFiles);
  const draft = f.sourceOwner.snapshot()!, intake = server.client.attachmentIntakes.lookup(draft.key)!;
  const oldSocket = server.socket, lateMetadata = server.commit(metadata, oldSocket);
  const generation = server.client.getSnapshot().generation, authority = server.client.getSnapshot().authorityRevision;
  if (recovery === 'immediate reconnect') await act(async () => { oldSocket.close(); server.held.delete('session/read'); await server.connect(); });
  else {
    await act(async () => oldSocket.close());
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Settings' })));
    server.held.delete('session/read');
    if (recovery === 'reconnect before returning Home') {
      server.held.add('thread/resume');
      await act(async () => server.connect());
      await server.waitFor('thread/resume', 2);
      const resumes = server.requests.filter(row => row.request.method === 'thread/resume').slice(1);
      await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Home' })));
      await waitFor(() => expect(f.editor().disabled).toBe(false));
      expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session-draft');
      server.held.delete('thread/resume');
      await act(async () => { for (const { request } of resumes) server.reply(request); });
    } else {
      await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Home' })));
      await act(async () => server.connect());
    }
  }
  await waitFor(() => {
    expect(server.client.isAttachmentControlCurrent('B', server.client.getSnapshot().views.B.attachmentObservation)).toBe(true);
    expect(server.claims()).toEqual([server.client.target('B')]);
  });
  expect(server.client.getSnapshot().generation).toBeGreaterThan(generation);
  expect(server.client.getSnapshot().authorityRevision).toBe(authority);
  expect(f.sourceOwner.snapshot()?.incarnation).toBe(draft.incarnation);
  expect(server.client.attachmentIntakes.lookup(draft.key)).toBe(intake);
  expect(f.editor().value).toBe('B draft survives its connection generation');
  expect(f.ui.queryByText('A-owned.txt')).toBeNull();
  expect(f.ui.getByText('B-local.txt')).toBeTruthy();
  expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start', 'inbound/queue', 'turn/steer', 'turn/interrupt'].includes(row.request.method))).toEqual([]);
  await waitFor(() => expect(f.editor().disabled).toBe(false));
  expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session');
  await act(async () => oldSocket.deliver(lateMetadata));
  expect(f.editor().disabled).toBe(false);
  expect(f.editor().value).toBe('B draft survives its connection generation');
  expect(server.requests.filter(row => row.request.method === 'thread/resume').map(row => row.request.params)).toEqual([
    {threadId:'conversation-A'}, {threadId:'conversation-B'},
  ]);
});

it.each(['lost Attach ACK', 'known Attach refusal', 'released before Attach'] as const)('same-authority navigation observes lifecycle recovery without reopening %s', async outcome => {
  const f = await fixture();
  const method = outcome === 'released before Attach' ? 'session/read' : 'thread/resume';
  const before = server.requests.filter(row => row.request.method === method).length;
  server.held.add(method);
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  const pending = await server.waitFor(method, before + 1);
  fireEvent.change(f.editor(), { target: { value: 'B remains an unsent local draft' } });
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['B'], 'B-uncommitted.txt')] } }));
  const oldSocket = server.socket;
  const late = outcome === 'lost Attach ACK' ? server.commit(pending, oldSocket) : undefined;
  if (outcome === 'known Attach refusal') {
    await act(async () => oldSocket.deliver({ jsonrpc: '2.0', id: pending.id, error: { code: -32000, message: 'B Attach was refused', data: { kind: 'operation_failed' } } }));
    await waitFor(() => expect(server.client.getSnapshot().views.B.attachment).toBe('error'));
  }
  let released: Promise<void> | undefined;
  await act(async () => {
    if (outcome === 'released before Attach') released = server.client.release('B');
    oldSocket.close();
    server.held.delete(method);
    await server.connect();
    await released;
  });
  expect(server.claims()).toEqual([]);
  const expectUnopened = () => {
    expect(server.client.isAttachmentControlCurrent('B', server.client.getSnapshot().views.B.attachmentObservation)).toBe(false);
    expect(server.client.getSnapshot().views.B.target).toBeUndefined();
    expect(server.claims().some(target => target.session_id === 'B')).toBe(false);
    expect(server.requests.filter(row => row.request.method === 'thread/resume' && server.sessionForThread(row.request.params.threadId) === 'B')).toHaveLength(outcome === 'released before Attach' ? 0 : 1);
    expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session-draft');
    expect(f.editor().value).toBe('B remains an unsent local draft');
    expect(f.ui.getByText('B-uncommitted.txt')).toBeTruthy();
    expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start', 'inbound/queue', 'turn/steer', 'turn/interrupt'].includes(row.request.method))).toEqual([]);
  };
  expectUnopened();
  if (late) { await act(async () => oldSocket.deliver(late)); expectUnopened(); }
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  await waitFor(() => expect(server.client.isAttachmentControlCurrent('B', server.client.getSnapshot().views.B.attachmentObservation)).toBe(true));
  await waitFor(() => expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session'));
  expect(f.editor().value).toBe('B remains an unsent local draft');
  expect(server.requests.filter(row => row.request.method === 'thread/resume' && server.sessionForThread(row.request.params.threadId) === 'B')).toHaveLength(outcome === 'released before Attach' ? 1 : 2);
  expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start', 'inbound/queue', 'turn/steer'].includes(row.request.method))).toEqual([]);
});

it('admitted cold recovery renews B input interest before its Attach ACK without manufacturing another Open', async () => {
  const f = await fixture();
  const reads = server.requests.filter(row => row.request.method === 'session/read').length;
  server.held.add('session/read');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  const metadata = await server.waitFor('session/read', reads + 1);
  fireEvent.change(f.editor(), { target: { value: 'Explicit B input while recovery remains cold' } });
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['B'], 'B-recovered.txt')] } }));
  const incarnation = f.sourceOwner.snapshot()!.incarnation;
  const oldSocket = server.socket, lateMetadata = server.commit(metadata, oldSocket);
  await act(async () => { oldSocket.close(); server.held.delete('session/read'); server.held.add('thread/resume'); await server.connect(); });
  await server.waitFor('thread/resume', 2);
  const recovered = server.requests.filter(row => row.socket === server.socket && row.request.method === 'thread/resume');
  expect(recovered.map(row => row.request.params)).toEqual([{threadId:'conversation-B'}]);
  expect(server.claims()).toEqual([]);
  expect(server.client.getSnapshot().views.A.target).toBeUndefined();
  expect(server.client.isAttachmentPreparing('B')).toBe(true);
  expect(server.client.isAttachmentControlCurrent('B', server.client.getSnapshot().views.B.attachmentObservation)).toBe(false);
  await waitFor(() => expect(f.editor().disabled).toBe(false));
  expect(f.editor().value).toBe('Explicit B input while recovery remains cold');
  expect(f.sourceOwner.snapshot()!.incarnation).toBe(incarnation);
  expect(f.ui.getByText('B-recovered.txt')).toBeTruthy();
  expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start', 'inbound/queue', 'turn/steer'].includes(row.request.method))).toEqual([]);
  await act(async () => oldSocket.deliver(lateMetadata));
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Send' })));
  const intent = await server.waitFor('session/submissionIntent', 1);
  expect(intent.params).toEqual({ session_id: 'B', node_id: 'node-B' });
  expect(server.requests.filter(row => row.request.method === 'turn/start' || row.request.method === 'session/uploadPrepare')).toEqual([]);
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(2);
  await act(async () => server.reply(recovered[0].request));
  const input = await server.waitFor('turn/start', 1);
  if (input.method !== 'turn/start') throw new Error('Expected B input');
  expect(input.params.target).toMatchObject({ session_id: 'B', conversation_id: 'conversation-B' });
  expect(input.params.content).toEqual([
    { type: 'upload', session_id: 'B', batch_id: expect.any(String), name: 'B-recovered.txt', token: 'file-0' },
    { type: 'text', text: 'Explicit B input while recovery remains cold' },
  ]);
  await waitFor(() => expect(firstSubmissions(server.client).session('B')?.phase).toBe('admitted'));
  await waitFor(() => expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session'));
  expect(f.editor().value).toBe('');
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(1);
  expect(server.requests.filter(row => row.request.method === 'session/submissionIntent')).toHaveLength(1);
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(2);
  expect(server.requests.filter(row => row.request.method === 'session/uploadPrepare')).toHaveLength(1);
  expect(server.requests.filter(row => ['turn/interrupt', 'turn/steer'].includes(row.request.method))).toEqual([]);
});

it.each(['same target', 'newer Session'] as const)('Refresh observation restores only its still-selected cold draft (%s)', async destination => {
  const f = await fixture();
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['A'], 'A-owned.txt')] } }));
  await waitFor(() => expect(f.sourceIntake.snapshot()[0]?.status).toBe('ready'));
  const sourceFiles = f.sourceIntake.snapshot(), generation = server.client.getSnapshot().generation;
  const checkpoints = server.requests.filter(row => row.request.method === 'session/checkpoint').length;
  server.held.add('session/checkpoint'); server.held.add('thread/resume');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  const attached = await server.waitFor('thread/resume', 2);
  expect(f.editor().disabled).toBe(false);
  fireEvent.change(f.editor(), { target: { value: 'B text survives its failed observation' } });
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['B'], 'B-refresh.txt')] } }));
  const draft = f.sourceOwner.snapshot()!, intake = server.client.attachmentIntakes.lookup(draft.key)!;
  expect(f.ui.getByText('B-refresh.txt')).toBeTruthy();
  await act(async () => server.reply(attached));
  const failed = await server.waitFor('session/checkpoint', checkpoints + 1);
  await act(async () => server.socket.deliver({ jsonrpc: '2.0', id: failed.id, error: { code: -32000, message: 'B checkpoint unavailable', data: { kind: 'operation_failed' } } }));
  await waitFor(() => expect(f.ui.getByRole('button', { name: 'Refresh observation' })).toBeTruthy());
  await waitFor(() => expect(f.editor().disabled).toBe(true));
  expect(server.client.getSnapshot().views.A.target).toBeUndefined();
  expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session-draft');
  expect(f.editor().value).toBe('B text survives its failed observation');
  expect(f.ui.getByText('B-refresh.txt')).toBeTruthy();
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Refresh observation' })));
  const refreshed = await server.waitFor('session/checkpoint', checkpoints + 2);
  if (refreshed.method !== 'session/checkpoint') throw new Error('Expected explicit observation refresh');
  expect(refreshed.params.target).toEqual(server.client.getSnapshot().views.B.target);
  expect(server.client.attachmentIntakes.lookup(f.sourceKey)).toBe(f.sourceIntake);
  expect(f.sourceIntake.snapshot()).toBe(sourceFiles);
  if (destination === 'newer Session') {
    server.held.delete('thread/resume');
    server.held.delete('session/checkpoint');
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session A' })));
    fireEvent.change(f.editor(), { target: { value: 'A remains selected after the B refresh' } });
  }
  await act(async () => server.reply(refreshed));
  await waitFor(() => expect(server.client.isAttachmentControlCurrent('B', server.client.getSnapshot().views.B.attachmentObservation)).toBe(destination === 'same target'));
  await waitFor(() => expect(f.ui.container.querySelector('[data-shell-route]')?.getAttribute('data-shell-route')).toBe('session'));
  await waitFor(() => expect(f.editor().disabled).toBe(false));
  expect(server.client.getSnapshot().generation).toBe(generation);
  if (destination === 'same target') {
    expect(f.sourceOwner.snapshot()?.incarnation).toBe(draft.incarnation);
    expect(server.client.attachmentIntakes.lookup(draft.key)).toBe(intake);
    expect(f.editor().value).toBe('B text survives its failed observation');
    expect(f.ui.queryByRole('button', { name: 'Refresh observation' })).toBeNull();
    expect(f.ui.getByText('B-refresh.txt')).toBeTruthy();
    expect(f.ui.queryByText('A-owned.txt')).toBeNull();
  } else {
    expect(f.editor().value).toBe('A remains selected after the B refresh');
    expect(f.ui.queryByText('B-refresh.txt')).toBeNull();
  }
  const selected = destination === 'same target' ? 'B' : 'A';
  expect(server.claims()).toEqual([server.client.target(selected)]);
  expect(server.snapshots.get('A')?.attempt).toEqual(f.attempt);
  expect(server.requests.filter(row => row.request.method === 'thread/resume').map(row => row.request.params)).toEqual([
    { threadId: 'conversation-A' }, { threadId: 'conversation-B' }, ...(selected === 'A' ? [{ threadId: 'conversation-A' }] : []),
  ]);
  expect(server.requests.filter(row => row.request.method === 'session/uploadPrepare')).toHaveLength(1);
  expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start', 'inbound/queue', 'turn/steer', 'turn/interrupt', 'session/switchNode'].includes(row.request.method))).toEqual([]);
});

it('opens settled history for editing and starts only one turn on explicit Send', async () => {
  const f = await fixture();
  server.idleHistory.add('B');
  const history = snapshot('B');
  history.transcript.entries = [{ cursor: '4', item: { type: 'message', message: { role: 'user', source: 'human', kind: 'message', id: 'prior', content: [{ type: 'text', text: 'Past question' }] } } }];
  server.snapshots.set('B', history);
  const before = server.requests.length;
  const calls = () => server.requests.slice(before).map(row => row.request.method);
  server.held.add('thread/resume');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  expect(await f.ui.findByText('Past question')).toBeTruthy();
  expect(f.ui.queryByText('Resume chat')).toBeNull();
  expect(f.ui.getByRole('button', { name: 'Edit message' }).hasAttribute('disabled')).toBe(false);
  expect(f.editor().disabled).toBe(false);
  expect(calls().filter(method => ['thread/resume', 'session/checkpoint', 'session/subscribe', 'session/submissionIntent', 'turn/start'].includes(method))).toEqual([]);
  fireEvent.change(f.editor(), { target: { value: 'Continue here' } });
  const send = f.ui.getByRole('button', { name: 'Send' });
  await act(async () => { fireEvent.click(send); fireEvent.click(send); });
  const open = await server.waitFor('thread/resume', 2);
  expect(calls()).not.toContain('turn/start');
  await act(async () => server.reply(open));
  await waitFor(() => expect(calls()).toContain('turn/start'));
  expect(calls().filter(method => ['session/submissionIntent', 'thread/resume', 'turn/start'].includes(method))).toEqual(['session/submissionIntent', 'thread/resume', 'turn/start']);
  const turn = await server.waitFor('turn/start', 1);
  expect(turn.params).toMatchObject({ target: { session_id: 'B', conversation_id: history.conversation_id } });
  expect(JSON.stringify(turn.params)).toContain('Continue here');
});

it.each(['leave', 'disconnect', 'branch change'] as const)('retires a Send from observed history during activation on %s', async interruption => {
  const f = await fixture();
  server.idleHistory.add('B');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  await waitFor(() => expect(server.client.getSnapshot().views.B.passiveHistory).toBe('observing'));
  const count = (method: string) => server.requests.filter(row => row.request.method === method).length;
  const previous = count('session/read');
  server.held.add('session/read');
  fireEvent.change(f.editor(), { target: { value: 'Never replay my draft' } });
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Send' })));
  const metadata = await server.waitFor('session/read', previous + 1);
  expect(count('session/submissionIntent')).toBe(1);
  server.held.delete('session/read');
  if (interruption === 'disconnect') {
    const old = server.socket;
    const late = server.commit(metadata, old);
    await act(async () => { old.close(); await server.connect(); old.deliver(late); });
  } else {
    if (interruption === 'leave') {
      await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session A' })));
    } else server.summaries.set('B', { active_node: 'unexpected' });
    await act(async () => server.reply(metadata));
  }
  await waitFor(() => expect(firstSubmissions(server.client).session('B')?.phase).not.toBe('attaching'));
  expect(count('session/submissionIntent')).toBe(1);
  expect(server.requests.filter(row => ['turn/start', 'inbound/queue', 'turn/steer', 'session/uploadPrepare', 'session/branch'].includes(row.request.method))).toEqual([]);
});

it.each(['unsent', 'refused', 'uncertain'])('keeps an observed %s draft on its original branch across switches and reconnects', async phase => {
  const f = await fixture();
  server.idleHistory.add('B');
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  await waitFor(() => expect(server.client.getSnapshot().views.B.passiveHistory).toBe('observing'));
  fireEvent.change(f.editor(), { target: { value: 'Only for the original branch' } });
  await act(async () => fireEvent.change(f.ui.getByLabelText('Attach files'), { target: { files: [new File(['B'], 'branch-file.txt')] } }));
  expect(f.ui.getByText('branch-file.txt')).toBeTruthy();
  const submission = () => firstSubmissions(server.client).session('B')?.phase;
  const outcome = phase === 'uncertain' ? 'uncertain' : 'failed';
  if (phase !== 'unsent') {
    const method = phase === 'uncertain' ? 'turn/start' : 'session/submissionIntent';
    server.handlers.set(method, () => {
      if (phase === 'uncertain') throw new RpcFailure({ code: -32000, message: 'Response lost', data: { kind: 'outcome_unknown' } });
      throw new RpcFailure({ code: -32000, message: 'Workspace is unavailable' });
    });
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Send' })));
    await waitFor(() => expect(submission()).toBe(outcome));
    server.handlers.delete(method);
  }
  server.nodeSnapshots.set('changed', { ...server.snapshots.get('B')!, conversation_id: 'changed-conversation' });
  async function reconnect(node: string) {
    await act(async () => {
      server.socket.close();
      server.summaries.set('B', { active_node: node });
      await server.connect();
    });
    await waitFor(() => expect(server.client.getSnapshot().views.B.nodeId).toBe(node));
  }
  async function reopen(node: string) {
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session A' })));
    await waitFor(() => expect(server.client.getSnapshot().views.B.target).toBeUndefined());
    server.loaded.delete('B');
    server.summaries.set('B', { active_node: node });
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
    await waitFor(() => expect(server.client.getSnapshot().views.B.passiveHistory).toBe('observing'));
    expect(server.client.getSnapshot().views.B.nodeId).toBe(node);
  }
  if (phase === 'uncertain') await reopen('changed');
  else await reconnect('changed');
  expect(f.editor().value).toBe('');
  expect(f.ui.queryByText('branch-file.txt')).toBeNull();
  expect(f.editor().readOnly).toBe(false);
  fireEvent.change(f.editor(), { target: { value: 'Only for the second branch' } });
  const dispatched = phase === 'uncertain' ? 1 : 0;
  if (phase !== 'unsent') {
    await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Send' })));
    await waitFor(() => expect(submission()).toBe('admitted'));
    expect((await server.waitFor('turn/start', dispatched + 1)).params).toMatchObject({
      target: { conversation_id: 'changed-conversation' }, content: [{ type: 'text', text: 'Only for the second branch' }],
    });
    await reopen('node-B');
    expect(submission()).toBe(outcome);
  } else await reconnect('node-B');
  expect(f.editor().value).toBe('Only for the original branch');
  expect(f.editor().readOnly).toBe(phase !== 'unsent');
  expect(f.ui.getByText('branch-file.txt')).toBeTruthy();
  expect(server.requests.filter(row => row.request.method === 'session/uploadPrepare')).toHaveLength(dispatched);
  expect(server.requests.filter(row => row.request.method === 'turn/start')).toHaveLength(phase === 'unsent' ? 0 : dispatched + 1);
});

it.each(['checkpoint', 'subscribe', 'refusal'] as const)('first send while opening an empty Session waits for native admission and observation (%s)', async phase => {
  const f = await fixture();
  const count = (method: string) => server.requests.filter(row => row.request.method === method).length;
  const method = phase === 'subscribe' ? 'session/subscribe' : 'session/checkpoint';
  const before = count(method);
  server.held.add('thread/resume');
  server.held.add(method);
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  const attach = await server.waitFor('thread/resume', 2);
  fireEvent.change(f.editor(), { target: { value: 'Stop before output' } });
  const send = f.ui.getByRole('button', { name: 'Send' });
  expect(send.hasAttribute('disabled')).toBe(false);
  await act(async () => server.reply(attach));
  const observation = await server.waitFor(method, before + 1);
  expect(send.isConnected).toBe(true);
  expect(send.hasAttribute('disabled')).toBe(false);
  if (phase === 'refusal') server.handlers.set('session/submissionIntent', () => { throw new RpcFailure({ code: -32000, message: 'Workspace is unavailable' }); });
  await act(async () => { fireEvent.click(send); fireEvent.click(send); });
  const intent = await server.waitFor('session/submissionIntent', 1);
  expect(intent.params).toEqual({ session_id: 'B', node_id: 'node-B' });
  expect(count('turn/start')).toBe(0);
  await act(async () => server.reply(observation));
  if (phase === 'refusal') {
    await waitFor(() => expect(firstSubmissions(server.client).session('B')?.phase).toBe('failed'));
    expect(f.editor().value).toBe('Stop before output');
    expect(count('turn/start')).toBe(0);
  } else {
    await waitFor(() => expect(count('turn/start')).toBe(1));
    expect((await server.waitFor('turn/start', 1)).params).toMatchObject({ target: { session_id: 'B' }, content: [{ type: 'text', text: 'Stop before output' }] });
  }
  expect(count('session/submissionIntent')).toBe(1);
  expect(count('thread/resume')).toBe(2);
  expect(count('turn/steer') + count('inbound/queue')).toBe(0);
});

it.each(['download', 'preview', 'branch change', 'leave', 'settings', 'host replacement'] as const)('idle workflow delivery requires its own attachment on %s', async action => {
  const f = await fixture();
  const history = snapshot('B');
  server.idleHistory.add('B');
  const domain = 'workflow.journal:7.deliveries';
  const file = { scope: { conversation_id: history.conversation_id, device: '1', inode: '2' }, path: 'report.txt', name: 'report.txt', mime_type: 'text/plain' };
  const locator = { type: 'by_workflow_delivery', sequence: 7 } as const;
  history.transcript.source_cut = { read: { ...readCut(history.conversation_id), journal: '7' }, ledger_through: '0', transcript_total: '1', surface_revision: '0', inherited_through: '0' };
  history.transcript.entries = [{ cursor: '1', item: {
    type: 'workflow_delivery', sequence: 7, after_nodes: 1,
    invocation: { caller: 'workflow', node: { node: 'present', visit: 0, block: {
      definition: { workflow_id: 'delivery', blocks: [] }, invocations: [0],
      run: { conversation_id: history.conversation_id, invocation: '1', origin: { type: 'scheduled', start_id: `swf_${'a'.repeat(64)}` } },
    } } },
    head: { domain, total: '1', items: [{ index: 0, locator, metadata_deferred: false, encoded_bytes: '2048', metadata_domain: `${domain}.0.metadata`, file }] },
  } }];
  server.snapshots.set('B', history);
  server.handlers.set('session/historyPage', request => {
    if (request.method !== 'session/historyPage' || request.params.domain !== 'projections') throw Error('Unexpected history page');
    return { type: 'checkpoint_page', page: { domain: request.params.domain, total: '0', next_offset: null, items: [], collections: [],
      read_cut: { ...request.params.cut, source_cut: history.transcript.source_cut, domain_revisions: {}, collection_cuts: {} } } };
  });
  const download = vi.spyOn(PreviewWorkspaceOwner.prototype, 'download').mockResolvedValue();
  const preview = vi.spyOn(PreviewWorkspaceOwner.prototype, 'openPreview').mockReturnValue(1);
  await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session B' })));
  const button = await f.ui.findByRole('button', { name: action === 'preview' ? 'Preview report.txt in sidebar' : 'Download report.txt' });
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
  const before = server.requests.filter(row => row.request.method === 'session/read').length;
  server.held.add('session/read');
  await act(async () => fireEvent.click(button));
  const metadata = await server.waitFor('session/read', before + 1);
  expect(download).not.toHaveBeenCalled();
  expect(preview).not.toHaveBeenCalled();
  server.held.delete('session/read');
  if (action === 'host replacement') {
    const catalog = await server.workspaceHost.listWorkspaces();
    vi.spyOn(server.workspaceHost, 'listWorkspaces').mockResolvedValue({ ...catalog, authorityId: 'new-host' });
  }
  if (action === 'branch change') server.summaries.set('B', { active_node: 'other' });
  if (action === 'settings') await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Settings' })));
  if (action === 'leave') await act(async () => fireEvent.click(f.ui.getByRole('button', { name: 'Open Session A' })));
  await act(async () => server.reply(metadata));
  if (action === 'download' || action === 'preview') {
    const called = action === 'preview' ? preview : download;
    await waitFor(() => expect(called).toHaveBeenCalledTimes(1));
    expect(called.mock.calls[0][0].source).toMatchObject({ conversationId: history.conversation_id, locator, index: 0, file });
    expect(server.client.target('B').conversation_id).toBe(history.conversation_id);
  } else {
    expect(download).not.toHaveBeenCalled();
    expect(preview).not.toHaveBeenCalled();
  }
  expect(server.requests.filter(row => ['session/submissionIntent', 'turn/start'].includes(row.request.method))).toEqual([]);
});

it('restores the correct idle draft when reopening a released session', async () => {
  server = new Server();
  server.idleHistory.add('A');
  server.idleHistory.add('B');
  await server.connect();
  const ui = await act(async () => render(<App client={server.client} workspaceHost={server.workspaceHost}/>));
  const editor = () => ui.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement;
  const open = async (id: string) => {
    await act(async () => fireEvent.click(await ui.findByRole('button', { name: 'Open Session ' + id })));
    await waitFor(() => expect(server.client.getSnapshot().views[id]?.passiveHistory).toBe('observing'));
  };
  await open('A');
  fireEvent.change(editor(), { target: { value: 'Unsent draft' } });
  await open('B');
  expect(editor().value).toBe('');
  fireEvent.change(editor(), { target: { value: 'Draft for B' } });
  await open('B');
  expect(editor().value).toBe('Draft for B');
  await open('A');
  expect(editor().value).toBe('Unsent draft');
  expect(server.requests.filter(row => row.request.method === 'thread/resume')).toEqual([]);
});

it.each(['attached','observing','attaching'] as const)('keeps an attachment visible and submits it once when %s', async phase => {
  server = new Server();
  if (phase === 'observing') server.idleHistory.add('A');
  if (phase === 'attaching') server.held.add('thread/resume');
  await server.connect();
  const ui = await act(async () => render(<App client={server.client} workspaceHost={server.workspaceHost}/>));
  await act(async () => fireEvent.click(await ui.findByRole('button', { name: 'Open Session A' })));
  const editor = () => ui.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement;
  await waitFor(() => expect(editor().disabled).toBe(false));
  fireEvent.change(editor(), { target: { value: 'My uploaded file' } });
  await act(async () => fireEvent.change(ui.getByLabelText('Attach files'), { target: { files: [new File(['A'], 'A-owned.txt')] } }));
  if (phase === 'attaching') {
    const attach = await server.waitFor('thread/resume', 1);
    await act(async () => server.reply(attach));
  }
  await waitFor(() => expect(ui.container.querySelector('[data-attachment-state=ready]')).toBeTruthy());
  const count = (method: string) => server.requests.filter(row => row.request.method === method).length;
  expect(count('session/uploadPrepare')).toBe(phase === 'attached' ? 1 : 0);
  const send = ui.getByRole('button', { name: 'Send' });
  await act(async () => { fireEvent.click(send); fireEvent.click(send); });
  const turn = await server.waitFor('turn/start', 1);
  expect(turn.params).toMatchObject({ target: { session_id: 'A' }, content: [{ type: 'upload', session_id: 'A', name: 'A-owned.txt' }, { type: 'text', text: 'My uploaded file' }] });
  expect(count('session/uploadPrepare')).toBe(1);
  expect(count('turn/start')).toBe(1);
});
