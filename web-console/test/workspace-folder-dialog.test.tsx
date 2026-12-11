import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { WorkspaceFolderDialog } from '../src/workspaces/WorkspaceFolderDialog';
import { WorkspaceHostError, type ClientDirectory, type ProductHostWorkspaces } from '../shared/workspaces/host';

const scope = { authorityId: 'host', endpoint: 'ws://localhost/' };
const home = '/client';
const listing = (path: string): ClientDirectory => ({ path, home, breadcrumbs: path === '/' ? ['/'] : ['/', path], truncated: false, entries: [], hidden_count: 0 });
const error = (kind: string, uncertain = false) => new WorkspaceHostError('Native diagnostic', kind, uncertain);

function mount(list = vi.fn<NonNullable<ProductHostWorkspaces['listClientDirectory']>>(async (_scope, path) => listing(path))) {
  const host = {
    workspaceBrowseInfo: async () => ({ environment_id: 'machine', home, cwd: '/', roots: ['/'], capabilities: ['browse-directories'] }),
    listClientDirectory: list,
    createClientDirectory: vi.fn<NonNullable<ProductHostWorkspaces['createClientDirectory']>>(),
    registerClientWorkspace: vi.fn(async () => 'workspace-id'),
  };
  const close = vi.fn(), added = vi.fn(async () => true);
  render(<WorkspaceFolderDialog host={host as unknown as ProductHostWorkspaces} scope={scope} close={close} added={added} />);
  return { host, close, added };
}
const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const pathInput = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Absolute path' });
function navigate(path: string) { fireEvent.change(pathInput(), { target: { value: path } }); click('Go'); }

afterEach(cleanup);

it('reports every hidden match and explains a truncated hidden-only listing', async () => {
  mount(vi.fn(async () => ({ ...listing(home), truncated: true, hidden_count: 1200,
    entries: [{ name: '.hidden', hidden: true, symlink: false }] })));
  await screen.findByText('Only hidden folders match');
  fireEvent.click(screen.getByRole('checkbox', { name: 'Show hidden (1200)' }));
  expect(screen.getByRole('button', { name: '.hidden' })).toBeTruthy();
});

it('submits a Unix directory name containing a backslash', async () => {
  const { host } = mount();
  await screen.findByRole('list', { name: home });
  const name = 'one\\two';
  host.createClientDirectory.mockResolvedValueOnce(home + '/' + name);
  click('New folder');
  fireEvent.change(screen.getByRole('textbox', { name: 'Folder name' }), { target: { value: name } });
  click('Create folder');
  await screen.findByRole('list', { name: home + '/' + name });
  expect(host.createClientDirectory).toHaveBeenCalledWith(scope, home, name, expect.any(AbortSignal));
});

it('displays the Client’s invalid-name response for a backslash', async () => {
  const { host } = mount();
  await screen.findByRole('list', { name: home });
  const name = 'one\\two';
  host.createClientDirectory.mockRejectedValueOnce(error('invalid'));
  click('New folder');
  const input = screen.getByRole<HTMLInputElement>('textbox', { name: 'Folder name' });
  fireEvent.change(input, { target: { value: name } });
  click('Create folder');
  expect((await screen.findByRole('alert')).textContent).toBe('Enter a valid absolute path or single folder name.');
  expect(host.createClientDirectory).toHaveBeenCalledWith(scope, home, name, expect.any(AbortSignal));
  expect(input.value).toBe(name);
  expect(screen.getByRole('list', { name: home })).toBeTruthy();
});

it('keeps the last successful directory after a failure and ignores older replies', async () => {
  let older!: (value: ClientDirectory) => void;
  const list = vi.fn<NonNullable<ProductHostWorkspaces['listClientDirectory']>>(async (_scope, path) => {
    if (path === '/missing') throw error('not-found');
    if (path === '/slow') return new Promise(resolve => { older = resolve; });
    return listing(path);
  });
  mount(list);
  await screen.findByRole('list', { name: home });
  navigate('/slow'); navigate('/new');
  await screen.findByRole('list', { name: '/new' });
  await act(async () => older(listing('/slow')));
  expect(pathInput().value).toBe('/new');
  expect(list.mock.calls.find(([, path]) => path === '/slow')?.[3]?.aborted).toBe(true);
  navigate('/missing');
  expect((await screen.findByRole('alert')).textContent).toBe('The folder does not exist.');
  expect(screen.getByRole('list', { name: '/new' })).toBeTruthy();
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add folder' }).disabled).toBe(true);
});

it('checks an uncertain mkdir before retrying, then registers the new directory', async () => {
  const list = vi.fn<NonNullable<ProductHostWorkspaces['listClientDirectory']>>(async (_scope, path) => listing(path));
  const { host, close, added } = mount(list);
  await screen.findByRole('list', { name: home });
  host.createClientDirectory.mockRejectedValueOnce(error('unavailable', true));
  list.mockRejectedValueOnce(error('unavailable'));
  click('New folder');
  fireEvent.change(screen.getByRole('textbox', { name: 'Folder name' }), { target: { value: 'new' } });
  click('Create folder');
  await screen.findByRole('alert');
  click('Check folder');
  await screen.findByRole('list', { name: '/client/new' });
  expect(host.createClientDirectory).toHaveBeenCalledTimes(1);
  click('Add folder');
  await waitFor(() => expect(added).toHaveBeenCalledWith('workspace-id', expect.any(AbortSignal)));
  expect(host.registerClientWorkspace).toHaveBeenCalledWith(scope, '/client/new', undefined, expect.any(AbortSignal));
  await waitFor(() => expect(close).toHaveBeenCalledTimes(1));
});

it('cancels the current listing on close', async () => {
  const list = vi.fn<NonNullable<ProductHostWorkspaces['listClientDirectory']>>(async (_scope, path) => {
    if (path === '/slow') return new Promise(() => {});
    return listing(path);
  });
  const { close } = mount(list);
  await screen.findByRole('list', { name: home });
  navigate('/slow');
  expect(list.mock.lastCall?.[1]).toBe('/slow');
  const signal = list.mock.lastCall?.[3];
  expect(signal?.aborted).toBe(false);
  click('Close dialog');
  expect(signal?.aborted).toBe(true);
  expect(close).toHaveBeenCalledTimes(1);
});
