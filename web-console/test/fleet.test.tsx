import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { Fleet, FleetCommand } from '../../protocol/app-server/v104';
import { FleetPage } from '../src/app/FleetPage';
import { Server, snapshot } from './fixture';

afterEach(cleanup);

function rosterServer() {
  const server = new Server();
  server.handlers.set('fleet/card', () => ({ type: 'fleet_card', result: { peers: [] } }));
  server.handlers.set('fleet/board', () => ({ type: 'fleet_board', page: { posts: [] } }));
  return server;
}

it('combines roster fragments before showing member counts', async () => {
  const server = rosterServer();
  await server.connect();
  try {
    server.handlers.set('fleet/list', operation => {
      if (operation.method !== 'fleet/list') throw new Error(operation.method);
      const id = operation.params.after === 'second' ? 'B' : 'A';
      return { type: 'fleets', next: id === 'A' ? 'second' : null, fleets: [{
        fleet_id: 'team', name: 'Team', revision: '1', closing: false, max_active_members: 3,
        members: [{ membership_id: id, session_id: id, conversation_id: id }], edges: [],
      }] };
    });
    render(<FleetPage client={server.client} sessions={[]} openSession={() => {}}/>);
    await screen.findByText('2 of 3 member slots used');
  } finally { server.client.disconnect(); }
});

it('reconciles a lost Board reply with the original operation after navigation', async () => {
  const server = new Server();
  await server.connect();
  try {
    const fleet: Fleet = { fleet_id: 'team', name: 'Team', revision: '2', closing: false, run_id: 'run', max_active_members: 1, members: [], edges: [] };
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [fleet] }));
    server.handlers.set('fleet/board', () => ({ type: 'fleet_board', page: { posts: [] } }));
    server.handlers.set('fleet/command', () => ({ type: 'fleet_command', outcome: { fleet_id: 'team', interruptions: [] } }));
    render(<FleetPage client={server.client} sessions={[]} openSession={() => {}}/>);
    await screen.findByText('No posts yet');
    fireEvent.click(screen.getByRole('button', { name: 'Add file reference' }));
    await screen.findByText(/All members can see these paths/);
    fireEvent.change(screen.getByLabelText('Absolute file path'), { target: { value: 'relative.json' } });
    expect(screen.getByRole('alert').textContent).toContain('Enter an absolute path');
    fireEvent.change(screen.getByLabelText(/Absolute file path/), { target: { value: '/data/report.json' } });
    const requests = vi.spyOn(server.client, 'request').mockRejectedValueOnce(new Error('Lost reply'));
    fireEvent.change(screen.getByLabelText('Board message'), { target: { value: 'Deliver once' } });
    const post = () => screen.getByRole('button', { name: 'Post as User' });
    fireEvent.click(post());
    await screen.findByText(/Lost reply/);
    cleanup();
    render(<FleetPage client={server.client} sessions={[]} openSession={() => {}}/>);
    await screen.findByText('No posts yet');
    fireEvent.click(screen.getByRole('button', { name: 'Add file reference' }));
    fireEvent.change(screen.getByLabelText('Absolute file path'), { target: { value: '/data/report.json' } });
    fireEvent.change(screen.getByLabelText('Board message'), { target: { value: 'Deliver once' } });
    fireEvent.click(post());
    await waitFor(() => expect((screen.getByLabelText('Board message') as HTMLTextAreaElement).value).toBe(''));
    const writes = requests.mock.calls.map(([request]) => request).filter(request => request.method === 'fleet/command');
    expect(writes).toHaveLength(2);
    expect(writes[0].params.command.action).toMatchObject({files: [{path: '/data/report.json', description: null}]});
    expect(screen.queryByLabelText('Absolute file path')).toBeNull();
    expect(writes[1]).toEqual(writes[0]);
  } finally { server.client.disconnect(); }
});

it('reads a lost Stop All result after remount without issuing another stop', async () => {
  const server = rosterServer();
  await server.connect();
  try {
    const fleet: Fleet = { fleet_id: 'team', name: 'Team', revision: '2', closing: false, run_id: 'run', max_active_members: 1, members: [], edges: [] };
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [fleet] }));
    const mount = () => render(<FleetPage client={server.client} sessions={[]} openSession={() => {}}/>);
    mount();
    fireEvent.click(await screen.findByRole('button', {name:'Stop All'}));
    const dialog = within(await screen.findByRole('dialog'));
    const requests = vi.spyOn(server.client,'request').mockRejectedValueOnce(new Error('Lost result'));
    fireEvent.click(dialog.getByRole('button', {name:'Stop All'}));
    await screen.findByText(/Lost result/);
    const original = requests.mock.calls[0][0];
    if (original.method !== 'fleet/command') throw new Error(original.method);
    cleanup();
    fleet.run_id = null;
    fleet.revision = '3';
    server.handlers.set('fleet/receipt', request => {
      expect(request.params).toEqual(original.params);
      return {type:'fleet_receipt', outcome:{fleet_id:'team',interruptions:[{membership_id:'A',attempt_id:'interrupted-a',status:'pending'}]}};
    });
    mount();
    await screen.findByRole('button', {name:'Start'});
    fireEvent.click(screen.getByRole('button', {name:/Check command result/}));
    await screen.findByText('interrupted-a');
    expect(requests.mock.calls.filter(([request]) => request.method === 'fleet/command')).toHaveLength(1);
  } finally { server.client.disconnect(); }
});

