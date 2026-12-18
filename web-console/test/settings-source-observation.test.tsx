import { chooseOption } from './settings-harness';
import { waitForSettingsSave, settingsOutcome } from './settings-harness';
import {openResourceModule} from './settings-harness';
import { settingsContext } from './settings-harness';
import {applicationReceipt} from './fixture';
import { materializeSource } from '../../protocol/app-server/source-observation';
import { sourceReceipt } from './fixture';
import { boundedSettings } from "./fixture";
// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { ConfigurationApplication, Request, SourceSettings, SourceTarget } from '../../protocol/app-server/v101';
import { waitForSettingsRevision, openSettingsPage, observedRevision, settingsReady, SettingsSurface } from './settings-harness';
import { RpcFailure } from '../src/client/errors';
import { userSettingsTarget, workspaceSettingsTarget } from '../src/app/settings/projection';
import type { ProductHostWorkspaces, WorkspaceConfigurationReread } from '../shared/workspaces/host';
import { cfg3Source, cfg3SourceApplication } from './cfg3-data';
import { Server } from './fixture';
afterEach(cleanup);

class Native {
  connections = 32;
  revision = 'user-1';
  inheritGuidance?: boolean;
  application: ConfigurationApplication | null = null;
  projection(): SourceSettings {
    const source = cfg3Source();
    source.user.revision = this.revision;
    if (this.inheritGuidance !== undefined) source.user.authored = { ...source.user.authored, agent: { agents_md: { inherit: this.inheritGuidance } } };
    source.process_policy_impacts = { max_connections: 'hot' };
    source.process_bindings = { max_resident_runtimes: 8, max_connections: this.connections };
    source.application = this.application ? structuredClone(this.application) : null;
    return source;
  }
  applied(version: string, status: 'preparing' | 'applied'): ConfigurationApplication {
    return { scope: 'source:user', sources: [{ kind: 'user' }], version, desired: { input_revision: 'input-1', attempt: '1' },
      units: { process_bindings: { status } } };
  }
}

async function open(native: Native) {
  const s = new Server();
  s.handlers.set('configuration/sourcesRead', () => ({ type: 'source_settings', projection:boundedSettings(native.projection()) }));
  s.handlers.set('configuration/sourceWrite', () => ({type:'sources_written',revision:sourceReceipt(native.projection()).revision,configuration_revision:null}));
  await s.connect();
  render(<SettingsSurface client={s.client} target={userSettingsTarget} />);
  await settingsReady();
  await openSettingsPage('Advanced');
  await waitForSettingsRevision(`${native.revision}`);
  return s;
}
const sent = (s: Server, method: Request['method']) => s.requests.filter(item => item.request.method === method).map(item => item.request);
async function readSource(server:Server,target:SourceTarget):Promise<SourceSettings> {
  const generation=server.client.getSnapshot().generation;
  const {projection}=await server.client.request({method:'configuration/sourcesRead',params:{target}},'source_settings');
  return materializeSource(projection,async(reference,offset)=>(await server.client.request({method:'configuration/sourceValueRead',params:{target,reference,offset,max_bytes:65536}},'source_value_chunk')).chunk,()=>server.client.getSnapshot().generation===generation);
}

async function publish(s: Server, application: ConfigurationApplication) {
  await act(async () => { s.socket.deliver({ jsonrpc: '2.0', method: 'configuration/changed', params: { application:applicationReceipt(application) } }); });
}
async function deliver(s: Server, request: Request) { await act(async () => { s.reply(request); await Promise.resolve(); }); }
async function settleReads(s: Server, from = 1) {
  for (const read of sent(s, 'configuration/sourcesRead').slice(from)) await deliver(s, read);
}
const bindings = () => settingsContext().observation!.process_bindings!;
const agentPage = () => { fireEvent.click(screen.getByRole('tab', { name: 'Agent' })); return screen; };
const diagnostics = () => { fireEvent.click(screen.getByRole('tab', { name: 'Advanced' })); };
/** The whole accepted projection, exposed only by the Advanced diagnostics. */
const acceptedProjection = () => settingsContext().observation!;
async function savePage(s: Server) {
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(0);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1));
}
async function saveHeldWrite(s: Server, native: Native) {
  fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
  s.held.add('configuration/sourceWrite'); s.held.add('configuration/sourcesRead');
  fireEvent.change(screen.getByLabelText('Response start timeout (seconds)'), { target: { value: '19' } });
  await savePage(s);
  const [write] = sent(s, 'configuration/sourceWrite');
  native.revision = 'user-2'; native.application = native.applied('1', 'preparing');
  s.commit(write);
  native.connections = 19; native.application = native.applied('2', 'applied');
  return write;
}
async function expectApplied(after: () => void = () => {}) {
  diagnostics(); after();
  await waitFor(() => expect(bindings().max_connections).toBe(19));
  expect(acceptedProjection().application?.units.process_bindings?.status).toBe('applied');
}

