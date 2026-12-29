import { useSyncExternalStore } from 'react';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import type { CheckpointReadCut, InteractionKind, Request, RoutedInteraction, RuntimeClientInteractionHeader } from '../../protocol/app-server/v108';
import { interactionBody } from '../../protocol/app-server/interaction';
import { Interactions } from '../src/app/agent/Interactions';
import { Server, checkpoint, interaction } from './fixture';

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

it.each(['reordered', 'revision', 'through', 'activation', 'domain', 'collection'] as const)(
  'interaction ranges compare exact cut fields independently of property order: %s', async change => {
    const current = server = new Server();
    current.snapshots.get('A')!.pending_interactions = [interaction('approval')];
    const reverse = (value: unknown): unknown => Array.isArray(value) ? value.map(reverse)
      : value !== null && typeof value === 'object' ? Object.fromEntries(Object.entries(value).reverse().map(([key, item]) => [key, reverse(item)])) : value;
    current.handlers.set('conversation/checkpointValueRead', request => {
      if (request.method !== 'conversation/checkpointValueRead') throw Error('Expected interaction range.');
      const cut = reverse(request.params.cut) as CheckpointReadCut;
      expect(JSON.stringify(cut)).not.toBe(JSON.stringify(request.params.cut));
      if (change === 'revision') cut.revision = '999';
      if (change === 'through') cut.through = '999';
      if (change === 'activation') cut.activation_id = 'foreign-activation';
      if (change === 'domain') cut.domain_revisions = { ...cut.domain_revisions, pending_interactions: '999' };
      if (change === 'collection') cut.collection_cuts = { ...cut.collection_cuts, pending_primary: { generation: '999', total: 1 } };
      return { type: 'checkpoint_value_chunk', chunk: { cut, domain: 'pending_interactions', item_offset: request.params.item_offset,
        path: request.params.path, offset: 0, readable_end: 2, bytes_base64: 'e30=', next_offset: null, representation: 'canonical_json_v1' } };
    });
    await current.attached('A');
    const reading = current.client.interactionValueChunk('A', 0, ['request', 'kind', 'arguments'], 0, () => true);
    if (change === 'reordered') {
      const chunk = await reading;
      expect([...chunk.bytes]).toEqual([123, 125]);
      expect(chunk.readableEnd).toBe(2);
      expect(chunk.next).toBeUndefined();
    } else await expect(reading).rejects.toThrow('Interaction range identity changed.');
    expect(current.replies).toHaveLength(0);
  },
);