it('pages stopped history, targets only current memberships and confirms run changes', async () => {
  const server = rosterServer();
  await server.connect();
  try {
    const sessions = ['A', 'B'].map(id => server.summary(id));
    const fleet: Fleet = {
      name: 'Team', fleet_id: 'team', revision: '1', closing: false, run_id: null, max_active_members: 2, edges: [],
      members: sessions.map(({ id, thread_id }) => ({ membership_id: id + '1', session_id: id, conversation_id: thread_id })),
    };
    const commands: FleetCommand[] = [];
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [fleet] }));
    server.handlers.set('fleet/board', request => {
      if (request.method !== 'fleet/board') throw new Error(request.method);
      const older = request.params.before === '9007199254740993';
      return { type: 'fleet_board', page: { before: older ? null : '9007199254740993', posts: [{
        fleet_id: 'team', fleet_name: 'Team', run_id: 'old-run', message_id: older ? '1' : '2', sender: {kind:'user'}, recipient_names: {},
        files: [{path: '/archive/input.json', description: 'Original input'}], recipients: [], body: older ? 'Earlier post' : 'Recent post',
      }] } };
    });
    server.handlers.set('fleet/command', request => {
      if (request.method !== 'fleet/command') throw new Error(request.method);
      const { command } = request.params;
      commands.push(command);
      const { action } = command;
      fleet.revision = String(Number(fleet.revision) + 1);
      if (action.kind === 'start') fleet.run_id = `run-${fleet.revision}`;
      if (action.kind === 'stop') fleet.run_id = null;
      return { type: 'fleet_command', outcome: { fleet_id: 'team', interruptions: action.kind === 'stop' && action.interrupt ? [
        { membership_id: 'A1', attempt_id: 'attempt-a', status: 'pending' },
        { membership_id: 'B1', attempt_id: 'attempt-b', status: 'unknown' },
      ] : [] } };
    });
    render(<FleetPage client={server.client} sessions={sessions} openSession={() => {}}/>);
    const click = async (name: string) => {
      const button = await screen.findByRole('button', { name });
      await waitFor(() => expect(button.hasAttribute('disabled')).toBe(false));
      fireEvent.click(button);
    };
    await screen.findByText('Recent post');
    expect(screen.queryByLabelText('Board message')).toBeNull();
    await click('Older posts');
    await screen.findByText('Earlier post');
    expect(screen.getByText('/archive/input.json').parentElement?.textContent).toContain('Original input');
    await click('Latest posts');
    await screen.findByText('Recent post');
    await click('Start');
    const message = await screen.findByLabelText('Board message');
    for (const mode of ['Board only', 'All members', 'Selected members']) {
      fireEvent.change(message, { target: { value: mode } });
      fireEvent.click(screen.getByRole('radio', { name: mode }));
      if (mode === 'Selected members') {
        expect(screen.getByRole('button', { name: 'Post as User' }).hasAttribute('disabled')).toBe(true);
        fireEvent.click(screen.getByRole('checkbox', { name: /Session B/ }));
      }
      await click('Post as User');
      await waitFor(() => expect((message as HTMLTextAreaElement).value).toBe(''));
    }
    expect(commands.map(command => command.action)).toEqual([
      { kind: 'start', fleet_id: 'team', expected_revision: '1' },
      { kind: 'post', fleet_id: 'team', run_id: 'run-2', files: [], body: 'Board only', target: { kind: 'members', membership_ids: [] } },
      { kind: 'post', fleet_id: 'team', run_id: 'run-2', files: [], body: 'All members', target: { kind: 'all' } },
      { kind: 'post', fleet_id: 'team', run_id: 'run-2', files: [], body: 'Selected members', target: { kind: 'members', membership_ids: ['B1'] } },
    ]);
    await click('Stop All');
    fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Stop All' }));
    expect((await screen.findByText('attempt-a')).parentElement?.textContent).toContain('Interruption pending');
    expect(screen.getByText('attempt-b').parentElement?.textContent).toContain('Outcome unknown');
    expect(commands.at(-1)?.action).toEqual({ kind: 'stop', fleet_id: 'team', expected_revision: '5', interrupt: true });
    await click('Start');
    await screen.findByText('run-7');
    await click('Stop');
    fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Stop' }));
    await screen.findByText('Stopped');
    expect(commands.at(-1)?.action).toEqual({ kind: 'stop', fleet_id: 'team', expected_revision: '7', interrupt: false });
    expect(screen.queryByText('attempt-a')).toBeNull();
  } finally {
    server.client.disconnect();
  }
});