it('S1 a newer applied notification preceding an older preparing acknowledgement still converges', async () => {
  const native = new Native(); const s = await open(native);
  const write = await saveHeldWrite(s, native);
  await publish(s, native.applied('2', 'applied'));
  await deliver(s, write);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBeGreaterThan(2));
  await settleReads(s);
  await waitForSettingsSave();
  await expectApplied();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
});

it('S2 an outstanding notification-driven read survives the stale write acknowledgement', async () => {
  const native = new Native(); const s = await open(native);
  const write = await saveHeldWrite(s, native);
  await publish(s, native.applied('2', 'applied'));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBeGreaterThan(1));
  const read = sent(s, 'configuration/sourcesRead')[1];
  s.commit(read);
  await deliver(s, write);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBeGreaterThanOrEqual(3));
  await deliver(s, read);
  await settleReads(s, 2);
  await expectApplied();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
});

it('S3 an accepted newer application observation is not regressed by a late acknowledgement', async () => {
  const native = new Native(); const s = await open(native);
  const write = await saveHeldWrite(s, native);
  await publish(s, native.applied('2', 'applied'));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBeGreaterThan(1));
  await settleReads(s);
  await expectApplied();
  await deliver(s, write);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBeGreaterThan(2));
  await settleReads(s, 2);
  await waitForSettingsSave();
  expect(bindings().max_connections).toBe(19);
  expect(acceptedProjection().application?.units.process_bindings?.status).toBe('applied');
});

it('S4 the acknowledgement-first order converges under the same observation model', async () => {
  const native = new Native(); const s = await open(native);
  const write = await saveHeldWrite(s, native);
  await deliver(s, write);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(2));
  await settleReads(s);
  await waitForSettingsSave();
  await publish(s, native.applied('2', 'applied'));
  await expectApplied();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
});

it('S5 automatic convergence never replays the write or rewrites an unsaved draft', async () => {
  const native = new Native(); const s = await open(native);
  const guidance = () => agentPage().getByRole('switch', { name: 'Automatically load project guidance' });
  fireEvent.click(guidance());
  fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));
  fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Discard and leave' }));
  const write = await saveHeldWrite(s, native);
  await publish(s, native.applied('2', 'applied'));
  await deliver(s, write);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBeGreaterThan(2));
  await settleReads(s);
  await expectApplied();
  expect(guidance().getAttribute('aria-checked')).toBe('true');
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  expect(sent(s, 'configuration/sourcesRead').length).toBeLessThanOrEqual(3);
  expect(s.requests.every(item => !['thread/resume', 'thread/start', 'inbound/queue'].includes(item.request.method))).toBe(true);
});

it('S6 a publication arriving during an outstanding convergence read still drives the follow-up read', async () => {
  const native = new Native(); native.application = native.applied('1', 'applied');
  const s = await open(native);
  s.held.add('configuration/sourceWrite'); s.held.add('configuration/sourcesRead');
  fireEvent.change(screen.getByLabelText('Response start timeout (seconds)'), { target: { value: '19' } });
  await savePage(s);
  const [write] = sent(s, 'configuration/sourceWrite');
  native.revision = 'user-2'; native.application = native.applied('2', 'preparing');
  s.commit(write);
  await publish(s, native.applied('2', 'preparing'));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(2));
  const r2 = sent(s, 'configuration/sourcesRead')[1];
  s.commit(r2);
  native.connections = 19; native.application = native.applied('3', 'applied');
  await publish(s, native.applied('3', 'applied'));
  expect(sent(s, 'configuration/sourcesRead').length).toBe(2);
  await deliver(s, write);
  await deliver(s, r2);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(3));
  await settleReads(s, 2);
  await waitForSettingsSave();
  await expectApplied();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  expect(sent(s, 'configuration/sourcesRead').length).toBe(3);
});

