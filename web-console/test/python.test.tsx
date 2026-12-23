// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react';
import type { PythonAction, PythonOutcome } from '../../protocol/app-server/v104';
import { useChecks } from '../src/app/resources/python/useChecks';
import { PythonDetail } from '../src/app/resources/python/PythonDetail';
import { argumentsFor } from '../src/app/resources/python/Trial';
import { permissionBlock } from '../src/app/resources/python/Permissions';
import PythonPage from '../src/app/resources/python/PythonPage';
import { EnvironmentManager } from '../src/app/resources/python/Environment';
import { WorkspaceAssociations } from '../src/workspaces/associations';
import { WorkspaceAuthority } from '../src/workspaces/authority';
import { cfg3Client, cfg3Host } from './cfg3-fixture';
import { cfg3Source } from './cfg3-data';
import { chooseOption, renderEditor } from './settings-harness';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});
const files = { 'server.py': 'mcp = None\n' };
async function editor(tab: string, execute: (action: PythonAction) => Promise<PythonOutcome>, create = false) {
  vi.stubGlobal(
    'Worker',
    class extends EventTarget {
      postMessage({ id }: { id: string }) {
        this.dispatchEvent(new MessageEvent('message', { data: { id, issues: [] } }));
      }
      terminate() {}
    },
  );
  const source = cfg3Source();
  const actions: PythonAction[] = [];
  await renderEditor(
    <PythonDetail
      active
      disabled={false}
      source={source}
      scope="user"
      revision="user-1"
      focus={{ name: 'sample', owner: 'user', tab, create }}
      close={() => {}}
      refresh={() => {}}
      request={async (name, owner, action) => {
        expect([name, owner]).toEqual(['sample', 'user']);
        actions.push(action);
        if (action.kind === 'read') return { kind: 'package', files, revision: 'r1' };
        if (action.kind === 'status') return { kind: 'environment', ready: true, python: '3.12', obsolete: '0' };
        return execute(action);
      }}
    />,
    { source, context: source },
  );
  return actions;
}

it('requires explicit inspection, sends typed arguments, reports failure and cancels the active invocation', async () => {
  let finish: ((result: PythonOutcome) => void) | undefined;
  let runs = 0;
  const actions = await editor('trial', async action => {
    if (action.kind === 'inspect')
      return { kind: 'tools', tools: [{ name: 'sum', input_schema: { properties: { amounts: { type: 'array' } } } }] };
    if (action.kind === 'run') {
      if (!runs++) throw new Error('server.py:1: Invalid order\nserver.py:1 in test');
      if (runs === 3) return { kind: 'output', output: 'sum=3' };
      return new Promise(resolve => {
        finish = resolve;
      });
    }
    if (action.kind === 'cancel') finish?.({ kind: 'cancelled' });
    return { kind: 'cancelled' };
  });
  const load = await screen.findByRole('button', { name: 'Load tools' });
  await waitFor(() => expect(load.hasAttribute('disabled')).toBe(false));
  expect(actions.map(action => action.kind)).not.toContain('inspect');
  fireEvent.click(load);
  fireEvent.change(await screen.findByLabelText('amounts'), { target: { value: '[1,2]' } });
  const run = screen.getByRole('button', { name: 'Run' });
  fireEvent.click(run);
  await screen.findByText(/Invalid order/);
  fireEvent.click(run);
  const stop = await screen.findByRole('button', { name: 'Stop' });
  const request = actions.filter(action => action.kind === 'run').at(-1);
  expect(request).toMatchObject({ tool: 'sum', arguments: { amounts: [1, 2] }, revision: 'r1' });
  fireEvent.click(stop);
  await screen.findByText('Stopped');
  fireEvent.click(run);
  await screen.findByText('sum=3');
  expect(actions).toContainEqual({ kind: 'cancel', token: request?.token });
});

it('saves invocation permissions with the package revision independently of exposure', async () => {
  const actions = await editor('permissions', async action => {
    if (action.kind !== 'save') throw new Error(action.kind);
    return { kind: 'package', files: action.files, revision: 'r2' };
  });
  await screen.findByText('permissions.toml');
  await chooseOption('Plan', 'Deny');
  fireEvent.click(screen.getAllByRole('button', { name: 'Save' })[0]);
  await waitFor(() =>
    expect(actions).toContainEqual({
      kind: 'save',
      revision: 'r1',
      files: { ...files, 'permissions.toml': '[permissions]\nplan = "deny"\nautomatic = "default"\nfull_access = "default"\n' },
    }),
  );
});

