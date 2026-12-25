import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { AgentCard, Fleet, FleetTask, FleetTaskRequest } from '../../protocol/app-server/v104';
import { fleetWrite } from '../src/app/fleetWrite';
import { FleetPage } from '../src/app/FleetPage';
import { chooseCossOption } from './coss-select';
import { RequestAdmissionDeferred, RpcFailure } from '../src/client/errors';
import { Server } from './fixture';

let server: Server;
let fleet: Fleet;
let task: FleetTask;
const click = (name: string) => fireEvent.click(screen.getByRole('button', {name}));
const change = (element: HTMLElement, value: string) => fireEvent.change(element, {target:{value}});
function mount() {
  const open = vi.fn();
  render(<FleetPage client={server.client} sessions={['A','B'].map(id => server.summary(id))} openSession={open}/>);
  return open;
}
async function list() {
  mount();
  fireEvent.click(await screen.findByRole('tab', {name:'Tasks'}));
  await server.waitFor('fleet/task', 2);
  return screen.findByRole('button', {name:'Original'});
}
async function tasks() {
  fireEvent.click(await list());
  return within(await screen.findByRole('dialog'));
}
const snapshot = (row: ReturnType<typeof within>, title: string) => row.findByRole('heading', {level:4, name:title});
beforeEach(async () => {
  server = new Server();
  await server.connect();
  fleet = {fleet_id:'team', name:'Team', revision:'5', closing:false, run_id:null, max_active_members:2, edges:[],
    members:['A','B'].map(id => ({session_id:id, membership_id:`m-${id}`, conversation_id:server.summary(id).thread_id}))};
  task = {fleet_id:'team', task_id:'work', creator:'user', title:'Original', description:'Initial', status:'pending', revision:1, created_at:1, updated_at:1};
  server.handlers.set('fleet/list', () => ({type:'fleets', fleets:[fleet]}));
  server.handlers.set('fleet/card', () => ({type:'fleet_card', result:{peers:[]}}));
  server.handlers.set('fleet/board', () => ({type:'fleet_board', page:{posts:[]}}));
  server.handlers.set('fleet/task', () => ({type:'fleet_task', result:{kind:'list', tasks:[task]}}));
});
afterEach(() => {cleanup(); server.client.disconnect();});

it('keeps a stale edit beside the latest progress and requires explicit review and a new save', async () => {
  const writes: FleetTaskRequest[] = [];
  server.handlers.set('fleet/task', operation => {
    if (operation.method !== 'fleet/task') throw new Error(operation.method);
    const {request} = operation.params;
    if (request.kind === 'list') return {type:'fleet_task', result:{kind:'list', tasks:[task]}};
    if (request.kind !== 'edit') throw new Error(request.kind);
    writes.push(request);
    if (writes.length === 1) {
      task = {...task, title:'Concurrent title', revision:2, progress:'Reviewing input', assignee:'m-B', status:'in_progress'};
      return {type:'fleet_task', result:{kind:'conflict', task}};
    }
    task = {...task, title:request.title, revision:3};
    return {type:'fleet_task', result:{kind:'task', task}};
  });
  const row = await tasks();
  click('Edit task');
  change(row.getByLabelText('Task title'), 'My draft');
  server.held.add('fleet/task');
  click('Save changes');
  const request = await server.waitFor('fleet/task', 3);
  expect(row.getByRole('button', {name:'Save changes'})).toHaveProperty('disabled',true);
  server.held.delete('fleet/task');
  await act(async () => server.reply(request));
  expect(row.getByRole('alert').textContent).toContain('Save failed. Review the latest version.');
  expect(row.getByText('Concurrent title')).toBeTruthy();
  expect(row.getByText(/Reviewing input/)).toBeTruthy();
  expect(row.getByLabelText('Task title')).toHaveProperty('value','My draft');
  click('Keep draft for review');
  expect(writes).toHaveLength(1);
  click('Save changes');
  await snapshot(row, 'My draft');
  expect(writes).toMatchObject([{kind:'edit', task_id:'work', expected_revision:1}, {kind:'edit', task_id:'work', expected_revision:2, title:'My draft'}]);
  expect(new Set(writes.map(item => 'operation_id' in item && item.operation_id)).size).toBe(2);
});

