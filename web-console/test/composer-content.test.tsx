import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import type { CheckpointPage, RuntimeClientGoalSnapshot } from '../../protocol/app-server/v96';
import { useComposerContent } from '../src/app/agent/useComposerContent';
import { TodoDock } from '../src/app/composer/TodoDock';
import { GoalDock } from '../src/app/composer/GoalDock';
import { goalDock, todoDock } from '../src/bindings/composer-context';
import type { SessionView } from '../src/client/contracts';
import { Server, checkpoint, snapshot, traceRefreshed } from './fixture';
let server: Server;
afterEach(() => { cleanup(); server?.client.disconnect(); });
const tasks = [1, 2, 3].map(id => ({ content: `Original task ${id}`, status: 'pending' as const }));
function Dock({ view }: { view: SessionView }) {
 const content = useComposerContent(server.client, view);
 return <>{content.error && <p role="alert">{content.error}</p>}<TodoDock state={todoDock(content.snapshot, content.todoLoaded ? undefined : view.checkpoint?.collections.find(row => row.domain === 'todos.todos'))}/></>;
}
function Goal({ view }: { view: SessionView }) {
 const content = useComposerContent(server.client, view);
 return <GoalDock state={goalDock(content.snapshot)} observation={view.snapshot} disabled={false} mutate={async () => ({ status: 'obsolete' })}/>;
}
it('keeps a complete Goal and its matching CAS reference while a newer Goal revision hydrates', async () => {
 server = new Server();
 server.handlers.set('session/trace', request => ({ type: 'trace', refreshed: traceRefreshed(request), page: { read_cut: checkpoint(server.snapshots.get('A')!, String(server.cursor)).read_cut, records: [], next_cursor: null } }));
 const goal: RuntimeClientGoalSnapshot = { reference: { id: 'goal-1', revision: '3' }, objective: 'Complete Goal objective', objective_deferred: false, phase: 'active', activation: 'armed', blocked_reason_deferred: false, autonomous_round_budget: 4, autonomous_rounds_consumed: 1, origin: { kind: 'runtime_control' }, last_round_message_id_deferred: false, fields: [] };
 server.snapshots.set('A', { ...snapshot(), goal: { current: goal } }); await server.attached('A');
 const view = server.client.getSnapshot().views.A;
 const ui = renderHook(({ view }) => useComposerContent(server.client, view), { initialProps: { view } });
 server.held.add('conversation/checkpointValueRead');
 const nextGoal = { ...goal, reference: { ...goal.reference, revision: '4' }, objective: 'preview', objective_deferred: true };
 await act(async () => server.update('A', { ...view.snapshot!, goal: { current: nextGoal } }));
 const nextView = server.client.getSnapshot().views.A;
 ui.rerender({ view: nextView });
 const request = await server.waitFor('conversation/checkpointValueRead', 1);
 expect(ui.result.current.snapshot?.goal?.current).toEqual(goal);
 const objective = 'New authoritative Goal objective', cut = nextView.checkpoint!.read_cut;
 await act(async () => server.socket.success(request, { type: 'checkpoint_value_chunk', chunk: { cut, domain: 'goal', item_offset: 0, path: ['current', 'objective'], offset: 0, readable_end: objective.length, next_offset: null, representation: 'utf8_text', bytes_base64: btoa(objective) } }));
 expect(ui.result.current.snapshot?.goal?.current).toMatchObject({ reference: nextGoal.reference, objective, objective_deferred: false });
 const replaced = { ...nextGoal, reference: { id: 'another-goal', revision: '1' } };
 ui.rerender({ view: { ...nextView, snapshot: { ...nextView.snapshot!, goal: { current: replaced } } } });
 expect(ui.result.current.snapshot?.goal?.current).toEqual(replaced);
 const complete = { ...nextGoal, phase: 'complete' as const };
 ui.rerender({ view: { ...nextView, snapshot: { ...nextView.snapshot!, goal: { current: complete } } } });
 expect(ui.result.current.snapshot?.goal?.current?.phase).toBe('complete');
});
it('keeps an unsaved hydrated Goal objective draft while a Todo-only update waits for its own read', async () => {
 server = new Server();
 const goal: RuntimeClientGoalSnapshot = { reference: { id: 'goal-1', revision: '3' }, objective: 'preview', objective_deferred: true, phase: 'active', activation: 'armed', blocked_reason_deferred: false, autonomous_round_budget: 4, autonomous_rounds_consumed: 1, origin: { kind: 'runtime_control' }, last_round_message_id_deferred: false, fields: [] };
 server.snapshots.set('A', { ...snapshot(), todos: { todos: [], counts: { pending: 3, inProgress: 0, completed: 0 } }, goal: { current: goal } }); await server.attached('A');
 const view = server.client.getSnapshot().views.A, cut = view.checkpoint!.read_cut;
 const objective = 'Hydrated authoritative Goal objective';
 server.held.add('conversation/checkpointValueRead');
 const ui = render(<Goal view={view}/>);
 const hydration = await server.waitFor('conversation/checkpointValueRead', 1);
 // Complete the Goal hydration and its React effects before starting a draft;
 // the later Todo-only update is the independently controlled read under test.
 await act(async () => server.socket.success(hydration, { type: 'checkpoint_value_chunk', chunk: { cut, domain: 'goal', item_offset: 0, path: ['current', 'objective'], offset: 0, readable_end: objective.length, next_offset: null, representation: 'utf8_text', bytes_base64: btoa(objective) } }));
 await screen.findByText(objective);
 fireEvent.click(screen.getByRole('button', { name: 'Edit goal objective' }));
 const input = await screen.findByRole('textbox', { name: 'Goal objective' });
 fireEvent.change(input, { target: { value: 'My unsaved Goal objective' } });
 server.held.add('conversation/checkpointPage'); server.held.add('conversation/checkpointValueRead');
 const checkpoint = { ...view.checkpoint!, collections: [{ domain: 'todos.todos', total: '3', loaded: '0', revision: '2', next_offset: '0' }] };
 ui.rerender(<Goal view={{ ...view, checkpoint }}/>);
 await server.waitFor('conversation/checkpointPage', 1);
 expect(screen.getByRole('textbox', { name: 'Goal objective' })).toBe(input);
 expect((input as HTMLInputElement).value).toBe('My unsaved Goal objective');
 expect(server.requests.filter(row => row.request.method === 'conversation/checkpointValueRead')).toHaveLength(1);
});
async function hydratedDock(expanded = true) {
 server = new Server(); server.snapshots.set('A', { ...snapshot(), todos: { todos: [], counts: { pending: 3, inProgress: 0, completed: 0 } } }); await server.attached('A');
 const view = server.client.getSnapshot().views.A, cut = view.checkpoint!.read_cut;
 view.checkpoint!.collections.push({ domain: 'todos.todos', total: '3', loaded: '0', revision: '1', next_offset: '0' });
 server.handlers.set('conversation/checkpointPage', () => ({ type: 'checkpoint_page', page: { read_cut: cut, cursor: cut.revision, domain: 'todos.todos', total: '3', next_offset: null, collections: [], items: tasks.map((value, index) => ({ offset: String(index), identity: String(index), value, content: [], deferred: false })) } }));
 const ui = render(<Dock view={view}/>);
 await waitFor(() => expect(screen.getByRole('button', { name: /To-dos/ }).textContent).toBe('To-dos3 pending'));
 if (expanded) {
  fireEvent.click(screen.getByRole('button', { name: /To-dos/ }));
  await screen.findByText('Original task 3');
 }
 return { ui, view, rows: [...ui.container.querySelectorAll('[data-todo-state] li')] };
}
it('keeps expanded hydrated Todo rows intact while an independent Goal refresh waits for its content', async () => {
 const { ui, view, rows } = await hydratedDock();
 server.held.add('conversation/checkpointPage'); server.held.add('conversation/checkpointValueRead');
 const goal: RuntimeClientGoalSnapshot = { reference: { id: 'goal-1', revision: '4' }, objective: 'Goal changed independently', objective_deferred: false, phase: 'blocked', activation: 'disarmed', blocked_reason: 'preview', blocked_reason_deferred: true, autonomous_round_budget: 4, autonomous_rounds_consumed: 1, origin: { kind: 'runtime_control' }, last_round_message_id_deferred: false, fields: [] };
 ui.rerender(<Dock view={{ ...view, snapshot: { ...view.snapshot!, goal: { current: goal } } }}/>);
 expect([...ui.container.querySelectorAll('[data-todo-state] li')]).toEqual(rows);
 for (const row of rows) expect(row.isConnected).toBe(true);
 expect(screen.queryByRole('status')).toBeNull();
 await server.waitFor('conversation/checkpointValueRead', 1);
 expect(server.requests.filter(row => row.request.method === 'conversation/checkpointPage')).toHaveLength(1);
});
it.each([false, true])('refreshes hydrated Todos without a loading flash and replaces the list atomically (expanded: %s)', async expanded => {
 const { ui, view, rows } = await hydratedDock(expanded); server.held.add('conversation/checkpointPage');
 const header = screen.getByRole('button', { name: /To-dos/ }), label = header.textContent;
 const checkpoint = { ...view.checkpoint!, collections: [{ domain: 'todos.todos', total: '4', loaded: '0', revision: '2', next_offset: '0' }] };
 ui.rerender(<Dock view={{ ...view, checkpoint }}/>);
 const request = await server.waitFor('conversation/checkpointPage', 2);
 expect([...ui.container.querySelectorAll('[data-todo-state] li')]).toEqual(rows);
 expect(header.textContent).toBe(label);
 expect(ui.container.textContent).not.toContain('Loading');
 expect(screen.queryByRole('status')).toBeNull();
 const next = [{ ...tasks[0], status: 'completed' as const }, ...tasks.slice(1), { content: 'New task after refresh', status: 'pending' as const }];
 await act(async () => server.socket.success(request, { type: 'checkpoint_page', page: { read_cut: checkpoint.read_cut, cursor: checkpoint.read_cut.revision, domain: 'todos.todos', total: '4', next_offset: null, collections: [], items: next.map((value, index) => ({ offset: String(index), identity: String(index), value, content: [], deferred: false })) } }));
 expect(header).toBe(screen.getByRole('button', { name: /To-dos/ }));
 expect(header.getAttribute('aria-expanded')).toBe(String(expanded));
 expect(header.textContent).toContain('1 completed');
 expect(header.textContent).toContain('3 pending');
 if (expanded) {
  await screen.findByText('New task after refresh');
  expect([...ui.container.querySelectorAll('[data-todo-state] li')].slice(0, 3)).toEqual(rows);
 }
 expect(screen.queryByRole('status')).toBeNull();
});
it('shows initial loading instead of borrowing a complete Todo list from another conversation', async () => {
 const { ui } = await hydratedDock();
 server.snapshots.set('B', { ...snapshot('B'), todos: { todos: [], counts: { pending: 3, inProgress: 0, completed: 0 } } });
 await server.client.attach('B');
 const view = server.client.getSnapshot().views.B;
 const checkpoint = { ...view.checkpoint!, collections: [{ domain: 'todos.todos', total: '3', loaded: '0', revision: '1', next_offset: '0' }] };
 server.held.add('conversation/checkpointPage');
 ui.rerender(<Dock view={{ ...view, checkpoint }}/>);
 await server.waitFor('conversation/checkpointPage', 2);
 expect(screen.queryByText('Original task 1')).toBeNull();
 expect(screen.getByRole('button', { name: /To-dos/ }).textContent).toContain('Loading');
 expect(screen.getByRole('status').textContent).toContain('Loading');
});
it('reports a failed Todo refresh while keeping the complete list and summary in place', async () => {
 const { ui, view, rows } = await hydratedDock();
 const header = screen.getByRole('button', { name: /To-dos/ }), label = header.textContent;
 server.held.add('conversation/checkpointPage');
 const checkpoint = { ...view.checkpoint!, collections: [{ domain: 'todos.todos', total: '4', loaded: '0', revision: '2', next_offset: '0' }] };
 ui.rerender(<Dock view={{ ...view, checkpoint }}/>);
 const request = await server.waitFor('conversation/checkpointPage', 2);
 await act(async () => server.socket.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32000, message: 'Todo read unavailable' } }));
 expect(screen.getByRole('alert').textContent).toContain('Todo read unavailable');
 expect(header.textContent).toBe(label);
 expect([...ui.container.querySelectorAll('[data-todo-state] li')]).toEqual(rows);
 expect(screen.queryByRole('status')).toBeNull();
});
it('retains a complete inline Todo list when an unrelated capture budget defers the same Todo revision', async () => {
 server = new Server(); server.snapshots.set('A', { ...snapshot(), todos: { todos: tasks, counts: { pending: 3, inProgress: 0, completed: 0 } } }); await server.attached('A');
 const view = server.client.getSnapshot().views.A;
 view.checkpoint!.collections.push({ domain: 'todos.todos', total: '3', loaded: '3', revision: '1', next_offset: null });
 const ui = render(<Dock view={view}/>); fireEvent.click(screen.getByRole('button', { name: /To-dos/ }));
 const rows = [...ui.container.querySelectorAll('[data-todo-state] li')];
 const checkpoint = { ...view.checkpoint!, collections: [{ domain: 'todos.todos', total: '3', loaded: '0', revision: '1', next_offset: '0' }] };
 server.held.add('conversation/checkpointPage');
 ui.rerender(<Dock view={{ ...view, checkpoint, snapshot: { ...view.snapshot!, todos: { todos: [], counts: { pending: 3, inProgress: 0, completed: 0 } } } }}/>);
 expect([...ui.container.querySelectorAll('[data-todo-state] li')]).toEqual(rows);
 expect(screen.queryByRole('status')).toBeNull();
 expect(server.requests.filter(row => row.request.method === 'conversation/checkpointPage')).toHaveLength(0);
});
it('fills bounded Todo and Goal headers in the existing docks without changing native state', async () => {
 server = new Server();
 const goal: RuntimeClientGoalSnapshot = { reference: { id: 'goal-1', revision: '3' }, objective: 'preview', objective_deferred: true, phase: 'blocked', activation: 'disarmed', blocked_reason: 'preview', blocked_reason_deferred: true, autonomous_round_budget: 4, autonomous_rounds_consumed: 1, origin: { kind: 'runtime_control' }, last_round_message_id_deferred: false, fields: [] };
 server.snapshots.set('A', { ...snapshot(), todos: { todos: tasks.slice(0, 1), counts: { pending: 3, inProgress: 0, completed: 0 } }, goal: { current: goal } });
 await server.attached('A'); const view = server.client.getSnapshot().views.A, cut = view.checkpoint!.read_cut;
 view.checkpoint!.collections.push({ domain: 'todos.todos', total: '3', loaded: '1', revision: '1', next_offset: '1' });
 server.handlers.set('conversation/checkpointPage', request => {
  if (request.method !== 'conversation/checkpointPage') throw Error('page');
  expect(request.params.cut).toEqual(cut); expect(request.params.domain).toBe('todos.todos');
  return { type: 'checkpoint_page', page: { read_cut: cut, cursor: cut.revision, domain: 'todos.todos', total: '3', next_offset: null, collections: [], items: tasks.map((value, index) => ({ offset: String(index), identity: String(index), value, content: [], deferred: false })) } };
 });
 const objective = 'Original goal objective. '.repeat(80).trim(), reason = 'Original blocking reason.';
 server.handlers.set('conversation/checkpointValueRead', request => {
  if (request.method !== 'conversation/checkpointValueRead') throw Error('field'); const params = request.params;
  expect(params.cut).toEqual(cut); const text = params.path[1] === 'objective' ? objective : reason, bytes = new TextEncoder().encode(text);
  return { type: 'checkpoint_value_chunk', chunk: { cut, domain: params.domain, item_offset: 0, path: params.path, offset: 0, readable_end: bytes.length, next_offset: null, representation: 'utf8_text', bytes_base64: btoa(String.fromCharCode(...bytes)) } };
 });
 const ui = renderHook(() => useComposerContent(server.client, view));
 await waitFor(() => expect(ui.result.current.snapshot?.goal?.current?.objective).toBe(objective));
 expect(ui.result.current.snapshot?.goal?.current?.blocked_reason).toBe(reason); expect(ui.result.current.snapshot?.todos).toEqual({ todos: tasks, counts: { pending: 3, inProgress: 0, completed: 0 } });
 expect(ui.result.current.todoLoaded).toBe(true); expect(server.client.getSnapshot().views.A.snapshot?.goal?.current?.objective).toBe('preview');
 expect(server.requests.some(row => row.request.method === 'goal/control' || row.request.method === 'session/setModel')).toBe(false);
});
it('a late Todo continuation cannot repaint another selected conversation', async () => {
 server = new Server(); server.snapshots.set('A', { ...snapshot(), todos: { todos: [], counts: { pending: 3, inProgress: 0, completed: 0 } } }); await server.attached('A', 'B');
 const first = server.client.getSnapshot().views.A, replacement = server.client.getSnapshot().views.B, cut = first.checkpoint!.read_cut;
 first.checkpoint!.collections.push({ domain: 'todos.todos', total: '3', loaded: '0', revision: '1', next_offset: '0' }); server.held.add('conversation/checkpointPage');
 const ui = renderHook(({ view }) => useComposerContent(server.client, view), { initialProps: { view: first } }); const request = await server.waitFor('conversation/checkpointPage', 1);
 ui.rerender({ view: replacement });
 const page: CheckpointPage = { read_cut: cut, cursor: cut.revision, domain: 'todos.todos', total: '3', next_offset: null, collections: [], items: tasks.map((value, index) => ({ offset: String(index), identity: String(index), value, content: [], deferred: false })) };
 await act(async () => server.socket.success(request, { type: 'checkpoint_page', page }));
 expect(ui.result.current.snapshot).toBe(replacement.snapshot); expect(ui.result.current.todoLoaded).toBe(false);
});
