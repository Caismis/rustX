import { boundedSettings, sourceReceipt } from './fixture';
import { displayText, translator } from '../src/locale/translation';
import { workspaceApprovalBlock, approvalIdentity, approvalMutation } from '../src/app/new-conversation/approval';
import { expect, it, onTestFinished, vi } from 'vitest';
import { assign, createActor, setup, type ActorRefFrom, type InspectionEvent } from 'xstate';
import type { ConfigurationApplication, SourceMutation, SourceSettings, WorkflowToolSource } from '../../protocol/app-server/v104';
import { admitsSourceMutation, mutationOutcome, settingsTargetMachine } from '../src/app/settings/machines/settings-target';
import { awaitingCommitObservation, discardable, requiresReview, unitTransactionMachine } from '../src/app/settings/machines/unit-transaction';
import { applicationCurrent, applicationKnown, observationUnavailable, sessionConfigurationMachine } from '../src/app/settings/machines/session-configuration';
import {
  admitsFocus, settingsNavigationMachine, settingsPages,
  type OwnerResolution, type SettingsFocus, type SettingsPage,
} from '../src/app/settings/machines/navigation';
import type { ConfigurationPort, WriteOutcome } from '../src/app/settings/machines/port';
import { ConfigurationSystem } from '../src/app/settings/machines/system';
import { revisionSelector, userSettingsTarget, workspaceSettingsTarget } from '../src/app/settings/projection';
import { OutcomeUncertain, RpcFailure } from '../src/client/errors';
import { ToolCatalogReads } from '../src/client/tool-catalog';
import type { AppServerClient } from '../src/client/app-server';
import type { ClientView, ConnectionState } from '../src/client/contracts';
import type { ProductHostWorkspaces, WorkspaceConfigurationOperation, WorkspaceConfigurationResult } from '../shared/workspaces/host';
import { cfg3Source, cfg3SourceApplication } from './cfg3-data';

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  promise.catch(() => {});
  return { promise, resolve, reject };
}
const flush = async () => { for (let turn = 0; turn < 16; turn++) await Promise.resolve(); };

function projection(revision: string, application?: ConfigurationApplication | null): SourceSettings {
  const source = cfg3Source();
  source.user.revision = revision;
  source.application = application ?? null;
  return source;
}
const userApplication = (version: string) => ({ ...cfg3SourceApplication({ kind: 'user' }), version });
const toolsMutation: SourceMutation = { kind: 'config', mutation: { unit: 'native_tools', authored: { read: 'direct' } } };
const toolsIdentity = JSON.stringify({ kind: 'config', mutation: { unit: 'native_tools', authored: null } });

interface Scripted {
  port: ConfigurationPort;
  reads: { resolve: (value: SourceSettings) => void; reject: (reason?: unknown) => void }[];
  writes: { expected: string; mutation: SourceMutation; resolve: (value: WriteOutcome) => void; reject: (reason?: unknown) => void }[];
}
function scriptedPort(ownsReread = false): Scripted {
  const reads: Scripted['reads'] = [];
  const writes: Scripted['writes'] = [];
  return {
    reads, writes,
    port: {
      ownsReread,
      publication: () => undefined,
      read: () => { const gate = deferred<SourceSettings>(); reads.push(gate); return gate.promise; },
      write: (expected, mutation) => { const gate = deferred<WriteOutcome>(); writes.push({ expected, mutation, ...gate }); return gate.promise; },
      reconcile: async () => {},
    },
  };
}
function settingsActor(
  port: ConfigurationPort, publication?: ConfigurationApplication, workspace = false,
  inspect?: (inspection: InspectionEvent) => void,
) {
  const actor = createActor(settingsTargetMachine, {
    input: {
      target: workspace ? workspaceSettingsTarget('A', 'A') : userSettingsTarget,
      port, connection: 'connected', generation: 1, publication,
    },
    inspect,
  });
  actor.start();
  actor.send({ type: 'ATTACH' });
  return actor;
}
const unitOf = (actor: ReturnType<typeof settingsActor>, identity = toolsIdentity) => actor.getSnapshot().context.units[identity];
const expectRetired = (actor: ReturnType<typeof settingsActor>, identity = toolsIdentity) => expect(unitOf(actor, identity)).toBeUndefined();
const edit = (actor: ReturnType<typeof settingsActor>, value: unknown, revision: string) =>
  actor.send({ type: 'UNIT.EDIT', identity: toolsIdentity, selector: revisionSelector(toolsMutation), revision, value });
const submit = (actor: ReturnType<typeof settingsActor>, revision: string, mutation: SourceMutation = toolsMutation) =>
  actor.send({ type: 'UNIT.SUBMIT', identity: toolsIdentity, selector: revisionSelector(mutation), revision, mutation });

it('requires a fresh authoritative read after an explicit rescan', async () => {
  const scripted = scriptedPort();
  const reconcile = deferred<void>();
  scripted.port.reconcile = () => reconcile.promise;
  const actor = settingsActor(scripted.port);
  scripted.reads[0].resolve(projection('before'));
  await flush();
  actor.send({ type: 'RECONCILE' });
  reconcile.resolve();
  await flush();
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  expect(actor.getSnapshot().context.staleObservation?.user.revision).toBe('before');
  expect(admitsSourceMutation(actor.getSnapshot().context)).toBe(false);
  scripted.reads[1].resolve(projection('after'));
  await flush();
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('after');
  expect(actor.getSnapshot().context.staleObservation).toBeUndefined();
});

it.each(['A resolves first', 'A resolves last'] as const)('R01 only the newest initiated read may publish, when %s', async order => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  expect(scripted.reads).toHaveLength(1);
  actor.send({ type: 'REFRESH' });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  const [a, b] = scripted.reads;
  if (order === 'A resolves first') { a.resolve(projection('A')); await flush(); b.resolve(projection('B')); }
  else { b.resolve(projection('B')); await flush(); a.resolve(projection('A')); }
  await flush();
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('B');
});

it('R01 a superseded read cannot publish a read failure either', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  actor.send({ type: 'REFRESH' });
  await flush();
  scripted.reads[0].reject(new Error('obsolete read failed'));
  scripted.reads[1].resolve(projection('B'));
  await flush();
  expect(actor.getSnapshot().context.readError).toBe('');
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('B');
});

const reconnect = (actor: ReturnType<typeof settingsActor>, generation: number, publication?: ConfigurationApplication) =>
  actor.send({ type: 'TRANSPORT', connection: 'connected', generation, publication });

it.each(['A resolves first', 'A resolves last'] as const)('R16 a read of a replaced connection generation never becomes authoritative, when %s', async order => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  expect(scripted.reads).toHaveLength(1);
  reconnect(actor, 2);
  await flush();
  expect(scripted.reads).toHaveLength(2);
  const [a, b] = scripted.reads;
  if (order === 'A resolves first') { a.resolve(projection('old-generation')); await flush(); b.resolve(projection('new-generation')); }
  else { b.resolve(projection('new-generation')); await flush(); a.resolve(projection('old-generation')); }
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('new-generation');
  expect(snapshot.context.readError).toBe('');
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'none' });
});

it('R16 a read failure of a replaced connection generation never populates the read failure', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  reconnect(actor, 2);
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[0].reject(new Error('obsolete generation read failed'));
  scripted.reads[1].resolve(projection('new-generation'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.readError).toBe('');
  expect(snapshot.context.observation?.user.revision).toBe('new-generation');
});

it.each(['observed', 'failed'] as const)('R17 a Workspace reread of a replaced generation settles its own transaction and publishes nothing, when the reread %s', async outcome => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, undefined, true);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
  reconnect(actor, 2);
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  expect(scripted.reads).toHaveLength(2);
  scripted.writes[0].resolve({
    acknowledgement: sourceReceipt(projection('r2')),
    reread: outcome === 'observed'
      ? { status: 'observed', projection: projection('obsolete-reread') }
      : { status: 'failed', error: new Error('obsolete reread failed') },
  });
  await flush();
  expect(unitOf(actor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  expect(actor.getSnapshot().context.readError).toBe('');
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'saved', observed: true });
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(2);
});

it('R02 a later successful read clears the read failure and nothing else', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].reject(new RpcFailure({ code: -32000, message: 'Conflict', data: { kind: 'source_conflict', scope: 'user', expected: 'r1', actual: 'r-external' } }));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'conflict' });
  scripted.reads.at(-1)!.reject(new Error('read unavailable'));
  await flush();
  expect(actor.getSnapshot().context.readError).toContain('read unavailable');
  actor.send({ type: 'REFRESH' });
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r2'));
  await flush();
  expect(actor.getSnapshot().context.readError).toBe('');
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'conflict' });
});

it('R03 a committed write whose reread fails stays committed with an uncertain observation', async () => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, undefined, true);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: { status: 'failed', error: new Error('reread unavailable') } });
  await flush();
  const snapshot = actor.getSnapshot();
  expect(unitOf(actor).getSnapshot().matches({ mutation: 'acknowledged' })).toBe(true);
  expect(unitOf(actor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'saved', observed: false });
  expect(snapshot.context.readError).toContain('Saved, but the authoritative reread failed');
  expect(snapshot.matches({ authority: { attached: 'blocked' } })).toBe(true);
  expect(snapshot.matches({ mutation: 'unobserved' })).toBe(true);
  expect(scripted.writes).toHaveLength(1);
});

it.each([
  ['the superseding read fails first', 'failed'],
  ['the write settles first', 'failed'],
  ['the superseding read fails first', 'observed'],
  ['the write settles first', 'observed'],
] as const)('R18 a commit whose superseding read fails settles as committed-but-unobserved, when %s and its own reread %s', async (order, reread) => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, userApplication('1'), true);
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  expect(scripted.reads).toHaveLength(1);
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
  reconnect(actor, 1, userApplication('2'));
  await flush();
  expect(scripted.reads).toHaveLength(2);
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  const failRead = () => scripted.reads[1].reject(new Error('superseding read failed'));
  const settleWrite = () => scripted.writes[0].resolve({
    acknowledgement: sourceReceipt(projection('r2')),
    reread: reread === 'observed'
      ? { status: 'observed', projection: projection('obsolete-reread') }
      : { status: 'failed', error: new Error('obsolete reread failed') },
  });
  if (order === 'the superseding read fails first') { failRead(); await flush(); settleWrite(); }
  else { settleWrite(); await flush(); failRead(); }
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.matches({ mutation: 'unobserved' })).toBe(true);
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'saved', observed: false });
  expect(unitOf(actor).getSnapshot().matches({ mutation: 'acknowledged' })).toBe(true);
  expect(unitOf(actor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(snapshot.context.convergenceError).toBe('');
  expect(snapshot.matches({ authority: { attached: 'blocked' } })).toBe(true);
  expect(snapshot.context.readError).toContain('superseding read failed');
  expect(snapshot.context.readError).not.toContain('Saved, but the authoritative reread failed');
  expect(snapshot.context.observation?.user.revision).toBe('r1');
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(2);
});

it('R18 a Product Host commit that lands while the connection is down settles, and the reconnect observes it', async () => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, undefined, true);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  actor.send({ type: 'TRANSPORT', connection: 'stale', generation: 2, publication: undefined });
  await flush();
  expect(scripted.reads).toHaveLength(1);
  expect(actor.getSnapshot().matches({ authority: { attached: 'blocked' } })).toBe(true);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: { status: 'observed', projection: projection('obsolete-reread') } });
  await flush();
  const disconnected = actor.getSnapshot();
  expect(disconnected.matches({ mutation: 'unobserved' })).toBe(true);
  expect(mutationOutcome(disconnected)).toEqual({ kind: 'saved', observed: false });
  expect(unitOf(actor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(disconnected.context.observation).toBeUndefined();
  expect(scripted.reads).toHaveLength(1);
  reconnect(actor, 2);
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  const reconnected = actor.getSnapshot();
  expect(reconnected.context.observation?.user.revision).toBe('r2');
  expectRetired(actor);
  expect(reconnected.matches({ mutation: 'saved' })).toBe(true);
  expect(scripted.writes).toHaveLength(1);
});

it('R04 a definitive acknowledgement settles its transaction after the presentation is detached', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  actor.send({ type: 'DETACH' });
  expect(actor.getSnapshot().matches({ authority: 'suspended' })).toBe(true);
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  expect(actor.getSnapshot().context.staleObservation?.user.revision).toBe('r1');
  const readsBefore = scripted.reads.length;
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(unitOf(actor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(scripted.reads).toHaveLength(readsBefore);
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(readsBefore + 1);
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  scripted.reads.at(-1)!.resolve(projection('r2'));
  await flush();
  expectRetired(actor);
  expect(scripted.writes).toHaveLength(1);
});

it('R05 an authority replacement leaves the old acknowledgement settling only its own lifetime', async () => {
  const old = scriptedPort();
  const replacement = scriptedPort();
  const oldActor = settingsActor(old.port);
  await flush();
  old.reads[0].resolve(projection('r1'));
  await flush();
  edit(oldActor, ['read'], 'r1');
  submit(oldActor, 'r1');
  await flush();
  oldActor.send({ type: 'DETACH' });
  const newActor = settingsActor(replacement.port);
  await flush();
  replacement.reads[0].resolve(projection('fresh'));
  await flush();
  old.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(unitOf(oldActor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(newActor.getSnapshot().context.units).toEqual({});
  expect(newActor.getSnapshot().context.observation?.user.revision).toBe('fresh');
  expect(mutationOutcome(newActor.getSnapshot())).toEqual({ kind: 'none' });
  expect(replacement.writes).toHaveLength(0);
});

it('R19 reopening rereads even without publication', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('r1');
  actor.send({ type: 'DETACH' });
  const detached = actor.getSnapshot();
  expect(detached.context.observation).toBeUndefined();
  expect(detached.context.staleObservation?.user.revision).toBe('r1');
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  const attaching = actor.getSnapshot();
  expect(attaching.matches({ authority: { attached: 'reading' } })).toBe(true);
  expect(attaching.context.observation).toBeUndefined();
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(0);
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expect(snapshot.context.staleObservation).toBeUndefined();
  expect(scripted.reads).toHaveLength(2);
});

it('R20 reopening preserves a dirty draft and pinned base', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  const authored = unitOf(actor).getSnapshot();
  expect(authored.context.draft).toEqual({ value: ['read'] });
  expect(authored.context.base).toBe('r1');
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r2'));
  await flush();
  const unit = unitOf(actor).getSnapshot();
  expect(unit.context.draft).toEqual({ value: ['read'] });
  expect(unit.matches({ intent: 'dirty' })).toBe(true);
  expect(unit.context.base).toBe('r1');
  expect(unit.context.observed).toBe('r2');
  expect(unit.matches({ base: 'pinned' })).toBe(true);
  expect(scripted.writes).toHaveLength(0);
  submit(actor, 'r2');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.writes[0].expected).toBe('r1');
});

