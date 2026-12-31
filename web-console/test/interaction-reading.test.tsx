import { useSyncExternalStore } from 'react';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import type { InteractionKind, MethodResult, RuntimeClientInteractionHeader } from '../../protocol/app-server/v108';
import { InteractionBodies, interactionBody, interactionRange } from '../../protocol/app-server/interaction';
import { Interactions } from '../src/app/agent/Interactions';
import { Server, checkpoint, interaction, snapshot } from './fixture';

let server:Server|undefined;

/** Native roster reads that resolve Fleet member names for approval previews. */
function fleetNames(current: Server, names: Record<string, string>) {
  const members = Object.keys(names).map(id => ({ membership_id: id, session_id: `session-${id}`, conversation_id: `conversation-${id}` }));
  current.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [{ fleet_id: 'fleet-1', name: 'Release team', revision: '1', closing: false, run_id: 'run-3', max_active_members: 8, members, edges: [] }] }));
  current.handlers.set('fleet/card', () => ({ type: 'fleet_card', result: { peers: members.map(member => ({
    ...member, revision: 1, role: 'member' as const, name: names[member.membership_id]!, status: 'idle' as const, claims: {}, can_receive: true, can_send: true,
  })) } }));
}
afterEach(()=>{cleanup();server?.client.disconnect();});

it.each(['valid', 'request', 'conversation', 'path', 'offset', 'next', 'end'] as const)(
  'interaction ranges bind an exact owner, path and byte interval (%s)', change => {
    const ref = interaction('approval').interaction;
    const path = ['kind', 'arguments'];
    const chunk: Extract<MethodResult, { type: 'interaction_value_chunk' }> = {
      type: 'interaction_value_chunk', interaction: { ...ref }, path, offset: 0, readable_end: 2, bytes_base64: 'e30=', next_offset: null,
    };
    if (change === 'request') chunk.interaction.interaction_id = 'another';
    if (change === 'conversation') chunk.interaction.conversation_id = 'foreign';
    if (change === 'path') chunk.path = ['kind'];
    if (change === 'offset') chunk.offset = 2;
    if (change === 'next') chunk.next_offset = 1;
    if (change === 'end') chunk.readable_end = 3;
    const read = () => interactionRange(chunk, ref, path, 0);
    if (change === 'valid') expect(read()).toEqual({ bytes: Uint8Array.of(123, 125), next: undefined, readableEnd: 2 });
    else expect(read).toThrow(/Interaction range/);
  },
);

it.each([false, true])('approval exposes Deny and Allow once without an extra cancellation action (bounded: %s)', async bounded => {
  const current = server = new Server(), original = interaction('approval');
  const header = bounded ? { ...original, body: null, body_complete: false, approval: { tool_id: 'tool-bash', tool_name: 'bash', reason: 'Developer approval required', mode: 'foreground' as const, approval_mode: 'plan' as const, deferred_fields: [['arguments']] } } : original;
  current.snapshots.get('A')!.pending_interactions = [header];
  if (bounded) current.held.add('item/interaction/valueRead');
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  expect(screen.queryByRole('button', { name: 'Cancel interaction' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Allow once' }).hasAttribute('disabled')).toBe(bounded);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Deny' })));
  const request = await current.waitForReply();
  expect('result' in request ? request.result : undefined).toMatchObject( { type: 'approval', decision: { type: 'deny' } });
  expect(current.replies.some(reply=>'error' in reply)).toBe(false);
});