it('reads every task page before the Tasks tab opens and filters the whole list client-side', async () => {
  const later = {...task, task_id:'later-page', title:'Later page', status:'completed' as const};
  server.handlers.set('fleet/task', operation => {
    if (operation.method !== 'fleet/task') throw new Error(operation.method);
    const {request} = operation.params;
    if (request.kind !== 'list') throw new Error(request.kind);
    return {type:'fleet_task', result:request.after === 'work' ? {kind:'list', tasks:[later]} : {kind:'list', tasks:[task], next_after:'work'}};
  });
  mount();
  await screen.findByRole('tab', {name:/^Tasks/});
  await vi.waitFor(() => expect(server.requests.filter(({request}) => request.method === 'fleet/task')).toHaveLength(2));
  expect(server.requests.filter(({request}) => request.method === 'fleet/task').map(({request}) => request.params))
    .toEqual([{fleet_id:'team', request:{kind:'list', after:null}}, {fleet_id:'team', request:{kind:'list', after:'work'}}]);
  fireEvent.click(screen.getByRole('tab', {name:/^Tasks/}));
  // Opening the tab reads the list again so other members' changes appear.
  await vi.waitFor(() => expect(server.requests.filter(({request}) => request.method === 'fleet/task')).toHaveLength(4));
  const filter = within(screen.getByRole('group', {name:'Task status'}));
  expect(filter.getAllByRole('button').map(button => [button.textContent, button.getAttribute('aria-pressed')]))
    .toEqual([['Open1','true'], ['Closed1','false'], ['All2','false']]);
  await screen.findByRole('button', {name:'Original'});
  expect(screen.queryByText('Later page')).toBeNull();
  fireEvent.click(filter.getByRole('button', {name:/^Closed/}));
  await screen.findByRole('button', {name:'Later page'});
  expect(screen.queryByRole('button', {name:'Original'})).toBeNull();
  fireEvent.click(filter.getByRole('button', {name:/^All/}));
  change(screen.getByRole('searchbox', {name:'Find by title or task ID'}), 'later-');
  await screen.findByRole('button', {name:'Later page'});
  expect(screen.queryByRole('button', {name:'Original'})).toBeNull();
  change(screen.getByRole('searchbox', {name:'Find by title or task ID'}), 'orig');
  await screen.findByRole('button', {name:'Original'});
  expect(screen.queryByRole('button', {name:'Later page'})).toBeNull();
  change(screen.getByRole('searchbox', {name:'Find by title or task ID'}), 'nothing');
  await screen.findByText('No tasks match');
  expect(screen.queryByLabelText('Task ID')).toBeNull();
  expect(server.requests.filter(({request}) => request.method === 'fleet/task')).toHaveLength(4);
});

it('keeps an Ask on Board draft in its own Fleet and clears it once posted', async () => {
  const [a, b] = fleet.members;
  fleet = {...fleet, run_id:'run-1', members:[a!]};
  task = {...task, status:'in_progress', assignee:'m-A'};
  const other: Fleet = {fleet_id:'other', name:'Other', revision:'2', closing:false, run_id:'run-2', max_active_members:2, edges:[], members:[b!]};
  server.handlers.set('fleet/list', () => ({type:'fleets', fleets:[fleet, other]}));
  server.handlers.set('fleet/command', () => ({type:'fleet_command', outcome:{fleet_id:'team', run_id:'run-1', message_id:'post-1', interruptions:[]}}));
  fireEvent.click(await list());
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', {name:'Ask on Board'}));
  const message = () => screen.getByRole('textbox', {name:'Board message'}) as HTMLTextAreaElement;
  await vi.waitFor(() => expect(message().value).toContain('Original'));
  fireEvent.click(screen.getByRole('button', {name:/^Other · /}));
  await vi.waitFor(() => expect(message().value).toBe(''));
  fireEvent.click(screen.getByRole('button', {name:/^Team · /}));
  await vi.waitFor(() => expect(message().value).toContain('Original'));
  click('Post as User');
  await vi.waitFor(() => expect(message().value).toBe(''));
  expect(server.requests.filter(({request}) => request.method === 'fleet/command')).toHaveLength(1);
});

it('keeps the next task draft when the previous creation finishes after dismissal', async () => {
  const rows = [task];
  server.handlers.set('fleet/task', operation => {
    if (operation.method !== 'fleet/task') throw new Error(operation.method);
    const {request} = operation.params;
    if (request.kind === 'list') return {type:'fleet_task', result:{kind:'list', tasks:[...rows]}};
    if (request.kind !== 'create') throw new Error(request.kind);
    const created = {...task, task_id:'second', title:request.title};
    rows.push(created);
    return {type:'fleet_task', result:{kind:'task', task:created}};
  });
  const original = await list();
  click('New task');
  change(await screen.findByLabelText('Task title'), 'Created in background');
  server.held.add('fleet/task');
  click('Create task');
  const pending = await server.waitFor('fleet/task', 3);
  server.held.delete('fleet/task');
  click('Close');
  fireEvent.click(original);
  fireEvent.click(await screen.findByRole('button', {name:'Edit task'}));
  change(screen.getByLabelText('Task title'), 'Keep my draft');
  await act(async () => server.reply(pending));
  await screen.findByRole('button', {name:'Created in background', hidden:true});
  expect(screen.getByLabelText('Task title')).toHaveProperty('value','Keep my draft');
});

