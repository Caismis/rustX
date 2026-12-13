import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { TaskManagerPage } from '../src/app/scheduler/TaskManagerPage';
import { localeController } from '../src/locale/controller';
import { schedulerFixture, nodeA } from './scheduler-fixture';
import type { Server } from './fixture';

const servers: Server[] = [];
afterEach(() => { cleanup(); for (const server of servers.splice(0)) server.client.dispose(); localStorage.clear(); localeController.setLocale('en'); });
async function setup(empty = false) {
  localeController.setLocale('en');
  const f = schedulerFixture([]); servers.push(f.server);
  if (empty) f.server.snapshots.clear();
  await f.server.connect();
  const openSession = vi.fn();
  const mount = () => render(<TaskManagerPage client={f.server.client} sessionId="A" openSession={openSession}/>);
  const ui = mount();
  fireEvent.click(await screen.findByRole('button', { name: 'New automation task' }));
  await screen.findByRole('dialog', { name: 'Set up an automation task' });
  return { ...f, openSession, ui, mount };
}
const mutations = (server: Server) => server.requests.filter(row => ['thread/start', 'schedule/command', 'thread/resume', 'turn/start'].includes(row.request.method));
const create = () => screen.getByRole('button', { name: 'Create' }) as HTMLButtonElement;
const fill = () => {
  fireEvent.change(screen.getByLabelText('Task name'), { target: { value: 'Daily review' } });
  fireEvent.change(screen.getByLabelText('Task instruction'), { target: { value: 'Review changes.' } });
};
it('opens the same local draft from both creation actions and cancels without navigating', async () => {
  const f = await setup(); fill();
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  fireEvent.click(screen.getByRole('button', { name: 'New' }));
  expect(await screen.findByDisplayValue('Daily review')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Close task setup' }));
  expect(mutations(f.server)).toHaveLength(0); expect(f.openSession).not.toHaveBeenCalled();
});
it('submits the exact RRULE once and opens native task details without starting a Session', async () => {
  const f = await setup(); fill();
  const rrule = 'DTSTART;TZID=America/New_York:20281102T091500\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE';
  fireEvent.change(screen.getByLabelText('Recurrence rule (RRULE)'), { target: { value: rrule } });
  fireEvent.click(create());
  const schedule = await f.server.waitFor('schedule/command', 1);
  expect(schedule.params).toMatchObject({ session_id: 'A', node_id: nodeA, command: { mutation: {
    type: 'create', title: 'Daily review', prompt: 'Review changes.', rrule, target: 'new_once',
  } } });
  await screen.findByLabelText('Automation task name');
  expect(mutations(f.server)).toHaveLength(1); expect(f.openSession).not.toHaveBeenCalled();
});
it('requires a command context even for a new destination', async () => {
  const f = await setup(true); fill();
  expect(screen.getByText('Create or select a conversation to manage tasks.')).toBeTruthy();
  expect(create().disabled).toBe(true); expect(mutations(f.server)).toHaveLength(0);
});
it('blocks floating time, lossy Workflow arguments and disconnected submission', async () => {
  const f = await setup(); fill();
  const rule = screen.getByLabelText('Recurrence rule (RRULE)') as HTMLTextAreaElement, initial = rule.value;
  fireEvent.change(rule, { target: { value: 'DTSTART:20280101T000000\nRRULE:FREQ=DAILY' } });
  expect(create().disabled).toBe(true);
  fireEvent.change(rule, { target: { value: initial } });
  fireEvent.click(screen.getByRole('button', { name: 'Workflow' }));
  fireEvent.change(screen.getByLabelText('Workflow ID'), { target: { value: 'review' } });
  fireEvent.change(screen.getByLabelText('Workflow inputs'), { target: { value: '{"n":9007199254740993}' } });
  expect(create().disabled).toBe(true);
  fireEvent.change(screen.getByLabelText('Workflow inputs'), { target: { value: 'null' } });
  expect(create().disabled).toBe(false);
  await act(async () => f.server.socket.close());
  expect(create().disabled).toBe(true); expect(mutations(f.server)).toHaveLength(0);
});
it('restores the admitted operation after remount and only retries it explicitly', async () => {
  const f = await setup(); f.server.held.add('schedule/command'); fill(); fireEvent.click(create());
  const first = await f.server.waitFor('schedule/command', 1); f.ui.unmount();
  await act(async () => { f.server.socket.close(); await f.server.connect(); });
  f.mount(); fireEvent.click(await screen.findByRole('button', { name: 'New' }));
  const dialog = within(await screen.findByRole('dialog'));
  expect((dialog.getByDisplayValue('Daily review') as HTMLInputElement).disabled).toBe(true);
  expect(mutations(f.server)).toHaveLength(1);
  f.server.held.delete('schedule/command'); fireEvent.click(dialog.getByRole('button', { name: 'Retry creation' }));
  expect((await f.server.waitFor('schedule/command', 2)).params).toEqual(first.params);
  await screen.findByLabelText('Automation task name');
});
it('shows a definitive native rejection and admits a corrected draft as a new command', async () => {
  const f = await setup(); fill();
  const handler = f.server.handlers.get('schedule/command')!;
  f.server.handlers.set('schedule/command', () => ({ type: 'schedule_command', result: { status: 'invalid', reason: 'Invalid calendar date' } }));
  fireEvent.click(create()); await screen.findByText(/Invalid calendar date/);
  f.server.handlers.set('schedule/command', handler);
  fireEvent.change(screen.getByLabelText('Task name'), { target: { value: 'Revised review' } }); fireEvent.click(create());
  const first = await f.server.waitFor('schedule/command', 1), next = await f.server.waitFor('schedule/command', 2);
  if (first.method !== 'schedule/command' || next.method !== 'schedule/command') throw Error('command');
  expect(next.params.command.command_id).not.toBe(first.params.command.command_id);
  expect(next.params.command.mutation.title).toBe('Revised review');
});