it.each([false, true])('checks the native permission mode before enabling a paged approval (mismatch %s)', async mismatch => {
  const current = server = new Server(), original = interaction('approval');
  if (original.body?.kind.type !== 'approval') throw Error('Expected approval.');
  const kind = original.body.kind;
  const header = { ...original, body: null, body_complete: false, approval: { tool_id: kind.tool_id, tool_name: kind.tool_name,
    mode: kind.mode, approval_mode: mismatch ? 'automatic' as const : kind.approval_mode, reason: kind.reason, deferred_fields: [['kind', 'arguments']] } };
  const bytes = new TextEncoder().encode(JSON.stringify({ ...original.body, kind: { ...kind, arguments: { large: 'α🙂'.repeat(3_000_000) } } }));
  const split = bytes.indexOf(0xf0) + 1;
  const offsets: number[] = [];
  current.snapshots.get('A')!.pending_interactions = [header];
  current.handlers.set('item/interaction/valueRead', request => {
    if (request.method !== 'item/interaction/valueRead') throw Error('Expected approval range.');
    const { interaction, path, offset } = request.params;
    if (path.length) {
      const text = JSON.stringify(path[0] === 'execution' ? original.execution : kind[path[1] as keyof typeof kind]);
      return { type: 'interaction_value_chunk', interaction, path, offset, readable_end: text.length,
        bytes_base64: btoa(text), next_offset: null };
    }
    offsets.push(offset);
    const end = offset === 0 ? split : offset + 31;
    return { type: 'interaction_value_chunk', interaction, path, offset, readable_end: bytes.length,
      bytes_base64: btoa(String.fromCharCode(...bytes.subarray(offset, end))), next_offset: end };
  });
  await current.attached('A');
  function Pending() {
    const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot);
    return <Interactions client={current.client} state={state} view={state.views.A}/>;
  }
  render(<Pending/>);
  const details = screen.getByRole('group', { name: 'Approval details' });
  const text = () => details.querySelector('pre')?.textContent;
  if (mismatch) {
    expect((await screen.findByRole('alert')).textContent).toContain('Approval request changed');
    const allow = screen.getByRole('button', { name: 'Allow once' });
    expect(allow.hasAttribute('disabled')).toBe(true);
    fireEvent.click(allow);
    expect(current.replies).toHaveLength(0);
    return;
  }
  const next = await screen.findByRole('button', { name: 'Read next range' });
  const start = text();
  expect(start).toContain('"large":"α');
  expect(offsets).toEqual([0]);
  await act(async () => fireEvent.click(next));
  expect(text()).toBe('🙂α🙂α🙂α🙂α🙂α');
  expect(offsets).toEqual([0, split]);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Return to start' })));
  expect(text()).toBe(start);
  expect(offsets).toEqual([0, split, 0]);
  expect(current.client.interactionBody('A', current.client.pendingInteractions('A')[0]!)).toBeUndefined();
  expect(current.replies).toHaveLength(0);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Allow once' })));
  expect(current.replies).toHaveLength(1);
});

const approvalTools: Pick<Extract<InteractionKind, { type: 'approval' }>, 'tool_id' | 'tool_name' | 'origin'>[] = [
  { tool_id: 'tool-codemode', tool_name: 'codemode', origin: 'builtin' },
  { tool_id: 'tool-bash', tool_name: 'shell', origin: 'builtin' },
  { tool_id: 'mcp-cleanup', tool_name: 'bash', origin: { mcp: { server_id: 'cleanup-server' } } },
  { tool_id: 'managed-cleanup', tool_name: 'cleanup', origin: { managed_python: { package: 'cleanup' } } },
];
for (const bounded of [false, true]) it.each(approvalTools)('approval renders the exact $tool_id arguments before consent (bounded: '+bounded+')', async tool => {
  const current = server = new Server(), original = interaction('approval');
  if (!original.body || original.body.kind.type !== 'approval') throw new Error('Expected approval fixture.');
  const args = { code: 'await tools.ls({})', command: 'delete', description: 'Read files', target: '/workspace/待删除', recursive: true, elevation_reason: 7 };
  const kind = { ...original.body.kind, ...tool, arguments: args, cwd: '/work', reason: 'Review all selected files',
    invocation_id: { caller: 'workflow' as const, retry: 1, node: { node: 'check', visit: 2, block: {
      definition: { workflow_id: 'delivery', blocks: ['loop'] }, invocations: [0, 3],
      run: { conversation_id: original.interaction.conversation_id, invocation: '4', origin: { type: 'tool' as const, attempt_id: 'attempt' } },
    } } } };
  const header: RuntimeClientInteractionHeader = bounded
    ? { ...original, body: null, body_complete: false, approval: { tool_id: tool.tool_id, tool_name: tool.tool_name, reason: kind.reason, mode: kind.mode, approval_mode: kind.approval_mode, deferred_fields: [['arguments']] } }
    : { ...original, body: { ...original.body, kind } };
  current.snapshots.get('A')!.pending_interactions = [header];
  const bytes = new TextEncoder().encode(JSON.stringify({ ...original.body, kind }));
  const split = bytes.findIndex(byte => byte > 127) + 1;
  current.handlers.set('item/interaction/valueRead', request => {
    if (request.method !== 'item/interaction/valueRead') throw new Error('Expected arguments read.');
    expect(request.params.path).toEqual([]);
    const offset = request.params.offset, end = offset === 0 ? split : bytes.length;
    return { type: 'interaction_value_chunk', interaction: request.params.interaction, path: request.params.path,
      offset, readable_end: bytes.length, bytes_base64: btoa(String.fromCharCode(...bytes.slice(offset, end))), next_offset: end < bytes.length ? end : null };
  });
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  const details = screen.getByRole('group', { name: 'Approval details' });
  await waitFor(() => expect(details.querySelector('pre')).toBeTruthy());
  const text = details.querySelector('pre')!.textContent;
  if (tool.tool_id === 'tool-bash') expect(text).toBe(args.command);
  if (tool.tool_id === 'tool-codemode') expect(text).toBe(args.code);
  expect(JSON.parse(details.querySelector('pre:last-of-type')!.textContent!)).toEqual(args);
  expect(details.textContent).toContain('Review all selected files');
  expect(details.textContent).toContain('delivery · loop/check [0/3] · Run 4 · visit 2 · retry 1');
  expect(details.textContent).toContain('/work');
  expect(details.textContent).toContain('Plan');
  expect(current.replies.length > 0).toBe(false);
  if (bounded) expect(current.requests.filter(row => row.request.method === 'item/interaction/valueRead')).toHaveLength(2);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Allow once' })));
  const request = await current.waitForReply();
  expect('result' in request ? request.result : undefined).toMatchObject( { type: 'approval', decision: { type: 'allow' } });
});