it('keeps a closing run readable and requires confirmation before active disband', async () => {
  const server = new Server();
  await server.connect();
  try {
    const fleet: Fleet = {
      name: 'Team', fleet_id: 'team', revision: '8', closing: true, run_id: 'active', max_active_members: 2, members: [], edges: [],
    };
    const commands: FleetCommand[] = [];
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: commands.length ? [] : [fleet] }));
    server.handlers.set('fleet/board', () => ({ type: 'fleet_board', page: { posts: [] } }));
    server.handlers.set('fleet/command', request => {
      if (request.method !== 'fleet/command') throw new Error(request.method);
      commands.push(request.params.command);
      return { type: 'fleet_command', outcome: { fleet_id: 'team', interruptions: [] } };
    });
    render(<FleetPage client={server.client} sessions={[]} openSession={() => {}}/>);
    await screen.findByText('Closure pending');
    await screen.findByText('No posts yet');
    expect(screen.queryByLabelText('Board message')).toBeNull();
    const disband = () => {
      fireEvent.click(screen.getByRole('button', { name: 'Fleet actions' }));
      return screen.findByRole('menuitem', { name: 'Disband Fleet' });
    };
    expect((await disband()).getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: 'Fleet actions' }));
    await waitFor(() => expect(screen.queryByRole('menuitem')).toBeNull());
    fleet.closing = false;
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await screen.findByText('Running');
    fireEvent.click(await disband());
    const dialog = within(await screen.findByRole('dialog'));
    expect(dialog.getByText(/Board and run history/)).toBeTruthy();
    expect(commands).toHaveLength(0);
    fireEvent.click(dialog.getByRole('button', { name: 'Disband Fleet' }));
    await screen.findByText('No matching fleets');
    expect(commands.map(command => command.action)).toEqual([{ kind: 'disband', fleet_id: 'team', expected_revision: '8' }]);
  } finally {
    server.client.disconnect();
  }
});

it('identifies both directions and isolated peers before removal, then refreshes without replay', async () => {
  const server = rosterServer();
  for (const id of ['C', 'D']) server.snapshots.set(id, snapshot(id));
  await server.connect();
  try {
    const sessions = ['A', 'B', 'C', 'D'].map(id => ({ ...server.summary(id), name: 'Same name' }));
    const fleet: Fleet = {
      name: 'Team', closing: false, run_id: null, fleet_id: 'team', revision: '1', max_active_members: 4,
      members: sessions.map(({ id, thread_id }) => ({ membership_id: id + '1', session_id: id, conversation_id: thread_id })),
      edges: [{ source: 'A1', target: 'B1' }, { source: 'C1', target: 'A1' }, { source: 'C1', target: 'D1' }],
    };
    const commands: FleetCommand[] = [];
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [fleet] }));
    server.handlers.set('fleet/command', request => {
      if (request.method !== 'fleet/command') throw new Error(request.method);
      commands.push(request.params.command);
      fleet.members = fleet.members.slice(1);
      fleet.edges = fleet.edges.slice(2);
      return { type: 'fleet_command', outcome: { fleet_id: 'team', membership_id: 'A1', interruptions: [] } };
    });
    render(<FleetPage client={server.client} sessions={sessions} openSession={() => {}}/>);
    fireEvent.click(await screen.findByRole('tab', { name: 'Members' }));
    const remove = (await screen.findAllByRole('button', { name: 'Remove member' }))[0]!;
    fireEvent.click(remove);
    const dialog = within(await screen.findByRole('dialog'));
    expect(dialog.getByText('A → B')).toBeTruthy();
    expect(dialog.getByText('C → A')).toBeTruthy();
    expect(dialog.getByText('B')).toBeTruthy();
    expect(dialog.queryByText('C')).toBeNull();
    expect(commands).toHaveLength(0);
    fireEvent.click(dialog.getByRole('button', { name: 'Remove member' }));
    await screen.findByText('3 / 4');
    expect(commands.map(command => command.action)).toEqual([{ kind: 'remove', fleet_id: 'team', expected_revision: '1', membership_id: 'A1' }]);
    expect(screen.getByText('Disconnected')).toBeTruthy();
  } finally {
    server.client.disconnect();
  }
});

