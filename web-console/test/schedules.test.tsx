import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { blake3 } from '@noble/hashes/blake3.js';
import { bytesToHex } from '@noble/hashes/utils.js';
import { TaskManagerPage } from '../src/app/scheduler/TaskManagerPage';
import { TaskDetail, TaskDeleteDialog } from '../src/app/scheduler/TaskDetail';
import { App } from '../src/app/App';
import { SessionTasks, TaskNavigationProvider } from '../src/app/scheduler/SessionTasks';
import { schedulerModel, taskRef } from '../src/app/scheduler/model';
import { CreatedScriptTasks, CreatedTasks, createdReceipt } from '../src/app/scheduler/CreatedTasks';
import { CodeModeTool } from '../src/app/agent/CodeModeTool';
import { JournalSourceProvider } from '../src/app/agent/ObservationSource';
import { checkpoint, readCut, snapshot } from './fixture';
import type { ForegroundToolExecution } from '../../protocol/app-server/v106';
import { localeController } from '../src/locale/controller';
import { schedulerFixture, task, nodeA, nodeB, workflowFixture } from './scheduler-fixture';
import type { Server } from './fixture';
const servers: Server[] = [];
afterEach(() => { cleanup(); for (const server of servers.splice(0)) server.client.dispose(); localStorage.clear(); localeController.setLocale('en'); vi.restoreAllMocks(); });
async function fixture(values = [task()]) { const f = schedulerFixture(values); servers.push(f.server); await f.server.connect(); return f; }
function detail(server: Server, value = task()) { return render(<TaskDetail client={server.client} task={taskRef(value)}/>); }
function frozen(text: string) {
  const bytes = new TextEncoder().encode(text), value = task();
  delete value.prompt;
  value.prompt_ref = { bytes: String(bytes.length), blake3: bytesToHex(blake3(bytes)) };
  return value;
}
function promptPages(server: Server, text: string) {
  const bytes = new TextEncoder().encode(text);
  server.handlers.set('schedule/promptPage', request => {
    if (request.method !== 'schedule/promptPage') throw Error('prompt');
    const offset = request.params.ordinal * 65536;
    return { type: 'schedule_prompt_page', data_base64: btoa(String.fromCharCode(...bytes.slice(offset, offset + 65536))) };
  });
}
it('loads the exact frozen instruction before allowing edits', async () => {
  const text = 'a'.repeat(16385), value = frozen(text);
  const f = await fixture([value]); promptPages(f.server, text); detail(f.server, value);
  const field = await screen.findByLabelText('Task instruction') as HTMLTextAreaElement;
  expect(field.value.length).toBe(text.length);
  expect(field.value).toBe(text);
  expect((await f.server.waitFor('schedule/promptPage', 1)).params).toEqual({ id: value.id, revision: value.revision, ordinal: 0 });
  fireEvent.change(screen.getByLabelText('Automation task name'), { target: { value: 'New title' } });
  fireEvent.click(await screen.findByRole('button', { name: 'Save changes' }));
  const request = await f.server.waitFor('schedule/command', 1);
  if (request.method !== 'schedule/command') throw Error('command');
  expect(request.params.command.mutation).not.toHaveProperty('prompt');
  await waitFor(() => expect((screen.getByLabelText('Task instruction') as HTMLTextAreaElement).value.length).toBe(text.length));
  expect(schedulerModel(f.server.client).getSnapshot().records[0].prompt).toBeUndefined();
});
it('decodes split UTF-8 and requires review before rebasing a dirty prompt', async () => {
  const text = 'a'.repeat(65535) + '😃', value = frozen(text);
  const f = await fixture([value]); promptPages(f.server, text); detail(f.server, value);
  const field = await screen.findByLabelText('Task instruction') as HTMLTextAreaElement;
  expect(field.value.endsWith('😃')).toBe(true);
  fireEvent.change(field, { target: { value: 'Pending' } });
  const next = text + 'new';
  f.rows.set(value.id, { ...frozen(next), revision: '9007199254740994' }); promptPages(f.server, next);
  await act(async () => f.notify());
  await screen.findByRole('button', { name: 'Keep my edits' });
  expect((screen.getByLabelText('Task instruction') as HTMLTextAreaElement).value).toBe('Pending');
  expect((screen.getByRole('button', { name: 'Save changes' }) as HTMLButtonElement).disabled).toBe(true);
});
it('ignores a delayed prompt page after a newer revision becomes editable', async () => {
  const text = 'x'.repeat(17000), value = frozen(text), f = await fixture([value]);
  promptPages(f.server, text); f.server.held.add('schedule/promptPage'); detail(f.server, value);
  const pending = await f.server.waitFor('schedule/promptPage', 1);
  expect(screen.queryByLabelText('Task instruction')).toBeNull();
  const newer = { ...task(), revision: '9007199254740994', prompt: 'Latest' };
  f.rows.set(value.id, newer); await act(async () => f.notify());
  const field = await screen.findByLabelText('Task instruction');
  fireEvent.change(field, { target: { value: 'My change' } });
  await act(async () => f.server.reply(pending));
  expect((screen.getByLabelText('Task instruction') as HTMLTextAreaElement).value).toBe('My change');
  fireEvent.click(await screen.findByRole('button', { name: 'Save changes' }));
  expect((await f.server.waitFor('schedule/command', 1)).params).toMatchObject({ command: { mutation: { revision: newer.revision, prompt: 'My change' } } });
});
it.each([null, 'corrupt'])('blocks edits when a prompt page is unavailable or damaged (%s)', async mode => {
  const value = frozen('x'.repeat(17000)), f = await fixture([value]);
  f.server.handlers.set('schedule/promptPage', () => ({ type: 'schedule_prompt_page', data_base64: mode && btoa('y'.repeat(17000)) }));
  detail(f.server, value); await screen.findByRole('alert');
  expect(screen.queryByLabelText('Task instruction')).toBeNull();
  expect(screen.queryByLabelText('Automation task name')).toBeNull();
});
it('searches frozen instructions through the catalog without fetching prompt pages', async () => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(500);
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(700);
  const lower = String.prototype.toLocaleLowerCase;
  vi.spyOn(String.prototype, 'toLocaleLowerCase').mockImplementation(function (this: string) { return lower.call(this, 'tr'); });
  const value = frozen('x'.repeat(17000) + 'INDEX'), f = await fixture([value]);
  render(<TaskManagerPage client={f.server.client} openSession={() => {}}/>);
  await screen.findByText(value.title);
  fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'INDEX' } });
  expect((await f.server.waitFor('schedule/catalog', 2)).params).toMatchObject({ query: 'index' });
  await screen.findByText(value.title);
  expect(f.server.requests.some(row => row.request.method === 'schedule/promptPage')).toBe(false);
});
const scope = { session_id: 'A', node_id: nodeA };
const rule = 'DTSTART:20280102T090000Z\nRRULE:FREQ=HOURLY;INTERVAL=2';
it('follows native catalog cursors across conversations without attaching or opening a tree', async () => {
  const f = await fixture(), model = schedulerModel(f.server.client);
  const next = { offset: '9007199254740993' };
  f.server.handlers.set('schedule/catalog', request => {
    if (request.method !== 'schedule/catalog') throw Error('catalog');
    return { type: 'schedule_catalog', page: request.params.after
      ? { entries: [{ ...task('Another task', 'B', 'second'), target: { kind: 'new' } }], next: null }
      : { entries: [task()], next } };
  });
  const stop = model.watchAll();
  await waitFor(() => expect(model.getSnapshot().records.map(row => row.id)).toEqual([task().id, 'second']));
  expect((await f.server.waitFor('schedule/catalog', 2)).params).toEqual({ after: next, limit: 100 });
  expect(f.server.claims()).toEqual([]); expect(f.server.coldLoads.size).toBe(0); stop();
});
it('retains the catalog after a bad page and converges on the next native change', async () => {
  const f = await fixture(), model = schedulerModel(f.server.client), stop = model.watchAll();
  await waitFor(() => expect(model.getSnapshot().records).toHaveLength(1));
  f.server.handlers.set('schedule/catalog', () => ({ type: 'schedule_catalog', page: { entries: [], next: { offset: '0' } } }));
  await model.refresh(); expect(model.getSnapshot().records).toHaveLength(1); expect(model.getSnapshot().issue).toBe(true);
  f.server.handlers.set('schedule/catalog', () => ({ type: 'schedule_catalog', page: { entries: [], next: null } }));
  f.notify(); await waitFor(() => expect(model.getSnapshot().records).toHaveLength(0)); expect(model.getSnapshot().issue).toBe(false); stop();
});
it('hides an empty header clock and opens a single enabled task in its destination conversation', async () => {
  const f = await fixture([]), openTask = vi.fn();
  render(<TaskNavigationProvider value={{ openTask, openTasks: vi.fn() }}><SessionTasks client={f.server.client} sessionId="A" nodeId={nodeA}/></TaskNavigationProvider>);
  await waitFor(() => expect(f.server.requests.some(row => row.request.method === 'schedule/catalog')).toBe(true));
  expect(screen.queryByRole('button', { name: /automation task/i })).toBeNull();
  f.rows.set(task().id, task()); await act(async () => f.notify());
  fireEvent.click(await screen.findByRole('button', { name: '1 automation task' }));
  expect(openTask).toHaveBeenCalledWith(taskRef(task()), task().title); expect(f.server.claims()).toEqual([]);
});
it('edits with exact decimal CAS without resetting the RRULE on a title-only change', async () => {
  const value = task();
  const f = await fixture([value]); detail(f.server, value);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Readable task title' } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const request = await f.server.waitFor('schedule/command', 1);
  if (request.method !== 'schedule/command') throw Error('command');
  expect(request.params).toMatchObject({ session_id: 'A', node_id: nodeA, command: { mutation: { type: 'edit', action: 'update', revision: '9007199254740993', id: value.id, title: 'Readable task title' } } });
  expect(request.params.command.mutation).not.toHaveProperty('rrule');
  await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull()); expect(f.server.claims()).toEqual([]);
});
it('preserves dirty text on refresh and requires an explicit choice before rebasing', async () => {
  const f = await fixture(); detail(f.server);
  const input = await screen.findByRole('textbox', { name: 'Automation task name' }); fireEvent.change(input, { target: { value: 'My pending edit' } });
  const newer = { ...task(), revision: '9007199254740994', title: 'Changed elsewhere' }; f.rows.set(newer.id, newer);
  await act(async () => f.notify()); await screen.findByText('Changed elsewhere');
  expect((input as HTMLInputElement).value).toBe('My pending edit');
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'Keep my edits' })); fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const request = await f.server.waitFor('schedule/command', 1);
  if (request.method !== 'schedule/command' || !('revision' in request.params.command.mutation)) throw Error('CAS');
  expect(request.params.command.mutation.revision).toBe(newer.revision);
});
it('converges on an authoritative version identical to the draft before accepting a different edit', async () => {
  const f = await fixture(); detail(f.server);
  const input = await screen.findByRole('textbox', { name: 'Automation task name' });
  fireEvent.change(input, { target: { value: 'Confirmed intent' } });
  const newer = { ...task(), title: 'Confirmed intent', revision: String(BigInt(task().revision) + 1n) }; f.rows.set(newer.id, newer);
  await act(async () => f.notify()); await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull());
  fireEvent.change(input, { target: { value: 'Next intentional edit' } }); fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1);
  expect(command.params).toMatchObject({ command: { mutation: { revision: newer.revision, title: 'Next intentional edit' } } });
});
it('validates and saves Workflow inputs after the same open task changes from Message to Workflow', async () => {
  const value = task(), f = await fixture([value]); detail(f.server, value);
  await screen.findByLabelText('Task instruction');
  const model = schedulerModel(f.server.client), editor = model.editor(value);
  await act(async () => {
    await model.change(scope, { type: 'edit', action: 'update', id: value.id, revision: value.revision, title: value.title, workflow_id: 'review', workflow_arguments: { n: 1 } });
  });
  const input = await screen.findByLabelText('Workflow inputs') as HTMLTextAreaElement;
  await waitFor(() => expect(input.disabled).toBe(false));
  const converted = f.rows.get(value.id)!;
  expect(converted.workflow_arguments).toEqual({ n: 1 });
  expect(model.editor(converted)).toBe(editor);
  expect(JSON.parse(input.value)).toEqual({ n: 1 });
  fireEvent.change(input, { target: { value: '{ invalid' } });
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
  expect(screen.getByText('Enter valid JSON for the workflow inputs.')).toBeTruthy();
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(1);
  fireEvent.change(input, { target: { value: '{"n":42}' } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 2);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', revision: converted.revision, workflow_arguments: { n: 42 } });
  await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull());
  expect(f.rows.get(value.id)?.workflow_arguments).toEqual({ n: 42 });
  expect(JSON.parse((screen.getByLabelText('Workflow inputs') as HTMLTextAreaElement).value)).toEqual({ n: 42 });
});
it('keeps a dirty draft disabled during disconnect and verifies it after reconnect', async () => {
  const f = await fixture(); detail(f.server);
  const input = await screen.findByRole('textbox', { name: 'Automation task name' }); fireEvent.change(input, { target: { value: 'Draft survives reconnect' } });
  await act(async () => f.server.socket.close()); expect((input as HTMLInputElement).value).toBe('Draft survives reconnect');
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
  await act(async () => f.server.connect());
  await waitFor(() => expect((screen.getByRole('button', { name: 'Save changes' }) as HTMLButtonElement).disabled).toBe(false));
  expect((screen.getByRole('textbox', { name: 'Automation task name' }) as HTMLInputElement).value).toBe('Draft survives reconnect');
  expect(f.server.requests.some(row => row.request.method === 'schedule/command')).toBe(false);
});
it.each([false, true])('preserves unsaved fields through App Workbench reconnect (changed elsewhere: %s)', async changedElsewhere => {
  const value = task();
  const f = await fixture([value]), server = f.server;
  server.summaries.set('A', { active_node: nodeA }); server.nodeSnapshots.set(nodeA, server.snapshots.get('A')!);
  server.handlers.set('workflow/list', request => {
    if (request.method !== 'workflow/list') throw Error('Workflow library');
    return { type: 'workflow_library', library: { target: request.params.target, directory: '/workflows', absent_revision: 'empty', files: [], diagnostic: null } };
  });
  await server.client.attach('A');
  localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint: server.client.getSnapshot().endpoint, openViews: ['A'], route: { kind: 'session', sessionId: 'A' } }));
  render(<App client={server.client} workspaceHost={server.workspaceHost}/>);
  fireEvent.click(await screen.findByRole('button', { name: '1 automation task' }));
  const original = await screen.findByRole('textbox', { name: 'Automation task name' });
  expect(original.closest('[data-workbench]')).not.toBeNull();
  fireEvent.change(original, { target: { value: 'Keep my Workbench draft' } });
  fireEvent.change(screen.getByLabelText('Task instruction'), { target: { value: 'Unsaved instruction' } });
  fireEvent.change(screen.getByLabelText('Recurrence rule (RRULE)'), { target: { value: rule } });
  const generation = server.client.getSnapshot().generation;
  await act(async () => server.socket.close());
  const revision = changedElsewhere ? String(BigInt(value.revision) + 1n) : value.revision;
  if (changedElsewhere) f.rows.set(value.id, { ...value, revision, title: 'Changed while offline' });
  await act(async () => server.connect());
  expect(server.client.getSnapshot().generation).toBeGreaterThan(generation);
  expect(original.isConnected).toBe(false);
  const restored = await screen.findByRole('textbox', { name: 'Automation task name' });
  await waitFor(() => expect((restored as HTMLInputElement).disabled).toBe(false));
  expect((restored as HTMLInputElement).value).toBe('Keep my Workbench draft');
  expect((screen.getByLabelText('Task instruction') as HTMLTextAreaElement).value).toBe('Unsaved instruction');
  expect((screen.getByLabelText('Recurrence rule (RRULE)') as HTMLTextAreaElement).value).toBe(rule);
  expect(server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(0);
  if (changedElsewhere) {
    await screen.findByText('Changed while offline', { selector: 'p' });
    expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Keep my edits' }));
  }
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await server.waitFor('schedule/command', 1);
  expect(command.params).toMatchObject({ command: { mutation: { revision: revision, title: 'Keep my Workbench draft', prompt: 'Unsaved instruction', rrule: rule } } });
  await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull());
});
it.each(['a'.repeat(16376), 'é'.repeat(8188)])('allows a name-only Workflow edit at the 16 KiB UTF-8 boundary (%#)', async argument => {
  const value = workflowFixture().task, args = { x: argument };
  value.workflow_arguments = args;
  expect(new TextEncoder().encode(JSON.stringify(args)).byteLength).toBe(16384);
  expect(new TextEncoder().encode(JSON.stringify(args, null, 2)).byteLength).toBe(16389);
  const f = await fixture([value]); detail(f.server, value);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Boundary-sized Workflow' } });
  const save = (await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement;
  expect(save.disabled).toBe(false); fireEvent.click(save);
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', title: 'Boundary-sized Workflow' });
  expect(f.rows.get(value.id)?.target).toEqual(value.target);
  expect(command.params.command.mutation).not.toHaveProperty('rrule');
  await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull());
});
it.each(['9007199254740992', '-9007199254740993', '{"nested":[1,9007199254740993]}', '{"number":1.0}'])('refuses lossy authored Workflow arguments before dispatch: %s', async text => {
  const value = workflowFixture().task, f = await fixture([value]); detail(f.server, value);
  fireEvent.change(await screen.findByLabelText('Workflow inputs'), { target: { value: text } });
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(0);
  fireEvent.change(screen.getByLabelText('Workflow inputs'), { target: { value: '{"n":9007199254740991}' } });
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(false);
});
it('keeps native Workflow arguments with unrepresentable numbers read-only while allowing metadata edits', async () => {
  const value = workflowFixture().task;
  value.workflow_arguments = { nested: [9007199254740991], enabled: true };
  const f = await fixture([value]); f.server.held.add('schedule/catalog'); detail(f.server, value);
  const request = await f.server.waitFor('schedule/catalog', 1);
  const raw = JSON.stringify(f.server.commit(request)).replace('9007199254740991', '9007199254740993');
  await act(async () => f.server.socket.onmessage?.(new MessageEvent('message', { data: raw })));
  const input = await screen.findByLabelText('Workflow inputs') as HTMLTextAreaElement;
  expect(input.disabled).toBe(true);
  expect(input.value).not.toContain('9007199254740992');
  fireEvent.change(input, { target: { value: '{"nested":[9007199254740992],"enabled":false}' } });
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(0);
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  fireEvent.change(screen.getByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Metadata only' } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', title: 'Metadata only' });
  expect(command.params.command.mutation).not.toHaveProperty('workflow_arguments');
});
it.each([
  { initial: '1.0', incoming: '2' }, { initial: '-0.0', incoming: '2' },
  { initial: '1.0', incoming: '-0.0' }, { initial: '2', incoming: '1.0' },
  { initial: '9007199254740993', incoming: '2' },
])('rebases untouched Workflow inputs onto the new native revision ($initial → $incoming)', async ({ initial, incoming }) => {
  const value = workflowFixture().task;
  value.workflow_arguments = { n: 912345, enabled: true };

  const f = await fixture([value]); f.server.held.add('schedule/catalog'); detail(f.server, value);
  const first = await f.server.waitFor('schedule/catalog', 1);
  await act(async () => f.server.socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify(f.server.commit(first)).replace('"n":912345', '"n":' + initial) })));
  f.server.held.delete('schedule/catalog');
  const name = await screen.findByRole('textbox', { name: 'Automation task name' });
  fireEvent.change(name, { target: { value: 'My metadata edit' } });
  if (initial === '1.0' && incoming === '2') fireEvent.change(screen.getByLabelText('Recurrence rule (RRULE)'), { target: { value: rule } });
  const newer = { ...value, revision: String(BigInt(value.revision) + 1n), title: 'Changed elsewhere', workflow_arguments: { n: incoming === '2' ? 2 : 912346, enabled: true } };
  f.rows.set(value.id, newer); f.server.held.add('schedule/catalog');
  await act(async () => f.notify());
  const second = await f.server.waitFor('schedule/catalog', 2);
  await act(async () => f.server.socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify(f.server.commit(second)).replace('"n":912346', '"n":' + incoming) })));
  f.server.held.delete('schedule/catalog');
  await screen.findByText('Changed elsewhere', { selector: 'p' });
  fireEvent.click(screen.getByRole('button', { name: 'Keep my edits' }));
  expect((name as HTMLInputElement).value).toBe('My metadata edit');
  const input = screen.getByLabelText('Workflow inputs') as HTMLTextAreaElement;
  expect(input.disabled).toBe(incoming !== '2');
  if (incoming === '2') expect(JSON.parse(input.value)).toEqual({ n: 2, enabled: true });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', revision: newer.revision, title: 'My metadata edit' });
  expect(command.params.command.mutation).not.toHaveProperty('workflow_arguments');
  if (initial === '1.0' && incoming === '2') expect(command.params.command.mutation).toMatchObject({ rrule: rule });
  expect(f.rows.get(value.id)?.target).toEqual(newer.target);
});
it.each(['Use saved task', 'Cancel'] as const)('%s discards a metadata draft and adopts the latest Workflow inputs', async choice => {
  const value = workflowFixture().task;
  value.workflow_arguments = { n: 912345 };
  const f = await fixture([value]); f.server.held.add('schedule/catalog'); detail(f.server, value);
  const first = await f.server.waitFor('schedule/catalog', 1);
  await act(async () => f.server.socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify(f.server.commit(first)).replace('"n":912345', '"n":1.0') })));
  f.server.held.delete('schedule/catalog');
  const name = await screen.findByRole('textbox', { name: 'Automation task name' });
  fireEvent.change(name, { target: { value: 'Discard this title' } });
  const newer = { ...value, revision: String(BigInt(value.revision) + 1n), title: 'Latest native title', workflow_arguments: { n: 2 } };
  f.rows.set(value.id, newer); await act(async () => f.notify());
  await screen.findByText('Latest native title', { selector: 'p' });
  fireEvent.click(screen.getByRole('button', { name: choice }));
  expect((name as HTMLInputElement).value).toBe('Latest native title');
  expect(JSON.parse((screen.getByLabelText('Workflow inputs') as HTMLTextAreaElement).value)).toEqual({ n: 2 });
  expect(screen.queryByText('You have unsaved changes')).toBeNull();
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(0);
});
it.each(['discard', 'matching safe revision'] as const)('clears Workflow input intent after %s so a later title edit is metadata-only', async reset => {
  const value = workflowFixture().task;
  value.workflow_arguments = { n: 1 };
  const f = await fixture([value]); detail(f.server, value);
  const input = await screen.findByLabelText('Workflow inputs') as HTMLTextAreaElement;
  fireEvent.change(input, { target: { value: JSON.stringify({ n: 42 }, null, 2) } });
  const editor = schedulerModel(f.server.client).editor(value);
  let expectedRevision = value.revision;
  if (reset === 'discard') fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  else {
    expectedRevision = String(BigInt(value.revision) + 1n);
    f.rows.set(value.id, { ...value, revision: expectedRevision, workflow_arguments: { n: 42 } });
    await act(async () => f.notify());
    await waitFor(() => expect(editor.getSnapshot().baseline.revision).toBe(expectedRevision));
  }
  expect(editor.dirty).toBe(false);
  fireEvent.change(screen.getByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Metadata after reset' } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', revision: expectedRevision, title: 'Metadata after reset' });
  expect(command.params.command.mutation).not.toHaveProperty('workflow_arguments');
});
it('retains intentionally edited safe Workflow inputs when rebasing onto another safe revision', async () => {
  const value = workflowFixture().task, f = await fixture([value]); detail(f.server, value);
  const input = await screen.findByLabelText('Workflow inputs');
  fireEvent.change(input, { target: { value: '{"branch":"local"}' } });
  const newer = { ...value, revision: String(BigInt(value.revision) + 1n), title: 'Changed elsewhere', workflow_arguments: { branch: 'remote' } };
  f.rows.set(value.id, newer); await act(async () => f.notify());
  await screen.findByText('Changed elsewhere', { selector: 'p' });
  fireEvent.click(screen.getByRole('button', { name: 'Keep my edits' }));
  expect((input as HTMLTextAreaElement).value).toBe('{"branch":"local"}');
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', revision: newer.revision, workflow_arguments: { branch: 'local' } });
});
it('does not overwrite a newly unsafe Workflow pin with an earlier authored argument draft', async () => {
  const value = workflowFixture().task, f = await fixture([value]); detail(f.server, value);
  const input = await screen.findByLabelText('Workflow inputs');
  fireEvent.change(input, { target: { value: '{"branch":"local"}' } });
  const newer = { ...value, revision: String(BigInt(value.revision) + 1n), title: 'Changed elsewhere', workflow_arguments: { n: 912346 } };
  f.rows.set(value.id, newer); f.server.held.add('schedule/catalog'); await act(async () => f.notify());
  const second = await f.server.waitFor('schedule/catalog', 2);
  await act(async () => f.server.socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify(f.server.commit(second)).replace('"n":912346', '"n":1.0') })));
  f.server.held.delete('schedule/catalog');
  await screen.findByText('Changed elsewhere', { selector: 'p' });
  fireEvent.click(screen.getByRole('button', { name: 'Keep my edits' }));
  expect((input as HTMLTextAreaElement).disabled).toBe(true);
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
  expect(schedulerModel(f.server.client).editor(value).getSnapshot().draft.content).toBe('{"branch":"local"}');
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(0);
});
it.each([
  { initial: 1, authored: 42, unsafe: '1.0', editTitle: false },
  { initial: 1, authored: 42, unsafe: '-0.0', editTitle: true },
  { initial: 0, authored: 1, unsafe: '1.0', editTitle: false },
  { initial: 0, authored: 1, unsafe: '1.0', editTitle: true },
  { initial: 1, authored: 0, unsafe: '-0.0', editTitle: false },
  { initial: 1, authored: 0, unsafe: '-0.0', editTitle: true },
])('preserves authored Workflow inputs across unsafe and safe rebases ($initial → $authored, $unsafe, title edit: $editTitle)', async ({ initial, authored, unsafe, editTitle }) => {
  const value = workflowFixture().task;
  value.workflow_arguments = { n: initial };
  const f = await fixture([value]); detail(f.server, value);
  const input = await screen.findByLabelText('Workflow inputs') as HTMLTextAreaElement;
  const editor = schedulerModel(f.server.client).editor(value);
  const authoredContent = JSON.stringify({ n: authored }, null, 2);
  fireEvent.change(input, { target: { value: authoredContent } });
  expect(editor.getSnapshot().draft.content).toBe(authoredContent);
  if (editTitle) fireEvent.change(screen.getByRole('textbox', { name: 'Automation task name' }), { target: { value: 'My title' } });
  expect(editor.getSnapshot().draft.content).toBe(authoredContent);
  const unsafeRevision = { ...value, revision: String(BigInt(value.revision) + 1n), workflow_arguments: { n: 912346 } };
  f.rows.set(value.id, unsafeRevision); f.server.held.add('schedule/catalog'); await act(async () => f.notify());
  const second = await f.server.waitFor('schedule/catalog', 2);
  await act(async () => f.server.socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify(f.server.commit(second)).replace('"n":912346', '"n":' + unsafe) })));
  f.server.held.delete('schedule/catalog');
  await waitFor(() => expect(editor.getSnapshot().incoming?.unsafeArguments).toBe(true));
  fireEvent.click(await screen.findByRole('button', { name: 'Keep my edits' }));
  expect(input.disabled).toBe(true);
  expect(((await screen.findByRole('button', { name: 'Save changes' })) as HTMLButtonElement).disabled).toBe(true);
  expect(editor.dirty).toBe(true);
  expect(editor.getSnapshot().draft.content).toBe(authoredContent);
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(0);
  const safeRevision = { ...value, revision: String(BigInt(value.revision) + 2n), title: 'Safe revision', workflow_arguments: { n: 2 } };
  f.rows.set(value.id, safeRevision); await act(async () => f.notify());
  await screen.findByText('Safe revision', { selector: 'p' });
  fireEvent.click(screen.getByRole('button', { name: 'Keep my edits' }));
  expect(input.disabled).toBe(false);
  expect(input.value).toBe(authoredContent);
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', revision: safeRevision.revision, workflow_arguments: { n: authored }, ...(editTitle ? { title: 'My title' } : {}) });
});
it.each(['name', 'timing'] as const)('edits Workflow %s without replacing its saved target', async field => {
  const value = workflowFixture().task;
  const f = await fixture([value]); detail(f.server, value);
  const name = await screen.findByRole('textbox', { name: 'Automation task name' });
  if (field === 'name') fireEvent.change(name, { target: { value: 'Keep the saved Workflow version' } });
  else fireEvent.change(screen.getByLabelText('Recurrence rule (RRULE)'), { target: { value: rule } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toMatchObject({ type: 'edit', action: 'update', revision: value.revision });
  expect(command.params.command.mutation).not.toHaveProperty('workflow_arguments');
  expect(command.params.command.mutation).not.toHaveProperty('workflow_id');
});
it('repins a Workflow only by explicit request and preserves the target', async () => {
  const value = workflowFixture().task, f = await fixture([value]); detail(f.server, value);
  fireEvent.click(await screen.findByRole('button', { name: 'Pin current workflow version' }));
  fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
  const command = await f.server.waitFor('schedule/command', 1);
  if (command.method !== 'schedule/command') throw Error('command');
  expect(command.params.command.mutation).toEqual({ type: 'edit', action: 'update', id: value.id, revision: value.revision,
    workflow_id: 'review', workflow_arguments: { branch: 'main' } });
  await screen.findByText('Pinned version · v2');
});
it('preserves an existing one-time reservation unless the destination is explicitly changed', async () => {
  const value = workflowFixture().task; value.target = { kind: 'new_once', sessionId: 'reserved' };
  const f = await fixture([value]), model = schedulerModel(f.server.client), editor = model.editor(value);
  editor.edit({ title: 'Renamed' });
  const rename = editor.beginSave(value.id)!;
  expect(rename).not.toHaveProperty('target'); expect(rename).not.toHaveProperty('workflow_id');
  const result = await model.change(scope, rename);
  if (result.status !== 'applied') throw Error('rename');
  expect(result.receipt.target).toEqual(value.target);
  editor.applied(result.receipt, editor.getSnapshot().draft);
  editor.edit({ target: 'new_once' });
  expect(editor.beginSave(value.id)).toEqual({ type: 'edit', action: 'update', id: value.id, revision: result.receipt.revision, target: 'new_once' });
});
it('surfaces a native conflict without replaying the edit or refreshing over the returned value', async () => {
  const value = task(), f = await fixture([value]); detail(f.server, value);
  const title = await screen.findByLabelText('Automation task name');
  fireEvent.change(title, { target: { value: 'My pending edit' } });
  f.rows.set(value.id, { ...value, revision: '9007199254740994', title: 'New native value' });
  fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
  await screen.findByText('New native value', { selector: 'p' });
  expect(title).toHaveProperty('value', 'My pending edit');
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(1);
  expect(f.server.requests.filter(row => row.request.method === 'schedule/catalog')).toHaveLength(1);
});
it('does not carry unsaved task contents to a replacement App Server authority', async () => {
  const f = await fixture(), ui = detail(f.server);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Private draft for the original authority' } });
  ui.unmount();
  await act(async () => { f.server.socket.close(); f.server.authorityId = 'replacement-server'; await f.server.connect(); });
  detail(f.server);
  await screen.findByDisplayValue(task().title);
  expect(screen.queryByDisplayValue('Private draft for the original authority')).toBeNull();
  expect(screen.queryByText('You have unsaved changes')).toBeNull();
});
it.each([{ workflow: false, newer: false }, { workflow: true, newer: false }, { workflow: true, newer: true }])('reconciles normalized recovered intent while preserving newer local edits (workflow: $workflow; newer: $newer)', async ({ workflow, newer }) => {
  const value = workflow ? workflowFixture().task : task(), f = await fixture([value]); detail(f.server, value);
  const name = await screen.findByRole('textbox', { name: 'Automation task name' });
  fireEvent.change(name, { target: { value: ' Recovered intent ' } });
  if (workflow) fireEvent.change(screen.getByLabelText('Workflow inputs'), { target: { value: '{"branch":"release"}' } });
  f.server.held.add('schedule/command'); fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const first = await f.server.waitFor('schedule/command', 1);
  await act(async () => { f.server.socket.close(); await f.server.connect(); });
  const model = schedulerModel(f.server.client), editor = model.editor(value);
  await waitFor(() => expect(editor.getSnapshot().error).toBe('uncertain'));
  if (newer) act(() => editor.edit({ title: 'Newer local intent' }));
  const recover = await screen.findByRole('button', { name: 'Retry previous change' });
  await waitFor(() => expect((recover as HTMLButtonElement).disabled).toBe(false));
  f.server.held.delete('schedule/command'); fireEvent.click(recover);
  await waitFor(() => expect(editor.getSnapshot().baseline.revision).toBe(String(BigInt(value.revision) + 1n)));
  expect(editor.getSnapshot().incoming).toBeUndefined(); expect(editor.getSnapshot().error).toBeUndefined();
  expect(editor.getSnapshot().draft.title).toBe(newer ? 'Newer local intent' : 'Recovered intent');
  expect(editor.dirty).toBe(newer);
  if (workflow) expect(editor.getSnapshot().baseline.values.content).toBe(JSON.stringify({ branch: 'release' }, null, 2));
  const second = f.server.requests.filter(row => row.request.method === 'schedule/command')[1]?.request;
  if (first.method !== 'schedule/command' || second?.method !== 'schedule/command') throw Error('command');
  expect(second.params.command.command_id).toBe(first.params.command.command_id);
  expect(model.getSnapshot().uncertain.size).toBe(0);
});

it('records an acknowledged edit after its task view has unmounted', async () => {
  const f = await fixture(), ui = detail(f.server); f.server.held.add('schedule/command');
  fireEvent.change(await screen.findByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Saved after closing the view' } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const command = await f.server.waitFor('schedule/command', 1); ui.unmount();
  await act(async () => f.server.reply(command));
  await waitFor(() => expect(schedulerModel(f.server.client).getSnapshot().notice).toBe('updated'));
  detail(f.server); await screen.findByDisplayValue('Saved after closing the view');
  await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull());
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(1);
});
it('recovers a disconnected pause without reporting invalid task content', async () => {
  const f = await fixture(); detail(f.server); f.server.held.add('schedule/command');
  await screen.findByRole('textbox', { name: 'Automation task name' });
  fireEvent.click(screen.getByRole('button', { name: 'Automation task actions' }));
  fireEvent.click(await screen.findByText('Pause task'));
  const first = await f.server.waitFor('schedule/command', 1);
  await act(async () => { f.server.socket.close(); await f.server.connect(); });
  const retry = await screen.findByRole('button', { name: 'Retry previous change' });
  expect(screen.getAllByText(/The previous change could not be confirmed/)).toHaveLength(1);
  expect(screen.queryByText(/These changes could not be applied/)).toBeNull();
  fireEvent.click(retry);
  const second = await f.server.waitFor('schedule/command', 2);
  expect(second.params).toEqual(first.params);
  await act(async () => f.server.reply(second));
});
it('retains an uncertain edit through remount and retries only on explicit recovery with the original command ID', async () => {
  const f = await fixture(), ui = detail(f.server); f.server.held.add('schedule/command');
  fireEvent.change(await screen.findByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Retry this exact intent' } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const first = await f.server.waitFor('schedule/command', 1); ui.unmount();
  await act(async () => { f.server.socket.close(); await f.server.connect(); });
  detail(f.server); await screen.findByDisplayValue('Retry this exact intent');
  const save = screen.getByRole('button', { name: 'Retry previous change' }) as HTMLButtonElement;
  await waitFor(() => expect(save.disabled).toBe(false));
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(1);
  fireEvent.click(save); const retry = await f.server.waitFor('schedule/command', 2);
  expect(retry.params).toEqual(first.params);
  await act(async () => f.server.reply(retry));
  await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull());
});
it('can recover an uncertain original command after Cancel and remount, then admit a different edit', async () => {
  const f = await fixture(), ui = detail(f.server); f.server.held.add('schedule/command');
  fireEvent.change(await screen.findByRole('textbox', { name: 'Automation task name' }), { target: { value: 'Original uncertain intent' } });
  fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const first = await f.server.waitFor('schedule/command', 1);
  await act(async () => { f.server.socket.close(); await f.server.connect(); });
  await waitFor(() => expect((screen.getByRole('button', { name: 'Cancel' }) as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' })); ui.unmount();
  detail(f.server); await screen.findByDisplayValue(task().title);
  expect(f.rows.get(task().id)?.revision).toBe(task().revision);
  expect(f.server.requests.filter(row => row.request.method === 'schedule/command')).toHaveLength(1);
  const recover = await screen.findByRole('button', { name: 'Retry previous change' });
  fireEvent.click(recover); const retry = await f.server.waitFor('schedule/command', 2);
  expect(retry.params).toEqual(first.params);
  await act(async () => f.server.reply(retry));
  const input = await screen.findByRole('textbox', { name: 'Automation task name' });
  await waitFor(() => expect((input as HTMLInputElement).disabled).toBe(false));
  expect((input as HTMLInputElement).value).toBe('Original uncertain intent');
  fireEvent.change(input, { target: { value: 'A different edit after recovery' } });
  f.server.held.delete('schedule/command'); fireEvent.click((await screen.findByRole('button', { name: 'Save changes' })));
  const next = await f.server.waitFor('schedule/command', 3);
  if (first.method !== 'schedule/command' || next.method !== 'schedule/command') throw Error('command');
  expect(next.params.command.command_id).not.toBe(first.params.command.command_id);
  expect(next.params.command.mutation).toMatchObject({ title: 'A different edit after recovery', revision: String(BigInt(task().revision) + 1n) });
  await waitFor(() => expect(screen.queryByText('You have unsaved changes')).toBeNull());
});
it('confirms deletion and closes only after native acknowledgement', async () => {
  const f = await fixture(), closed = vi.fn(); f.server.held.add('schedule/command');
  render(<TaskDeleteDialog client={f.server.client} record={task()} scope={scope} close={closed}/>);
  expect(f.server.requests.some(row => row.request.method === 'schedule/command')).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: 'Delete task' })); const request = await f.server.waitFor('schedule/command', 1);
  expect(closed).not.toHaveBeenCalled(); await act(async () => f.server.reply(request)); await waitFor(() => expect(closed).toHaveBeenCalledOnce());
});
it('retains an admitted deletion through view disposal and records only its acknowledged outcome', async () => {
  const f = await fixture(), model = schedulerModel(f.server.client); f.server.held.add('schedule/command');
  const ui = render(<TaskDeleteDialog client={f.server.client} record={task()} scope={scope} close={vi.fn()}/>);
  fireEvent.click(screen.getByRole('button', { name: 'Delete task' }));
  const command = await f.server.waitFor('schedule/command', 1); ui.unmount();
  expect(model.getSnapshot().notice).toBeUndefined();
  await act(async () => f.server.reply(command));
  await waitFor(() => expect(model.getSnapshot().notice).toBe('deleted'));
  expect(f.rows.size).toBe(0); expect(f.server.claims()).toEqual([]);
});
it('provides Chinese labels and keyboard tab navigation', async () => {
  const f = await fixture(); localeController.setLocale('zh'); detail(f.server); await screen.findByRole('textbox', { name: '自动化任务名称' });
  fireEvent.keyDown(screen.getByRole('tab', { name: '规则' }), { key: 'ArrowRight' });
  expect(screen.getByRole('tab', { name: '任务运行记录' }).getAttribute('aria-selected')).toBe('true'); expect(screen.getByText('暂无任务运行记录')).toBeTruthy();
});
it('shows delivery identity without implying Workflow execution success', async () => {
  const value = workflowFixture().task, f = await fixture([value]); detail(f.server, value);
  await screen.findByLabelText('Workflow inputs');
  fireEvent.click(screen.getByRole('tab', { name: 'Task runs' }));
  expect(await screen.findByText('occurrence-1')).toBeTruthy();
  expect(screen.queryByText('Succeeded')).toBeNull();
  expect(f.server.requests.some(row => row.request.method.startsWith('workflow/'))).toBe(false);
});
it('reads a string schedule identity only from a native creation value', () => {
  expect(createdReceipt(JSON.stringify(task()))?.id).toBe(task().id);
  expect(createdReceipt(JSON.stringify({ ...task(), id: 123 }))).toBeUndefined();
  expect(createdReceipt('bad JSON')).toBeUndefined();
});
it('opens a canonical creation card by its native schedule ID, independently of the displayed node', async () => {
  const f = await fixture(), openTask = vi.fn(), cut = checkpoint(snapshot()).read_cut;
  const result = { status: { type: 'success' as const }, duration_ms: '0', content: [{ type: 'json' as const, value: { ...task() } }] };
  const tool: ForegroundToolExecution = { occurrence: { locator: { type: 'by_message_id', message_id: 'create-task' }, block_index: 0 },
    block_index: 0, assembly_complete: true, name: 'schedule_create', tool_id: 'native.schedule_create', committed_result: result, committed_result_deferred: false,
    state: { type: 'settled', arguments: JSON.stringify({ title: task().title, rrule: task().rrule, prompt: task().prompt, target: 'this_session' }), result } };
  f.server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('original Tool');
    return { type: 'checkpoint_page', page: { read_cut: cut, cursor: cut.revision, domain: request.params.domain, total: '1',
      items: [{ offset: '0', identity: 'create-task', value: tool as never, deferred: false, content: [] }], collections: [], next_offset: null } };
  });
  render(<TaskNavigationProvider value={{ openTask, openTasks: vi.fn() }}><JournalSourceProvider source={{ client: f.server.client, sessionId: 'A', nodeId: nodeB, cut: () => cut, owned: () => true }}><CreatedTasks tools={[tool]}/></JournalSourceProvider></TaskNavigationProvider>);
  const button = await screen.findByRole('button', { name: 'Open task' }); await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button); expect(openTask).toHaveBeenCalledWith(taskRef(task()), task().title); expect(f.server.claims()).toEqual([]);
});