it('a deferred approval with no canonical tool identity preserves all arguments', async () => {
  const current = server = new Server(), original = interaction('approval');
  current.snapshots.get('A')!.pending_interactions = [{ ...original, body: null, body_complete: false,
    approval: { tool_name: 'bash', reason: 'Developer approval required', mode: 'foreground', approval_mode: 'plan', deferred_fields: [['arguments']] } }];
  const args = { command: 'delete', description: 'Read files', target: '/workspace/data', recursive: true };
  const routed = interactionBody(original)!;
  if (routed.request.kind.type !== 'approval') throw Error('Expected approval');
  routed.request.kind.arguments = args;
  const text = JSON.stringify(routed.request);
  current.handlers.set('item/interaction/valueRead', request => {
    if (request.method !== 'item/interaction/valueRead') throw new Error('Expected arguments read.');
    return { type: 'interaction_value_chunk', interaction: request.params.interaction, path: request.params.path, offset: 0,
      readable_end: text.length, bytes_base64: btoa(text), next_offset: null };
  });
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  await waitFor(() => expect(screen.getByRole('group', { name: 'Approval details' }).querySelector('pre')).toBeTruthy());
  expect(JSON.parse(screen.getByRole('group', { name: 'Approval details' }).querySelector('pre:last-of-type')!.textContent!)).toEqual(args);
});

it('keeps the current approval command visible when the pending collection refreshes', async () => {
  const current = server = new Server();
  const header: RuntimeClientInteractionHeader = { ...interaction('approval'), body: null, body_complete: false,
    approval: { tool_id: 'tool-bash', tool_name: 'bash', reason: 'Developer approval required', mode: 'foreground', approval_mode: 'plan', deferred_fields: [['arguments']] } };
  current.snapshots.get('A')!.pending_interactions = [header];
  current.handlers.set('session/checkpoint', () => ({ type: 'checkpoint', checkpoint: { ...checkpoint(current.snapshots.get('A')!), read_cut: { ...checkpoint(current.snapshots.get('A')!).read_cut, domain_revisions: { pending_interactions: '1' } } } }));
  current.handlers.set('item/interaction/valueRead', request => {
    if (request.method !== 'item/interaction/valueRead') throw Error('Expected arguments read');
    const text = JSON.stringify(interaction('approval').body);
    return { type: 'interaction_value_chunk', interaction: request.params.interaction, path: request.params.path, offset: 0, readable_end: text.length, bytes_base64: btoa(text), next_offset: null };
  });
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  const command = await screen.findByText('printf rustX');
  current.held.add('item/interaction/valueRead');
  const next = checkpoint(current.snapshots.get('A')!, '1'); next.read_cut.domain_revisions.pending_interactions = '2';
  await act(async () => current.socket.view(current.target('A'),next));
  expect(current.requests.filter(row => row.request.method === 'item/interaction/valueRead')).toHaveLength(1);
  expect(screen.getByText('printf rustX')).toBe(command);
  expect(screen.queryByText(/Loading/)).toBeNull();
  const allow = screen.getByRole('button', { name: 'Allow once' });
  expect(allow.hasAttribute('disabled')).toBe(false);
});