it('keeps tool overrides intact and leaves custom permission syntax to the raw editor', () => {
  const rest = '\n[tools.check]\npermissions = { plan = "deny" }\n';
  expect(permissionBlock('[permissions]\nplan = "deny"\nautomatic = "default"\nfull_access = "default"\n' + rest)?.rest).toBe(rest);
  expect(permissionBlock('permissions = { plan = "deny" }')).toBeUndefined();
});

it('validates JSON arguments and omits unset optional values', () => {
  const schema = { properties: { name: { type: 'string' }, count: { type: 'integer' }, enabled: { type: 'boolean' } } };
  expect(argumentsFor(schema, { name: 'foo', enabled: 'false' })).toEqual({ name: 'foo', enabled: false });
  expect(() => argumentsFor(schema, { count: '0.5' })).toThrow();
  expect(() => argumentsFor(null, { json: '[]' })).toThrow();
});

it('checks only changed Python files and stops the worker when hidden', async () => {
  const sent: Record<string, string>[] = [];
  const terminate = vi.fn();
  vi.stubGlobal(
    'Worker',
    class extends EventTarget {
      postMessage({ id, files }: { id: string; files: Record<string, string> }) {
        sent.push(files);
        this.dispatchEvent(new MessageEvent('message', { data: { id, issues: [] } }));
      }
      terminate = terminate;
    },
  );
  const initial = { ...files, 'helper.py': 'a=1', 'permissions.toml': '' };
  const { rerender, result } = renderHook(({ files, active }) => useChecks(files, active), {
    initialProps: { files: initial, active: true },
  });
  await waitFor(() => expect(result.current?.issues).toEqual([]));
  rerender({ files: { ...initial, 'helper.py': 'a=2' }, active: true });
  await waitFor(() => expect(result.current?.issues).toEqual([]));
  expect(sent).toEqual([{ ...files, 'helper.py': 'a=1' }, { 'helper.py': 'a=2' }]);
  rerender({ files: initial, active: false });
  expect(terminate).toHaveBeenCalledOnce();
});

it('requires an explicit revision review after a rejected package write', async () => {
  const actions = await editor('permissions', async () => {
    throw new Error('stale revision');
  });
  await screen.findByText('permissions.toml');
  await chooseOption('Plan', 'Deny');
  const save = screen.getAllByRole('button', { name: 'Save' })[0];
  fireEvent.click(save);
  await screen.findByText(/stale revision/);
  expect(save.hasAttribute('disabled')).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
  fireEvent.click(await screen.findByRole('button', { name: 'Keep draft' }));
  expect(actions.map(action => action.kind)).toEqual(['read', 'save', 'read']);
  expect(save.hasAttribute('disabled')).toBe(false);
});

it('retries a failed create without changing the draft into an overwrite', async () => {
  let attempts = 0;
  const actions = await editor(
    'permissions',
    async () => {
      if (!attempts++) throw new Error('Resource temporarily unavailable');
      return { kind: 'package', files, revision: 'r2' };
    },
    true,
  );
  await screen.findByText('permissions.toml');
  const save = screen.getAllByRole('button', { name: 'Save' })[0];
  fireEvent.click(save);
  await screen.findByText(/Resource temporarily unavailable/);
  await chooseOption('Plan', 'Deny');
  fireEvent.click(save);
  await waitFor(() => expect(actions.filter(a => a.kind === 'save').map(a => a.revision)).toEqual([null, null]));
});

it('refuses numeric arguments that would be silently rounded or converted to null', () => {
  expect(() => argumentsFor({ properties: { id: { type: 'integer' } } }, { id: '9007199254740993' })).toThrow();
  expect(() => argumentsFor({}, { json: '{"nested":[1e999]}' })).toThrow();
});

