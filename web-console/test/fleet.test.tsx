import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import type { Fleet, FleetCommand } from '../../protocol/app-server/v101';
import { FleetPage } from '../src/app/FleetPage';
import { Server, snapshot } from './fixture';

afterEach(cleanup);

it('identifies both directions and isolated peers before removal, then refreshes without replay', async () => {
  const server = new Server();
  for (const id of ['C', 'D']) server.snapshots.set(id, snapshot(id));
  await server.connect();
  try {
    const sessions = ['A', 'B', 'C', 'D'].map(id => ({ ...server.summary(id), name: 'Same name' }));
    const fleet: Fleet = {
      name: 'Team', fleet_id: 'team', revision: '1', max_active_members: 4,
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
      return { type: 'fleet_command', outcome: { fleet_id: 'team', membership_id: 'A1' } };
    });
    render(<FleetPage client={server.client} sessions={sessions} openSession={() => {}}/>);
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
  const server = new Server();
  for (const id of ['C', 'D', 'E']) server.snapshots.set(id, snapshot(id));
  await server.connect();
  try {
    const sessions = ['A', 'B', 'C', 'D', 'E'].map(id => server.summary(id));
    const fleet: Fleet = {
      name: 'Team', fleet_id: 'team', revision: '7', max_active_members: 5,
      members: sessions.map(({ id, thread_id }) => ({ membership_id: id + '1', session_id: id, conversation_id: thread_id })),
      edges: [{ source: 'A1', target: 'B1' }, { source: 'C1', target: 'A1' }, { source: 'C1', target: 'D1' }, { source: 'B1', target: 'E1' }],
    };
    const commands: FleetCommand[] = [];
    server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [fleet] }));
    server.handlers.set('fleet/command', request => {
      if (request.method !== 'fleet/command') throw new Error(request.method);
      commands.push(request.params.command);
      fleet.edges = fleet.edges.slice(1);
      return { type: 'fleet_command', outcome: { fleet_id: 'team', membership_id: null } };
    });
    render(<FleetPage client={server.client} sessions={sessions} openSession={() => {}}/>);
    fireEvent.click((await screen.findAllByText('Outgoing connections (1)'))[0]!);
    fireEvent.click(screen.getAllByRole('button', { name: button })[0]!);
    const dialog = within(await screen.findByRole('dialog'));
    expect(dialog.getByText('A → B')).toBeTruthy();
    expect(dialog.getByText('B, E')).toBeTruthy();
    expect(dialog.getByText(button === 'Disconnect' ? 'A, C, D' : 'C, D')).toBeTruthy();
    expect(commands).toHaveLength(0);
    if (button === 'Disconnect') {
      expect(dialog.queryByText('C → A')).toBeNull();
      fireEvent.click(dialog.getByRole('button', { name: button }));
      await screen.findByText('Outgoing connections (1)');
      expect(commands.map(command => command.action)).toEqual([
        { kind: 'set_edge', fleet_id: 'team', expected_revision: '7', source: 'A1', target: 'B1', enabled: false },
      ]);
    }
  } finally {
    server.client.disconnect();
  }
});

it('binds the selected catalog conversation and sends directed membership identities', async () => {
  const server = new Server();
  await server.connect();
  try {
    const sessions = ['A', 'B'].map(id => server.summary(id));
    const fleet: Fleet = {
      name: 'Review', fleet_id: 'team', revision: '1', max_active_members: 2,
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
      return { type: 'fleet_command', outcome: { fleet_id: 'team', membership_id: null } };
    });
    render(<FleetPage client={server.client} sessions={sessions} openSession={() => {}}/>);
    fireEvent.click(await screen.findByRole('button', { name: 'Add session' }));
    const dialog = within(await screen.findByRole('dialog'));
    fireEvent.click(await dialog.findByRole('button', { name: 'Add session' }));
    await screen.findByText('2 / 2');
    fireEvent.click(screen.getAllByText('Outgoing connections (0)')[0]!);
    fireEvent.click(within(screen.getAllByRole('listitem')[0]!).getByRole('button', { name: 'Connect' }));
    await screen.findByText('Outgoing connections (1)');
    expect(commands.map(command => command.action)).toEqual([
      { kind: 'join', fleet_id: 'team', session_id: 'B', conversation_id: server.summary('B').thread_id },
      { kind: 'set_edge', fleet_id: 'team', expected_revision: '1', source: 'one', target: 'two', enabled: true },
    ]);
    expect(new Set(commands.map(command => command.command_id)).size).toBe(2);
    expect(screen.getAllByText('Connected')).toHaveLength(2);
  } finally {
    server.client.disconnect();
  }
});
