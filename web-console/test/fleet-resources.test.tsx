import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { Request } from '../../protocol/app-server/v104';
import { FleetPage } from '../src/app/FleetPage';
import type { ResourceRow } from '../src/app/fleet-resources';
import { WorkspaceAssociations } from '../src/workspaces/associations';
import { WorkspaceAuthority } from '../src/workspaces/authority';
import { WorkspaceHostError, type ProductHostWorkspaces } from '../shared/workspaces/host';
import { RpcFailure } from '../src/client/errors';
import { chooseCossOption } from './coss-select';
import { endpoint, Server } from './fixture';

afterEach(cleanup);

const origin = (fleet: string, fleet_name: string, creator: string, creator_name: string) => ({
  id: `origin-${fleet}-${creator}`, operation_id: 'op', fleet_id: fleet, fleet_name, creator_id: creator, creator_name, creator_session: creator, created_at_ms: "1",
});
const seed = (): ResourceRow[] => [
  { kind: 'session', id: 'planner', name: 'Planner', workspace_id: 'scratch', origin: origin('alpha', 'Alpha', 'root-1', 'Root One'), current_fleet_id: null, blocked: null, revision: 'p1' },
  { kind: 'session', id: 'builder', name: 'Builder', workspace_id: 'workspace-a', origin: origin('beta', 'Beta', 'root-2', 'Root Two'), current_fleet_id: 'team', blocked: 'Remove the Session from its Fleet first', revision: null },
  { kind: 'session', id: 'notes', name: 'Notes', workspace_id: null, origin: null, current_fleet_id: null, blocked: null, revision: 'n1' },
  { kind: 'workspace', id: 'scratch', name: 'Scratch', workspace_id: 'scratch', origin: origin('alpha', 'Alpha', 'root-2', 'Root Two'), current_fleet_id: null, blocked: null, revision: null },
  { kind: 'workspace', id: 'foreign', name: 'Foreign', workspace_id: 'foreign', origin: null, current_fleet_id: null, blocked: null, revision: null },
];

async function mount() {
  const server = new Server();
  let rows = seed();
  let readFailure: Error | undefined;
  const deleted: string[] = [];
  server.handlers.set('fleet/list', () => ({ type: 'fleets', fleets: [{ fleet_id: 'team', name: 'Team', revision: '1', closing: false, run_id: null, max_active_members: 2, members: [], edges: [] }] }));
  server.handlers.set('fleet/board', () => ({ type: 'fleet_board', page: { posts: [] } }));
  server.handlers.set('fleet/card', () => ({ type: 'fleet_card', result: { peers: [] } }));
  server.handlers.set('fleet/task', () => ({ type: 'fleet_task', result: { kind: 'list', tasks: [] } }));
  server.handlers.set('fleet/resources', request => {
    if (request.method !== 'fleet/resources') throw new Error(request.method);
    if (readFailure) throw readFailure;
    const start = request.params.after === null ? 0 : 3;
    return { type: 'fleet_resources', page: { items: rows.slice(start, start + 3), next: start === 0 && rows.length > 3 ? 'page-2' : null } };
  });
  server.handlers.set('fleet/cleanupSession', request => {
    if (request.method !== 'fleet/cleanupSession') throw new Error(request.method);
    const { session_id, expected_target_revision } = request.params;
    const row = rows.find(item => item.kind === 'session' && item.id === session_id);
    if (!row) return { type: 'deletion', result: { status: 'not_found', session_id } };
    if (row.revision !== expected_target_revision) return { type: 'deletion', result: { status: 'stale', session_id } };
    rows = rows.filter(item => item !== row);
    return { type: 'deletion', result: { status: 'deleted', session_id } };
  });
  const host: ProductHostWorkspaces = {
    ...server.workspaceHost,
    listWorkspaces: async () => ({ authorityId: 'fixture-host', endpoint, workspaceManagement: true, workspaces: [
      { id: 'workspace-a', displayName: 'Workspace A', location: '/workspace', displayPath: '/workspace' },
      ...rows.some(row => row.id === 'scratch' && row.kind === 'workspace') ? [{ id: 'scratch', displayName: 'Scratch', location: '/m/scratch', displayPath: '/m/scratch', managed: { operationId: 'op' } }] : [],
      { id: 'foreign', displayName: 'Foreign', location: '/foreign', displayPath: '/foreign' },
    ] }),
    deleteManagedWorkspace: async (_scope, id) => {
      deleted.push(id);
      if (id !== 'scratch') throw new WorkspaceHostError('Not managed', 'invalid');
      rows = rows.filter(row => row.id !== id);
    },
  };
  await server.connect();
  const authority = new WorkspaceAuthority(host);
  await authority.observe();
  const associations = new WorkspaceAssociations(server.client, authority);
  const stop = associations.start();
  const original = server.client.request.bind(server.client);
  const requests = vi.spyOn(server.client, 'request');
  render(<FleetPage client={server.client} sessions={[]} openSession={() => {}} workspaces={{ host, associations }}/>);
  fireEvent.click(await screen.findByRole('button', { name: 'Retained resources' }));
  const list = await screen.findByRole('region', { name: 'Retained resources' });
  await within(list).findByText('Foreign');
  const writes = () => requests.mock.calls.map(([request]) => request as Request).filter(request => request.method === 'fleet/cleanupSession');
  return {
    list, writes, deleted, requests, original,
    set rows(value: ResourceRow[]) { rows = value; }, get rows() { return rows; },
    failReads(error?: Error) { readFailure = error; },
    dispose() { stop(); server.client.disconnect(); },
  };
}