it('S7 an equal-version acknowledgement cannot regress a newer authoritative authored source', async () => {
  const native = new Native(); native.application = native.applied('7', 'applied');
  const s = await open(native);
  s.held.add('configuration/sourceWrite'); s.held.add('configuration/sourcesRead');
  fireEvent.change(screen.getByLabelText('Response start timeout (seconds)'), { target: { value: '19' } });
  fireEvent.click(screen.getByRole('button', { name: 'Reload configuration' }));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(2));
  const read = sent(s, 'configuration/sourcesRead')[1];
  await savePage(s);
  const [write] = sent(s, 'configuration/sourceWrite');
  native.revision = 'user-2'; native.inheritGuidance = true;
  s.commit(write);
  native.revision = 'user-3'; native.inheritGuidance = false;
  s.commit(read);
  await deliver(s, read);
  await waitForSettingsRevision('user-3');
  await deliver(s, write);
  expect(observedRevision('user-3')).toBeTruthy();
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(3));
  await settleReads(s, 2);
  await waitForSettingsSave();
  expect(observedRevision('user-3')).toBeTruthy();
  const agent = agentPage();
  expect(agent.getByRole('switch', { name: 'Automatically load project guidance' }).getAttribute('aria-checked')).toBe('false');
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  expect(sent(s, 'configuration/sourcesRead').length).toBe(3);
});

it('S8 a write acknowledgement cannot cancel an outstanding newer-authority read', async () => {
  const native = new Native(); native.application = native.applied('1', 'applied');
  const s = await open(native);
  s.held.add('configuration/sourceWrite'); s.held.add('configuration/sourcesRead');
  fireEvent.change(screen.getByLabelText('Response start timeout (seconds)'), { target: { value: '19' } });
  native.application = native.applied('2', 'preparing');
  await publish(s, native.applied('2', 'preparing'));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(2));
  const read = sent(s, 'configuration/sourcesRead')[1];
  await savePage(s);
  const [write] = sent(s, 'configuration/sourceWrite');
  native.revision = 'user-2'; s.commit(write);
  native.connections = 19; native.application = native.applied('3', 'applied');
  await deliver(s, write);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(3));
  await deliver(s, read);
  await settleReads(s, 2);
  await waitForSettingsSave();
  await expectApplied();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  expect(sent(s, 'configuration/sourcesRead').length).toBe(3);
});

it('S9 publications coalesce into one bounded follow-up read and none are lost', async () => {
  const native = new Native(); native.application = native.applied('1', 'applied');
  const s = await open(native);
  s.held.add('configuration/sourcesRead');
  native.application = native.applied('2', 'preparing');
  await publish(s, native.applied('2', 'preparing'));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(2));
  const read = sent(s, 'configuration/sourcesRead')[1];
  s.commit(read);
  native.application = native.applied('3', 'preparing');
  await publish(s, native.applied('3', 'preparing'));
  native.connections = 19; native.application = native.applied('4', 'applied');
  await publish(s, native.applied('4', 'applied'));
  expect(sent(s, 'configuration/sourcesRead').length).toBe(2);
  await deliver(s, read);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(3));
  await deliver(s, sent(s, 'configuration/sourcesRead')[2]);
  await expectApplied();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(0);
  expect(sent(s, 'configuration/sourcesRead').length).toBe(3);
});