it('shares the held creation result with a reopened drawer', async () => {
  const created: string[] = [];
  server.handlers.set('fleet/task', operation => {
    if (operation.method !== 'fleet/task') throw new Error(operation.method);
    const {request} = operation.params;
    if (request.kind === 'list') return {type:'fleet_task', result:{kind:'list', tasks:[task]}};
    if (request.kind !== 'create') throw new Error(request.kind);
    created.push(request.operation_id);
    return {type:'fleet_task', result:{kind:'task', task}};
  });
  await list();
  server.held.add('fleet/task');
  for (let attempt = 0; attempt < 2; attempt++) {
    click('New task');
    change(await screen.findByLabelText('Task title'), 'Same task');
    click('Create task');
    if (!attempt) click('Close');
  }
  const pending = await server.waitFor('fleet/task', 3);
  server.held.delete('fleet/task');
  await act(async () => server.reply(pending));
  await snapshot(within(screen.getByRole('dialog')), 'Original');
  expect(screen.queryByLabelText('Task title')).toBeNull();
  expect(created).toHaveLength(1);
});

it.each([
  ['success', undefined],
  ['stored rejection', new RpcFailure({code:-32000, message:'Rejected', data:{kind:'fleet_task_rejected'}})],
  ['pre-receipt failure', new RpcFailure({code:-32000, message:'Busy', data:{kind:'operation_failed'}})],
  ['capacity refusal', new RequestAdmissionDeferred(1)],
  ['unknown reply', new Error('Lost reply')],
] as const)('shares %s across callers and retires only settled identities', async (_, failure) => {
  const ids: string[] = [];
  const send = async (id: string) => {
    ids.push(id);
    if (ids.length === 1 && failure) throw failure;
    return id;
  };
  const create = () => fleetWrite(server.client, {title:'Shared'}, send);
  const [first, second] = await Promise.allSettled([create(), create()]);
  expect(first).toEqual(second);
  expect(first.status).toBe(failure ? 'rejected' : 'fulfilled');
  expect(ids).toHaveLength(1);
  const next = await create();
  if (failure?.message === 'Lost reply') expect(next).toBe(ids[0]);
  else expect(next).not.toBe(ids[0]);
  expect(await create()).not.toBe(next);
});

it('keeps the original create ID after a lost result and a capacity refusal', async () => {
  const committed = new Map<string, FleetTask>();
  server.handlers.set('fleet/task', operation => {
    if (operation.method !== 'fleet/task') throw new Error(operation.method);
    const {request} = operation.params;
    if (request.kind === 'list') return {type:'fleet_task', result:{kind:'list', tasks:[...committed.values()]}};
    if (request.kind !== 'create') throw new Error(request.kind);
    if (!committed.has(request.operation_id)) committed.set(request.operation_id, task);
    return {type:'fleet_task', result:{kind:'task', task}};
  });
  mount();
  fireEvent.click(await screen.findByRole('tab', {name:'Tasks'}));
  await screen.findByText('No tasks yet');
  click('New task');
  change(await screen.findByLabelText('Task title'), 'New work');
  const dispatch = server.client.request.bind(server.client);
  const requests = vi.spyOn(server.client,'request')
    .mockImplementationOnce(async (...args) => {
      await dispatch(...args);
      throw new RpcFailure({code:-32000, message:'Lost reply', data:{kind:'outcome_unknown'}});
    })
    .mockRejectedValueOnce(new RequestAdmissionDeferred(1))
    .mockRejectedValueOnce(new RpcFailure({code:-32000, message:'Database unavailable', data:{kind:'operation_failed'}}));
  click('Create task');
  await screen.findByText(/Lost reply/);
  expect(requests).toHaveBeenCalledTimes(1);
  expect(screen.getByLabelText('Task title')).toHaveProperty('value','New work');
  click('Retry same request');
  await screen.findByText(/Client request capacity reached/);
  click('Retry same request');
  await screen.findByText(/Database unavailable/);
  click('Retry same request');
  await snapshot(within(screen.getByRole('dialog')), 'Original');
  expect(screen.queryByLabelText('Task title')).toBeNull();
  expect(requests.mock.calls[0][0]).toMatchObject({method:'fleet/task',params:{fleet_id:'team',request:{kind:'create',operation_id:expect.any(String),title:'New work'}}});
  expect(requests.mock.calls[1][0]).toEqual(requests.mock.calls[0][0]);
  expect(requests.mock.calls[2][0]).toEqual(requests.mock.calls[0][0]);
  expect(requests.mock.calls[3][0]).toEqual(requests.mock.calls[0][0]);
  expect(committed.size).toBe(1);
});