it('R21 reopening after a read failure retries the observation', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].reject(new RpcFailure({ code: -32000, message: 'Conflict', data: { kind: 'source_conflict', scope: 'user', expected: 'r1', actual: 'r-external' } }));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'conflict' });
  scripted.reads.at(-1)!.reject(new Error('read unavailable'));
  await flush();
  expect(actor.getSnapshot().context.readError).toContain('read unavailable');
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(3);
  scripted.reads[2].resolve(projection('r2'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.readError).toBe('');
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'conflict' });
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expect(snapshot.matches({ authority: { attached: 'idle' } })).toBe(true);
  expect(snapshot.matches({ mutation: 'conflicted' })).toBe(true);
});

it('R22 reopening with an unobserved commit coalesces validation and post-commit into one read', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  actor.send({ type: 'DETACH' });
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(actor.getSnapshot().context.unobservedSettlement).toEqual({ identity: toolsIdentity, selector: revisionSelector(toolsMutation), committed: true, expected: 'r1', revision: 'r2' });
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('r2');
  expectRetired(actor);
  expect(actor.getSnapshot().matches({ mutation: 'saved' })).toBe(true);
  expect(scripted.reads).toHaveLength(2);
  expect(scripted.writes).toHaveLength(1);
});

it('R22 reopening with a newer publication coalesces validation and publication into one read', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port, userApplication('1'));
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  actor.send({ type: 'DETACH' });
  reconnect(actor, 1, userApplication('2'));
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve(projection('r2', userApplication('2')));
  await flush();
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('r2');
  expect(scripted.reads).toHaveLength(2);
});

it('R22 reopening during a Workspace write keeps its reserved reread as the fresh observation', async () => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, undefined, true);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(1);
  expect(actor.getSnapshot().matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: { status: 'observed', projection: projection('r2') } });
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expect(snapshot.context.staleObservation).toBeUndefined();
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(scripted.reads).toHaveLength(1);
  expect(scripted.writes).toHaveLength(1);
});

it('R22 a commit landing during the reattach read supersedes it into one post-commit read', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(scripted.reads).toHaveLength(3);
  scripted.reads[1].resolve(projection('stale'));
  await flush();
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  scripted.reads[2].resolve(projection('r2'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(scripted.writes).toHaveLength(1);
});

it.each(['the old-generation read resolves first', 'the old-generation read resolves last'] as const)(
  'R23 an old-generation read never publishes into the reattached presentation, when %s', async order => {
    const scripted = scriptedPort();
    const actor = settingsActor(scripted.port);
    await flush();
    scripted.reads[0].resolve(projection('r1'));
    await flush();
    actor.send({ type: 'REFRESH' });
    await flush();
    expect(scripted.reads).toHaveLength(2);
    actor.send({ type: 'DETACH' });
    reconnect(actor, 2);
    const retired = actor.getSnapshot();
    expect(retired.context.observation).toBeUndefined();
    expect(retired.context.staleObservation).toBeUndefined();
    actor.send({ type: 'ATTACH' });
    await flush();
    expect(scripted.reads).toHaveLength(3);
    const stale = scripted.reads[1], fresh = scripted.reads[2];
    if (order === 'the old-generation read resolves first') {
      stale.resolve(projection('old-generation'));
      await flush();
      expect(actor.getSnapshot().context.observation).toBeUndefined();
      fresh.resolve(projection('new-generation'));
    } else {
      fresh.resolve(projection('new-generation'));
      await flush();
      expect(actor.getSnapshot().context.observation?.user.revision).toBe('new-generation');
      stale.resolve(projection('old-generation'));
    }
    await flush();
    const snapshot = actor.getSnapshot();
    expect(snapshot.context.observation?.user.revision).toBe('new-generation');
    expect(snapshot.context.readError).toBe('');
    expect(mutationOutcome(snapshot)).toEqual({ kind: 'none' });
    expect(scripted.reads).toHaveLength(3);
  });

it('R23 a late failure of an old-generation read cannot populate the read failure', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  expect(scripted.reads).toHaveLength(1);
  actor.send({ type: 'DETACH' });
  reconnect(actor, 2);
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[0].reject(new Error('old-generation read failed'));
  await flush();
  expect(actor.getSnapshot().context.readError).toBe('');
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  scripted.reads[1].resolve(projection('new-generation'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('new-generation');
  expect(snapshot.context.readError).toBe('');
});

function settlementLog() {
  const log = { commits: 0, mutation: [] as string[] };
  const inspect = (inspection: InspectionEvent) => {
    if (inspection.type === '@xstate.event' && inspection.event.type === 'COMMITTED') log.commits += 1;
    if (inspection.type !== '@xstate.snapshot' || inspection.actorRef.sessionId !== inspection.rootId) return;
    const mutation = String((inspection.snapshot as ReturnType<ReturnType<typeof settingsActor>['getSnapshot']>).value.mutation);
    if (log.mutation.at(-1) !== mutation) log.mutation.push(mutation);
  };
  return { log, inspect };
}
const obsoleteReread = (outcome: 'observed' | 'failed'): WriteOutcome['reread'] => outcome === 'observed'
  ? { status: 'observed', projection: projection('obsolete-reread') }
  : { status: 'failed', error: new Error('obsolete reread failed') };
const canSubmit = (actor: ReturnType<typeof settingsActor>, revision: string) =>
  actor.getSnapshot().can({ type: 'UNIT.SUBMIT', identity: toolsIdentity, selector: revisionSelector(toolsMutation), revision, mutation: toolsMutation });

it.each([
  ['observed', 'established'],
  ['observed', 'in flight'],
  ['failed', 'established'],
  ['failed', 'in flight'],
] as const)('R24 reattaching after a generation replacement never resurrects the Workspace reread reservation, when the obsolete reread %s and the generation-2 read is %s', async (outcome, replacement) => {
  const scripted = scriptedPort(true);
  const settlement = settlementLog();
  const actor = settingsActor(scripted.port, undefined, true, settlement.inspect);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
  reconnect(actor, 2);
  await flush();
  expect(scripted.reads).toHaveLength(2);
  if (replacement === 'established') {
    scripted.reads[1].resolve(projection('generation-2'));
    await flush();
    expect(actor.getSnapshot().context.observation?.user.revision).toBe('generation-2');
  }
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  expect(actor.getSnapshot().matches({ mutation: 'submitting' })).toBe(true);
  expect(scripted.reads).toHaveLength(3);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: obsoleteReread(outcome) });
  await flush();
  const late = actor.getSnapshot();
  expect(unitOf(actor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(late.matches({ mutation: 'observing' })).toBe(true);
  expect(late.context.observation).toBeUndefined();
  expect(late.context.staleObservation?.user.revision).toBe(replacement === 'established' ? 'generation-2' : undefined);
  expect(late.context.readError).toBe('');
  expect(late.matches({ authority: { attached: 'reading' } })).toBe(true);
  scripted.reads[2].resolve(projection('r2'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expect(snapshot.context.readError).toBe('');
  expect(snapshot.matches({ authority: { attached: 'idle' } })).toBe(true);
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'saved', observed: true });
  expect(canSubmit(actor, 'r2')).toBe(true);
  expect(settlement.log).toEqual({ commits: 1, mutation: ['idle', 'submitting', 'observing', 'saved'] });
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(3);
});

it.each(['observed', 'failed'] as const)('R24 a generation replaced while Settings is detached revokes the Workspace reread reservation, when the obsolete reread %s', async outcome => {
  const scripted = scriptedPort(true);
  const settlement = settlementLog();
  const actor = settingsActor(scripted.port, undefined, true, settlement.inspect);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  actor.send({ type: 'DETACH' });
  reconnect(actor, 2);
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  expect(scripted.reads).toHaveLength(2);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: obsoleteReread(outcome) });
  await flush();
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  expect(actor.getSnapshot().context.readError).toBe('');
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expect(snapshot.context.readError).toBe('');
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(canSubmit(actor, 'r2')).toBe(true);
  expect(settlement.log).toEqual({ commits: 1, mutation: ['idle', 'submitting', 'observing', 'saved'] });
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(2);
});

it('R24 a reservation superseded by a newer publication read is not resurrected by reattaching', async () => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, userApplication('1'), true);
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  reconnect(actor, 1, userApplication('2'));
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  expect(scripted.reads).toHaveLength(3);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: obsoleteReread('observed') });
  await flush();
  expect(actor.getSnapshot().context.observation).toBeUndefined();
  scripted.reads[2].resolve(projection('r2', userApplication('2')));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(scripted.writes).toHaveLength(1);
});

it.each([
  ['after the reattach', 'observed'],
  ['after the reattach', 'failed'],
  ['while detached', 'observed'],
  ['while detached', 'failed'],
] as const)('R25 a same-generation publication newer than the reservation watermark supersedes the reserved Workspace reread across a reattach, when it arrives %s and the late reread %s', async (arrival, outcome) => {
  const scripted = scriptedPort(true);
  const settlement = settlementLog();
  const actor = settingsActor(scripted.port, userApplication('1'), true, settlement.inspect);
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
  expect(actor.getSnapshot().context.rereadReservation).toEqual({ token: 1, publication: 1n });
  actor.send({ type: 'DETACH' });
  if (arrival === 'while detached') reconnect(actor, 1, userApplication('2'));
  else {
    actor.send({ type: 'ATTACH' });
    await flush();
    const reattached = actor.getSnapshot();
    expect(reattached.matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
    expect(reattached.context.observation).toBeUndefined();
    expect(reattached.context.rereadReservation).toEqual({ token: 1, publication: 1n });
    expect(scripted.reads).toHaveLength(1);
    reconnect(actor, 1, userApplication('2'));
  }
  if (arrival === 'while detached') actor.send({ type: 'ATTACH' });
  await flush();
  const superseded = actor.getSnapshot();
  expect(superseded.matches({ authority: { attached: 'reading' } })).toBe(true);
  expect(superseded.context.rereadReservation).toBeUndefined();
  expect(superseded.matches({ mutation: 'submitting' })).toBe(true);
  expect(scripted.reads).toHaveLength(2);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: obsoleteReread(outcome) });
  await flush();
  const late = actor.getSnapshot();
  expect(unitOf(actor).getSnapshot().context.submitted?.committed).toBe('r2');
  expect(late.context.observation).toBeUndefined();
  expect(late.context.readError).toBe('');
  expect(late.matches({ authority: { attached: 'reading' } })).toBe(true);
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  expect(scripted.reads).toHaveLength(3);
  scripted.reads[2].resolve(projection('r2', userApplication('2')));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expect(snapshot.context.readError).toBe('');
  expect(snapshot.matches({ authority: { attached: 'idle' } })).toBe(true);
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'saved', observed: true });
  expect(settlement.log).toEqual({ commits: 1, mutation: ['idle', 'submitting', 'observing', 'saved'] });
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(3);
});

it('R25 a publication no newer than the reservation watermark never supersedes the reserved reread', async () => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, userApplication('1'), true);
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  actor.send({ type: 'DETACH' });
  actor.send({ type: 'ATTACH' });
  reconnect(actor, 1, userApplication('1'));
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: 'awaitingWrite' } })).toBe(true);
  expect(scripted.reads).toHaveLength(1);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: { status: 'observed', projection: projection('r2', userApplication('1')) } });
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r2');
  expectRetired(actor);
  expect(snapshot.matches({ mutation: 'saved' })).toBe(true);
  expect(scripted.reads).toHaveLength(1);
  expect(scripted.writes).toHaveLength(1);
});

it('R06 a clean Remove that conflicts keeps its pinned CAS base across an editor remount', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  submit(actor, 'r1', { kind: 'config', mutation: { unit: 'native_tools', authored: null } });
  await flush();
  scripted.writes[0].reject(new RpcFailure({ code: -32000, message: 'Conflict', data: { kind: 'source_conflict', scope: 'user', expected: 'r1', actual: 'r-external' } }));
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r-external'));
  await flush();
  const unit = unitOf(actor).getSnapshot();
  expect(unit.context.draft).toBeUndefined();
  expect(unit.context.base).toBe('r1');
  expect(unit.context.observed).toBe('r-external');
  expect(unit.matches({ base: 'pinned' })).toBe(true);
  submit(actor, 'r1', { kind: 'config', mutation: { unit: 'native_tools', authored: null } });
  await flush();
  expect(scripted.writes.at(-1)!.expected).toBe('r1');
});

it('R07 an explicitly reviewed revision conflicts again on the next external edit', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('R1'));
  await flush();
  edit(actor, ['read'], 'R1');
  actor.send({ type: 'UNIT.REVIEW', identity: toolsIdentity });
  actor.send({ type: 'REFRESH' });
  await flush();
  scripted.reads.at(-1)!.resolve(projection('R2'));
  await flush();
  actor.send({ type: 'UNIT.REVIEW', identity: toolsIdentity });
  expect(unitOf(actor).getSnapshot().context.base).toBe('R2');
  actor.send({ type: 'REFRESH' });
  await flush();
  scripted.reads.at(-1)!.resolve(projection('R3'));
  await flush();
  const unit = unitOf(actor).getSnapshot();
  expect(unit.context.base).toBe('R2');
  expect(unit.context.observed).toBe('R3');
  submit(actor, 'R3');
  await flush();
  expect(scripted.writes.at(-1)!.expected).toBe('R2');
});