it('S10 target replacement fences stale reads, acknowledgements and the stale worker', async () => {
  const native = new Native(); native.application = native.applied('1', 'applied');
  let workspaceApplication: ConfigurationApplication | null = null;
  const s = new Server();
  s.handlers.set('configuration/sourcesRead', request => {
    const target = (request as Extract<Request, { method: 'configuration/sourcesRead' }>).params.target;
    const projection = native.projection();
    projection.target = target;
    if (target.kind === 'workspace') { projection.workspace!.revision = 'ws-1'; projection.application = workspaceApplication ? structuredClone(workspaceApplication) : null; }
    return { type: 'source_settings', projection:boundedSettings(projection) };
  });
  s.handlers.set('configuration/sourceWrite', request => {
    const target = (request as Extract<Request, { method: 'configuration/sourceWrite' }>).params.target;
    return {type:'sources_written',revision:sourceReceipt({ ...native.projection(), target }).revision,configuration_revision:null};
  });
  const host: ProductHostWorkspaces = {
    ...s.workspaceHost,
    resolveWorkspace: async id => ({ cwd: `/workspace/${id === 'workspace-a' ? 'A' : 'B'}` }),
    configureWorkspace: async (id, _endpoint, operation) => {
      const target: SourceTarget = { kind: 'workspace', directory: `/workspace/${id === 'workspace-a' ? 'A' : 'B'}` };
      if (operation.kind === 'write') {
        const receipt=await s.client.request({method:'configuration/sourceWrite',params:{target:target,expected_revision:operation.expected_revision,mutation:operation.mutation}},'sources_written');
        const acknowledgement={target:target,revision:receipt.revision};
        const reread: WorkspaceConfigurationReread = { status: 'observed', projection: await readSource(s,target) };
        return { kind: 'write', commit: { acknowledgement, reread } };
      }
      if (operation.kind === 'reconcile') await s.client.request({ method: 'configuration/reconcile', params: { target } }, 'configuration_receipt');
      if (operation.kind === 'model_probe') return { kind: 'model_probe', outcome: 'connected' };
      if (operation.kind === 'mcp_probe') return {kind:'mcp_probe',result:{id:operation.id,revision:operation.expected_revision,outcome:'reachable'}};
      return { kind: operation.kind, projection: await readSource(s,target) };
    },
  };
  await s.connect();
  const ui = render(<SettingsSurface client={s.client} target={userSettingsTarget} host={host} />);
  await settingsReady();
  await openSettingsPage('Advanced');
  await waitForSettingsRevision('user-1');
  s.held.add('configuration/sourceWrite'); s.held.add('configuration/sourcesRead');
  fireEvent.change(screen.getByLabelText('Response start timeout (seconds)'), { target: { value: '19' } });
  await savePage(s);
  const [write] = sent(s, 'configuration/sourceWrite');
  native.revision = 'user-2'; native.application = native.applied('2', 'preparing');
  s.commit(write);
  await publish(s, native.applied('2', 'preparing'));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(2));
  const staleRead = sent(s, 'configuration/sourcesRead')[1];
  ui.rerender(<SettingsSurface client={s.client} target={workspaceSettingsTarget('workspace-a', 'Workspace A')} host={host} />);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(3));
  await deliver(s, sent(s, 'configuration/sourcesRead')[2]);
  await waitForSettingsRevision('ws-1');
  const reads = sent(s, 'configuration/sourcesRead').length;
  await deliver(s, staleRead);
  await deliver(s, write);
  expect(observedRevision('user-2')).toBeNull();
  expect(observedRevision('ws-1')).toBeTruthy();
  expect(settingsOutcome().kind).not.toBe('saved');
  expect(sent(s, 'configuration/sourcesRead').length).toBe(reads);
  workspaceApplication = { ...native.applied('2', 'applied'), scope: 'source:workspace:/workspace/A' };
  await publish(s, workspaceApplication);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(reads + 1));
  await settleReads(s, reads);
  await waitForSettingsRevision('ws-1');
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
});