it('keeps Allow disabled if the routed approval has a different permission mode', async () => {
  const current = server = new Server(), original = interaction('approval');
  current.snapshots.get('A')!.pending_interactions = [{ ...original, body: null, body_complete: false,
    approval: { tool_id: 'tool-bash', tool_name: 'bash', reason: 'Developer approval required', mode: 'foreground', approval_mode: 'automatic', deferred_fields: [['arguments']] } }];
  const text = JSON.stringify(original.body);
  current.handlers.set('item/interaction/valueRead', request => {
    if (request.method !== 'item/interaction/valueRead') throw Error('Expected approval read');
    return { type: 'interaction_value_chunk', interaction: request.params.interaction, path: request.params.path,
      offset: 0, readable_end: text.length, bytes_base64: btoa(text), next_offset: null };
  });
  await current.attached('A');
  const state = current.client.getSnapshot();
  render(<Interactions client={current.client} state={state} view={state.views.A}/>);
  expect((await screen.findByRole('alert')).textContent).toContain('Approval request changed');
  expect(screen.getByRole('button', { name: 'Allow once' }).hasAttribute('disabled')).toBe(true);
  expect(screen.getByRole('button', { name: 'Deny' }).hasAttribute('disabled')).toBe(false);
});

async function pendingFixture(count = 1) {
  const current = server = new Server();
  const forms = Array.from({ length: count }, (_, i) => interaction('questionnaire', 'A', 'question-' + i));
  for (const [i, form] of forms.entries()) {
    const kind = form.body!.kind;
    if (kind.type !== 'questionnaire') throw Error('Expected questionnaire');
    kind.questionnaire.questions[0]!.question = 'Direction ' + (i + 1);
  }
  const headers = forms.map((form, index) => ({ ...form, source_offset: 32 + 2 * index, body: null, body_complete: false }));
  current.snapshots.get('A')!.pending_interactions = headers;
  current.handlers.set('item/interaction/valueRead', request => {
    if (request.method !== 'item/interaction/valueRead') throw Error('Expected pending range.');
    const { interaction, path, offset } = request.params;
    const form = forms.find(form => form.request_id === interaction.interaction_id);
    const text = JSON.stringify(form!.body);
    const bytes = new TextEncoder().encode(text);
    return { type: 'interaction_value_chunk', interaction, path, offset, readable_end: bytes.length,
      bytes_base64: btoa(String.fromCharCode(...bytes)), next_offset: null };
  });
  await current.attached('A');
  current.held.add('item/interaction/valueRead');
  function Pending() {
    const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot);
    return <Interactions client={current.client} state={state} view={state.views.A}/>;
  }
  render(<Pending/>);
  return { current, forms, headers };
}

it('evicts the oldest body at the shared byte limit and reloads it from byte zero', async () => {
  const current = server = new Server();
  await current.attached('A');
  const target = current.target('A');
  const cache = new InteractionBodies();
  const items = ['first', 'second'].map(id => interaction('questionnaire', 'A', id));
  const headers = items.map(item => ({ ...item, body_complete: false, body: null }));
  const starts: string[] = [];
  const load = (index: number) => {
    const bytes = new TextEncoder().encode(JSON.stringify(items[index]!.body).padEnd(8 * 1024 * 1024 + 1));
    return cache.load(headers[index]!, target, async offset => {
      if (offset === 0) starts.push(items[index]!.request_id);
      const end = Math.min(offset + 65_536, bytes.length);
      return { bytes: bytes.subarray(offset, end), next: end < bytes.length ? end : undefined, readableEnd: bytes.length };
    });
  };
  await load(0);
  await load(1);
  expect(cache.get(headers[0]!, target)).toBeUndefined();
  expect(cache.get(headers[1]!, target)).toEqual(interactionBody(items[1]!));
  expect(await load(0)).toEqual(interactionBody(items[0]!));
  expect(starts).toEqual(['first', 'second', 'first']);
});