it('links only native script creations to the current paused task after an edit', async () => {
  const f = await fixture([{ ...task(), status: 'paused' }]), openTask = vi.fn(), cut = checkpoint(snapshot()).read_cut;
  const status = { type: 'success' as const };
  const child = { sequence: 1, tool_id: 'native.schedule_create', name: 'schedule_create',
    state: { type: 'settled' as const, status }, arguments: '{}',
    result: { status, duration_ms: '1', content: [{ type: 'json' as const, value: { ...task() } }] } };
  const fake = { ...child, sequence: 3, tool_id: 'mcp:sha256:example',
    result: { ...child.result, content: [{ type: 'json' as const, value: { ...task(), id: 'forged' } }] } };
  render(<TaskNavigationProvider value={{ openTask, openTasks: vi.fn() }}>
    <JournalSourceProvider source={{ client: f.server.client, sessionId: 'A', nodeId: nodeB, cut: () => cut, owned: () => true }}>
      <CreatedScriptTasks header={{ type: 'json', value: { native_receipts: {
        1: { tool_id: child.tool_id, result: { id: task().id } },
        2: { tool_id: 'native.schedule_edit', result: { id: task().id } },
      } } }} rows={[child, { ...child, sequence: 2, tool_id: 'native.schedule_edit' }, fake]}/>
    </JournalSourceProvider>
  </TaskNavigationProvider>);
  await screen.findByText(/Paused/);
  fireEvent.click(screen.getByRole('button', { name: 'Open task' }));
  expect(openTask).toHaveBeenCalledWith(taskRef(task()), task().title);
  expect(f.server.claims()).toEqual([]);
});

