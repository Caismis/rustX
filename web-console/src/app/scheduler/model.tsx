import { blake3 } from '@noble/hashes/blake3.js';
import { bytesToHex } from '@noble/hashes/utils.js';
import { useMemo, useSyncExternalStore } from 'react';
import { randomUuid } from '../../../../protocol/app-server/random';
import type { ScheduleValue, ScheduleMutation, ScheduleCommand, ScheduleCommandResult } from '../../../../protocol/app-server/v100';
import type { SessionSummary } from '../../client/contracts';
import type { AppServerClient } from '../../client/app-server';
import { isOutcomeUncertain, RpcFailure, RequestNotDispatched } from '../../client/errors';
import { TaskEditor } from './editor';

export interface TaskScope { session_id: string; node_id: string }
export type TaskRef = Pick<ScheduleValue, 'id'>;
export const taskKey = (ref: TaskRef) => ref.id;
export const taskRef = ({ id }: TaskRef): TaskRef => ({ id });
export const targetSession = (row: ScheduleValue) => row.target.kind === 'new' ? undefined : row.target.sessionId;
export const forSession = (row: ScheduleValue, id: string) => row.status === 'active' && targetSession(row) === id;
export interface TaskCatalog {
  records: readonly ScheduleValue[];
  sessions: ReadonlyMap<string, SessionSummary>;
  loading: boolean;
  connected: boolean;
  issue: boolean;
  revision: number;
  noticeId: number;
  uncertain: ReadonlySet<string>;
  notice?: 'updated' | 'deleted' | 'failed';
}
export class TaskChangeError extends Error {
  constructor(readonly kind: 'conflict' | 'uncertain' | 'invalid' | 'failed', readonly detail?: string) { super(kind); }
}
/** A schedule belongs to the ProductRoot. Only command admission needs a Session.
 * Closing a view retires its reads, never an admitted mutation. */