it('R08 a late acknowledgement of an older intent never erases a newer edit', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  edit(actor, ['read', 'write'], 'r1');
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  const unit = unitOf(actor).getSnapshot();
  expect(unit.context.draft).toEqual({ value: ['read', 'write'] });
  expect(unit.context.base).toBe('r2');
  expect(unit.matches({ intent: 'dirty' })).toBe(true);
  expect(scripted.writes).toHaveLength(1);
});

it('R09 a publication arriving during an outstanding read keeps the obligation', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port, userApplication('1'));
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  expect(scripted.reads).toHaveLength(1);
  actor.send({ type: 'TRANSPORT', connection: 'connected', generation: 1, publication: userApplication('2') });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  actor.send({ type: 'TRANSPORT', connection: 'connected', generation: 1, publication: userApplication('3') });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve(projection('r2', userApplication('2')));
  await flush();
  expect(scripted.reads).toHaveLength(3);
  scripted.reads[2].resolve(projection('r3', userApplication('3')));
  await flush();
  expect(scripted.reads).toHaveLength(3);
});

it('R10 a newer publication cannot be discharged by an older projection', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port, userApplication('5'));
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('4')));
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve(projection('r1', userApplication('4')));
  await flush();
  expect(scripted.reads).toHaveLength(2);
  expect(actor.getSnapshot().context.convergenceError).toContain('published application version 5');
  expect(actor.getSnapshot().matches({ authority: { attached: 'blocked' } })).toBe(true);
});

it('R11 an unknown write outcome rereads authority and never replays the mutation', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  const readsBefore = scripted.reads.length;
  scripted.writes[0].reject(new OutcomeUncertain());
  await flush();
  expect(actor.getSnapshot().matches({ mutation: 'uncertain' })).toBe(true);
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'uncertain' });
  expect(scripted.reads.length).toBe(readsBefore + 1);
  scripted.reads.at(-1)!.resolve(projection('r1'));
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expect(unitOf(actor).getSnapshot().context.draft).toEqual({ value: ['read'] });
});

const conflict = () => new RpcFailure({ code: -32000, message: 'Conflict', data: { kind: 'source_conflict', scope: 'user', expected: 'r1', actual: 'r-external' } });
const rejection = () => new RpcFailure({ code: -32602, message: 'Invalid authored unit' });
const failures = {
  uncertain: { cause: () => new OutcomeUncertain(), outcome: { kind: 'uncertain' } },
  rejected: { cause: rejection, outcome: { kind: 'rejected', detail: String(rejection()) } },
  conflict: { cause: conflict, outcome: { kind: 'conflict' } },
} as const;
const mutationState = { uncertain: 'uncertain', rejected: 'rejected', conflict: 'conflicted' } as const;

it.each([
  ['uncertain', 'the outcome arrives before the generation replacement'],
  ['uncertain', 'the generation replacement arrives before the outcome'],
  ['rejected', 'the outcome arrives before the generation replacement'],
  ['rejected', 'the generation replacement arrives before the outcome'],
  ['conflict', 'the outcome arrives before the generation replacement'],
  ['conflict', 'the generation replacement arrives before the outcome'],
] as const)('R28 a %s mutation outcome survives connection generation replacement when %s', async (kind, order) => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  const fail = async () => {
    scripted.writes[0].reject(failures[kind].cause());
    await flush();
    expect(actor.getSnapshot().matches({ mutation: mutationState[kind] })).toBe(true);
  };
  const replace = async () => {
    reconnect(actor, 2);
    await flush();
    expect(actor.getSnapshot().context.observation).toBeUndefined();
  };
  if (order === 'the outcome arrives before the generation replacement') { await fail(); await replace(); }
  else { await replace(); await fail(); }
  expect(scripted.reads).toHaveLength(3);
  expect(actor.getSnapshot().matches({ authority: { attached: 'reading' } })).toBe(true);
  scripted.reads[2].resolve(projection('r1'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('r1');
  expect(snapshot.context.readError).toBe('');
  expect(snapshot.matches({ mutation: mutationState[kind] })).toBe(true);
  expect(mutationOutcome(snapshot)).toEqual(failures[kind].outcome);
  const unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ intent: 'dirty', base: 'pinned', mutation: 'unconfirmed' })).toBe(true);
  expect(unit.context.draft).toEqual({ value: ['read'] });
  expect(unit.context.base).toBe('r1');
  expect(unit.context.submitted).toBeUndefined();
  reconnect(actor, 3);
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r1'));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual(failures[kind].outcome);
  expect(scripted.writes).toHaveLength(1);
});

it('R28 a successful read after a reconnect clears only the read failure, never the mutation outcome', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].reject(conflict());
  await flush();
  reconnect(actor, 2);
  await flush();
  scripted.reads.at(-1)!.reject(new Error('generation 2 read unavailable'));
  await flush();
  expect(actor.getSnapshot().context.readError).toContain('generation 2 read unavailable');
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'conflict' });
  actor.send({ type: 'REFRESH' });
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r-external'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.readError).toBe('');
  expect(mutationOutcome(snapshot)).toEqual({ kind: 'conflict' });
  expect(requiresReview(unitOf(actor).getSnapshot())).toBe(true);
  expect(scripted.writes).toHaveLength(1);
});

it('R28 only a deliberate new submission replaces the previous mutation outcome', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].reject(rejection());
  await flush();
  reconnect(actor, 2);
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r1'));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual(failures.rejected.outcome);
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe('r1');
  expect(actor.getSnapshot().context.rejection).toBeUndefined();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'submitting' });
  scripted.writes[1].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'committed' });
  scripted.reads.at(-1)!.resolve(projection('r2'));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'saved', observed: true });
  expectRetired(actor);
});

it('R29 a post-commit read that observes the exact pre-save revision is an external divergence', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes[0].expected).toBe('r1');
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  let unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ mutation: { acknowledged: 'awaitingObservation' } })).toBe(true);
  expect(unit.context.submitted?.committed).toBe('r2');
  expect(unit.context.base).toBe('r2');
  expect(unit.context.observed).toBe('r1');
  expect(requiresReview(unit)).toBe(false);
  expect(actor.getSnapshot().matches({ authority: { attached: { reading: 'current' } } })).toBe(true);
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve(projection('r1'));
  await flush();
  unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ mutation: { acknowledged: 'diverged' } })).toBe(true);
  expect(unit.matches({ mutation: 'settled' })).toBe(false);
  expect(unit.context.submitted?.committed).toBe('r2');
  expect(unit.context.observed).toBe('r1');
  expect(unit.context.base).toBe('r2');
  expect(requiresReview(unit)).toBe(true);
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('r1');
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(2);
  edit(actor, ['read', 'write'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe('r2');
  scripted.writes[1].reject(conflict());
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r1'));
  await flush();
  expect(requiresReview(unitOf(actor).getSnapshot())).toBe(true);
  actor.send({ type: 'UNIT.REVIEW', identity: toolsIdentity });
  expect(requiresReview(unitOf(actor).getSnapshot())).toBe(false);
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(3);
  expect(scripted.writes[2].expected).toBe('r1');
});

it.each([
  ['r2', 'settles'],
  ['r1', 'diverges'],
] as const)('R29 a read issued before the acknowledgement never classifies the commit; the post-commit read observing %s %s', async (postCommit, verdict) => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, userApplication('1'), true);
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  reconnect(actor, 1, userApplication('2'));
  await flush();
  expect(scripted.reads).toHaveLength(2);
  expect(actor.getSnapshot().matches({ authority: { attached: { reading: 'current' } } })).toBe(true);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: obsoleteReread('observed') });
  await flush();
  expect(actor.getSnapshot().matches({ authority: { attached: { reading: 'predatesCommit' } } })).toBe(true);
  expect(unitOf(actor).getSnapshot().matches({ mutation: { acknowledged: 'awaitingObservation' } })).toBe(true);
  scripted.reads[1].resolve(projection('r1', userApplication('2')));
  await flush();
  let unit = unitOf(actor).getSnapshot();
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('r1');
  expect(unit.matches({ mutation: { acknowledged: 'awaitingObservation' } })).toBe(true);
  expect(unit.context.observed).toBe('r1');
  expect(requiresReview(unit)).toBe(false);
  expect(actor.getSnapshot().matches({ mutation: 'observing' })).toBe(true);
  expect(scripted.reads).toHaveLength(3);
  scripted.reads[2].resolve(projection(postCommit, userApplication('2')));
  await flush();
  expect(actor.getSnapshot().matches({ mutation: 'saved' })).toBe(true);
  if (verdict === 'settles') {
    expectRetired(actor);
  } else {
    unit = unitOf(actor).getSnapshot();
    expect(unit.matches({ mutation: { acknowledged: 'diverged' } })).toBe(true);
    expect(unit.context.submitted?.committed).toBe('r2');
    expect(requiresReview(unit)).toBe(true);
  }
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(3);
});

async function committedAwaitingObservation() {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(scripted.reads).toHaveLength(2);
  return { scripted, actor };
}

it('R32 discarding during the post-commit observation keeps the commit, and the observation still reveals the divergence', async () => {
  const { scripted, actor } = await committedAwaitingObservation();
  let unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ mutation: { acknowledged: 'awaitingObservation' } })).toBe(true);
  expect(unit.context.base).toBe('r2');
  expect(unit.context.observed).toBe('r1');
  expect(discardable(unit)).toBe(false);
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  await flush();
  unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ mutation: { acknowledged: 'awaitingObservation' } })).toBe(true);
  expect(unit.context.submitted?.committed).toBe('r2');
  expect(unit.context.base).toBe('r2');
  scripted.reads[1].resolve(projection('r1'));
  await flush();
  unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ mutation: { acknowledged: 'diverged' } })).toBe(true);
  expect(unit.context.submitted?.committed).toBe('r2');
  expect(unit.context.base).toBe('r2');
  expect(unit.context.observed).toBe('r1');
  expect(requiresReview(unit)).toBe(true);
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'saved', observed: true });
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(2);
});

it('R32 discarding after a post-commit divergence keeps the commit and the review requirement', async () => {
  const { scripted, actor } = await committedAwaitingObservation();
  scripted.reads[1].resolve(projection('r1'));
  await flush();
  expect(unitOf(actor).getSnapshot().matches({ mutation: { acknowledged: 'diverged' } })).toBe(true);
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  await flush();
  let unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ mutation: { acknowledged: 'diverged' } })).toBe(true);
  expect(unit.matches({ base: 'pinned' })).toBe(true);
  expect(unit.context.submitted?.committed).toBe('r2');
  expect(unit.context.base).toBe('r2');
  expect(requiresReview(unit)).toBe(true);
  edit(actor, ['read', 'write'], 'r1');
  expect(discardable(unitOf(actor).getSnapshot())).toBe(true);
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  await flush();
  unit = unitOf(actor).getSnapshot();
  expect(unit.context.draft).toBeUndefined();
  expect(unit.matches({ mutation: { acknowledged: 'diverged' } })).toBe(true);
  expect(unit.context.base).toBe('r2');
  expect(requiresReview(unit)).toBe(true);
  edit(actor, ['read', 'write'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe('r2');
});

it('R32 an ordinary dirty draft is discarded cleanly and the transaction retires', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  const unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ intent: 'dirty', base: 'pinned' })).toBe(true);
  expect(discardable(unit)).toBe(true);
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  await flush();
  expect(unitOf(actor)).toBeUndefined();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'none' });
  expect(scripted.writes).toHaveLength(0);
  edit(actor, ['write'], 'r1');
  expect(unitOf(actor).getSnapshot().context.base).toBe('r1');
});

it('R32 discarding a conflicted clean Remove abandons its pinned base without authoring a value', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  const remove: SourceMutation = { kind: 'config', mutation: { unit: 'native_tools', authored: null } };
  submit(actor, 'r1', remove);
  await flush();
  scripted.writes[0].reject(conflict());
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r-external'));
  await flush();
  let unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ intent: 'clean', base: 'pinned', mutation: 'unconfirmed' })).toBe(true);
  expect(unit.context.base).toBe('r1');
  expect(discardable(unit)).toBe(true);
  const inspected: unknown[] = [];
  unitOf(actor).subscribe(snapshot => inspected.push(snapshot.context.draft));
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  await flush();
  expect(inspected.every(draft => draft === undefined)).toBe(true);
  expect(unitOf(actor)).toBeUndefined();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'none' });
  submit(actor, 'r-external', remove);
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe('r-external');
  unit = unitOf(actor).getSnapshot();
  expect(unit.context.draft).toBeUndefined();
});

it.each(['conflict', 'rejected', 'uncertain'] as const)('R32 discarding the intent of a %s mutation keeps the outcome and the transaction mutually truthful', async failure => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].reject(failures[failure].cause());
  await flush();
  scripted.reads.at(-1)!.resolve(projection('r-external'));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual(failures[failure].outcome);
  let unit = unitOf(actor).getSnapshot();
  expect(unit.context.draft).toEqual({ value: ['read'] });
  expect(unit.context.base).toBe('r1');
  expect(discardable(unit)).toBe(true);
  actor.send({ type: 'UNIT.DISCARD', identity: JSON.stringify({ kind: 'config', mutation: { unit: 'runtime_identity', authored: null } }) });
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual(failures[failure].outcome);
  expect(unitOf(actor).getSnapshot().context.draft).toEqual({ value: ['read'] });
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  await flush();
  expect(unitOf(actor)).toBeUndefined();
  if (failure === 'uncertain') {
    expect(actor.getSnapshot().matches({ mutation: 'uncertain' })).toBe(true);
    expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'uncertain' });
  } else {
    expect(actor.getSnapshot().matches({ mutation: 'idle' })).toBe(true);
    expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'none' });
    expect(actor.getSnapshot().context.rejection).toBeUndefined();
  }
  expect(scripted.writes).toHaveLength(1);
  edit(actor, ['write'], 'r-external');
  unit = unitOf(actor).getSnapshot();
  expect(unit.context.base).toBe('r-external');
  expect(requiresReview(unit)).toBe(false);
});