it('S11 a superseded convergence worker transfers a publication that arrived behind its newer read', async () => {
  const native = new Native(); native.application = native.applied('1', 'applied');
  const s = await open(native);
  s.held.add('configuration/sourceWrite'); s.held.add('configuration/sourcesRead');
  native.application = native.applied('2', 'preparing');
  await publish(s, native.applied('2', 'preparing'));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(2));
  const r1 = sent(s, 'configuration/sourcesRead')[1];
  s.commit(r1);
  fireEvent.change(screen.getByLabelText('Response start timeout (seconds)'), { target: { value: '19' } });
  await savePage(s);
  const [write] = sent(s, 'configuration/sourceWrite');
  native.revision = 'user-2';
  s.commit(write);
  await deliver(s, write);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(3));
  const r2 = sent(s, 'configuration/sourcesRead')[2];
  s.commit(r2);
  native.connections = 19; native.application = native.applied('3', 'applied');
  await publish(s, native.applied('3', 'applied'));
  expect(sent(s, 'configuration/sourcesRead').length).toBe(3);
  await deliver(s, r2);
  await waitForSettingsSave();
  diagnostics();
  expect(acceptedProjection().application?.version).toBe('2');
  expect(acceptedProjection().application?.units.process_bindings?.status).not.toBe('applied');
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBe(4));
  await deliver(s, r1);
  expect(sent(s, 'configuration/sourcesRead').length).toBe(4);
  await deliver(s, sent(s, 'configuration/sourcesRead')[3]);
  await expectApplied();
  expect(acceptedProjection().application?.version).toBe('3');
  expect(bindings().max_connections).toBe(19);
  expect(acceptedProjection().application?.units.process_bindings?.status).toBe('applied');
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  expect(sent(s, 'configuration/sourcesRead').length).toBe(4);
});

it('S12 a held Workspace post-write reread cannot regress a newer authoritative read', async () => {
  const target: SourceTarget = { kind: 'workspace', directory: '/workspace/A' };
  let revision = 'ws-A';
  let application: ConfigurationApplication | null = { ...cfg3SourceApplication(target), version: '1' };
  const projection = () => {
    const source = cfg3Source();
    source.target = target;
    source.workspace = { path: '/workspace/rustx.toml', revision, authored: { agent: { tools: { native: {} } } } };
    source.application = application ? structuredClone(application) : null;
    return source;
  };
  // The Host write commits B and captures reread B, then holds the whole write
  // response until the test releases it. Capture and delivery are separate.
  let captured!: () => void;
  const capturedB = new Promise<void>(resolve => { captured = resolve; });
  let releaseWrite!: () => void;
  const heldWrite = new Promise<void>(resolve => { releaseWrite = resolve; });
  const s = new Server();
  s.handlers.set('configuration/sourcesRead', () => ({ type: 'source_settings', projection:boundedSettings(projection()) }));
  s.handlers.set('configuration/sourceWrite', () => { revision = 'ws-B'; return {type:'sources_written',revision:sourceReceipt(projection()).revision,configuration_revision:null}; });
  const host: ProductHostWorkspaces = {
    ...s.workspaceHost,
    resolveWorkspace: async () => ({ cwd: target.directory }),
    configureWorkspace: async (_id, _endpoint, operation) => {
      if (operation.kind === 'write') {
        const receipt=await s.client.request({method:'configuration/sourceWrite',params:{target:target,expected_revision:operation.expected_revision,mutation:operation.mutation}},'sources_written');
        const acknowledgement={target:target,revision:receipt.revision};
        const reread: WorkspaceConfigurationReread = { status: 'observed', projection: await readSource(s,target) };
        captured();
        await heldWrite;
        return { kind: 'write', commit: { acknowledgement, reread } };
      }
      if (operation.kind === 'reconcile') await s.client.request({ method: 'configuration/reconcile', params: { target } }, 'configuration_receipt');
      if (operation.kind === 'model_probe') return { kind: 'model_probe', outcome: 'connected' };
      if (operation.kind === 'mcp_probe') return {kind:'mcp_probe',result:{id:operation.id,revision:operation.expected_revision,outcome:'reachable'}};
      return { kind: operation.kind, projection: await readSource(s,target) };
    },
  };
  await s.connect();
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={host} />);
  await waitForSettingsRevision('ws-A');
  application = { ...cfg3SourceApplication(target), version: '2' };
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  await chooseOption('Exposure for read', 'Direct', screen);
  await savePage(s);
  await capturedB;
  revision = 'ws-C';
  await publish(s, { ...cfg3SourceApplication(target), version: '2' });
  await waitForSettingsRevision('ws-C');
  releaseWrite();
  await waitForSettingsSave();
  expect(observedRevision('ws-C')).toBeTruthy();
  expect(observedRevision('ws-B')).toBeNull();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  await waitFor(() => expect(observedRevision('ws-C')).toBeTruthy());
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  expect(sent(s, 'configuration/sourcesRead').length).toBeLessThanOrEqual(5);
});