it('reloads the open environment manager after a reconnect', async () => {
  let name = 'initial';
  const subject = cfg3Client(async op => {
    if (op.method !== 'python/workbench') return;
    if (op.params.action.kind === 'list')
      return {
        type: 'python_workbench',
        result: {
          kind: 'names',
          names: op.params.scope === 'workspace' ? [name] : [],
        },
      };
    return { type: 'python_workbench', result: { kind: 'environment', python: '3.12', ready: true, obsolete: '0' } };
  });
  const host = cfg3Host(subject);
  const authority = new WorkspaceAuthority(host);
  const associations = new WorkspaceAssociations(subject.client, authority);
  render(<PythonPage visible initialWorkspace="A" {...{ host, authority, associations }} client={subject.client} />);
  await screen.findByRole('button', { name });
  fireEvent.click(screen.getByRole('button', { name: 'Manage environments' }));
  await screen.findByRole('heading', { name: 'Manage environments' });
  name = 'reconnected';
  act(() => subject.publish({ generation: 2 }));
  await screen.findByRole('button', { name });
  expect(screen.queryByRole('button', { name: 'initial' })).toBeNull();
  expect(screen.getByRole('heading', { name: 'Manage environments' })).toBeTruthy();
});

it('clamps a shrinking environment list and reads the new owner of the same name', async () => {
  const surface = (entries: { name: string; owner: 'user' | 'workspace' }[]) => (
    <EnvironmentManager
      active
      entries={entries}
      open={() => {}}
      request={async (_, owner) => ({
        kind: 'environment',
        ready: true,
        python: '3.12',
        obsolete: '0',
        bytes: owner === 'user' ? '1048576' : '2097152',
      })}
    />
  );
  const { rerender } = render(surface(Array.from({ length: 13 }, (_, i) => ({ name: 'tool' + i, owner: 'workspace' }))));
  fireEvent.click(screen.getByRole('button', { name: 'Read next page' }));
  await screen.findByRole('button', { name: 'tool12' });
  rerender(surface([{ name: 'tool0', owner: 'workspace' }]));
  await screen.findByText(/2.0 MB/);
  rerender(surface([{ name: 'tool0', owner: 'user' }]));
  expect(screen.queryByText(/2.0 MB/)).toBeNull();
  await screen.findByText(/1.0 MB/);
});

it('retries a failed Stop delivery with the same token until the operation settles', async () => {
  let finish: ((outcome: PythonOutcome) => void) | undefined;
  let attempts = 0;
  const actions = await editor('trial', async action => {
    if (action.kind === 'inspect')
      return new Promise(resolve => {
        finish = resolve;
      });
    if (action.kind === 'cancel' && ++attempts === 1) throw new Error('Stop delivery failed');
    finish?.({ kind: 'cancelled' });
    return { kind: 'cancelled' };
  });
  const load = await screen.findByRole('button', { name: 'Load tools' });
  await waitFor(() => expect(load.hasAttribute('disabled')).toBe(false));
  fireEvent.click(load);
  const stop = await screen.findByRole('button', { name: 'Stop' });
  fireEvent.click(stop);
  await screen.findByText(/Stop delivery failed/);
  expect(stop.hasAttribute('disabled')).toBe(false);
  fireEvent.click(stop);
  await screen.findByText('Stopped');
  expect(screen.queryByText(/Stop delivery failed/)).toBeNull();
  const token = actions.find(action => action.kind === 'inspect')?.token;
  expect(actions.filter(action => action.kind === 'cancel')).toEqual([
    { kind: 'cancel', token },
    { kind: 'cancel', token },
  ]);
});

it('ignores a late Stop rejection after a newer operation has started', async () => {
  let finish: ((result: PythonOutcome) => void) | undefined;
  let reject: ((error: Error) => void) | undefined;
  await editor('trial', async action => {
    if (action.kind === 'cancel')
      return new Promise((_, fail) => {
        reject = fail;
      });
    return new Promise(resolve => {
      finish = resolve;
    });
  });
  const load = await screen.findByRole('button', { name: 'Load tools' });
  await waitFor(() => expect(load.hasAttribute('disabled')).toBe(false));
  fireEvent.click(load);
  fireEvent.click(await screen.findByRole('button', { name: 'Stop' }));
  await act(async () => finish?.({ kind: 'cancelled' }));
  fireEvent.click(load);
  const next = await screen.findByRole('button', { name: 'Stop' });
  await act(async () => reject?.(new Error('Old Stop delivery failed')));
  expect(screen.queryByText(/Old Stop delivery failed/)).toBeNull();
  expect(next.isConnected && !next.hasAttribute('disabled')).toBe(true);
  await act(async () => finish?.({ kind: 'cancelled' }));
});