it('R32 a mutation in flight owns its intent, so a discard is not accepted until its outcome', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  expect(discardable(unitOf(actor).getSnapshot())).toBe(false);
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  await flush();
  const unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ mutation: 'submitting', intent: 'dirty', base: 'pinned' })).toBe(true);
  scripted.writes[0].reject(conflict());
  await flush();
  expect(unitOf(actor).getSnapshot().context.draft).toEqual({ value: ['read'] });
  expect(unitOf(actor).getSnapshot().context.base).toBe('r1');
});

function retirementCounter() {
  let count = 0;
  const inspect = (inspection: InspectionEvent) => {
    if (inspection.type === '@xstate.event' && inspection.event.type === 'UNIT.RETIRED') count += 1;
  };
  return { inspect, count: () => count };
}

it('R36 a successfully committed and observed transaction retires, and a later edit starts a fresh one at the committed revision', async () => {
  const retirements = retirementCounter();
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port, undefined, false, retirements.inspect);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  const first = unitOf(actor);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(unitOf(actor)).toBe(first);
  expect(first.getSnapshot().matches({ mutation: { acknowledged: 'awaitingObservation' } })).toBe(true);
  expect(retirements.count()).toBe(0);
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  expectRetired(actor);
  expect(first.getSnapshot().status).toBe('stopped');
  expect(retirements.count()).toBe(1);
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'saved', observed: true });
  edit(actor, ['read', 'write'], 'r2');
  const second = unitOf(actor);
  expect(second).toBeDefined();
  expect(second).not.toBe(first);
  expect(second.getSnapshot().context).toMatchObject({ base: 'r2', observed: 'r2', draft: { value: ['read', 'write'] } });
  expect(second.getSnapshot().matches({ intent: 'dirty', mutation: 'idle', lifetime: 'live' })).toBe(true);
  submit(actor, 'r2');
  await flush();
  expect(scripted.writes[1].expected).toBe('r2');
});

it('R36 a newer browser intent survives the settlement of the older commit, so the transaction does not retire', async () => {
  const retirements = retirementCounter();
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port, undefined, false, retirements.inspect);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  edit(actor, ['read', 'write'], 'r1');
  const unit = unitOf(actor);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  expect(unitOf(actor)).toBe(unit);
  const snapshot = unit.getSnapshot();
  expect(snapshot.status).toBe('active');
  expect(snapshot.matches({ intent: 'dirty', base: 'pinned', mutation: 'settled', lifetime: 'live' })).toBe(true);
  expect(snapshot.context.draft).toEqual({ value: ['read', 'write'] });
  expect(snapshot.context).toMatchObject({ base: 'r2', observed: 'r2', submitted: undefined });
  expect(retirements.count()).toBe(0);
  submit(actor, 'r2');
  await flush();
  expect(scripted.writes[1].expected).toBe('r2');
});

it('R36 one terminal settlement retires the transaction exactly once, however many observations and gestures follow', async () => {
  const retirements = retirementCounter();
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port, undefined, false, retirements.inspect);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  submit(actor, 'r1');
  await flush();
  const unit = unitOf(actor);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  expectRetired(actor);
  expect(unit.getSnapshot().status).toBe('stopped');
  actor.send({ type: 'REFRESH' });
  await flush();
  scripted.reads[2].resolve(projection('r2'));
  await flush();
  actor.send({ type: 'UNIT.DISCARD', identity: toolsIdentity });
  actor.send({ type: 'UNIT.REVIEW', identity: toolsIdentity });
  await flush();
  expectRetired(actor);
  expect(retirements.count()).toBe(1);
});

it('R36 the retirement announcement is a terminal state of the transaction itself, even if its owner never stops it', () => {
  const owner = setup({
    types: { context: {} as { retired: number; unit?: ActorRefFrom<typeof unitTransactionMachine> } },
    actors: { unitTransaction: unitTransactionMachine },
  }).createMachine({
    context: { retired: 0 },
    entry: assign({
      unit: ({ spawn }) => spawn('unitTransaction', { input: { identity: toolsIdentity, selector: revisionSelector(toolsMutation), revision: 'r1' } }),
    }),
    on: { 'UNIT.RETIRED': { actions: assign({ retired: ({ context }) => context.retired + 1 }) } },
  });
  const parent = createActor(owner);
  parent.start();
  const unit = parent.getSnapshot().context.unit!;
  unit.send({ type: 'EDIT', value: ['read'] });
  unit.send({ type: 'SUBMIT', token: 1, selector: revisionSelector(toolsMutation) });
  unit.send({ type: 'COMMITTED', token: 1, revision: 'r2' });
  unit.send({ type: 'OBSERVED', revision: 'r1', postCommit: true });
  expect(unit.getSnapshot().matches({ lifetime: 'live' })).toBe(true);
  expect(parent.getSnapshot().context.retired).toBe(0);
  unit.send({ type: 'OBSERVED', revision: 'r2', postCommit: true });
  expect(unit.getSnapshot().matches({ intent: 'clean', base: 'following', mutation: 'settled', lifetime: 'retired' })).toBe(true);
  expect(unit.getSnapshot().context.base).toBe('r2');
  expect(parent.getSnapshot().context.retired).toBe(1);
  unit.send({ type: 'OBSERVED', revision: 'r2', postCommit: true });
  unit.send({ type: 'DISCARD' });
  unit.send({ type: 'EDIT', value: ['write'] });
  unit.send({ type: 'DISCARD' });
  expect(unit.getSnapshot().matches({ lifetime: 'retired' })).toBe(true);
  expect(parent.getSnapshot().context.retired).toBe(1);
});

const desired = { input_revision: 'input-2', attempt: '2' };

function scriptedSession(connection: ConnectionState = 'connected', generation = 1) {
  const reads: ReturnType<typeof deferred<ConfigurationApplication | null>>[] = [];
  const actor = createActor(sessionConfigurationMachine, {
    input: {
      port: {
        read: () => { const gate = deferred<ConfigurationApplication | null>(); reads.push(gate); return gate.promise; },
      },
      connection, generation,
    },
  });
  actor.start();
  return { actor, reads };
}
const transport = (actor: ReturnType<typeof scriptedSession>['actor'], connection: ConnectionState, generation: number) =>
  actor.send({ type: 'TRANSPORT', connection, generation });
const published = (actor: ReturnType<typeof scriptedSession>['actor'], application: ConfigurationApplication, generation = 1) =>
  actor.send({ type: 'TRANSPORT', connection: 'connected', generation, publication: application });

const otherDesired = { input_revision: 'input-9', attempt: '9' };

it('R13b a reconnect reads exactly once, on connected, and the new generation establishes its own application-version baseline', async () => {
  const { actor, reads } = scriptedSession();
  expect(reads).toHaveLength(1);
  reads[0].resolve({ ...cfg3SourceApplication(), version: '100', desired });
  await flush();
  expect(actor.getSnapshot().context.application?.version).toBe('100');
  expect(actor.getSnapshot().matches({ observation: { connected: 'ready' } })).toBe(true);
  transport(actor, 'stale', 2);
  await flush();
  expect(actor.getSnapshot().matches({ observation: 'offline' })).toBe(true);
  expect(actor.getSnapshot().context.application).toBeUndefined();
  expect(actor.getSnapshot().context.staleApplication?.version).toBe('100');
  expect(reads).toHaveLength(1);
  transport(actor, 'reconnecting', 2);
  await flush();
  expect(reads).toHaveLength(1);
  transport(actor, 'resynchronizing', 2);
  await flush();
  expect(reads).toHaveLength(1);
  expect(actor.getSnapshot().matches({ observation: 'offline' })).toBe(true);
  transport(actor, 'connected', 2);
  await flush();
  expect(reads).toHaveLength(2);
  expect(actor.getSnapshot().matches({ observation: { connected: 'loading' } })).toBe(true);
  reads[1].resolve({ ...cfg3SourceApplication(), version: '3', desired: otherDesired });
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.application?.version).toBe('3');
  expect(snapshot.context.application?.desired).toEqual(otherDesired);
  expect(snapshot.context.staleApplication).toBeUndefined();
  expect(snapshot.matches({ observation: { connected: 'ready' } })).toBe(true);
  await flush();
  expect(reads).toHaveLength(2);
});

it('R13b a generation published already connected ends the old span and starts exactly one read of the new one', async () => {
  const { actor, reads } = scriptedSession();
  reads[0].resolve({ ...cfg3SourceApplication(), version: '100', desired });
  await flush();
  transport(actor, 'connected', 2);
  await flush();
  expect(reads).toHaveLength(2);
  expect(actor.getSnapshot().context.application).toBeUndefined();
  expect(actor.getSnapshot().context.staleApplication?.version).toBe('100');
  reads[1].resolve({ ...cfg3SourceApplication(), version: '3', desired: otherDesired });
  await flush();
  expect(actor.getSnapshot().context.application?.version).toBe('3');
  expect(reads).toHaveLength(2);
});

it('R13b publications delivered while the transport cannot read are answered by the one read the connected span owes', async () => {
  const { actor, reads } = scriptedSession('reconnecting', 2);
  expect(reads).toHaveLength(0);
  actor.send({ type: 'TRANSPORT', connection: 'resynchronizing', generation: 2, publication: { ...cfg3SourceApplication(), version: '7' } });
  await flush();
  expect(reads).toHaveLength(0);
  expect(applicationKnown(actor.getSnapshot())).toBe(false);
  actor.send({ type: 'TRANSPORT', connection: 'connected', generation: 2, publication: { ...cfg3SourceApplication(), version: '8' } });
  await flush();
  expect(reads).toHaveLength(1);
  reads[0].resolve({ ...cfg3SourceApplication(), version: '8' });
  await flush();
  expect(actor.getSnapshot().matches({ observation: { connected: 'ready' } })).toBe(true);
  expect(reads).toHaveLength(1);
});

it.each(['older', 'absent', 'failed'] as const)('R13b a publication supersedes an outstanding %s read without another read', async outcome => {
  const { actor, reads } = scriptedSession();
  expect(reads).toHaveLength(1);
  const idle = actor.getSnapshot();
  actor.send({ type: 'TRANSPORT', connection: 'connected', generation: 1 });
  expect(actor.getSnapshot()).toBe(idle);
  const publication = { ...cfg3SourceApplication(), version: '5' };
  published(actor, publication);
  await flush();
  expect(reads).toHaveLength(1);
  expect(actor.getSnapshot().context.application).toBe(publication);
  expect(applicationKnown(actor.getSnapshot())).toBe(true);
  expect(applicationCurrent(actor.getSnapshot())).toBe(false);
  const folded = actor.getSnapshot();
  published(actor, publication);
  expect(actor.getSnapshot()).toBe(folded);
  if (outcome === 'failed') reads[0].reject(new Error('obsolete failure'));
  else reads[0].resolve(outcome === 'absent' ? null : { ...cfg3SourceApplication(), version: '4', desired });
  await flush();
  expect(actor.getSnapshot().context.application?.version).toBe('5');
  expect(actor.getSnapshot().context.application?.desired).toEqual(cfg3SourceApplication().desired);
  expect(applicationCurrent(actor.getSnapshot())).toBe(true);
  expect(actor.getSnapshot().context.readError).toBe('');
  expect(reads).toHaveLength(1);
});

it.each(['resolves', 'rejects'] as const)('R13b an old-generation read that %s after the replacement publishes neither an application nor a read failure', async outcome => {
  const { actor, reads } = scriptedSession();
  published(actor, { ...cfg3SourceApplication(), version: '100' });
  await flush();
  expect(reads).toHaveLength(1);
  transport(actor, 'stale', 2);
  await flush();
  if (outcome === 'resolves') reads[0].resolve({ ...cfg3SourceApplication(), version: '101', desired });
  else reads[0].reject(new Error('old-generation read failed'));
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.matches({ observation: 'offline' })).toBe(true);
  expect(snapshot.context.application).toBeUndefined();
  expect(snapshot.context.staleApplication?.version).toBe('100');
  expect(snapshot.context.readError).toBe('');
  expect(observationUnavailable(snapshot)).toBe(true);
  expect(reads).toHaveLength(1);
});

it('R13d an authoritative answer that the Session has no application is a known observation', async () => {
  const { actor, reads } = scriptedSession();
  expect(applicationKnown(actor.getSnapshot())).toBe(false);
  expect(observationUnavailable(actor.getSnapshot())).toBe(false);
  reads[0].resolve(null);
  await flush();
  const snapshot = actor.getSnapshot();
  expect(snapshot.context.application).toBeUndefined();
  expect(applicationKnown(snapshot)).toBe(true);
  expect(applicationCurrent(snapshot)).toBe(true);
  expect(observationUnavailable(snapshot)).toBe(false);
  transport(actor, 'stale', 2);
  await flush();
  expect(applicationKnown(actor.getSnapshot())).toBe(false);
  expect(observationUnavailable(actor.getSnapshot())).toBe(true);
});

function scriptedClient() {
  let view: ClientView = {
    endpoint: 'ws://native.invalid', authorityRevision: 1, connection: 'connected', generation: 1,
    sessions: [], views: {}, uncertain: [], interactionOperations: {},
  };
  const listeners = new Set<() => void>();
  const publish = (patch: Partial<ClientView>) => {
    view = { ...view, ...patch };
    for (const listener of listeners) listener();
  };
  const requests: { method: string; authority?: number; resolve: (value: unknown) => void; reject: (reason?: unknown) => void }[] = [];
  const client = {
    toolCatalog: new ToolCatalogReads(),
    getSnapshot: () => view,
    subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener); }; },
    reads: { readApplication: async(id:string) => (await client.request({method:'session/configuration',params:{session_id:id}},'session_configuration') as unknown as {application:ConfigurationApplication|null}).application },
    request: ({ method }: { method: string }) => {
      const gate = deferred<unknown>();
      requests.push({ method, authority: view.authorityRevision, ...gate });
      return gate.promise;
    },
  } as unknown as AppServerClient;
  return {
    system: new ConfigurationSystem(client),
    toolCatalog: client.toolCatalog,
    pending: (method: string) => requests.filter(request => request.method === method),
    issuedUnder: (authority: number) => requests.filter(request => request.authority === authority).map(request => request.method),
    subscribers: () => listeners.size,
    replaceAuthority: () => publish({ authorityRevision: (view.authorityRevision ?? 0) + 1 }),
    replaceGeneration: () => publish({ generation: view.generation + 1 }),
    publish,
    reconnect: (before: () => void = () => {}) => {
      publish({ connection: 'stale', generation: view.generation + 1 });
      publish({ connection: 'reconnecting', configuration: {} });
      publish({ connection: 'resynchronizing' });
      before();
      publish({ connection: 'connected' });
    },
    transport: () => view,
  };
}

