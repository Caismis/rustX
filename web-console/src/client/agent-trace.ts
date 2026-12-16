import type { CheckpointReadCut, RuntimeClientAgent, TraceToolLocator } from '../../../protocol/app-server/v94';
import { checkpointReadCutKey } from '../../../protocol/app-server/content-identity';
import type { AppServerClient } from './app-server';
import type { Observation } from './session-lifecycle/port';
import {
  standaloneTraceCut,
  inlineTraceDetail,
  retainedTraceDetailPage,
  bindTraceDetailReader,
  TRACE_PAGE_SIZE,
  TraceImmutableCache,
  beginTraceDetail,
  completeTraceDetail,
  markTraceDetailOffline,
  fillTraceGap,
  prependTrace,
  refreshTrace,
  replaceTrace,
  selectTrace,
  traceInterestBatches,
  type TraceFieldReader,
  type TraceFieldRecovery,
  type TraceCache,
} from './trace';
import { MAX_CUT_RECOVERY_ATTEMPTS } from './trace-content';
import { TraceScopeReplacedError } from './errors';
import { classifyTraceError, isReadCutExpiredError, isReplacedScopeError, rawTraceErrorDetail } from './trace-errors';
import { traceWindowReady } from './history-policy';

export interface AgentDetailOptions {
  readonly force?: boolean;
}

/** One child Conversation's finite, read-only Trace domain. Parent attachment
 * is the access proof, not the identity of the records being inspected. */
export class AgentTraceReader {
  readonly contentCache = new TraceImmutableCache();
  private cache: TraceCache = { ...replaceTrace({ records: [], next_cursor: null }), contentCache: this.contentCache, loading: true };
  private listeners = new Set<() => void>();
  private live = true;
  private busy = false;
  private dirty = false;
  private paging?: object;
  private navigation = {};
  private readonly cutRecoveries = new Map<string, { cutKey: string; promise: Promise<TraceFieldRecovery | undefined> }>();
  private readonly consecutiveRecoveries = new Map<string, number>();

  constructor(
    private client: AppServerClient,
    private sessionId: string,
    private proof: Observation,
    private scope: Pick<RuntimeClientAgent, 'agent_id' | 'activation_id' | 'child_conversation_id' | 'state'>,
  ) {}

  private get agentId() { return this.scope.agent_id; }

  private validateCut(cut: CheckpointReadCut) {
    const activation = this.scope.activation_id;
    if (!this.current() || cut.conversation_id !== this.scope.child_conversation_id || (cut.activation_id ?? null) !== activation) {
      throw new TraceScopeReplacedError('Child Trace field scope was replaced.');
    }
  }

  private resetRecoveryCount(record?: string) {
    if (record) this.consecutiveRecoveries.delete(record);
    else this.consecutiveRecoveries.clear();
  }

  private evictRecordContentCache(record: string) {
    const token = JSON.stringify(record);
    const convToken = JSON.stringify(this.scope.child_conversation_id);
    this.contentCache.deleteMatching(key => key.includes(convToken) && key.includes(token));
  }

  private fieldReader?: TraceFieldReader;
  private get fields(): TraceFieldReader {
    if (this.fieldReader) return this.fieldReader;
    const valid = (cut: CheckpointReadCut, owns: () => boolean) => {
      this.validateCut(cut);
      if (!owns()) throw new TraceScopeReplacedError('Child Trace view was replaced.');
    };
    return this.fieldReader = {
      scope: JSON.stringify([this.client.getSnapshot().authorityId, this.client.getSnapshot().generation, this.proof.target, this.agentId, this.scope.activation_id]),
      value: async (cut, field, offset, owns) => {
        valid(cut, owns);
        const result = await this.client.request(
          { method: 'conversation/checkpointValueRead', params: { target: this.proof.target, agent_id: this.agentId, cut, domain: field.domain, item_offset: field.item_offset, path: field.path, offset, max_bytes: 65536 } },
          'checkpoint_value_chunk',
          undefined,
          () => this.current() && owns(),
        );
        valid(cut, owns);
        this.resetRecoveryCount();
        return result.chunk;
      },
      page: async (cut, domain, offset, owns, limit = 32) => {
        valid(cut, owns);
        const result = await this.client.request(
          { method: 'conversation/checkpointPage', params: { target: this.proof.target, agent_id: this.agentId, cut, domain, offset, limit } },
          'checkpoint_page',
          undefined,
          () => this.current() && owns(),
        );
        valid(cut, owns);
        this.resetRecoveryCount();
        return result.page;
      },
      content: async (cut, reference, offset, owns) => {
        valid(cut, owns);
        if (reference.conversation_id !== cut.conversation_id) throw new Error('Child Trace content source changed.');
        const chunk = await this.client.reads.readContent(this.proof.target, this.agentId, reference, offset, () => this.current() && owns());
        valid(cut, owns);
        this.resetRecoveryCount();
        return chunk;
      },
      workflowNode: async (cut, instance, owns) => {
        valid(cut, owns);
        const result = await this.client.request(
          { method: 'conversation/workflowTraceNode', params: { target: this.proof.target, agent_id: this.agentId, cut, instance } },
          'workflow_trace_node',
          undefined,
          () => this.current() && owns(),
        );
        valid(cut, owns);
        this.resetRecoveryCount();
        return result.node ?? null;
      },
      recoverRecord: (recordId, expiredCut, owns) => this.recoverRecordCut(recordId, expiredCut, () => this.current() && owns()),
    };
  }