/** Names in the Sessions group, then the Managed Workspaces group. */
const visibleNames = (list: HTMLElement) => ['Sessions', 'Managed Workspaces'].flatMap(group => {
  const section = within(list).queryByRole('region', { name: new RegExp(`^${group}`) });
  return section ? within(section).getAllByRole('listitem').map(item => within(item).getAllByText(/./)[0]!.textContent) : [];
});
const results = () => within(screen.getByRole('list', { name: 'Cleanup results' }));

it('reaches every Root’s retained resources and filters origin Fleet, creator, membership and Workspace independently', async () => {
  const subject = await mount();
  try {
    let { list } = subject;
    expect(visibleNames(list)).toEqual(['Planner', 'Builder', 'Notes', 'Scratch', 'Foreign']);
    expect(within(list).queryByText(/planner|origin-|workspace-a|p1/)).toBeNull();
    fireEvent.click(within(list).getByRole('button', { name: 'Open Fleet' }));
    await screen.findByRole('tab', { name: 'Board' });
    fireEvent.click(screen.getByRole('button', { name: 'Retained resources' }));
    await within(await screen.findByRole('region', { name: 'Retained resources' })).findByText('Foreign');
    list = screen.getByRole('region', { name: 'Retained resources' });
    fireEvent.change(within(list).getByRole('searchbox', { name: 'Search by name or ID' }), { target: { value: 'build' } });
    expect(visibleNames(list)).toEqual(['Builder']);
    fireEvent.change(within(list).getByRole('searchbox', { name: 'Search by name or ID' }), { target: { value: 'scr' } });
    expect(visibleNames(list)).toEqual(['Scratch']);
    fireEvent.change(within(list).getByRole('searchbox', { name: 'Search by name or ID' }), { target: { value: '' } });
    expect(within(list).getByText('Created by Root One in Alpha')).toBeTruthy();
    expect(within(list).getByText('Member of Team')).toBeTruthy();
    expect(within(list).getByText('Remove the Session from its Fleet first')).toBeTruthy();
    expect(within(list).getByText('This Host cannot delete this managed Workspace.')).toBeTruthy();
    const box = (name: string) => within(list).getByRole('checkbox', { name: `Select ${name}` });
    expect(box('Builder').hasAttribute('data-disabled')).toBe(true);
    expect(box('Foreign').hasAttribute('data-disabled')).toBe(true);
    expect(box('Planner').hasAttribute('data-disabled')).toBe(false);

    await chooseCossOption(screen.getByRole('combobox', { name: 'Created by' }), 'Root Two');
    expect(visibleNames(list)).toEqual(['Builder', 'Scratch']);
    await chooseCossOption(screen.getByRole('combobox', { name: 'Created in Fleet' }), 'Alpha');
    expect(visibleNames(list)).toEqual(['Scratch']);
    await chooseCossOption(screen.getByRole('combobox', { name: 'Created by' }), 'Any creator');
    expect(visibleNames(list)).toEqual(['Planner', 'Scratch']);
    await chooseCossOption(screen.getByRole('combobox', { name: 'Workspace' }), 'Scratch');
    expect(visibleNames(list)).toEqual(['Planner', 'Scratch']);
    await chooseCossOption(screen.getByRole('combobox', { name: 'Created in Fleet' }), 'No origin Fleet');
    await screen.findByText('No resources match these filters');
    await chooseCossOption(screen.getByRole('combobox', { name: 'Created in Fleet' }), 'Any origin Fleet');
    await chooseCossOption(screen.getByRole('combobox', { name: 'Workspace' }), 'Any Workspace');
    await chooseCossOption(screen.getByRole('combobox', { name: 'Current membership' }), 'In a Fleet');
    expect(visibleNames(screen.getByRole('region', { name: 'Retained resources' }))).toEqual(['Builder']);
    await chooseCossOption(screen.getByRole('combobox', { name: 'Current membership' }), 'Not in a Fleet');
    await chooseCossOption(screen.getByRole('combobox', { name: 'Created by' }), 'Created directly');
    expect(visibleNames(screen.getByRole('region', { name: 'Retained resources' }))).toEqual(['Notes', 'Foreign']);
    expect(subject.writes()).toHaveLength(0);
  } finally { subject.dispose(); }
});