const PROVIDER_SECRET = 'R26-PROVIDER-SECRET';
const providerIdentity = JSON.stringify({ kind: 'config', mutation: { unit: 'provider', id: 'secret', authored: null } });
const providerWrite = { protocol: 'openai_responses', base_url: 'https://native.invalid', credential: { kind: 'literal', value: PROVIDER_SECRET } } as const;
const providerMutation: SourceMutation = { kind: 'config', mutation: { unit: 'provider', id: 'secret', authored: providerWrite } };
const retainedBy = (system: ConfigurationSystem) => JSON.stringify(system.transactionOwners().map(owner => owner.retainedState()));

async function observedTarget(native: ReturnType<typeof scriptedClient>) {
  const actor = native.system.settingsTarget(userSettingsTarget, () => undefined);
  actor.send({ type: 'ATTACH' });
  await flush();
  native.pending('configuration/sourcesRead').at(-1)!.resolve({type:'source_settings', projection: boundedSettings(projection('r1')) });
  await flush();
  actor.send({ type: 'UNIT.EDIT', identity: providerIdentity, selector: revisionSelector(providerMutation), revision: 'r1', value: providerWrite });
  return actor;
}

it('R26 the authority replacement itself stops and drops a target with no native mutation in flight, its dirty secret-bearing draft with it', async () => {
  const native = scriptedClient();
  const old = await observedTarget(native);
  const oldUnit = old.getSnapshot().context.units[providerIdentity];
  const [oldOwner] = native.system.transactionOwners();
  expect(retainedBy(native.system)).toContain(PROVIDER_SECRET);
  old.send({ type: 'DETACH' });
  native.replaceAuthority();
  expect(old.getSnapshot().status).toBe('stopped');
  expect(oldUnit.getSnapshot().status).toBe('stopped');
  expect(native.system.transactionOwners()).toHaveLength(0);
  expect(native.system.transactionOwners()).not.toContain(oldOwner);
  expect(retainedBy(native.system)).not.toContain(PROVIDER_SECRET);
  const replacement = native.system.settingsTarget(userSettingsTarget, () => undefined);
  expect(replacement).not.toBe(old);
  expect(replacement.getSnapshot().context.units).toEqual({});
  expect(retainedBy(native.system)).toBe('[[]]');
  expect(native.pending('configuration/sourceWrite')).toHaveLength(0);
  expect(native.issuedUnder(2)).toEqual([]);
});

it.each(['acknowledged', 'conflicted', 'rejected', 'uncertain'] as const)('R26 an authority replacement retains a target with a native mutation in flight only until that mutation settles, when it is %s', async outcome => {
  const native = scriptedClient();
  const old = await observedTarget(native);
  const commits = { count: 0 };
  old.system.inspect(inspection => { if (inspection.type === '@xstate.event' && inspection.event.type === 'COMMITTED') commits.count += 1; });
  old.send({ type: 'UNIT.SUBMIT', identity: providerIdentity, selector: revisionSelector(providerMutation), revision: 'r1', mutation: providerMutation });
  await flush();
  expect(native.pending('configuration/sourceWrite')).toHaveLength(1);
  const oldUnit = old.getSnapshot().context.units[providerIdentity];
  const [oldOwner] = native.system.transactionOwners();
  native.replaceAuthority();
  expect(old.getSnapshot().status).toBe('active');
  expect(old.getSnapshot().matches({ authority: 'suspended' })).toBe(true);
  expect(old.getSnapshot().matches({ mutation: 'submitting' })).toBe(true);
  expect(native.system.transactionOwners()).toEqual([oldOwner]);
  const write = native.pending('configuration/sourceWrite')[0];
  if (outcome === 'acknowledged') write.resolve({type:'sources_written', revision: sourceReceipt(projection('r2'),providerMutation).revision, configuration_revision:null});
  else if (outcome === 'conflicted') write.reject(new RpcFailure({ code: -32000, message: 'Conflict', data: { kind: 'source_conflict', scope: 'user', expected: 'r1', actual: 'r-external' } }));
  else if (outcome === 'rejected') write.reject(new RpcFailure({ code: -32602, message: 'Invalid provider' }));
  else write.reject(new OutcomeUncertain());
  await flush();
  if (outcome === 'acknowledged') {
    expect(oldUnit.getSnapshot().matches({ mutation: 'acknowledged' })).toBe(true);
    expect(oldUnit.getSnapshot().context.submitted?.committed).toBe('r2');
    expect(commits.count).toBe(1);
  } else {
    expect(oldUnit.getSnapshot().matches({ mutation: 'unconfirmed' })).toBe(true);
    expect(commits.count).toBe(0);
  }
  expect(mutationOutcome(old.getSnapshot()).kind).toBe({ acknowledged: 'committed', conflicted: 'conflict', rejected: 'rejected', uncertain: 'uncertain' }[outcome]);
  expect(old.getSnapshot().status).toBe('stopped');
  expect(oldUnit.getSnapshot().status).toBe('stopped');
  expect(native.system.transactionOwners()).toHaveLength(0);
  expect(retainedBy(native.system)).not.toContain(PROVIDER_SECRET);
  expect(native.pending('configuration/sourceWrite')).toHaveLength(1);
  expect(native.pending('configuration/sourcesRead')).toHaveLength(1);
  expect(native.issuedUnder(2)).toEqual([]);
  const isolated = native.system.settingsTarget(userSettingsTarget, () => undefined).getSnapshot();
  expect(isolated.context.units).toEqual({});
  expect(mutationOutcome(isolated)).toEqual({ kind: 'none' });
  expect(isolated.context.rejection).toBeUndefined();
});

it.each(['generation', 'authority'] as const)('an MCP write settles after %s replacement and refreshes only its authority’s tool catalog', async replacement => {
  const native = scriptedClient();
  onTestFinished(() => native.toolCatalog.invalidate());
  const target = native.system.settingsTarget(userSettingsTarget, () => undefined);
  target.send({ type: 'ATTACH' });
  await flush();
  const before = projection('r1');
  native.pending('configuration/sourcesRead')[0].resolve({ type: 'source_settings', projection: boundedSettings(before) });
  await flush();
  const mutation: SourceMutation = { kind: 'mcp', id: 'notes', authored: null };
  const selector = revisionSelector(mutation);
  const identity = JSON.stringify(mutation);
  const revision = before.user_mcp.revision;
  target.send({ type: 'UNIT.EDIT', identity, selector, revision, value: null });
  target.send({ type: 'UNIT.SUBMIT', identity, selector, revision, mutation });
  await flush();
  const [write] = native.pending('configuration/sourceWrite');
  expect(write).toBeDefined();
  const unit = target.getSnapshot().context.units[identity];

  if (replacement === 'authority') native.replaceAuthority();
  else native.replaceGeneration();
  const source: WorkflowToolSource = { source_id: 'notes', kind: 'mcp', scope: 'user', state: 'listed', tools: [] };
  const read = native.toolCatalog.scope(String(native.transport().authorityRevision), async () => ({ sources: [source] })).source('notes', 'user');
  await read.load();
  const listing = read.getSnapshot();
  expect(listing).toEqual({ status: 'ready', value: source });

  write.resolve({ type: 'sources_written', revision: 'mcp-committed', configuration_revision: null });
  await flush();
  expect(unit.getSnapshot().context.submitted?.committed).toBe('mcp-committed');
  expect(mutationOutcome(target.getSnapshot()).kind).toBe('committed');
  expect(read.getSnapshot()).toEqual(replacement === 'authority' ? listing : { status: 'idle' });
});

it('R26 the configuration system observes its client through exactly one subscription, and an unchanged authority retires nothing', async () => {
  const native = scriptedClient();
  expect(native.subscribers()).toBe(1);
  const target = await observedTarget(native);
  const session = native.system.sessionConfiguration('session-1');
  native.replaceGeneration();
  expect(target.getSnapshot().status).toBe('active');
  expect(session.getSnapshot().status).toBe('active');
  expect(native.system.settingsTarget(userSettingsTarget, () => undefined)).toBe(target);
  expect(native.system.sessionConfiguration('session-1')).toBe(session);
  native.replaceAuthority();
  expect(target.getSnapshot().status).toBe('stopped');
  expect(session.getSnapshot().status).toBe('stopped');
  expect(native.subscribers()).toBe(1);
});

async function observedSession(native: ReturnType<typeof scriptedClient>) {
  const actor = native.system.sessionConfiguration('session-1');
  native.system.retainSession(actor);
  await flush();
  native.pending('session/configuration')[0].resolve({ application: cfg3SourceApplication() });
  await flush();
  return actor;
}

it('R31 a connection generation replacement inside one authority keeps every lifetime and retires only generation-scoped observation', async () => {
  const native = scriptedClient();
  const target = await observedTarget(native);
  const unit = target.getSnapshot().context.units[providerIdentity];
  target.send({ type: 'UNIT.SUBMIT', identity: providerIdentity, selector: revisionSelector(providerMutation), revision: 'r1', mutation: providerMutation });
  await flush();
  const session = await observedSession(native);
  const held = native.system.sessionConfiguration('session-2');
  native.system.retainSession(held);
  await flush();
  native.pending('session/configuration')[1].resolve({ application: cfg3SourceApplication() });
  await flush();
  native.system.releaseSession(session);
  native.replaceGeneration();
  expect(target.getSnapshot().status).toBe('active');
  expect(target.getSnapshot().matches({ authority: 'attached', mutation: 'submitting' })).toBe(true);
  expect(unit.getSnapshot().status).toBe('active');
  expect(held.getSnapshot().status).toBe('active');
  expect(native.system.settingsTarget(userSettingsTarget, () => undefined)).toBe(target);
  expect(native.system.sessionConfiguration('session-2')).toBe(held);
  await flush();
  expect(target.getSnapshot().context.observation).toBeUndefined();
  expect(native.pending('configuration/sourcesRead')).toHaveLength(2);
  expect(held.getSnapshot().context.application).toBeUndefined();
  expect(held.getSnapshot().context.staleApplication).toBeDefined();
  expect(session.getSnapshot().status).toBe('stopped');
  expect(native.system.sessionConfiguration('session-2')).toBe(held);
  // The write submitted on the old generation still settles its exact
  // transaction, and the actor stays live for its whole authority.
  native.pending('configuration/sourceWrite')[0].resolve({type:'sources_written',revision:sourceReceipt(projection('r2'),providerMutation).revision,configuration_revision:null});
  await flush();
  expect(unit.getSnapshot().matches({ mutation: 'acknowledged' })).toBe(true);
  expect(unit.getSnapshot().context.submitted?.committed).toBe('r2');
  expect(target.getSnapshot().status).toBe('active');
  expect(native.system.transactionOwners()).toHaveLength(1);
  expect(native.pending('configuration/sourceWrite')).toHaveLength(1);
  expect(native.issuedUnder(2)).toEqual([]);
});

it('R33 a headless Session observation recovers after a reconnect with no presentation, no Session attachment and no snapshot change', async () => {
  const native = scriptedClient();
  const actor = native.system.sessionConfiguration('session-1');
  expect(native.transport().views).toEqual({});
  expect(native.pending('session/configuration')).toHaveLength(1);
  native.pending('session/configuration')[0].resolve({ application: { ...cfg3SourceApplication(), version: '100' } });
  await flush();
  expect(actor.getSnapshot().context.application?.version).toBe('100');
  native.publish({ connection: 'stale', generation: 2 });
  await flush();
  expect(actor.getSnapshot().context.application).toBeUndefined();
  expect(actor.getSnapshot().context.staleApplication?.version).toBe('100');
  expect(native.pending('session/configuration')).toHaveLength(1);
  native.publish({ connection: 'reconnecting', configuration: {} });
  await flush();
  expect(native.pending('session/configuration')).toHaveLength(1);
  native.publish({ connection: 'resynchronizing' });
  await flush();
  expect(native.pending('session/configuration')).toHaveLength(1);
  native.publish({ connection: 'connected' });
  expect(native.pending('session/configuration')).toHaveLength(2);
  native.pending('session/configuration')[1].resolve({ application: { ...cfg3SourceApplication(), version: '3' } });
  await flush();
  expect(actor.getSnapshot().context.application?.version).toBe('3');
  expect(actor.getSnapshot().matches({ observation: { connected: 'ready' } })).toBe(true);
  native.publish({ sessions: [] });
  native.publish({ uncertain: [] });
  await flush();
  expect(native.pending('session/configuration')).toHaveLength(2);
  expect(native.transport().views).toEqual({});
});

it('R33 a native publication delivered during the reconnect is answered by the one connected read, and later publications are folded unread', async () => {
  const native = scriptedClient();
  const actor = native.system.sessionConfiguration('session-1');
  native.pending('session/configuration')[0].resolve({ application: { ...cfg3SourceApplication(), version: '100' } });
  await flush();
  native.reconnect(() => {
    native.publish({ configuration: { 'session-1': { ...cfg3SourceApplication(), version: '4' } } });
    native.publish({ views: { 'session-1': { id: 'session-1', attachmentIntent: 'wanted', attachment: 'attached', snapshot: {} as never } } });
  });
  expect(native.pending('session/configuration')).toHaveLength(2);
  native.pending('session/configuration')[1].resolve({ application: { ...cfg3SourceApplication(), version: '4' } });
  await flush();
  expect(actor.getSnapshot().context.application?.version).toBe('4');
  expect(native.pending('session/configuration')).toHaveLength(2);
  native.publish({ configuration: { 'session-1': { ...cfg3SourceApplication(), version: '5' } } });
  expect(actor.getSnapshot().context.application?.version).toBe('5');
  expect(native.pending('session/configuration')).toHaveLength(2);
  const settled = actor.getSnapshot();
  for (let delta = 0; delta < 100; delta++) {
    native.publish({ views: { 'session-1': { id: 'session-1', attachmentIntent: 'wanted', attachment: 'attached', snapshot: {} as never } } });
  }
  expect(actor.getSnapshot()).toBe(settled);
  expect(native.pending('session/configuration')).toHaveLength(2);
});