it('revocation after a partial range discards the bytes and does not fetch the rest', async () => {
  const { current } = await pendingFixture();
  const header = current.client.pendingInteractions('A')[0]!;
  const first = await current.waitFor('item/interaction/valueRead', 1);
  const range = (offset: number) => ({ type: 'interaction_value_chunk' as const, interaction: header.interaction,
    path: [], offset, readable_end: 3, bytes_base64: 'IA==', next_offset: offset + 1 });
  await act(async () => current.socket.deliver({ jsonrpc: '2.0', id: first.id, result: range(0) }));
  const second = await current.waitFor('item/interaction/valueRead', 2);
  await act(async () => {
    current.socket.deliver({ jsonrpc: '2.0', method: 'serverRequest/resolved', params: {
      threadId: current.target('A').conversation_id, requestId: 'callback:conversation-A:question-0',
    } });
    current.socket.deliver({ jsonrpc: '2.0', id: second.id, result: range(1) });
  });
  expect(current.client.interactionBody('A', header)).toBeUndefined();
  expect(current.requests.filter(row => row.request.method === 'item/interaction/valueRead')).toHaveLength(2);
  expect(current.replies).toHaveLength(0);
});

it('a failed interaction read retries only on explicit demand, without answering', async () => {
  const { current } = await pendingFixture();
  expect(screen.getByRole('status').textContent).toBe('Loading…');
  expect(screen.queryByRole('button', { name: 'Cancel interaction' })).toBeNull();
  const first = await current.waitFor('item/interaction/valueRead', 1);
  await act(async () => current.socket.deliver({ jsonrpc: '2.0', id: first.id, error: { code: -32000, message: 'Details temporarily unavailable', data: { kind: 'read_cut_expired' } } }));
  expect(screen.getByRole('alert').textContent).toContain('Details temporarily unavailable');
  expect(screen.queryByRole('status')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Retry loading details' }));
  const retry = await current.waitFor('item/interaction/valueRead', 2);
  await act(async () => current.reply(retry));
  expect(await screen.findByRole('region', { name: 'Questionnaire' })).toBeTruthy();
  expect(current.replies).toHaveLength(0);
});

it('an unrelated checkpoint preserves a held question read without a page or revision', async () => {
  const { current, headers } = await pendingFixture();
  const value = await current.waitFor('item/interaction/valueRead', 1);
  if (value.method !== 'item/interaction/valueRead') throw Error('Expected a question range');
  expect(value.params.interaction).toEqual(headers[0].interaction);
  expect(value.params).not.toHaveProperty('cut');
  const next = checkpoint(current.snapshots.get('A')!, '1');
  await act(async () => current.socket.view(current.target('A'),next));
  await act(async () => current.reply(value));
  expect(await screen.findByText('Direction 1')).toBeTruthy();
  expect(current.requests.filter(row => row.request.method === 'item/interaction/valueRead')).toHaveLength(1);
  expect(current.requests.filter(row => row.request.method === 'conversation/checkpointPage')).toHaveLength(0);
  expect(current.replies).toHaveLength(0);
});

it('a replaced delivery drops the old read and ignores its late resolution', async () => {
  const { current, headers } = await pendingFixture();
  const retired = await current.waitFor('item/interaction/valueRead', 1);
  const threadId = current.target('A').conversation_id;
  await act(async () => current.socket.deliver({ jsonrpc: '2.0', id: 'replacement', method: 'item/interaction/request',
    params: { threadId, interaction: structuredClone(headers[0]) } }));
  const replacement = await current.waitFor('item/interaction/valueRead', 2);
  await act(async () => {
    current.reply(retired);
    current.socket.deliver({ jsonrpc: '2.0', method: 'serverRequest/resolved', params: { threadId, requestId: 'callback:conversation-A:question-0' } });
  });
  expect(screen.queryByText('Direction 1')).toBeNull();
  expect(screen.queryByRole('alert')).toBeNull();
  await act(async () => current.reply(replacement));
  expect(await screen.findByText('Direction 1')).toBeTruthy();
  expect(current.replies).toHaveLength(0);
});

async function drafting() {
  const fixture = await pendingFixture(2);
  const { current } = fixture;
  const request = await current.waitFor('item/interaction/valueRead', 1);
  await act(async () => current.reply(request));
  const field = screen.getByRole('textbox') as HTMLTextAreaElement;
  field.focus();
  fireEvent.change(field, { target: { value: 'important draft' } });
  field.setSelectionRange(2, 6, 'backward');
  return fixture;
}

it('restores focus and selected text when returning to a form', async () => {
  const { current } = await drafting();
  fireEvent.click(screen.getByRole('button', { name: 'Questionnaire 2' }));
  const other = await current.waitFor('item/interaction/valueRead', 2);
  await act(async () => current.reply(other));
  fireEvent.click(screen.getByRole('button', { name: 'Questionnaire 1' }));
  const field = screen.getByRole('textbox') as HTMLTextAreaElement;
  expect(document.activeElement).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual(['important draft', 2, 6, 'backward']);
});

it.each(['choice', 'empty', 'detach'])('restores the selected form and control on return (%s)', async scenario => {
  const { current } = await drafting();
  current.held.delete('item/interaction/valueRead');
  const select = async (index: number) => {
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Questionnaire ' + index })));
    await screen.findByText('Direction ' + index);
  };
  await select(2);
  const field = screen.getByRole('textbox') as HTMLTextAreaElement;
  field.focus();
  if (scenario === 'detach') {
    fireEvent.change(field, { target: { value: 'second draft' } });
    field.setSelectionRange(2, 6);
    await act(async () => {
      await current.client.focusSession();
      await current.client.attach('A');
    });
  } else {
    if (scenario === 'choice') {
      const option = screen.getByText('Simplify').closest('button')!;
      option.focus();
      fireEvent.click(option);
    }
    await select(1);
    await select(2);
  }
  const restored = await screen.findByRole('textbox') as HTMLTextAreaElement;
  expect(screen.getByText('Direction 2')).toBeTruthy();
  if (scenario === 'choice') expect(document.activeElement).toBe(screen.getByText('Simplify').closest('button'));
  else expect(document.activeElement).toBe(restored);
  if (scenario === 'detach') expect([restored.value, restored.selectionStart, restored.selectionEnd]).toEqual(['second draft', 2, 6]);
});

it('keeps the initially selected wait when its delivery moves to the end', async () => {
  const { current, headers } = await drafting();
  await act(async () => current.socket.deliver({ jsonrpc: '2.0', id: 'replacement', method: 'item/interaction/request',
    params: { threadId: current.target('A').conversation_id, interaction: structuredClone(headers[0]) } }));
  const other = await current.waitFor('item/interaction/valueRead', 2);
  expect(other.params).toMatchObject({ interaction: headers[0]!.interaction });
});

it('keeps the unsent answer when the same live wait is replayed after reconnect', async () => {
  const { current } = await drafting();
  current.held.delete('item/interaction/valueRead');
  await act(async () => current.socket.close());
  await act(async () => { await current.connect(); await current.client.waitForAttachment('A', () => true); });
  const field = await screen.findByRole('textbox') as HTMLTextAreaElement;
  expect(field.value).toBe('important draft');
  expect(current.replies).toHaveLength(0);
});

it('keeps a sent answer pending until the server resolves the callback', async () => {
  const { current } = await drafting();
  current.holdCallbackReplies = true;
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Submit' })));
  expect(current.replies).toHaveLength(1);
  expect(screen.getByText('Sending response…')).toBeTruthy();
  expect(current.snapshots.get('A')!.pending_interactions).toHaveLength(2);
});

it('three deferred questions retain their own choices across selection and out-of-order replies', async () => {
  const { current } = await pendingFixture(3);
  const select = (index: number) => fireEvent.click(screen.getByRole('button', { name: 'Questionnaire ' + index }));
  const first = await current.waitFor('item/interaction/valueRead', 1);
  select(2);
  const second = await current.waitFor('item/interaction/valueRead', 2);
  await act(async () => { current.reply(second); current.reply(first); });
  expect(await screen.findByText('Direction 2')).toBeTruthy();
  expect(screen.queryByText('Direction 1')).toBeNull();
  fireEvent.click(screen.getByText('Simplify'));
  select(3);
  const third = await current.waitFor('item/interaction/valueRead', 3);
  await act(async () => current.reply(third));
  expect(await screen.findByText('Direction 3')).toBeTruthy();
  select(1);
  expect(await screen.findByText('Direction 1')).toBeTruthy();
  select(2);
  expect(await screen.findByText('Direction 2')).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Submit' }).hasAttribute('disabled')).toBe(false);
  expect(current.requests.filter(row => row.request.method === 'item/interaction/valueRead')).toHaveLength(3);
  expect(current.replies).toHaveLength(0);
});

it('detach releases delivered interactions across more than 128 sequential subscriptions',async()=>{
 const current=server=new Server();await current.attached('A');
 for(let index=0;index<130;index++) {
   const header=interaction('approval');header.interaction={...header.interaction,interaction_id:`sequential-${index}`};
   current.update('A',{...current.snapshots.get('A')!,pending_interactions:[header]});
   expect(current.client.callbacks.canAnswer(header.conversation_id, header.interaction)).toBe(true);
   await current.client.release('A');
   expect(current.client.callbacks.canAnswer(header.conversation_id, header.interaction)).toBe(false);
   current.snapshots.get('A')!.pending_interactions=[];
   await current.client.attach('A');
   expect(current.client.getSnapshot().connection).toBe('connected');
 }
});

it('fleet spawn previews the reviewed modes, workspace and both messaging directions before consent', async () => {
  const current = server = new Server(), original = interaction('approval');
  if (!original.body || original.body.kind.type !== 'approval') throw new Error('Expected approval fixture.');
  const args = { operation_id: 'op-10', expected_revision: 'rev-4', name: 'Reviewer', brief: 'Check the release.\nReport blockers.',
    workspace: { kind: 'template', workspace_id: 'workspace-2' }, incoming: ['member-b', 'member-c'], outgoing: ['member-d'],
    review: { fleet: 'Release team', creator_name: 'Lead', creator: { membership_id: 'member-a', session_id: 'session-a', conversation_id: 'conversation-a' },
      creator_mode: 'plan', target_mode: 'automatic', workspace_name: 'Staging', workspace_id: 'workspace-2',
      bidirectional_with: 'member-a', incoming: ['member-b', 'member-c'], outgoing: ['member-d'] } };
  const kind = { ...original.body.kind, tool_id: 'native.fleet_spawn', tool_name: 'fleet_spawn', arguments: args,
    invocation_id: { caller: 'programmatic' as const, attempt_id: 'attempt-7', parent: { assistant_message_id: 'message-3', block_index: 1 }, child_sequence: 4 } };
  current.snapshots.get('A')!.pending_interactions = [{ ...original, body: { ...original.body, kind } }];
  fleetNames(current, { 'member-a': 'Lead', 'member-b': 'Builder', 'member-c': 'Checker' });
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  const preview = screen.getByRole('group', { name: 'Fleet spawn' });
  await waitFor(() => expect(preview.textContent).toContain('Additional senders to the new member · Builder, Checker'));
  for (const line of ['Fleet · Release team', 'Creator (two-way messaging) · Lead', 'Creator mode · Plan', 'New member mode · Automatic',
    'Workspace · Independent copy of template · Staging', 'New member name · Reviewer', 'Initial brief · Check the release.\nReport blockers.',
    // member-d is not on the roster, so a short ID still tells it apart.
    'Additional recipients from the new member · Member member-d']) expect(preview.textContent).toContain(line);
  for (const id of ['member-a', 'member-b', 'member-c', 'workspace-2', 'rev-4', 'op-10']) expect(preview.textContent).not.toContain(id);
  const details = screen.getByRole('group', { name: 'Approval details' });
  expect(details.textContent).toContain('attempt-7 · message-3 · 1 · #4');
  expect(JSON.parse(details.querySelector('pre:last-of-type')!.textContent!)).toEqual(args);
  expect(current.replies).toHaveLength(0);
});

it('fleet management approval previews the exact action, caller, relations and connectivity before consent', async () => {
  const current = server = new Server(), original = interaction('approval');
  if (!original.body || original.body.kind.type !== 'approval') throw new Error('Expected approval fixture.');
  const args = { operation_id: 'op-7', expected_revision: 'rev-12',
    action: { kind: 'set_edge', source: 'member-a', target: 'member-b', enabled: false },
    review: { fleet_id: 'fleet-1', name: 'Release team', run_id: 'run-3', membership_id: 'member-c',
      affected_edges: [{ source: 'member-a', target: 'member-b' }], groups_before: 1, groups_after: 2 } };
  const kind = { ...original.body.kind, tool_id: 'native.fleet_manage', tool_name: 'fleet_manage', arguments: args,
    invocation_id: { caller: 'programmatic' as const, attempt_id: 'attempt-7', parent: { assistant_message_id: 'message-3', block_index: 1 }, child_sequence: 4 } };
  current.snapshots.get('A')!.pending_interactions = [{ ...original, body: { ...original.body, kind } }];
  fleetNames(current, { 'member-a': 'Planner', 'member-b': 'Builder', 'member-c': 'Lead' });
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  const preview = screen.getByRole('group', { name: 'Fleet change' });
  await waitFor(() => expect(preview.textContent).toContain('Sender · Planner'));
  for (const line of ['Action · Change connection', 'Receiver · Builder', 'Connection · Disconnect',
    'Requested by member · Lead', 'Fleet · Release team', 'Connected groups · 1 → 2']) expect(preview.textContent).toContain(line);
  for (const id of ['member-', 'fleet-1', 'run-3', 'rev-12', 'op-7']) expect(preview.textContent).not.toContain(id);
  expect(screen.getByRole('list', { name: 'Affected connections (sender → receiver)' }).textContent).toBe('Planner → Builder');
  expect(screen.getByRole('note').textContent).toContain('splits connected members');
  const details = screen.getByRole('group', { name: 'Approval details' });
  expect(details.textContent).toContain('attempt-7 · message-3 · 1 · #4');
  expect(JSON.parse(details.querySelector('pre:last-of-type')!.textContent!)).toEqual(args);
  expect(current.replies).toHaveLength(0);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Deny' })));
  const request = await current.waitForReply();
  expect('result' in request ? request.result : undefined).toMatchObject({ type: 'approval', decision: { type: 'deny' } });
});

it('fleet management approval without reviewed connectivity keeps only the complete input', async () => {
  const current = server = new Server(), original = interaction('approval');
  if (!original.body || original.body.kind.type !== 'approval') throw new Error('Expected approval fixture.');
  const args = { operation_id: 'op-8', expected_revision: 'rev-1', action: { kind: 'leave', membership_id: 'member-a' } };
  const kind = { ...original.body.kind, tool_id: 'native.fleet_manage', tool_name: 'fleet_manage', arguments: args };
  current.snapshots.get('A')!.pending_interactions = [{ ...original, body: { ...original.body, kind } }];
  fleetNames(current, {});
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  const details = screen.getByRole('group', { name: 'Approval details' });
  expect(screen.queryByRole('group', { name: 'Fleet change' })).toBeNull();
  expect(JSON.parse(details.querySelector('pre:last-of-type')!.textContent!)).toEqual(args);
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Allow once' })));
  const request = await current.waitForReply();
  expect('result' in request ? request.result : undefined).toMatchObject({ type: 'approval', decision: { type: 'allow' } });
});

it('fleet invitation approval names the invited session without a split warning', async () => {
  const current = server = new Server(), original = interaction('approval');
  if (!original.body || original.body.kind.type !== 'approval') throw new Error('Expected approval fixture.');
  const args = { operation_id: 'op-9', expected_revision: 'rev-2', action: { kind: 'invite', session_id: 'B', conversation_id: 'conversation-9' },
    review: { fleet_id: 'fleet-1', name: 'Release team', run_id: 'run-3', membership_id: 'member-c', affected_edges: [], groups_before: 1, groups_after: 2 } };
  const kind = { ...original.body.kind, tool_id: 'native.fleet_manage', tool_name: 'fleet_manage', arguments: args };
  current.snapshots.get('A')!.pending_interactions = [{ ...original, body: { ...original.body, kind } }];
  fleetNames(current, { 'member-c': 'Lead' });
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  const preview = screen.getByRole('group', { name: 'Fleet change' });
  await waitFor(() => expect(preview.textContent).toContain('Requested by member · Lead'));
  for (const line of ['Action · Invite session', `Session · ${current.summary('B').name}`, 'No connections change', 'Connected groups · 1 → 2'])
    expect(preview.textContent).toContain(line);
  for (const id of ['conversation-9', 'session-B', 'member-c', 'run-3', 'rev-2', 'op-9']) expect(preview.textContent).not.toContain(id);
  expect(screen.queryByRole('note')).toBeNull();
});

it('keeps a pending draft between the subscription receipt and the new callback', async () => {
  const current = server = new Server();
  const question = interaction('questionnaire');
  current.snapshots.set('A', { ...snapshot(), pending_interactions: [question] });
  await current.attached('A');
  const key = () => current.client.getSnapshot().views.A.questionnaireDraftKeys?.values().next().value;
  const saved = key();
  expect(saved).toBeDefined();
  await current.client.disconnect();
  current.requests.length = 0;
  current.held.add('session/subscribe');
  await current.connect();
  const opening = current.client.attach('A');
  const request = await current.waitFor('session/subscribe', 1);
  current.socket.deliver(current.commit(request));
  await opening;
  expect(key()).toBe(saved);
  expect(current.client.pendingInteractions('A')).toHaveLength(0);
  current.socket.deliver({
    jsonrpc: '2.0', id: 'new-callback', method: 'item/interaction/request',
    params: { threadId: question.interaction.conversation_id, interaction: structuredClone(question) },
  });
  expect(current.client.pendingInteractions('A')).toHaveLength(1);
  expect(key()).toBe(saved);
});