it.each([false, true])('approval exposes Deny and Allow once without an extra cancellation action (bounded: %s)', async bounded => {
  const current = server = new Server(), original = interaction('approval');
  const header = bounded ? { ...original, body: null, body_complete: false, approval: { tool_id: 'tool-bash', tool_name: 'bash', reason: 'Developer approval required', mode: 'foreground' as const, approval_mode: 'plan' as const, deferred_fields: [['arguments']] } } : original;
  current.snapshots.get('A')!.pending_interactions = [header];
  if (bounded) current.held.add('conversation/checkpointValueRead');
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
  const bytes = new TextEncoder().encode(JSON.stringify(interactionBody({ ...original, body: { ...original.body, kind } })));
  const split = bytes.findIndex(byte => byte > 127) + 1;
  current.handlers.set('conversation/checkpointValueRead', request => {
    if (request.method !== 'conversation/checkpointValueRead') throw new Error('Expected arguments read.');
    expect(request.params.path).toEqual([]);
    const offset = request.params.offset, end = offset === 0 ? split : bytes.length;
    return { type: 'checkpoint_value_chunk', chunk: { cut: request.params.cut, domain: 'pending_interactions', item_offset: 0, path: request.params.path,
      offset, readable_end: bytes.length, bytes_base64: btoa(String.fromCharCode(...bytes.slice(offset, end))), next_offset: end < bytes.length ? end : null, representation: 'canonical_json_v1' } };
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
  if (bounded) expect(current.requests.filter(row => row.request.method === 'conversation/checkpointValueRead')).toHaveLength(2);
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
  const text = JSON.stringify(routed);
  current.handlers.set('conversation/checkpointValueRead', request => {
    if (request.method !== 'conversation/checkpointValueRead') throw new Error('Expected arguments read.');
    return { type: 'checkpoint_value_chunk', chunk: { cut: request.params.cut, domain: 'pending_interactions', item_offset: 0, path: request.params.path, offset: 0,
      readable_end: text.length, bytes_base64: btoa(text), next_offset: null, representation: 'canonical_json_v1' } };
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
  current.handlers.set('conversation/checkpointValueRead', request => {
    if (request.method !== 'conversation/checkpointValueRead') throw Error('Expected arguments read');
    const text = JSON.stringify(interactionBody(interaction('approval')));
    return { type: 'checkpoint_value_chunk', chunk: { cut: request.params.cut, domain: 'pending_interactions', item_offset: 0, path: request.params.path, offset: 0, readable_end: text.length, bytes_base64: btoa(text), next_offset: null, representation: 'canonical_json_v1' } };
  });
  await current.attached('A');
  function Pending() { const state = useSyncExternalStore(current.client.subscribe, current.client.getSnapshot); return <Interactions client={current.client} state={state} view={state.views.A}/>; }
  render(<Pending/>);
  const command = await screen.findByText('printf rustX');
  current.held.add('conversation/checkpointValueRead');
  const next = checkpoint(current.snapshots.get('A')!, '1'); next.read_cut.domain_revisions.pending_interactions = '2';
  await act(async () => current.socket.deliver({ jsonrpc: '2.0', method: 'session/event', params: { target: current.target('A'), cursor: '1', event: { type: 'checkpoint_advanced', transition: 'pending-refresh', checkpoint: next } } }));
  const request = await current.waitFor('conversation/checkpointValueRead', 2);
  expect(screen.getByText('printf rustX')).toBe(command);
  expect(screen.queryByText(/Loading/)).toBeNull();
  const allow = screen.getByRole('button', { name: 'Allow once' });
  expect(allow.hasAttribute('disabled')).toBe(true);
  await act(async () => current.reply(request));
  expect(screen.getByText('printf rustX')).toBe(command);
  expect(allow.hasAttribute('disabled')).toBe(false);
});

it('keeps Allow disabled if the routed approval has a different permission mode', async () => {
  const current = server = new Server(), original = interaction('approval');
  current.snapshots.get('A')!.pending_interactions = [{ ...original, body: null, body_complete: false,
    approval: { tool_id: 'tool-bash', tool_name: 'bash', reason: 'Developer approval required', mode: 'foreground', approval_mode: 'automatic', deferred_fields: [['arguments']] } }];
  const text = JSON.stringify(interactionBody(original));
  current.handlers.set('conversation/checkpointValueRead', request => {
    if (request.method !== 'conversation/checkpointValueRead') throw Error('Expected approval read');
    return { type: 'checkpoint_value_chunk', chunk: { cut: request.params.cut, domain: 'pending_interactions', item_offset: 0, path: request.params.path,
      offset: 0, readable_end: text.length, bytes_base64: btoa(text), next_offset: null, representation: 'canonical_json_v1' } };
  });
  await current.attached('A');
  const state = current.client.getSnapshot();
  render(<Interactions client={current.client} state={state} view={state.views.A}/>);
  expect((await screen.findByRole('alert')).textContent).toContain('Approval request changed');
  expect(screen.getByRole('button', { name: 'Allow once' }).hasAttribute('disabled')).toBe(true);
  expect(screen.getByRole('button', { name: 'Deny' }).hasAttribute('disabled')).toBe(false);
});

async function pendingFixture(){
  const current=server=new Server();
  let header:RuntimeClientInteractionHeader=interaction('questionnaire');
  let body:RoutedInteraction={interaction:header.interaction,source:header.source,request:header.body!};
  header={...header,body:null,body_complete:false};
  let revision='0',pendingRevision='1',generation='1';
  const cut=():CheckpointReadCut=>({...checkpoint(current.snapshots.get('A')!,revision).read_cut,
    domain_revisions:{pending_interactions:pendingRevision},collection_cuts:{pending_primary:{generation,total:1},pending_children:{generation:'0',total:0}}});
  current.snapshots.get('A')!.pending_interactions=[header];
  current.handlers.set('session/checkpoint',()=>({type:'checkpoint',checkpoint:{...checkpoint(current.snapshots.get('A')!,revision),read_cut:cut()}}));
  current.handlers.set('conversation/checkpointPage',request=>{
    if(request.method!=='conversation/checkpointPage')throw new Error('Expected pending Page.');
    expect(request.params.domain).toBe('pending_interactions');
    expect(request.params.offset).toBe(header.source_offset);
    return {type:'checkpoint_page',page:{cursor:request.params.cut.revision,read_cut:request.params.cut,domain:request.params.domain,total:'1',items:[{offset:String(header.source_offset),identity:header.request_id,value:header,content:[],deferred:false,body_complete:false}],next_offset:null}};
  });
  current.handlers.set('conversation/checkpointValueRead',request=>{
    if(request.method!=='conversation/checkpointValueRead')throw new Error('Expected pending ValueRead.');
    expect(request.params.domain).toBe('pending_interactions');
    expect(request.params.path).toEqual([]);
    const bytes=new TextEncoder().encode(JSON.stringify(body));
    return {type:'checkpoint_value_chunk',chunk:{cut:request.params.cut,domain:request.params.domain,item_offset:request.params.item_offset,path:request.params.path,offset:0,readable_end:bytes.length,bytes_base64:btoa(String.fromCharCode(...bytes)),next_offset:null,representation:'canonical_json_v1'}};
  });
  await current.attached('A');
  current.held.add('conversation/checkpointPage');current.held.add('conversation/checkpointValueRead');
  function Pending(){const state=useSyncExternalStore(current.client.subscribe,current.client.getSnapshot);return <Interactions client={current.client} state={state} view={state.views.A}/>;}
  render(<Pending/>);
  const publish=async(replace=false)=>{
    if(replace){
      const replacement=interaction('questionnaire','A','replacement-question');
      body={interaction:replacement.interaction,source:replacement.source,request:replacement.body!};
      if(body.request.kind.type==='questionnaire')body.request.kind.questionnaire.questions[0]!.question='Original replacement question';
      header={...replacement,body:null,body_complete:false};pendingRevision='2';generation='2';
    }
    revision=String(BigInt(revision)+1n);current.cursor=BigInt(revision);
    current.snapshots.get('A')!.pending_interactions=[header];
    await act(async()=>current.socket.deliver({jsonrpc:'2.0',method:'session/event',params:{target:current.target('A'),cursor:revision,event:{type:'checkpoint_advanced',transition:'pending-source-owner',checkpoint:{...checkpoint(current.snapshots.get('A')!,revision),read_cut:cut()}}}}));
    for(const header of current.snapshots.get('A')!.pending_interactions??[]) current.socket.deliver({jsonrpc:'2.0',id:`callback:${header.interaction.interaction_id}`,method:'item/interaction/request',params:{threadId:current.target('A').conversation_id,interaction:header}});
  };
  return {current,publish};
}

it('pending details have no generic cancel/kind controls and recover through a scoped read retry', async () => {
  const { current } = await pendingFixture();
  expect(screen.getByRole('status').textContent).toBe('Loading…');
  expect(screen.queryByRole('button', { name: 'Cancel interaction' })).toBeNull();
  const page = await current.waitFor('conversation/checkpointPage', 1);
  await act(async () => current.socket.deliver({ jsonrpc: '2.0', id: page.id, error: { code: -32000, message: 'Details temporarily unavailable' } }));
  expect(screen.getByRole('alert').textContent).toContain('Details temporarily unavailable');
  expect(screen.queryByRole('status')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Retry loading details' }));
  const retry = await current.waitFor('conversation/checkpointPage', 2);
  await act(async () => current.reply(retry));
  const value = await current.waitFor('conversation/checkpointValueRead', 1);
  await act(async () => current.reply(value));
  expect(await screen.findByRole('region', { name: 'Questionnaire' })).toBeTruthy();
  expect(current.replies.length > 0).toBe(false);
});

it('an unrelated checkpoint preserves the selected pending read and its original Page/Value cut',async()=>{
  const {current,publish}=await pendingFixture();
  const page=await current.waitFor('conversation/checkpointPage',1);
  if(page.method!=='conversation/checkpointPage')throw new Error('Expected Page.');
  const originalCut=structuredClone(page.params.cut);
  await publish();
  expect(current.client.getSnapshot().views.A.checkpoint!.read_cut.revision).toBe('1');
  await act(async()=>current.reply(page));
  const value=await current.waitFor('conversation/checkpointValueRead',1);
  if(value.method!=='conversation/checkpointValueRead')throw new Error('Expected ValueRead.');
  expect(value.params.cut).toEqual(originalCut);
  expect(value.params.cut.revision).toBe('0');
  await act(async()=>current.reply(value));
  await waitFor(()=>expect(screen.getByRole('region',{name:'Questionnaire'})).toBeTruthy());
  expect(screen.getByText('Which direction?')).toBeTruthy();
  expect(current.replies).toHaveLength(0);
});

it.each(['page','value'] as const)('a replaced pending owner resets loading while its held %s cannot apply late',async(held)=>{
  const {current,publish}=await pendingFixture();
  const page=await current.waitFor('conversation/checkpointPage',1);
  let retired:Request=page;
  if(held==='value'){
    await act(async()=>current.reply(page));
    retired=await current.waitFor('conversation/checkpointValueRead',1);
  }
  const late=current.commit(retired);
  await publish(true);
  await current.waitFor('conversation/checkpointPage',2);
  await act(async()=>current.socket.deliver(late));
  expect(screen.queryByText('Which direction?')).toBeNull();
  expect(screen.queryByRole('alert')).toBeNull();
  const replacement=await current.waitFor('conversation/checkpointPage',2);
  if(replacement.method!=='conversation/checkpointPage')throw new Error('Expected replacement Page.');
  expect(replacement.params.cut.domain_revisions.pending_interactions).toBe('2');
  await act(async()=>current.reply(replacement));
  const value=await current.waitFor('conversation/checkpointValueRead',held==='value'?2:1);
  await act(async()=>current.reply(value));
  await waitFor(()=>expect(screen.getByText('Original replacement question')).toBeTruthy());
  expect(screen.queryByText('Which direction?')).toBeNull();
  expect(current.replies).toHaveLength(0);
});

it('detach releases delivered interactions across more than 128 sequential subscriptions',async()=>{
 const current=server=new Server();await current.attached('A');
 for(let index=0;index<130;index++) {
   const header=interaction('approval');header.interaction={...header.interaction,interaction_id:`sequential-${index}`};
   current.update('A',{...current.snapshots.get('A')!,pending_interactions:[header]});
   expect(current.client.callbacks.canAnswer(header.interaction)).toBe(true);
   await current.client.release('A');
   expect(current.client.callbacks.canAnswer(header.interaction)).toBe(false);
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