it('R33 a Settings target attached before a reconnect reads exactly once when its generation becomes connected, and no unrelated client publication retries a failed read', async () => {
  const native = scriptedClient();
  const target = native.system.settingsTarget(userSettingsTarget, () => undefined);
  target.send({ type: 'ATTACH' });
  await flush();
  native.pending('configuration/sourcesRead')[0].resolve({type:'source_settings', projection: boundedSettings(projection('r1')) });
  await flush();
  native.reconnect();
  expect(native.pending('configuration/sourcesRead')).toHaveLength(2);
  expect(target.getSnapshot().context.generation).toBe(2);
  native.pending('configuration/sourcesRead')[1].reject(new Error('configuration read unavailable'));
  await flush();
  expect(target.getSnapshot().context.readError).toContain('configuration read unavailable');
  native.publish({ sessions: [] });
  native.publish({ views: {} });
  // A Session's configuration publication replaces the client's whole
  // configuration map, and still concerns no source target.
  publishApplication(native, sessionApplication('session-1', '4'));
  await flush();
  expect(native.pending('configuration/sourcesRead')).toHaveLength(2);
  publishApplication(native, { ...cfg3SourceApplication(), version: '9' });
  await flush();
  expect(native.pending('configuration/sourcesRead')).toHaveLength(3);
});

/** Publish one native application exactly as the real client does: the entry
 * for its scope is replaced and the whole configuration map is a new object. */
function publishApplication(native: ReturnType<typeof scriptedClient>, application: ConfigurationApplication) {
  native.publish({ configuration: { ...native.transport().configuration, [application.scope]: application } });
}
const sessionApplication = (session: string, version: string): ConfigurationApplication =>
  ({ ...cfg3SourceApplication(), scope: session, version });
const workspaceApplication = (directory: string, version: string): ConfigurationApplication =>
  ({ ...cfg3SourceApplication({ kind: 'workspace', directory }), version });
const workspaceProjection = (revision: string, version: string) => {
  const source = projection(revision, workspaceApplication('/workspace/A', version));
  source.target = { kind: 'workspace', directory: '/workspace/A' };
  return source;
};

it('R34 a failed User Settings read is retried by its own source publication alone', async () => {
  const native = scriptedClient();
  const target = native.system.settingsTarget(userSettingsTarget, () => undefined);
  target.send({ type: 'ATTACH' });
  await flush();
  const reads = () => native.pending('configuration/sourcesRead');
  reads()[0].reject(new Error('configuration read unavailable'));
  await flush();
  expect(target.getSnapshot().matches({ authority: { attached: 'blocked' } })).toBe(true);
  expect(target.getSnapshot().context.observation).toBeUndefined();
  publishApplication(native, sessionApplication('session-1', '1'));
  publishApplication(native, workspaceApplication('/workspace/A', '3'));
  publishApplication(native, sessionApplication('session-1', '2'));
  await flush();
  expect(reads()).toHaveLength(1);
  expect(target.getSnapshot().matches({ authority: { attached: 'blocked' } })).toBe(true);
  expect(target.getSnapshot().context.publication).toBeUndefined();
  publishApplication(native, { ...cfg3SourceApplication(), version: '2' });
  await flush();
  expect(reads()).toHaveLength(2);
  publishApplication(native, sessionApplication('session-2', '1'));
  publishApplication(native, { ...cfg3SourceApplication(), version: '3' });
  await flush();
  expect(reads()).toHaveLength(2);
  reads()[1].resolve({type:'source_settings', projection: boundedSettings(projection('r1', userApplication('2'))) });
  await flush();
  expect(reads()).toHaveLength(3);
  reads()[2].resolve({type:'source_settings', projection: boundedSettings(projection('r2', userApplication('3'))) });
  await flush();
  expect(reads()).toHaveLength(3);
  expect(target.getSnapshot().context.observation?.user.revision).toBe('r2');
  publishApplication(native, sessionApplication('session-1', '3'));
  publishApplication(native, workspaceApplication('/workspace/B', '1'));
  await flush();
  expect(reads()).toHaveLength(3);
  target.send({ type: 'REFRESH' });
  await flush();
  expect(reads()).toHaveLength(4);
});

function scriptedHost() {
  const resolutions: { id: string; resolve: (value: { cwd: string }) => void; reject: (reason?: unknown) => void }[] = [];
  const operations: { operation: WorkspaceConfigurationOperation; resolve: (value: WorkspaceConfigurationResult) => void; reject: (reason?: unknown) => void }[] = [];
  const host = {
    resolveWorkspace: (id: string) => { const gate = deferred<{ cwd: string }>(); resolutions.push({ id, ...gate }); return gate.promise; },
    configureWorkspace: (_id: string, _endpoint: string, operation: WorkspaceConfigurationOperation) => {
      const gate = deferred<WorkspaceConfigurationResult>(); operations.push({ operation, ...gate }); return gate.promise;
    },
  } as unknown as ProductHostWorkspaces;
  return { host, resolutions, operations, reads: () => operations.filter(entry => entry.operation.kind === 'read') };
}

it('R34 a failed Workspace Settings read is retried by the publication of its own Host-resolved source scope alone', async () => {
  const native = scriptedClient();
  const scripted = scriptedHost();
  const target = native.system.settingsTarget(workspaceSettingsTarget('wA', 'A'), () => scripted.host);
  target.send({ type: 'ATTACH' });
  await flush();
  expect(scripted.resolutions.map(entry => entry.id)).toEqual(['wA']);
  expect(scripted.reads()).toHaveLength(1);
  publishApplication(native, workspaceApplication('/workspace/A', '1'));
  await flush();
  expect(target.getSnapshot().context.publication).toBeUndefined();
  scripted.resolutions[0].resolve({ cwd: '/workspace/A' });
  await flush();
  expect(target.getSnapshot().context.publication?.scope).toBe('source:workspace:/workspace/A');
  scripted.reads()[0].reject(new Error('Workspace read unavailable'));
  await flush();
  expect(target.getSnapshot().matches({ authority: { attached: 'blocked' } })).toBe(true);
  publishApplication(native, workspaceApplication('/workspace/B', '5'));
  publishApplication(native, sessionApplication('session-1', '1'));
  publishApplication(native, { ...cfg3SourceApplication(), version: '7' });
  await flush();
  expect(scripted.reads()).toHaveLength(1);
  expect(target.getSnapshot().matches({ authority: { attached: 'blocked' } })).toBe(true);
  publishApplication(native, workspaceApplication('/workspace/A', '2'));
  await flush();
  expect(scripted.reads()).toHaveLength(2);
  expect(scripted.resolutions).toHaveLength(1);
  publishApplication(native, workspaceApplication('/workspace/B', '6'));
  publishApplication(native, workspaceApplication('/workspace/A', '3'));
  await flush();
  expect(scripted.reads()).toHaveLength(2);
  scripted.reads()[1].resolve({ kind: 'read', projection: workspaceProjection('ws-1', '2') });
  await flush();
  expect(scripted.reads()).toHaveLength(3);
  scripted.reads()[2].resolve({ kind: 'read', projection: workspaceProjection('ws-2', '3') });
  await flush();
  expect(scripted.reads()).toHaveLength(3);
  publishApplication(native, workspaceApplication('/workspace/B', '7'));
  await flush();
  expect(scripted.reads()).toHaveLength(3);
});

it.each(['rejects transiently', 'is still unanswered'] as const)('R34 a successful Workspace read names its own publication scope when the Host resolution %s, so its exact source publication alone drives convergence', async resolution => {
  const native = scriptedClient();
  const scripted = scriptedHost();
  const target = native.system.settingsTarget(workspaceSettingsTarget('wA', 'A'), () => scripted.host);
  target.send({ type: 'ATTACH' });
  await flush();
  publishApplication(native, workspaceApplication('/workspace/A', '1'));
  await flush();
  expect(scripted.resolutions).toHaveLength(1);
  expect(scripted.reads()).toHaveLength(1);
  expect(target.getSnapshot().context.publication).toBeUndefined();
  if (resolution === 'rejects transiently') {
    scripted.resolutions[0].reject(new Error('Host resolution temporarily unavailable'));
    await flush();
    expect(target.getSnapshot().context.publication).toBeUndefined();
  }
  scripted.reads()[0].resolve({ kind: 'read', projection: workspaceProjection('ws-1', '1') });
  await flush();
  let snapshot = target.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('ws-1');
  expect(snapshot.context.publication).toEqual(workspaceApplication('/workspace/A', '1'));
  expect(snapshot.matches({ authority: { attached: 'idle' } })).toBe(true);
  expect(scripted.reads()).toHaveLength(1);
  if (resolution === 'is still unanswered') {
    scripted.resolutions[0].resolve({ cwd: '/workspace/A' });
    await flush();
    expect(scripted.reads()).toHaveLength(1);
  }
  publishApplication(native, workspaceApplication('/workspace/B', '5'));
  publishApplication(native, sessionApplication('session-1', '1'));
  publishApplication(native, { ...cfg3SourceApplication(), version: '7' });
  await flush();
  expect(scripted.reads()).toHaveLength(1);
  const generation = target.getSnapshot().context.generation;
  publishApplication(native, workspaceApplication('/workspace/A', '2'));
  await flush();
  expect(scripted.reads()).toHaveLength(2);
  expect(scripted.resolutions).toHaveLength(1);
  expect(target.getSnapshot().context.generation).toBe(generation);
  scripted.reads()[1].resolve({ kind: 'read', projection: workspaceProjection('ws-2', '2') });
  await flush();
  snapshot = target.getSnapshot();
  expect(snapshot.context.observation?.user.revision).toBe('ws-2');
  expect(snapshot.matches({ authority: { attached: 'idle' } })).toBe(true);
  expect(scripted.reads()).toHaveLength(2);
});

it('R34 a Workspace nothing has named attributes no publication, and the next successful read names it without the Host resolution', async () => {
  const native = scriptedClient();
  const scripted = scriptedHost();
  const target = native.system.settingsTarget(workspaceSettingsTarget('wA', 'A'), () => scripted.host);
  target.send({ type: 'ATTACH' });
  await flush();
  scripted.resolutions[0].reject(new Error('Host unavailable'));
  scripted.reads()[0].reject(new Error('Host unavailable'));
  await flush();
  expect(target.getSnapshot().matches({ authority: { attached: 'blocked' } })).toBe(true);
  publishApplication(native, workspaceApplication('/workspace/A', '1'));
  publishApplication(native, workspaceApplication('/workspace/wA', '1'));
  await flush();
  expect(scripted.reads()).toHaveLength(1);
  expect(target.getSnapshot().context.publication).toBeUndefined();
  target.send({ type: 'REFRESH' });
  await flush();
  expect(scripted.reads()).toHaveLength(2);
  expect(scripted.resolutions).toHaveLength(2);
  scripted.resolutions[1].reject(new Error('Host unavailable'));
  scripted.reads()[1].resolve({ kind: 'read', projection: workspaceProjection('ws-1', '1') });
  await flush();
  expect(target.getSnapshot().context.publication).toEqual(workspaceApplication('/workspace/A', '1'));
  publishApplication(native, workspaceApplication('/workspace/A', '2'));
  await flush();
  expect(scripted.reads()).toHaveLength(3);
});

const statusMutation: SourceMutation = { kind: 'config', mutation: { unit: 'time', authored: { enabled: true } } };
const statusIdentity = JSON.stringify({ kind: 'config', mutation: { unit: 'time', authored: null } });
const editStatus = (actor: ReturnType<typeof settingsActor>, revision: string) =>
  actor.send({ type: 'UNIT.EDIT', identity: statusIdentity, selector: revisionSelector(statusMutation), revision, value: { enabled: true } });
const submitStatus = (actor: ReturnType<typeof settingsActor>, revision: string) =>
  actor.send({ type: 'UNIT.SUBMIT', identity: statusIdentity, selector: revisionSelector(statusMutation), revision, mutation: statusMutation });
const admitted = (actor: ReturnType<typeof settingsActor>) => admitsSourceMutation(actor.getSnapshot().context);
function expectStatusDraftIntact(actor: ReturnType<typeof settingsActor>) {
  const status = unitOf(actor, statusIdentity).getSnapshot();
  expect(status.matches({ intent: 'dirty' })).toBe(true);
  expect(status.matches({ mutation: 'idle' })).toBe(true);
  expect(status.context.draft).toEqual({ value: { enabled: true } });
  expect(status.context.base).toBe('r1');
}

it('R35 a mutation natively submitting refuses every other unit, which keeps its draft', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  editStatus(actor, 'r1');
  expect(admitted(actor)).toBe(true);
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expect(admitted(actor)).toBe(false);
  const before = actor.getSnapshot();
  expect(before.can({ type: 'UNIT.SUBMIT', identity: statusIdentity, selector: revisionSelector(statusMutation), revision: 'r1', mutation: statusMutation })).toBe(false);
  submitStatus(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expect(actor.getSnapshot().context.submission?.identity).toBe(toolsIdentity);
  expectStatusDraftIntact(actor);
  actor.send({ type: 'UNIT.EDIT', identity: statusIdentity, selector: revisionSelector(statusMutation), revision: 'r1', value: { enabled: true } });
  expectStatusDraftIntact(actor);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'committed' });
  expect(admitted(actor)).toBe(false);
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve(projection('r2'));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'saved', observed: true });
  expect(admitted(actor)).toBe(true);
  expect(scripted.writes).toHaveLength(1);
  expect(unitOf(actor, statusIdentity).getSnapshot().context.draft).toEqual({ value: { enabled: true } });
});