function workspaceSource() {
  const target: SourceTarget = { kind: 'workspace', directory: '/workspace/A' };
  const native = {
    target, revision: 'ws-A', application: { ...cfg3SourceApplication(target), version: '1' } as ConfigurationApplication,
    projection(): SourceSettings {
      const source = cfg3Source();
      source.target = target;
      source.workspace = { path: '/workspace/rustx.toml', revision: native.revision, authored: { agent: { tools: { native: {} } } } };
      source.application = structuredClone(native.application);
      return source;
    },
  };
  return native;
}
function barrier() {
  let release!: () => void;
  const reached = new Promise<void>(resolve => { release = resolve; });
  return { reached, release };
}
const flush = () => act(async () => { for (let turn = 0; turn < 32; turn++) await Promise.resolve(); });

it('S13 a write-owned reread cannot commit over a newer read that was only initiated', async () => {
  const native = workspaceSource();
  let readFails = false;
  const captured = barrier(), held = barrier();
  const s = new Server();
  s.handlers.set('configuration/sourcesRead', () => {
    if (readFails) throw new RpcFailure({ code: -32000, message: 'authoritative read unavailable', data: { kind: 'operation_failed' } });
    return { type: 'source_settings', projection:boundedSettings(native.projection()) };
  });
  s.handlers.set('configuration/sourceWrite', () => { native.revision = 'ws-B'; return {type:'sources_written',revision:sourceReceipt(native.projection()).revision,configuration_revision:null}; });
  const host: ProductHostWorkspaces = {
    ...s.workspaceHost,
    resolveWorkspace: async () => ({ cwd: native.target.directory }),
    configureWorkspace: async (_id, _endpoint, operation) => {
      if (operation.kind === 'write') {
        const receipt=await s.client.request({method:'configuration/sourceWrite',params:{target:native.target,expected_revision:operation.expected_revision,mutation:operation.mutation}},'sources_written');
        const acknowledgement={target:native.target,revision:receipt.revision};
        // Native has committed B and this operation owns its authoritative
        // reread of B; the whole Host response is then held.
        const reread: WorkspaceConfigurationReread = { status: 'observed', projection: await readSource(s,native.target) };
        captured.release(); await held.reached;
        return { kind: 'write', commit: { acknowledgement, reread } };
      }
      if (operation.kind === 'model_probe') return { kind: 'model_probe', outcome: 'connected' };
      if (operation.kind === 'mcp_probe') return {kind:'mcp_probe',result:{id:operation.id,revision:operation.expected_revision,outcome:'reachable'}};
      return { kind: operation.kind, projection: await readSource(s,native.target) };
    },
  };
  await s.connect();
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={host} />);
  await waitForSettingsRevision('ws-A');
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  await chooseOption('Exposure for read', 'Direct', screen);
  await savePage(s);
  await captured.reached;
  s.held.add('configuration/sourcesRead');
  native.application = { ...cfg3SourceApplication(native.target), version: '2' };
  await publish(s, native.application);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead')).toHaveLength(3));
  const newer = sent(s, 'configuration/sourcesRead')[2];
  held.release();
  await flush();
  expect(observedRevision('ws-B')).toBeNull();
  expect(observedRevision('ws-A')).toBeTruthy();
  expect(settingsOutcome().kind).not.toBe('saved');
  expect(screen.queryByRole('alert')).toBeNull();
  expect(sent(s, 'configuration/sourcesRead')).toHaveLength(3);
  readFails = true;
  await deliver(s, newer);
  await screen.findByText(/Could not load settings/);
  expect(screen.getByText(/authoritative read unavailable/)).toBeTruthy();
  await waitForSettingsSave();
  expect(observedRevision('ws-B')).toBeNull();
  expect(observedRevision('ws-A')).toBeTruthy();
  await flush();
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
  expect(sent(s, 'configuration/sourcesRead').length).toBeLessThanOrEqual(4);
});