it.each(['complete','cancel'])('assigns across disconnected members while stopped and preserves terminal progress on %s', async terminal => {
  const writes: FleetTaskRequest[] = [];
  server.handlers.set('fleet/task', operation => {
    if (operation.method !== 'fleet/task') throw new Error(operation.method);
    const {request} = operation.params;
    if (request.kind === 'list') return {type:'fleet_task', result:{kind:'list', tasks:[task]}};
    writes.push(request);
    task = {...task, revision:task.revision+1, progress:'Reviewed', assignee:request.kind === 'assign' ? request.membership_id : null,
      status:request.kind === 'assign' ? 'in_progress' : request.kind === 'release' ? 'pending' : request.kind === 'complete' ? 'completed' : 'cancelled'};
    return {type:'fleet_task', result:{kind:'task', task}};
  });
  const row = await tasks();
  const assignee = (value: string) => vi.waitFor(() => expect(row.getByText('Assignee', {selector:'dt'}).nextElementSibling?.textContent).toBe(value));
  for (const id of ['A','B']) {
    await chooseCossOption(row.getByRole('combobox',{name:'Assignee'}), `Session ${id}`);
    click(id === 'A' ? 'Assign' : 'Reassign');
    await assignee(`Session ${id}`);
  }
  click('Release');
  await assignee('Unassigned');
  click(terminal === 'complete' ? 'Complete task' : 'Cancel task');
  await row.findAllByText(terminal === 'complete' ? 'Completed' : 'Cancelled');
  expect(row.getAllByRole('button').map(button => button.getAttribute('aria-label') ?? button.textContent).sort()).toEqual(['Close', 'Copy task ID']);
  expect(row.queryByText('work')).toBeNull();
  expect(row.getByText(/Reviewed/)).toBeTruthy();
  expect(writes).toMatchObject([{kind:'assign',membership_id:'m-A',expected_revision:1},{kind:'assign',membership_id:'m-B',expected_revision:2},{kind:'release',expected_revision:3},{kind:terminal,expected_revision:4}]);
  expect(server.requests.some(({request}) => request.method === 'fleet/command')).toBe(false);
});

it('pages cards, separates unavailable capabilities from empty ones, patches claims and opens the exact session', async () => {
  let card: AgentCard = {...fleet.members[1], revision:2, role:'member', name:'Reviewer', status:'idle', claims:{duties:'Read reports'}, can_receive:false, can_send:false};
  const updates: unknown[] = [];
  server.handlers.set('fleet/card', operation => {
    if (operation.method !== 'fleet/card') throw new Error(operation.method);
    const {request} = operation.params;
    if (!('kind' in request)) throw new Error('Missing card request');
    if (request.kind === 'list' && !request.after) return {type:'fleet_card', result:{peers:[], next:'m-A'}};
    if (request.kind === 'update') {
      updates.push(request);
      card = {...card,claims:{...card.claims, duties:request.duties}, effective:{model:'Example', mode:'plan', skills:[], workflows:null}};
    }
    return {type:'fleet_card', result:{peers:[card]}};
  });
  const open = mount();
  fireEvent.click(await screen.findByRole('tab',{name:/^Members/}));
  const reviewer = (await screen.findAllByRole('button',{name:'Reviewer'})).map(button => button.closest<HTMLElement>('[data-member-session]')).find(Boolean)!;
  expect(reviewer.dataset.memberSession).toBe('B');
  fireEvent.click(within(reviewer).getByRole('button',{name:'AgentCard'}));
  const row = within(await screen.findByRole('dialog'));
  await row.findByText(/Unavailable until the Session loads/);
  change(row.getByLabelText('Duties'),'Review changes');
  click('Save AgentCard');
  const fact = (term: string) => row.getByText(term, {selector:'dt'}).nextElementSibling?.textContent;
  await row.findByText('Example');
  expect([fact('Model'), fact('Skills'), fact('Workflows')]).toEqual(['Example', 'None', 'Unavailable']);
  expect(updates).toEqual([{kind:'update',membership_id:'m-B',duties:'Review changes',expected_revision:2,operation_id:expect.any(String)}]);
  click('Open session');
  expect(open).toHaveBeenCalledWith('B',server.summary('B').thread_id);
});