  private pageCut(page: TraceCache['page']) {
    const cut = standaloneTraceCut(page, this.scope.child_conversation_id, this.scope.activation_id);
    this.validateCut(cut);
  }

  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  snapshot = () => this.cache;
  private current = () => this.live && this.client.isAttachmentObservationCurrent(this.sessionId, this.proof);
  private publish(cache: TraceCache) {
    this.cache = cache.contentCache ? cache : { ...cache, contentCache: this.contentCache };
    this.listeners.forEach(listener => listener());
  }

  retire() {
    this.live = false;
    this.cutRecoveries.clear();
    this.consecutiveRecoveries.clear();
    this.listeners.clear();
  }

  select = (id?: string) => {
    if (id) this.resetRecoveryCount(id);
    this.publish(selectTrace(this.cache, id));
  };

  refresh = async (state = this.scope.state) => {
    this.scope = { ...this.scope, state };
    if (state === 'inactive' || state === 'unavailable') {
      const details = Object.fromEntries(Object.entries(this.cache.details).map(([id, entry]) =>
        [id, entry.error ? { ...entry, error: undefined, errorKind: undefined, stale: true } : entry]));
      if (Object.values(this.cache.details).some(entry => entry.error)) this.publish({ ...this.cache, details });
    }
    this.dirty = true;
    if (this.busy || !this.current()) return;
    this.busy = true;
    try {
      while (this.dirty && this.current()) {
        this.dirty = false;
        const navigation = this.navigation;
        try {
          const batches = traceInterestBatches(this.cache);
          for (const [index, records] of batches.entries()) {
            if (!this.current() || this.navigation !== navigation) break;
            const result = await this.client.request(
              { method: 'agent/trace', params: { target: this.proof.target, agent_id: this.agentId, limit: index ? 1 : TRACE_PAGE_SIZE, records } },
              'trace',
              undefined,
              () => this.current() && this.navigation === navigation,
            );
            if (this.current() && this.navigation === navigation) {
              this.pageCut(result.page);
              const next = refreshTrace(this.cache, result.page, result.page.updates, undefined, index > 0);
              if (next.epoch !== this.cache.epoch) this.paging = undefined;
              this.publish({ ...next, fields: this.fields, error: undefined, errorKind: undefined, loading: !!this.paging });
            }
          }
        } catch (cause) {
          if (this.current() && this.navigation === navigation && !isReplacedScopeError(cause)) {
            this.publish({ ...this.cache, error: rawTraceErrorDetail(cause), errorKind: classifyTraceError(cause), loading: !!this.paging });
          }
        }
        // A newer navigation/activity request still owns its queued refresh,
        // even when the superseded read failed.
      }
    } finally { this.busy = false; }
  };