it('S14 a superseded write-owned reread failure publishes no read error and leaves its commit to convergence', async () => {
  const native = workspaceSource();
  const captured = barrier(), held = barrier();
  const s = new Server();
  s.handlers.set('configuration/sourcesRead', () => ({ type: 'source_settings', projection:boundedSettings(native.projection()) }));
  s.handlers.set('configuration/sourceWrite', () => { native.revision = 'ws-B'; return {type:'sources_written',revision:sourceReceipt(native.projection()).revision,configuration_revision:null}; });
  const host: ProductHostWorkspaces = {
    ...s.workspaceHost,
    resolveWorkspace: async () => ({ cwd: native.target.directory }),
    configureWorkspace: async (_id, _endpoint, operation) => {
      if (operation.kind === 'write') {
        const receipt=await s.client.request({method:'configuration/sourceWrite',params:{target:native.target,expected_revision:operation.expected_revision,mutation:operation.mutation}},'sources_written');
        const acknowledgement={target:native.target,revision:receipt.revision};
        const reread: WorkspaceConfigurationReread = { status: 'failed', error: new Error('authoritative reread unavailable') };
        captured.release(); await held.reached;
        return { kind: 'write', commit: { acknowledgement, reread } };
      }
      if (operation.kind === 'model_probe') return { kind: 'model_probe', outcome: 'connected' };
      if (operation.kind === 'mcp_probe') return {kind:'mcp_probe',result:{id:operation.id,revision:operation.expected_revision,outcome:'reachable'}};
      return { kind: operation.kind, projection: await readSource(s,native.target) };
    },
  };
  await s.connect();
  render(<SettingsSurface client={s.client} target={workspaceSettingsTarget('A', 'A')} host={host} />);
  await waitForSettingsRevision('ws-A');
  fireEvent.click(screen.getByRole('tab', { name: 'Tools & Permissions' }));
  await chooseOption('Exposure for read', 'Direct', screen);
  await savePage(s);
  await captured.reached;
  s.held.add('configuration/sourcesRead');
  native.application = { ...cfg3SourceApplication(native.target), version: '2' };
  await publish(s, native.application);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead')).toHaveLength(2));
  held.release();
  await flush();
  expect(screen.queryByText(/Saved, but the authoritative reread failed/)).toBeNull();
  expect(screen.queryByText(/Could not load settings/)).toBeNull();
  expect(screen.queryByRole('alert')).toBeNull();
  expect(settingsOutcome().kind).not.toBe('saved');
  s.held.delete('configuration/sourcesRead');
  await settleReads(s, 1);
  await waitForSettingsSave();
  expect(screen.queryByText(/Saved, but the authoritative reread failed/)).toBeNull();
  await waitFor(() => expect(observedRevision('ws-B')).toBeTruthy());
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead').length).toBeLessThanOrEqual(4));
  expect(sent(s, 'configuration/sourceWrite')).toHaveLength(1);
});

it('MCP refresh is one read and an unrelated native source update never replays external work', async () => {
  const native = new Native();
  const s = await open(native);
  await openResourceModule('mcp');
  expect(sent(s, 'configuration/sourcesRead')).toHaveLength(2);
  fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead')).toHaveLength(3));
  native.revision = 'user-2';
  native.inheritGuidance = false;
  native.application = native.applied('1', 'applied');
  await publish(s, native.application);
  await waitFor(() => expect(sent(s, 'configuration/sourcesRead')).toHaveLength(4));
  await openSettingsPage('Advanced');
  await waitForSettingsRevision('user-2');
  await openResourceModule('mcp');
  cleanup();
  expect(s.requests.map(item => item.request.method)).toEqual(['initialize', 'session/list', ...Array(5).fill('configuration/sourcesRead')]);
});