it.each(['Remove member', 'Disconnect'])('previews the split before %s', async button => {
  const server = rosterServer();
  for (const id of ['C', 'D', 'E']) server.snapshots.set(id, snapshot(id));
  await server.connect();
  try {
    const sessions = ['A', 'B', 'C', 'D', 'E'].map(id => server.summary(id));
    const fleet: Fleet = {
      name: 'Team', closing: false, run_id: null, fleet_id: 'team', revision: '7', max_active_members: 5,
      members: sessions.map(({ id, thread_id }) => ({ membership_id: id + '1', session_id: id, conversation_id: thread_id })),
      edges: [{ source: 'A1', target: 'B1' }, { source: 'C1', target: 'A1' }, { source: 'C1', target: 'D1' }, { source: 'B1', target: 'E1' }],
    };
    const commands: FleetCommand[] = [];
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [fleet] }));
    server.handlers.set('fleet/command', request => {
      if (request.method !== 'fleet/command') throw new Error(request.method);
      commands.push(request.params.command);
      fleet.edges = fleet.edges.slice(1);
      return { type: 'fleet_command', outcome: { fleet_id: 'team', membership_id: null, interruptions: [] } };
    });
    render(<FleetPage client={server.client} sessions={sessions} openSession={() => {}}/>);
    fireEvent.click(await screen.findByRole('tab', { name: button === 'Disconnect' ? 'Connections' : 'Members' }));
    if (button === 'Disconnect') fireEvent.click(document.querySelector('.react-flow__node button')!);
    fireEvent.click((await screen.findAllByRole('button', { name: button }))[0]!);
    const dialog = within(await screen.findByRole('dialog'));
    expect(dialog.getByText('A → B')).toBeTruthy();
    expect(dialog.getByText('B, E')).toBeTruthy();
    expect(dialog.getByText(button === 'Disconnect' ? 'A, C, D' : 'C, D')).toBeTruthy();
    expect(commands).toHaveLength(0);
    if (button === 'Disconnect') {
      expect(dialog.queryByText('C → A')).toBeNull();
      fireEvent.click(dialog.getByRole('button', { name: button }));
      await waitFor(() => expect(commands).toHaveLength(1));
      expect(commands.map(command => command.action)).toEqual([
        { kind: 'set_edge', fleet_id: 'team', expected_revision: '7', source: 'A1', target: 'B1', enabled: false },
      ]);
    }
  } finally {
    server.client.disconnect();
  }
});

it('binds the selected catalog conversation and sends directed membership identities', async () => {
  const server = rosterServer();
  await server.connect();
  try {
    const sessions = ['A', 'B'].map(id => server.summary(id));
    const fleet: Fleet = {
      name: 'Review', closing: false, run_id: null, fleet_id: 'team', revision: '1', max_active_members: 2,
      members: [{ membership_id: 'one', session_id: 'A', conversation_id: server.summary('A').thread_id }],
      edges: [],
    };
    const commands: FleetCommand[] = [];
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [fleet] }));
    server.handlers.set('fleet/command', request => {
      if (request.method !== 'fleet/command') throw new Error(request.method);
      const { command } = request.params;
      commands.push(command);
      const { action } = command;
      if (action.kind === 'join') {
        fleet.members.push({ membership_id: 'two', session_id: action.session_id, conversation_id: action.conversation_id });
      } else if (action.kind === 'set_edge') {
        fleet.edges.push({ source: action.source, target: action.target });
      }
      return { type: 'fleet_command', outcome: { fleet_id: 'team', membership_id: null, interruptions: [] } };
    });
    render(<FleetPage client={server.client} sessions={sessions} openSession={() => {}}/>);
    fireEvent.click(await screen.findByRole('tab', { name: 'Members' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Add session' }));
    const dialog = within(await screen.findByRole('dialog'));
    fireEvent.click(await dialog.findByRole('button', { name: 'Add session' }));
    await screen.findByText('2 / 2');
    fireEvent.click(screen.getByRole('tab', { name: 'Connections' }));
    fireEvent.click(document.querySelector('.react-flow__node button')!);
    fireEvent.click(await screen.findByRole('button', { name: 'Connect' }));
    await screen.findByText('Sends to (1)');
    expect(commands.map(command => command.action)).toEqual([
      { kind: 'join', fleet_id: 'team', session_id: 'B', conversation_id: server.summary('B').thread_id },
      { kind: 'set_edge', fleet_id: 'team', expected_revision: '1', source: 'one', target: 'two', enabled: true },
    ]);
    expect(new Set(commands.map(command => command.command_id)).size).toBe(2);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    fireEvent.click(screen.getByRole('tab', { name: 'Members' }));
    expect(screen.getAllByText('Connected')).toHaveLength(2);
  } finally {
    server.client.disconnect();
  }
});
