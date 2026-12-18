// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, renderHook, screen, waitFor } from '@testing-library/react';
import type { PythonAction, PythonOutcome } from '../../protocol/app-server/v100';
import { useChecks } from '../src/app/resources/python/useChecks';
import { PythonDetail } from '../src/app/resources/python/PythonDetail';
import { argumentsFor } from '../src/app/resources/python/Trial';
import { permissionBlock } from '../src/app/resources/python/Permissions';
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
  const actions = await editor('permissions', async () => {
    if (!attempts++) throw new Error('Resource temporarily unavailable');
    return { kind: 'package', files, revision: 'r2' };
  }, true);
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