it.each(['r2', 'r-external'])('R35 only observing the exact sibling commit advances a draft (observed %s)', async revision => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  editStatus(actor, 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  expect(unitOf(actor).getSnapshot().matches({ mutation: 'acknowledged' })).toBe(true);
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('r1');
  expect(actor.getSnapshot().context.unobservedSettlement).toMatchObject({ identity: toolsIdentity, committed: true, revision: 'r2' });
  expect(admitted(actor)).toBe(false);
  submitStatus(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expectStatusDraftIntact(actor);
  scripted.reads[1].resolve(projection(revision));
  await flush();
  expect(admitted(actor)).toBe(true);
  const draft = unitOf(actor, statusIdentity).getSnapshot();
  expect(draft.context.draft).toEqual({ value: { enabled: true } });
  expect(requiresReview(draft)).toBe(revision !== 'r2');
  if (revision !== 'r2') {
    expect(draft.context.base).toBe('r1');
    actor.send({ type: 'UNIT.REVIEW', identity: statusIdentity });
  }
  submitStatus(actor, revision);
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe(revision);
  expect(scripted.writes[1].mutation).toEqual(statusMutation);
});

it('R35 a pre-commit read adopted after a Workspace commit is current observation, yet still admits no second mutation', async () => {
  const scripted = scriptedPort(true);
  const actor = settingsActor(scripted.port, userApplication('1'), true);
  await flush();
  scripted.reads[0].resolve(projection('r1', userApplication('1')));
  await flush();
  edit(actor, ['read'], 'r1');
  editStatus(actor, 'r1');
  submit(actor, 'r1');
  await flush();
  reconnect(actor, 1, userApplication('2'));
  await flush();
  expect(scripted.reads).toHaveLength(2);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')), reread: { status: 'observed', projection: projection('r2', userApplication('2')) } });
  await flush();
  scripted.reads[1].resolve(projection('r1', userApplication('2')));
  await flush();
  expect(actor.getSnapshot().context.observation?.user.revision).toBe('r1');
  expect(actor.getSnapshot().context.readError).toBe('');
  expect(admitted(actor)).toBe(false);
  submitStatus(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expectStatusDraftIntact(actor);
  expect(scripted.reads).toHaveLength(3);
  scripted.reads[2].resolve(projection('r2', userApplication('2')));
  await flush();
  expect(admitted(actor)).toBe(true);
});

it('R35 a commit whose post-commit read fails exposes no pre-commit authority and replays nothing', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  editStatus(actor, 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r2')) });
  await flush();
  scripted.reads[1].reject(new Error('post-commit read unavailable'));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'saved', observed: false });
  expect(admitted(actor)).toBe(false);
  submitStatus(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(2);
  expectStatusDraftIntact(actor);
  actor.send({ type: 'REFRESH' });
  await flush();
  scripted.reads[2].resolve(projection('r2'));
  await flush();
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'saved', observed: true });
  expect(admitted(actor)).toBe(true);
  expect(scripted.writes).toHaveLength(1);
});

it.each([
  ['conflict', new RpcFailure({ code: -32000, message: 'conflict', data: { kind: 'source_conflict', scope: 'user', expected: 'r1', actual: 'r9' } })],
  ['rejection', new Error('native refused')],
  ['unknown outcome', new OutcomeUncertain()],
] as const)('R35 a %s holds the barrier until its post-settlement read is adopted', async (_kind, failure) => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r1'));
  await flush();
  edit(actor, ['read'], 'r1');
  editStatus(actor, 'r1');
  submit(actor, 'r1');
  await flush();
  scripted.writes[0].reject(failure);
  await flush();
  expect(scripted.reads).toHaveLength(2);
  expect(admitted(actor)).toBe(false);
  submitStatus(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  expectStatusDraftIntact(actor);
  scripted.reads[1].resolve(projection('r1'));
  await flush();
  expect(admitted(actor)).toBe(true);
  submitStatus(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe('r1');
});

// ── 37. Same-unit editing across a definitive commit ────────────────────────
//
// A definitive acknowledgement advances the unit's CAS base to the committed
// revision at once, while the authoritative projection every editor renders
// still carries the source before the commit. A draft begun in that window
// would be fenced on the new revision yet derived from the old value, so no
// CAS could stop it from restoring what the commit replaced. A semantic unit
// whose definitive commit still awaits authoritative observation is therefore
// not a valid source for a new same-unit draft; every other unit stays
// editable behind the target-wide submission barrier.

it('R37 a unit whose definitive commit awaits its observation refuses a new edit, and resumes from the observed source', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r0'));
  await flush();
  edit(actor, ['read'], 'r0');
  submit(actor, 'r0');
  await flush();
  const first = unitOf(actor);
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r1')) });
  await flush();
  let unit = first.getSnapshot();
  expect(awaitingCommitObservation(unit)).toBe(true);
  expect(unit.context).toMatchObject({ base: 'r1', observed: 'r0' });
  expect(unit.context.draft).toBeUndefined();
  expect(unit.matches({ intent: 'clean' })).toBe(true);
  const generation = unit.context.generation;
  // An edit derived from the pre-commit projection is refused by the unit
  // itself: no draft, no new intent generation, nothing written.
  edit(actor, ['write'], 'r0');
  await flush();
  unit = first.getSnapshot();
  expect(unit.context.draft).toBeUndefined();
  expect(unit.context.generation).toBe(generation);
  expect(unit.matches({ intent: 'clean', mutation: { acknowledged: 'awaitingObservation' } })).toBe(true);
  expect(unit.context).toMatchObject({ base: 'r1', observed: 'r0' });
  expect(scripted.writes).toHaveLength(1);
  expect(admitted(actor)).toBe(false);
  editStatus(actor, 'r0');
  expect(unitOf(actor, statusIdentity).getSnapshot().context.draft).toEqual({ value: { enabled: true } });
  submitStatus(actor, 'r0');
  await flush();
  expect(scripted.writes).toHaveLength(1);
  scripted.reads[1].resolve(projection('r1'));
  await flush();
  expectRetired(actor);
  expect(admitted(actor)).toBe(true);
  expect(mutationOutcome(actor.getSnapshot())).toEqual({ kind: 'saved', observed: true });
  edit(actor, ['read', 'write'], 'r1');
  const second = unitOf(actor);
  expect(second).not.toBe(first);
  expect(second.getSnapshot().context).toMatchObject({ base: 'r1', observed: 'r1', draft: { value: ['read', 'write'] } });
  expect(awaitingCommitObservation(second.getSnapshot())).toBe(false);
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe('r1');
  expect(scripted.writes[1].mutation).toEqual(toolsMutation);
});

it('R37 a newer intent authored before the acknowledgement survives it, is frozen until the observation, then editable again', async () => {
  const scripted = scriptedPort();
  const actor = settingsActor(scripted.port);
  await flush();
  scripted.reads[0].resolve(projection('r0'));
  await flush();
  edit(actor, ['read'], 'r0');
  submit(actor, 'r0');
  await flush();
  edit(actor, ['read', 'write'], 'r0');
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection('r1')) });
  await flush();
  let unit = unitOf(actor).getSnapshot();
  expect(awaitingCommitObservation(unit)).toBe(true);
  expect(unit.context.draft).toEqual({ value: ['read', 'write'] });
  const generation = unit.context.generation;
  edit(actor, ['write'], 'r0');
  unit = unitOf(actor).getSnapshot();
  expect(unit.context.draft).toEqual({ value: ['read', 'write'] });
  expect(unit.context.generation).toBe(generation);
  scripted.reads[1].resolve(projection('r1'));
  await flush();
  unit = unitOf(actor).getSnapshot();
  expect(unit.matches({ intent: 'dirty', mutation: 'settled', lifetime: 'live' })).toBe(true);
  expect(unit.context).toMatchObject({ base: 'r1', observed: 'r1' });
  edit(actor, ['read', 'write', 'shell'], 'r1');
  expect(unitOf(actor).getSnapshot().context.draft).toEqual({ value: ['read', 'write', 'shell'] });
  submit(actor, 'r1');
  await flush();
  expect(scripted.writes).toHaveLength(2);
  expect(scripted.writes[1].expected).toBe('r1');
});

function navigationActor(lookup: (directory: string) => Promise<OwnerResolution>) {
  const actor = createActor(settingsNavigationMachine, { input: { lookup } });
  actor.start();
  return actor;
}

it.each(['resolved', 'failed'] as const)('R14 a stale owner lookup that %s after a newer navigation mutates nothing', async outcome => {
  const gate = deferred<OwnerResolution>();
  const lookup = vi.fn(() => gate.promise);
  const actor = navigationActor(lookup);
  actor.send({ type: 'OPEN.OWNER', directory: '/workspace/A' });
  expect(actor.getSnapshot().matches('resolvingOwner')).toBe(true);
  actor.send({ type: 'OPEN', target: userSettingsTarget });
  gate.resolve(outcome === 'resolved' ? { kind: 'resolved', id: 'wA', displayName: 'Workspace A' } : { kind: 'failed', message: 'stale owner lookup failed' });
  await flush();
  expect(actor.getSnapshot().context.target).toEqual(userSettingsTarget);
  expect(actor.getSnapshot().context.page).toBe('general');
  expect(actor.getSnapshot().context.error).toBe('');
  expect(lookup).toHaveBeenCalledTimes(1);
});

it('R15 a lookup completing under a replaced authority mutates nothing', async () => {
  const gate = deferred<OwnerResolution>();
  const actor = navigationActor(() => gate.promise);
  actor.send({ type: 'SUSPEND' });
  actor.send({ type: 'OPEN.OWNER', directory: '/workspace/A' });
  actor.send({ type: 'RETIRE' });
  gate.resolve({ kind: 'retired' });
  await flush();
  expect(actor.getSnapshot().context.page).toBe('general');
  expect(actor.getSnapshot().context.error).toBe('');
  expect(actor.getSnapshot().context.target).toEqual(userSettingsTarget);
});

it('R15 a current lookup still commits the exact registered owning Workspace', async () => {
  const actor = navigationActor(async () => ({ kind: 'resolved', id: 'wA', displayName: 'Workspace A' }));
  actor.send({ type: 'OPEN.OWNER', directory: '/workspace/A' });
  await flush();
  expect(actor.getSnapshot().context.target).toEqual(workspaceSettingsTarget('wA', 'Workspace A'));
  expect(actor.getSnapshot().context.page).toBe('models');
  expect(actor.getSnapshot().context.focus).toEqual({});
});

it('R15 an unregistered owning Workspace reports explicitly and opens nothing', async () => {
  const actor = navigationActor(async directory => ({ kind: 'unregistered', directory }));
  actor.send({ type: 'OPEN.OWNER', directory: '/workspace/revoked' });
  await flush();
  expect(displayText(translator('en'), actor.getSnapshot().context.error)).toContain('/workspace/revoked is not registered');
  expect(actor.getSnapshot().context.page).toBe('general');
  expect(actor.getSnapshot().context.target).toEqual(userSettingsTarget);
});

it('S2-01 User Settings lands on General and a Workspace lands on its first constrained page', () => {
  const actor = navigationActor(async () => ({ kind: 'retired' }));
  actor.send({ type: 'OPEN', target: userSettingsTarget });
  expect(actor.getSnapshot().context.page).toBe('general');
  actor.send({ type: 'OPEN', target: workspaceSettingsTarget('wA', 'Workspace A') });
  expect(actor.getSnapshot().context.page).toBe('models');
});

it('S2-09 each page keeps its own detail focus across page changes, and a new target starts with none', () => {
  const actor = navigationActor(async () => ({ kind: 'retired' }));
  actor.send({ type: 'OPEN', target: userSettingsTarget });
  actor.send({ type: 'SELECT', page: 'models' });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'deepseek' } });
  actor.send({ type: 'SELECT', page: 'tools' });
  actor.send({ type: 'FOCUS', focus: { kind: 'tool', name: 'search' } });
  actor.send({ type: 'SELECT', page: 'models' });
  expect(actor.getSnapshot().context.focus).toEqual({
    models: { kind: 'provider', id: 'deepseek' },
    tools: { kind: 'tool', name: 'search' },
  });
  actor.send({ type: 'FOCUS' });
  expect(actor.getSnapshot().context.focus).toEqual({ tools: { kind: 'tool', name: 'search' } });
  actor.send({ type: 'OPEN', target: workspaceSettingsTarget('wA', 'Workspace A') });
  expect(actor.getSnapshot().context.focus).toEqual({});
});

it('S2-01 Connection is the Advanced sub-surface of the global client, never a seventh page', () => {
  const actor = navigationActor(async () => ({ kind: 'retired' }));
  actor.send({ type: 'OPEN', target: userSettingsTarget });
  actor.send({ type: 'SELECT', page: 'models' });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'deepseek' } });
  actor.send({ type: 'OPEN.CONNECTION' });
  expect(actor.getSnapshot().context.page).toBe('advanced');
  expect(actor.getSnapshot().context.focus).toEqual({ models: { kind: 'provider', id: 'deepseek' }, advanced: { kind: 'connection' } });
  actor.send({ type: 'OPEN', target: workspaceSettingsTarget('wA', 'Workspace A') });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'workspace-only' } });
  actor.send({ type: 'OPEN.CONNECTION' });
  expect(actor.getSnapshot().context.target).toEqual(userSettingsTarget);
  expect(actor.getSnapshot().context.focus).toEqual({ advanced: { kind: 'connection' } });
});

it('S2-01 Settings internal sections remain navigable independently of Shell visibility', () => {
  const actor = navigationActor(async () => ({ kind: 'retired' }));
  actor.send({ type: 'SELECT', page: 'models' });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'deepseek' } });
  actor.send({ type: 'SUSPEND' });
  expect(actor.getSnapshot().context.page).toBe('models');
  expect(actor.getSnapshot().context.focus).toEqual({ models: { kind: 'provider', id: 'deepseek' } });
});