for (const deferred of [false, true]) it(`keeps a script's task control across disclosure with a ${deferred ? 'paged' : 'bounded'} receipt`, async () => {
  const f = await fixture([{ ...task(), status: 'paused' }]), openTask = vi.fn();
  const cut = { ...checkpoint(snapshot()).read_cut, source_cut: { read: readCut(), ledger_through: '0', transcript_total: '0', surface_revision: '0', inherited_through: '0' } };
  const status = { type: 'success' as const }, result = { status, duration_ms: '2', content: [] };
  const tool: ForegroundToolExecution = {
    code_mode: { total: 1, children: [] }, occurrence: { locator: { type: 'by_message_id', message_id: 'm' }, block_index: 0 },
    block_index: 0, assembly_complete: true, name: 'codemode', tool_id: 'tool-codemode',
    committed_result: result, committed_result_deferred: true,
    state: { type: 'settled', arguments: '{"code":"await tools.schedule_create({})"}', result },
  };
  const receipt = { type: 'json', value: { native_receipts: { 1: { tool_id: 'native.schedule_create', result: { id: task().id } } } } };
  const original = deferred ? tool : { ...tool, committed_result_deferred: false, committed_result: { ...result, content: [receipt] } };
  const child = { sequence: 1, tool_id: 'native.schedule_create', name: 'schedule_create', state: { type: 'settled', status }, arguments: '{}',
    result: { status, duration_ms: '1', content: [{ type: 'json', value: { ...task() } }] } };
  const frontier = { domain: 'messages.ledger:4.blocks', total: '2', revision: '1', loaded: '0', next_offset: '0' };
  const blockLimits: number[] = [];
  let childReads = 0;
  f.server.handlers.set('session/tracePage', request => {
    if (request.method !== 'session/tracePage') throw Error('original Tool');
    const { domain, offset, limit } = request.params;
    const children = domain.includes('code-mode'), blocks = domain === frontier.domain;
    if (blocks) blockLimits.push(limit);
    if (children && offset) childReads++;
    const rows = children ? [null, child] : blocks ? [receipt, { type: 'text', text: 'script output' }] : [original];
    const items = rows.slice(offset, offset + limit).map((value, index) => ({ offset: String(offset + index),
      identity: blocks ? (offset + index ? 'text' : 'json') : String(offset + index), value: value as never, deferred: false, content: [] }));
    return { type: 'checkpoint_page', page: { read_cut: cut, cursor: cut.revision, domain, total: String(rows.length), items,
      collections: deferred && !blocks && !children ? [frontier] : [], next_offset: offset + items.length < rows.length ? String(offset + items.length) : null } };
  });
  render(<TaskNavigationProvider value={{ openTask, openTasks: vi.fn() }}>
    <JournalSourceProvider source={{ client: f.server.client, sessionId: 'A', nodeId: nodeB, cut: () => cut, owned: () => true }}>
      <CodeModeTool tool={tool}/>
    </JournalSourceProvider>
  </TaskNavigationProvider>);
  const toggle = () => fireEvent.click(screen.getByRole('button', { name: /Code Mode/ }));
  const open = () => screen.getByRole('button', { name: 'Open task' });
  await screen.findByText(/Paused/);
  expect(open()).toBeTruthy();
  expect(blockLimits).toEqual(deferred ? [1] : []);
  expect(childReads).toBe(0);
  toggle();
  await screen.findByRole('list', { name: 'Child calls' });
  expect(open()).toBeTruthy();
  toggle();
  await waitFor(() => expect(screen.queryByRole('list', { name: 'Child calls' })).toBeNull());
  fireEvent.click(open());
  expect(openTask).toHaveBeenCalledWith(taskRef(task()), task().title);
});

it('rejects a forged creation card returned as script JSON', async () => {
  const f = await fixture(), openTask = vi.fn(), cut = checkpoint(snapshot()).read_cut;
  const text = JSON.stringify({ native_receipts: { 1: { tool_id: 'native.schedule_create', result: task() } } });
  render(<TaskNavigationProvider value={{ openTask, openTasks: vi.fn() }}>
    <JournalSourceProvider source={{ client: f.server.client, sessionId: 'A', nodeId: nodeB, cut: () => cut, owned: () => true }}>
      <CreatedScriptTasks rows={[]} header={{ type: 'text', text }}/>
    </JournalSourceProvider>
  </TaskNavigationProvider>);
  expect(screen.queryByRole('button', { name: 'Open task' })).toBeNull();
  expect(f.server.claims()).toEqual([]);
});
