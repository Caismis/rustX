// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { PluginInventoryPage, PluginRef, SessionPluginOverride } from '../../protocol/app-server/v104';
import { SessionPlugins } from '../src/app/resources/plugins/SessionPlugins';
import { cfg3Client, cfg3Session } from './cfg3-fixture';

afterEach(cleanup);
const otherSession = 'ses_00000000-0000-7000-8000-000000000002';
const ref: PluginRef = { source: { scope: 'workspace', authority: 'workspace/one', binding: 'cad' }, name: 'cad', release: { kind: 'version', version: '2.0.0' }, refresh: 'generation-2' };

function setup({ delay = false } = {}) {
  let revision = 7;
  let choice: SessionPluginOverride | null = null;
  let applied = false;
  let finishWrite = () => {};
  const subject = cfg3Client(async op => {
    if (op.method === 'plugin/list') {
      const { target, section } = op.params;
      if (target.kind !== 'session') throw Error('Expected Session authority');
      const local = target.session_id === cfg3Session ? choice : null;
      const page: PluginInventoryPage = { target, authority: 'client', revision: String(revision), diagnostics: [],
        session: { session_id: target.session_id, settings_revision: revision },
        data: section === 'references' ? [{ kind: 'reference', item: ref }] : [{ kind: 'entry', item: {
          binding: 'cad', relationship: local?.kind === 'disabled' ? 'disabled' : local ? 'override' : 'inherited',
          owner: local ? 'session' : 'workspace', desired_enabled: local?.kind !== 'disabled', shadowed_scopes: [],
          skill_count: 1, mcp_count: 1, diagnostics: [], effective_ref: ref, local_override: local,
          application: { state: local ? applied ? 'applied' : 'pending' : 'saved', applied_to_session: !!local && applied },
        }}],
      };
      return { type: 'plugins', page };
    }
    if (op.method === 'session/inputsWrite') {
      if (delay) await new Promise<void>(resolve => { finishWrite = resolve; });
      choice = op.params.plugin_edit?.value ?? null;
      return { type: 'session_inputs_written', revision: ++revision };
    }
  });
  const view = render(<SessionPlugins client={subject.client} sessionId={cfg3Session} />);
  return { ...subject, view, adopt: () => { applied = true; }, finishWrite: () => finishWrite() };
}

const override = () => screen.getByRole('combobox', { name: 'Plugin override for cad' }) as HTMLSelectElement;
const save = () => screen.getByRole('button', { name: 'Save Session choice' }) as HTMLButtonElement;
async function picker() {
  fireEvent.click(await screen.findByRole('button', { name: 'cad' }));
  return await screen.findByRole('option', { name: 'Use Workspace installation · 2.0.0' }) as HTMLOptionElement;
}
const writes = (s: ReturnType<typeof setup>) => s.request.mock.calls.flatMap(([op]) => op.method === 'session/inputsWrite' ? [op.params] : []);

it('writes a single full reference with the Session CAS and waits for observed application', async () => {
  const s = setup();
  const release = await picker();
  fireEvent.change(override(), { target: { value: release.value } });
  fireEvent.click(save());
  await screen.findByText('Pending application');
  expect(screen.getByText('Session reference selected')).toBeTruthy();
  expect(screen.queryByText('Applied to this Session')).toBeNull();
  expect(writes(s)).toEqual([{ session_id: cfg3Session, expected_revision: 7, plugin_edit: { binding: 'cad', value: { kind: 'bind', reference: { source: ref.source, name: ref.name, release: ref.release } } } }]);
  s.adopt();
  fireEvent.click(screen.getByRole('button', { name: 'Reload Session plugins' }));
  await screen.findByText('Applied to this Session');
  fireEvent.change(override(), { target: { value: 'disabled' } });
  fireEvent.click(save());
  await screen.findByText('Explicitly disabled here');
  fireEvent.change(override(), { target: { value: 'inherit' } });
  fireEvent.click(save());
  await waitFor(() => expect(writes(s)).toHaveLength(3));
  expect(writes(s).slice(1)).toEqual([
    { session_id: cfg3Session, expected_revision: 8, plugin_edit: { binding: 'cad', value: { kind: 'disabled' } } },
    { session_id: cfg3Session, expected_revision: 9, plugin_edit: { binding: 'cad', value: null } },
  ]);
});

it('keeps last observations read-only and retires a write when the Session changes', async () => {
  const s = setup({ delay: true });
  const release = await picker();
  fireEvent.change(override(), { target: { value: release.value } });
  act(() => s.publish({ connection: 'disconnected' }));
  expect(screen.getByText('Showing the last observed inventory.')).toBeTruthy();
  expect(save().disabled).toBe(true);
  fireEvent.click(save());
  expect(writes(s)).toHaveLength(0);
  act(() => s.publish({ connection: 'connected', generation: 2 }));
  await waitFor(() => expect(save().disabled).toBe(false));
  fireEvent.click(save());
  expect(writes(s)).toHaveLength(1);
  s.view.rerender(<SessionPlugins client={s.client} sessionId={otherSession} />);
  await picker();
  expect(override().value).toBe('inherit');
  await act(async () => s.finishWrite());
  expect(screen.queryByText('Saved for this Session')).toBeNull();
  expect(writes(s)).toHaveLength(1);
});