const workspaceA = workspaceSettingsTarget('wA', 'Workspace A');
const everyPage: readonly SettingsPage[] = ['general', 'models', 'agent', 'tools', 'extensions', 'advanced'];
const everyFocus: readonly SettingsFocus[] = [
  { kind: 'provider', id: 'deepseek' }, { kind: 'model', id: 'main', provider: 'deepseek' },
  { kind: 'tool', name: 'search' }, { kind: 'connection' },
];
const legal = {
  user: { general: [], models: ['provider', 'model'], agent: [], tools: ['tool'], extensions: [], advanced: ['connection'] },
  workspace: { models: ['provider', 'model'], agent: [], tools: ['tool'], extensions: [], advanced: [] },
} as const satisfies Record<'user' | 'workspace', Partial<Record<SettingsPage, readonly SettingsFocus['kind'][]>>>;
function opened(target = userSettingsTarget as typeof userSettingsTarget | typeof workspaceA) {
  const actor = navigationActor(async () => ({ kind: 'retired' }));
  actor.send({ type: 'OPEN', target });
  return actor;
}
function expectLegal(actor: ReturnType<typeof navigationActor>) {
  const { target, page, focus } = actor.getSnapshot().context;
  if (page === undefined) return;
  expect(settingsPages(target)).toContain(page);
  for (const [owner, detail] of Object.entries(focus)) expect(admitsFocus(target, owner as SettingsPage, detail as SettingsFocus)).toBe(true);
}

it.each(['user', 'workspace'] as const)('N01 the %s target admits exactly its legal page and focus matrix', kind => {
  const target = kind === 'user' ? userSettingsTarget : workspaceA;
  const matrix: Partial<Record<SettingsPage, readonly string[]>> = legal[kind];
  expect(settingsPages(target)).toEqual(Object.keys(matrix));
  for (const page of everyPage) for (const focus of everyFocus) {
    const actor = opened(target);
    const landing = actor.getSnapshot().context.page;
    actor.send({ type: 'SELECT', page });
    const pageLegal = page in matrix;
    expect(actor.getSnapshot().context.page).toBe(pageLegal ? page : landing);
    if (!pageLegal) continue;
    actor.send({ type: 'FOCUS', focus });
    const focusLegal = matrix[page]!.includes(focus.kind);
    expect(admitsFocus(target, page, focus)).toBe(focusLegal);
    expect(actor.getSnapshot().context.focus).toEqual(focusLegal ? { [page]: focus } : {});
    expectLegal(actor);
  }
});

it('N02 a Workspace target refuses General and stays on the page it had', () => {
  const actor = opened(workspaceA);
  actor.send({ type: 'SELECT', page: 'tools' });
  actor.send({ type: 'SELECT', page: 'general' });
  expect(actor.getSnapshot().context.page).toBe('tools');
  expectLegal(actor);
});

it('N03 a Workspace target can never enter Connection focus', () => {
  const actor = opened(workspaceA);
  actor.send({ type: 'SELECT', page: 'advanced' });
  actor.send({ type: 'FOCUS', focus: { kind: 'connection' } });
  expect(actor.getSnapshot().context.page).toBe('advanced');
  expect(actor.getSnapshot().context.focus).toEqual({});
  expectLegal(actor);
});

it('N04 Models refuses a Tool focus and Extensions refuses a Provider or Model focus', () => {
  const actor = opened();
  actor.send({ type: 'SELECT', page: 'models' });
  actor.send({ type: 'FOCUS', focus: { kind: 'tool', name: 'search' } });
  expect(actor.getSnapshot().context.focus).toEqual({});
  actor.send({ type: 'SELECT', page: 'extensions' });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'deepseek' } });
  actor.send({ type: 'FOCUS', focus: { kind: 'model', id: 'main' } });
  actor.send({ type: 'FOCUS', focus: { kind: 'connection' } });
  expect(actor.getSnapshot().context.focus).toEqual({});
  expectLegal(actor);
});

it.each(['general', 'agent', 'extensions'] as const)('N05 %s admits no secondary focus of any kind', page => {
  const actor = opened();
  actor.send({ type: 'SELECT', page });
  for (const focus of everyFocus) actor.send({ type: 'FOCUS', focus });
  expect(actor.getSnapshot().context.page).toBe(page);
  expect(actor.getSnapshot().context.focus).toEqual({});
});

it('N06 an illegal FOCUS refused on one page leaves every other page\'s focus intact', () => {
  const actor = opened();
  actor.send({ type: 'SELECT', page: 'models' });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'deepseek' } });
  actor.send({ type: 'FOCUS', focus: { kind: 'connection' } });
  expect(actor.getSnapshot().context.focus).toEqual({ models: { kind: 'provider', id: 'deepseek' } });
});

it('N07 switching User → Workspace drops User-only focus and lands on a Workspace page', () => {
  const actor = opened();
  actor.send({ type: 'SELECT', page: 'models' });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'deepseek' } });
  actor.send({ type: 'SELECT', page: 'advanced' });
  actor.send({ type: 'FOCUS', focus: { kind: 'connection' } });
  actor.send({ type: 'SELECT', page: 'general' });
  actor.send({ type: 'OPEN', target: workspaceA });
  expect(actor.getSnapshot().context.target).toEqual(workspaceA);
  expect(actor.getSnapshot().context.page).toBe('models');
  expect(actor.getSnapshot().context.focus).toEqual({});
  expectLegal(actor);
  const owner = navigationActor(async () => ({ kind: 'resolved', id: 'wA', displayName: 'Workspace A' }));
  owner.send({ type: 'OPEN.CONNECTION' });
  owner.send({ type: 'OPEN.OWNER', directory: '/workspace/A' });
  return flush().then(() => {
    expect(owner.getSnapshot().context.target).toEqual(workspaceA);
    expect(owner.getSnapshot().context.page).toBe('models');
    expect(owner.getSnapshot().context.focus).toEqual({});
    expectLegal(owner);
  });
});

it('N08 OPEN.CONNECTION explicitly retargets to User, Advanced and Connection focus', () => {
  const actor = opened(workspaceA);
  actor.send({ type: 'SELECT', page: 'tools' });
  actor.send({ type: 'FOCUS', focus: { kind: 'tool', name: 'reviewer' } });
  actor.send({ type: 'OPEN.CONNECTION' });
  expect(actor.getSnapshot().context).toMatchObject({ target: userSettingsTarget, page: 'advanced', focus: { advanced: { kind: 'connection' } } });
  expect(actor.getSnapshot().context.focus.tools).toBeUndefined();
  expectLegal(actor);
  const closed = navigationActor(async () => ({ kind: 'retired' }));
  closed.send({ type: 'OPEN.CONNECTION' });
  expect(closed.getSnapshot().context).toMatchObject({ target: userSettingsTarget, page: 'advanced', focus: { advanced: { kind: 'connection' } } });
});

it('N09 legal per-page focus is restored after leaving a page, and illegal attempts in between change nothing', () => {
  const actor = opened();
  actor.send({ type: 'SELECT', page: 'models' });
  actor.send({ type: 'FOCUS', focus: { kind: 'model', id: 'main', provider: 'deepseek' } });
  actor.send({ type: 'SELECT', page: 'tools' });
  actor.send({ type: 'FOCUS', focus: { kind: 'tool', name: 'search' } });
  actor.send({ type: 'SELECT', page: 'agent' });
  actor.send({ type: 'FOCUS', focus: { kind: 'provider', id: 'elsewhere' } });
  actor.send({ type: 'SELECT', page: 'advanced' });
  actor.send({ type: 'FOCUS', focus: { kind: 'connection' } });
  actor.send({ type: 'SELECT', page: 'models' });
  expect(actor.getSnapshot().context.focus.models).toEqual({ kind: 'model', id: 'main', provider: 'deepseek' });
  actor.send({ type: 'SELECT', page: 'tools' });
  expect(actor.getSnapshot().context.focus.tools).toEqual({ kind: 'tool', name: 'search' });
  actor.send({ type: 'SELECT', page: 'advanced' });
  expect(actor.getSnapshot().context.focus.advanced).toEqual({ kind: 'connection' });
  expect(actor.getSnapshot().context.focus).not.toHaveProperty('agent');
  expectLegal(actor);
});

it('composer and Settings holders share one target transaction owner; opening rereads and closing one keeps the other observing', async () => {
  const native = scriptedClient();
  const actor = native.system.settingsTarget(userSettingsTarget, () => undefined);
  native.system.retainTarget(actor);
  native.pending('configuration/sourcesRead')[0].resolve({type:'source_settings', projection: boundedSettings(projection('r1')) });
  await flush();
  native.system.retainTarget(actor);
  expect(native.pending('configuration/sourcesRead')).toHaveLength(2);
  native.pending('configuration/sourcesRead')[1].resolve({type:'source_settings', projection: boundedSettings(projection('r2')) });
  await flush();
  native.system.releaseTarget(actor);
  native.reconnect();
  expect(native.pending('configuration/sourcesRead')).toHaveLength(3);
  native.pending('configuration/sourcesRead')[2].resolve({type:'source_settings', projection: boundedSettings(projection('r3')) });
  await flush();
  expect(actor.getSnapshot().context.observation).toMatchObject(projection('r3'));
  native.system.releaseTarget(actor);
  native.reconnect();
  expect(native.pending('configuration/sourcesRead')).toHaveLength(3);
});

const approvalSource = (revision: string, mode: 'plan' | 'full_access'): SourceSettings => ({
  ...cfg3Source(), target: { kind: 'workspace', directory: '/workspace' },
  workspace: { path: '/workspace/rustx.toml', revision, authored: { approval_mode: mode } }, prospective_approval_mode: mode,
});
function requestApproval(actor: ReturnType<typeof settingsActor>) {
  const mutation = approvalMutation('full_access');
  actor.send({ type: 'UNIT.EDIT', identity: approvalIdentity, selector: revisionSelector(mutation), revision: 'workspace-1', value: 'full_access' });
  actor.send({ type: 'UNIT.SUBMIT', identity: approvalIdentity, selector: revisionSelector(mutation), revision: 'workspace-1', mutation });
}
it.each([['2', false], ['3', false], ['3', true]] as const)('approval reread at version 2 must cover publication %s before sending (conflict %s)', async (version, conflict) => {
  const scripted = scriptedPort(true);
  const application = (v: string) => workspaceApplication('/workspace', v);
  const actor = settingsActor(scripted.port, application('1'), true);
  scripted.reads[0].resolve({ ...approvalSource('workspace-1', 'plan'), application: application('1') });
  await flush();
  requestApproval(actor);
  reconnect(actor, 1, application(version));
  await flush();
  expect(scripted.reads).toHaveLength(1);
  const projection = { ...approvalSource('workspace-2', 'full_access'), application: application('2') };
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(projection), reread: { status: 'observed', projection } });
  await flush();
  if (version === '3') {
    expect(workspaceApprovalBlock(actor)).toBeDefined();
    scripted.reads[1].resolve({ ...(conflict ? approvalSource('workspace-3', 'plan') : projection), application: application('3') });
    await flush();
  }
  expect(scripted.reads).toHaveLength(version === '3' ? 2 : 1);
  expect(workspaceApprovalBlock(actor)).toBe(conflict ? 'workspace:approval.conflict' : undefined);
  expect(actor.getSnapshot().context.observation?.application?.version).toBe(version);
  actor.stop();
});
it('a newer publication recovers a failed approval reread without repeating the write', async () => {
  const scripted = scriptedPort(true);
  const application = (v: string) => workspaceApplication('/workspace', v);
  const actor = settingsActor(scripted.port, application('1'), true);
  scripted.reads[0].resolve({ ...approvalSource('workspace-1', 'plan'), application: application('1') });
  await flush();
  requestApproval(actor);
  reconnect(actor, 1, application('3'));
  await flush();
  expect(scripted.reads).toHaveLength(1);
  scripted.writes[0].resolve({
    acknowledgement: sourceReceipt(approvalSource('workspace-2', 'full_access')),
    reread: { status: 'failed', error: new Error('transient read failure') },
  });
  await flush();
  expect(workspaceApprovalBlock(actor)).toBeDefined();
  expect(scripted.reads).toHaveLength(2);
  scripted.reads[1].resolve({ ...approvalSource('workspace-2', 'full_access'), application: application('3') });
  await flush();
  expect(workspaceApprovalBlock(actor)).toBeUndefined();
  expect(actor.getSnapshot().context.observation?.application?.version).toBe('3');
  expect(scripted.writes).toHaveLength(1);
  expect(scripted.reads).toHaveLength(2);
  actor.stop();
});
it('first-submit readiness remains closed across approval write, confirmed commit and failed reread until exact source observation', async () => {
  const scripted = scriptedPort(); const actor = settingsActor(scripted.port, undefined, true);
  scripted.reads[0].resolve(approvalSource('workspace-1', 'plan')); await flush();
  expect(workspaceApprovalBlock(actor)).toBeUndefined();
  requestApproval(actor);
  expect(workspaceApprovalBlock(actor)).toBe('workspace:approval.applying');
  expect(scripted.writes[0].expected).toBe('workspace-1');
  scripted.writes[0].resolve({ acknowledgement: sourceReceipt(approvalSource('workspace-2', 'full_access')) }); await flush();
  expect(workspaceApprovalBlock(actor)).toBe('workspace:approval.saved');
  scripted.reads.at(-1)!.reject(new Error('Read unavailable')); await flush();
  expect(workspaceApprovalBlock(actor)).toBe('workspace:approval.saved');
  actor.send({ type: 'REFRESH' });
  scripted.reads.at(-1)!.resolve(approvalSource('workspace-2', 'full_access')); await flush();
  expect(workspaceApprovalBlock(actor)).toBeUndefined();
  expect(actor.getSnapshot().context.observation?.prospective_approval_mode).toBe('full_access');
  expect(scripted.writes).toHaveLength(1); actor.stop();
});
it.each([new OutcomeUncertain(), new RpcFailure({ code: -32000, message: 'Conflict', data: { kind: 'source_conflict', scope: 'workspace', expected: 'workspace-1', actual: 'external' } })])('permission uncertainty/conflict preserves intent and refuses admission after a reread: %s', async error => {
  const scripted = scriptedPort(); const actor = settingsActor(scripted.port, undefined, true);
  scripted.reads[0].resolve(approvalSource('workspace-1', 'plan')); await flush(); requestApproval(actor);
  scripted.writes[0].reject(error); await flush();
  scripted.reads.at(-1)!.resolve(approvalSource('external', 'plan')); await flush();
  expect(workspaceApprovalBlock(actor)).toMatch(/^workspace:approval\.(uncertain|conflict)$/);
  expect(actor.getSnapshot().context.units[approvalIdentity]?.getSnapshot().context.draft?.value).toBe('full_access');
  expect(scripted.writes).toHaveLength(1); actor.stop();
});