  locate = async (locator: TraceToolLocator): Promise<boolean> => {
    if (!this.current()) return false;
    const navigation = this.navigation = {};
    this.paging = undefined;
    this.resetRecoveryCount();
    // Retire pending paging/detail replies and their loading markers.
    this.publish({ ...this.cache, epoch: this.cache.epoch + 1, details: {}, loading: false });
    const current = () => this.current() && this.navigation === navigation;
    const result = await this.client.request(
      { method: 'agent/traceLocateTool', params: { target: this.proof.target, agent_id: this.agentId, locator } },
      'trace_tool_location',
      undefined,
      current,
    );
    if (!current()) return false;
    if (!result.location) throw new Error('This tool occurrence has no native execution record.');
    this.pageCut(result.location.page);
    const cache = { ...replaceTrace(result.location.page, this.cache), fields: this.fields };
    const repaired = refreshTrace({ ...cache, located: true }, result.location.page, result.location.page.updates, undefined, true);
    this.publish(selectTrace(repaired, result.location.record_id));
    return true;
  };

  latest = async () => {
    if (!this.current()) return;
    this.navigation = {}; this.paging = undefined;
    this.resetRecoveryCount();
    this.publish(replaceTrace({ records: [], next_cursor: null }, this.cache));
    await this.refresh();
  };

  initial = () => {
    if (this.cache.located || this.cache.error || traceWindowReady(this.cache.page.records)) return Promise.resolve();
    return this.earlier(true);
  };

  earlier = async (initial = false, gapBefore?: string) => {
    const cache = this.cache;
    const gap = cache.gaps?.find(gap => gap.before === gapBefore);
    if (!this.current() || cache.loading || (gapBefore ? !gap : !cache.page.next_cursor)) return;
    const operation = {};
    const current = () => this.current() && this.cache.epoch === cache.epoch && this.paging === operation;
    this.paging = operation;
    this.publish({ ...cache, loading: true, error: undefined, errorKind: undefined });
    try {
      if (gap) {
        const result = await this.client.request(
          { method: 'agent/trace', params: { target: this.proof.target, agent_id: this.agentId, before: gap.cursor, limit: TRACE_PAGE_SIZE } },
          'trace',
          undefined,
          current,
        );
        if (!current()) return;
        this.pageCut(result.page);
        if (result.page.next_cursor === gap.cursor) throw new Error('Native child Trace history did not advance.');
        this.paging = undefined;
        this.publish({ ...fillTraceGap(this.cache, gap, result.page), loading: false });
        await this.refresh();
        return;
      }
      let next = cache;
      const visited = new Set<string>();
      const added: TraceCache['page']['records'] = [];
      do {
        const before = next.page.next_cursor!;
        if (visited.has(before)) throw new Error('Native child Trace history did not advance.');
        visited.add(before);
        const result = await this.client.request(
          { method: 'agent/trace', params: { target: this.proof.target, agent_id: this.agentId, before, limit: TRACE_PAGE_SIZE } },
          'trace',
          undefined,
          current,
        );
        if (!current()) return;
        this.pageCut(result.page);
        if (result.page.next_cursor != null && result.page.next_cursor === before) throw new Error('Native child Trace history did not advance.');
        added.push(...result.page.records); next = prependTrace(next, result.page);
      } while (next.page.next_cursor != null && !traceWindowReady(initial ? next.page.records : added));
      if (current()) {
        const live = this.cache;
        this.paging = undefined;
        this.publish(prependTrace(live, next.page));
        await this.refresh();
      }
    } catch (cause) {
      if (current() && !isReplacedScopeError(cause)) {
        this.publish({ ...this.cache, loading: false, error: rawTraceErrorDetail(cause), errorKind: classifyTraceError(cause) });
      }
    } finally {
      if (this.paging === operation) this.paging = undefined;
    }
  };

  detail = async (id: string, options?: AgentDetailOptions) => {
    return this.loadDetail(id, options?.force === true, false);
  };