export class SchedulerModel {
  private listeners = new Set<() => void>();
  private records = new Map<string, ScheduleValue>();
  private sessions = new Map<string, SessionSummary>();
  private global = 0;
  private epoch = 0;
  private authority?: string;
  private generation = -1;
  private revision = 0;
  private loading = 0;
  private connected = false;
  private notice?: TaskCatalog['notice'];
  private noticeId = 0;
  private failures = new Set<string>();
  private changes = new Map<string, { scope: TaskScope; command: ScheduleCommand; pending: boolean }>();
  private snapshot: TaskCatalog = { records: [], sessions: new Map(), loading: false, connected: false, issue: false, revision: 0, noticeId: 0, uncertain: new Set() };
  private flights = new Map<string, { promise: Promise<void>; again: boolean }>();
  private stopped = true;
  private stopFollowing?: () => void;
  private mutations = 0;
  private editors = new Map<string, TaskEditor>();
  constructor(readonly client: AppServerClient) {}
  private editorKey(ref: TaskRef) {
    const state = this.client.getSnapshot();
    return JSON.stringify([state.endpoint, state.authorityId, taskKey(ref)]);
  }
  editor(value: ScheduleValue) {
    const key = this.editorKey(taskRef(value));
    let editor = this.editors.get(key);
    if (!editor) {
      const owned = new TaskEditor(value, () => { if (this.editors.get(key) === owned) this.editors.delete(key); });
      this.editors.set(key, owned); editor = owned;
    }
    return editor;
  }
  subscribe = (listener: () => void) => {
    this.listeners.add(listener); this.ensureFollowing();
    return () => { this.listeners.delete(listener); this.releaseFollowing(); };
  };
  subscribeCatalog = (listener: () => void) => {
    const unsubscribe = this.subscribe(listener);
    const unwatch = this.watchAll();
    return () => { unwatch(); unsubscribe(); };
  };
  getSnapshot = () => this.snapshot;
  private ensureFollowing() {
    if (!this.stopped) return false;
    this.flights.clear(); this.stopFollowing = this.start(); return true;
  }
  private releaseFollowing() {
    if (!this.listeners.size && !this.global && !this.mutations) {
      this.stopFollowing?.(); this.stopFollowing = undefined;
    }
  }
  dispose() { this.stopFollowing?.(); this.stopFollowing = undefined; this.editors.clear(); }
  private publish() {
    this.snapshot = { records: [...this.records.values()], sessions: new Map(this.sessions), connected: this.connected,
      loading: this.loading > 0, issue: this.failures.size > 0, revision: ++this.revision, notice: this.notice, noticeId: this.noticeId,
      uncertain: new Set([...this.changes].filter(([, operation]) => !operation.pending).map(([key]) => key)) };
    for (const listener of this.listeners) listener();
  }
  start() {
    this.stopped = false;
    let signature = '';
    const follow = () => {
      const state = this.client.getSnapshot();
      const connected = state.connection === 'connected';
      const authority = connected && state.authorityId ? JSON.stringify([state.endpoint, state.authorityId]) : this.authority;
      const reset = state.generation !== this.generation || authority !== this.authority;
      if (reset) {
        this.epoch++;
        if (this.authority && authority !== this.authority && connected) { this.records.clear(); this.sessions.clear(); this.changes.clear(); this.failures.clear(); this.editors.clear(); }
        this.generation = state.generation; this.authority = authority;
        this.flights.clear();
      }
      const changed = connected !== this.connected;
      this.connected = connected;
      const next = JSON.stringify([state.generation, connected, state.sessions.map(row => [row.id, row.updated_at, row.active_node])]);
      if (signature !== next) {
        const reconnect = !signature || changed || reset;
        signature = next;
        if (connected) this.sessions = new Map(state.sessions.map(row => [row.id, row]));
        if (connected && reconnect) this.refreshObserved();
        this.publish();
      } else if (changed) this.publish();
    };
    const stop = this.client.subscribe(follow);
    const stopChanges = this.client.subscribeScheduleChanges(() => this.refreshObserved());
    const focus = () => { if (document.visibilityState !== 'hidden') this.refreshObserved(); };
    if (typeof window !== 'undefined') { window.addEventListener('focus', focus); document.addEventListener('visibilitychange', focus); }
    follow();
    return () => {
      this.stopped = true; this.epoch++; stop(); stopChanges();
      if (typeof window !== 'undefined') { window.removeEventListener('focus', focus); document.removeEventListener('visibilitychange', focus); }
    };
  }
  private capture() {
    const epoch = this.epoch, state = this.client.getSnapshot();
    return () => !this.stopped && this.connected && this.epoch === epoch && this.client.getSnapshot().generation === state.generation;
  }
  private refreshObserved() {
    if (this.global) void this.refresh();
  }
  watchAll() {
    this.global++;
    if (!this.ensureFollowing() && this.global === 1) void this.refresh();
    return () => { this.global--; this.releaseFollowing(); };
  }
  private flight(key: string, work: (current: () => boolean) => Promise<void>) {
    if (!this.connected || this.stopped) return Promise.resolve();
    const held = this.flights.get(key);
    if (held) { held.again = true; return held.promise; }
    const current = this.capture();
    this.loading++; this.publish();
    const entry = { promise: Promise.resolve(), again: false };
    const promise = (async () => {
      do {
        entry.again = false;
        try { await work(current); }
        catch { if (current()) this.failures.add(key); }
      } while (entry.again && current());
    })().finally(() => {
      this.loading--;
      if (this.flights.get(key) === entry) this.flights.delete(key);
      this.publish();
    });
    entry.promise = promise;
    this.flights.set(key, entry);
    return promise;
  }
  async prompt(record: ScheduleValue, active: () => boolean) {
    const { id, revision, prompt_ref: ref } = record;
    if (!ref) throw Error('Missing prompt reference');
    const connected = this.capture();
    const current = () => connected() && active();
    const digest = blake3.create();
    const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
    let remaining = BigInt(ref.bytes), text = '';
    for (let ordinal = 0; remaining > 0n; ordinal++) {
      const { data_base64 } = await this.client.request({ method: 'schedule/promptPage', params: { id, revision, ordinal } }, 'schedule_prompt_page', undefined, current);
      if (!current() || !data_base64) throw Error('Prompt revision unavailable');
      const bytes = Uint8Array.from(atob(data_base64), c => c.charCodeAt(0));
      if (bytes.length !== Math.min(65536, Number(remaining))) throw Error('Invalid prompt page length');
      digest.update(bytes);
      text += decoder.decode(bytes, { stream: true });
      remaining -= BigInt(bytes.length);
    }
    if (bytesToHex(digest.digest()) !== ref.blake3) throw Error('Invalid prompt digest');
    return text + decoder.decode();
  }
  async catalog(current: () => boolean, query?: string) {
    const fresh = new Map<string, ScheduleValue>();
    let after: { offset: string } | undefined;
    do {
      const { page } = await this.client.request({ method: 'schedule/catalog', params: { after, limit: 100, query } }, 'schedule_catalog', undefined, current);
      if (!current()) return;
      for (const row of page.entries) fresh.set(row.id, row);
      if (page.next && BigInt(page.next.offset) <= BigInt(after?.offset ?? '0')) throw Error('Invalid task catalog page');
      after = page.next ?? undefined;
    } while (after);
    return fresh;
  }
  refresh = () => this.flight('catalog', async current => {
    const fresh = await this.catalog(current);
    if (!fresh || !current()) return;
    this.records = fresh;
    this.failures.delete('catalog');
  });
  async change(scope: TaskScope, mutation: Extract<ScheduleMutation, { type: 'edit' }>) {
    if (this.changes.has(mutation.id)) throw new TaskChangeError('uncertain');
    const command = { command_id: randomUuid(), mutation };
    this.editors.get(this.editorKey(mutation))?.dispatched(command.command_id);
    return this.applyChange(mutation.id, { scope, command, pending: false });
  }
  async retry(ref: TaskRef) {
    const operation = this.changes.get(ref.id);
    if (!operation || operation.pending) throw new TaskChangeError('invalid');
    const editor = this.editors.get(this.editorKey(ref));
    const result = await this.applyChange(ref.id, operation);
    if (result.status === 'applied') editor?.recovered(result.receipt, operation.command.command_id);
    return result;
  }
  private async applyChange(key: string, operation: { scope: TaskScope; command: ScheduleCommand; pending: boolean }): Promise<ScheduleCommandResult> {
    this.mutations++; this.ensureFollowing();
    const current = this.capture();
    operation.pending = true; this.changes.set(key, operation);
    let acknowledged = false;
    try {
      const { result } = await this.client.request({ method: 'schedule/command', params: { ...operation.scope, command: operation.command } }, 'schedule_command', () => { acknowledged = true; }, current);
      if (!current()) throw new TaskChangeError('uncertain');
      this.changes.delete(key);
      switch (result.status) {
        case 'conflict':
          this.records.set(key, result.current);
          throw new TaskChangeError('conflict');
        case 'invalid': throw new TaskChangeError('invalid', result.reason);
        case 'not_found': this.records.delete(key); throw new TaskChangeError('failed');
        case 'deleted': this.records.delete(key); break;
        case 'applied': this.records.set(key, result.receipt); break;
      }
      this.notice = result.status === 'deleted' ? 'deleted' : 'updated'; this.noticeId++; this.publish();
      void this.refresh();
      return result;
    } catch (cause) {
      operation.pending = false;
      const uncertain = cause instanceof TaskChangeError ? cause.kind === 'uncertain' : isOutcomeUncertain(cause) || !acknowledged && !(cause instanceof RpcFailure) && !(cause instanceof RequestNotDispatched);
      if (!uncertain && this.changes.get(key) === operation) this.changes.delete(key);
      if (this.changes.get(key) === operation || current()) { this.notice = 'failed'; this.noticeId++; this.publish(); }
      if (cause instanceof TaskChangeError) throw cause;
      throw new TaskChangeError(uncertain ? 'uncertain' : 'failed', String(cause));
    } finally { this.mutations--; this.releaseFollowing(); }
  }
  dismissNotice = () => { this.notice = undefined; this.publish(); };
}

const owners = new WeakMap<AppServerClient, SchedulerModel>();
export function schedulerModel(client: AppServerClient) {
  let model = owners.get(client);
  if (!model) {
    model = new SchedulerModel(client);
    owners.set(client, model);
    const owned = model;
    client.onDispose(() => owned.dispose());
  }
  return model;
}
export function useTaskCatalog(client: AppServerClient, watch = false) {
  const model = useMemo(() => schedulerModel(client), [client]);
  const snapshot = useSyncExternalStore(watch ? model.subscribeCatalog : model.subscribe, model.getSnapshot, model.getSnapshot);
  return { model, ...snapshot };
}

export function parseTaskKey(value: string): TaskRef | undefined {
  return value.trim() ? { id: value } : undefined;
}