it('previews the exact selection, reports each item and reconciles lost replies by reading again before an explicit retry', async () => {
  const subject = await mount();
  try {
    const { list, original } = subject;
    subject.requests.mockImplementation(async (...args: Parameters<typeof original>) => {
      const [request] = args;
      if (request.method === 'fleet/cleanupSession' && subject.writes().length <= 2) {
        if (request.params.session_id === 'notes') await original(...args);
        throw new Error('Lost reply');
      }
      return original(...args);
    });
    for (const name of ['Planner', 'Notes', 'Scratch']) fireEvent.click(within(list).getByRole('checkbox', { name: `Select ${name}` }));
    fireEvent.click(screen.getByRole('button', { name: 'Review cleanup (3)' }));
    const dialog = await screen.findByRole('dialog');
    const preview = within(within(dialog).getByRole('list', { name: 'Items to delete' }));
    expect(preview.getAllByRole('listitem').map(item => item.textContent)).toEqual([
      'Session · Planner', 'Session · Notes', 'Workspace · Scratch',
    ]);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Delete 3' }));
    await waitFor(() => expect(results().getAllByRole('listitem')).toHaveLength(3));
    await waitFor(() => expect(results().getByText('Not deleted · can retry')).toBeTruthy());
    const outcome = (name: string) => results().getAllByRole('listitem').find(item => item.textContent?.includes(name))!.textContent;
    expect(outcome('Notes')).toContain('Deleted');
    expect(outcome('Scratch')).toContain('Deleted');
    expect(outcome('Planner')).toContain('Lost reply');
    expect(subject.writes()).toHaveLength(2);
    expect(subject.deleted).toEqual(['scratch']);
    expect(visibleNames(screen.getByRole('region', { name: 'Retained resources' }))).toEqual(['Planner', 'Builder', 'Foreign']);

    fireEvent.click(screen.getByRole('button', { name: 'Review retry (1)' }));
    const retry = await screen.findByRole('dialog');
    expect(within(within(retry).getByRole('list', { name: 'Items to delete' })).getAllByRole('listitem').map(item => item.textContent))
      .toEqual(['Session · Planner']);
    fireEvent.click(within(retry).getByRole('button', { name: 'Delete 1' }));
    await waitFor(() => expect(outcome('Planner')).toContain('Deleted'));
    expect(subject.writes().map(request => request.params)).toEqual([
      { session_id: 'planner', expected_target_revision: 'p1' },
      { session_id: 'notes', expected_target_revision: 'n1' },
      { session_id: 'planner', expected_target_revision: 'p1' },
    ]);
    expect(subject.deleted).toEqual(['scratch']);
  } finally { subject.dispose(); }
});

it('keeps an unknown outcome locked until a successful read, and asks for review when the item changed', async () => {
  const subject = await mount();
  try {
    const { list, original } = subject;
    subject.requests.mockImplementation(async (...args: Parameters<typeof original>) => {
      if (args[0].method === 'fleet/cleanupSession' && subject.writes().length === 1) {
        subject.failReads(new RpcFailure({ code: -32000, message: 'Read unavailable' }));
        throw new Error('Lost reply');
      }
      return original(...args);
    });
    fireEvent.click(within(list).getByRole('checkbox', { name: 'Select Planner' }));
    fireEvent.click(screen.getByRole('button', { name: 'Review cleanup (1)' }));
    fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Delete 1' }));
    await screen.findByText('Outcome unknown');
    await screen.findByText(/Read unavailable/);
    expect(screen.getByText(/Some outcomes are unknown and nothing was retried/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: /Review retry/ })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Clear settled results' }));
    expect(screen.getByText('Outcome unknown')).toBeTruthy();

    subject.failReads();
    subject.rows = subject.rows.map(row => row.id === 'planner' ? { ...row, revision: 'p2' } : row);
    fireEvent.click(screen.getByRole('button', { name: 'Refresh retained resources' }));
    await screen.findByText('Changed · review again');
    expect(screen.queryByRole('button', { name: /Review retry/ })).toBeNull();
    const box = within(screen.getByRole('region', { name: 'Retained resources' })).getByRole('checkbox', { name: 'Select Planner' });
    expect(box.hasAttribute('data-disabled')).toBe(false);
    expect(subject.writes()).toHaveLength(1);
  } finally { subject.dispose(); }
});