  private async loadDetail(id: string, force: boolean, preserveRecoveryCount: boolean) {
    const existing = this.cache.details[id];
    if (!force && (existing?.loading || (existing && !existing.stale && !existing.error && (existing.detail || existing.page)))) {
      return;
    }
    if (this.client.getSnapshot().connection !== 'connected' || !this.current()) {
      if (!force && existing?.detail && !existing.content?.length && !existing.page) return;
      if (this.live) this.publish(markTraceDetailOffline(this.cache, id));
      return;
    }
    if (force && !preserveRecoveryCount) {
      this.resetRecoveryCount(id);
      this.evictRecordContentCache(id);
    }
    const pending = beginTraceDetail(this.cache, id), epoch = pending.epoch;
    const readToken = pending.details[id].read;
    const ownerAlive = () => this.current() && this.cache.epoch === epoch;
    const current = () => ownerAlive() && this.cache.details[id]?.read === readToken;
    this.publish(pending);
    try {
      for (let attempt = 0; ; attempt++) {
        let result;
        try {
          result = await this.client.request(
            { method: 'agent/traceDetail', params: { target: this.proof.target, agent_id: this.agentId, record_id: id } },
            'domain_page',
            undefined,
            current,
          );
        } catch (cause) {
          if (!current() || isReplacedScopeError(cause)) return;
          if (isReadCutExpiredError(cause) && attempt < MAX_CUT_RECOVERY_ATTEMPTS) {
            await this.refresh();
            if (!current()) return;
            continue;
          }
          throw cause;
        }
        if (!current()) return;
        const detail = inlineTraceDetail(result.page, id), page = retainedTraceDetailPage(result.page, id);
        if (page) this.validateCut(page.read_cut);
        const reader = page
          ? bindTraceDetailReader(
            this.fields,
            page,
            () => ownerAlive() && this.cache.details[id]?.page === page,
            (expiredCut, owns) => this.recoverDetail(id, expiredCut, () => owns() && ownerAlive()),
          )
          : undefined;
        const completed = completeTraceDetail(
          this.cache,
          id,
          epoch,
          detail,
          undefined,
          result.page.items.flatMap(item => item.content),
          (ref, offset, ownsView) => this.client.reads.readContent(this.proof.target, this.agentId, ref, offset, () => ownsView() && ownerAlive()),
          page,
          reader,
        );
        const withCut: TraceCache = result.page.read_cut
          ? { ...completed, readCuts: { ...completed.readCuts, [id]: result.page.read_cut } }
          : completed;
        if (current()) this.publish(withCut);
        return;
      }
    } catch (cause) {
      if (current() && !isReplacedScopeError(cause)) {
        this.publish(completeTraceDetail(
          this.cache,
          id,
          epoch,
          undefined,
          rawTraceErrorDetail(cause),
          undefined,
          undefined,
          undefined,
          undefined,
          classifyTraceError(cause),
        ));
      }
    }
  };

  private recoverDetail(id: string, expiredCut: CheckpointReadCut, current: () => boolean): Promise<TraceFieldRecovery | undefined> {
    if (!current()) return Promise.resolve(undefined);
    const cutKey = checkpointReadCutKey(expiredCut);
    const inflight = this.cutRecoveries.get(id);
    if (inflight && inflight.cutKey === cutKey) return inflight.promise;

    const existing = this.cache.details[id];
    if (existing?.page && existing.reader && checkpointReadCutKey(existing.page.read_cut) !== cutKey) {
      return Promise.resolve({ cut: existing.page.read_cut, page: existing.page, reader: existing.reader });
    }

    const attempts = this.consecutiveRecoveries.get(id) ?? 0;
    if (attempts >= MAX_CUT_RECOVERY_ATTEMPTS) return Promise.resolve(undefined);
    this.consecutiveRecoveries.set(id, attempts + 1);

    const entry = { cutKey, promise: Promise.resolve<TraceFieldRecovery | undefined>(undefined) };
    entry.promise = (async (): Promise<TraceFieldRecovery | undefined> => {
      try {
        await this.loadDetail(id, true, true);
        if (!current()) return undefined;
        const fresh = this.cache.details[id];
        if (fresh?.page && fresh.reader) {
          return { cut: fresh.page.read_cut, page: fresh.page, reader: fresh.reader };
        }
        const freshCut = this.cache.readCuts?.[id];
        if (freshCut) return { cut: freshCut, reader: this.fields };
        return undefined;
      } finally {
        if (this.cutRecoveries.get(id) === entry) this.cutRecoveries.delete(id);
      }
    })();
    this.cutRecoveries.set(id, entry);
    return entry.promise;
  }

  private async recoverRecordCut(id: string, expiredCut: CheckpointReadCut, current: () => boolean): Promise<TraceFieldRecovery | undefined> {
    if (!current()) return undefined;
    const cutKey = checkpointReadCutKey(expiredCut);
    const existingCut = this.cache.readCuts?.[id];
    if (existingCut && checkpointReadCutKey(existingCut) !== cutKey) {
      return { cut: existingCut, reader: this.fields };
    }
    const recovered = await this.recoverDetail(id, expiredCut, current);
    if (!recovered || !current()) return undefined;
    return { cut: recovered.cut, page: recovered.page, reader: this.fields };
  }
}
