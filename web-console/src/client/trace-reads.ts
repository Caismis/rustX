import { sameTarget } from '../../../protocol/app-server/attachment-identity';
import { checkpointReadCutKey } from '../../../protocol/app-server/content-identity';
import {
  standaloneTraceCut,
  inlineTraceDetail,
  retainedTraceDetailPage,
  bindTraceDetailReader,
  isComposedTraceId,
  pageTraceCuts,
  TRACE_PAGE_SIZE,
  TRACE_REFRESH_SIZE,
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
  type TraceCache,
  type TraceFieldReader,
  type TraceFieldRecovery,
} from './trace';
import { MAX_CUT_RECOVERY_ATTEMPTS } from './trace-content';
import { TraceScopeReplacedError } from './errors';
import {
  classifyTraceError,
  isReadCutExpiredError,
  isReplacedScopeError,
  rawTraceErrorDetail,
} from './trace-errors';
import type { AttachmentTarget, CheckpointReadCut, MethodResult, ProjectionPage, RuntimeClientToolOccurrence, TraceRecord, TraceToolLocator } from '../../../protocol/app-server/v92';
import { traceWindowReady } from './history-policy';
import type { SessionLifecycles } from './session-lifecycle/system';
import type { ClientView, ConnectionRequest, OperationAdmission, SessionView } from './contracts';
import { isDurableColdRead, type ColdReads } from './cold-reads';
import type { SessionReads } from './session-reads';

/** What Trace reads read from and write to their client. */
export interface TraceReadPort {
  request: ConnectionRequest;
  state(): Readonly<ClientView>;
  setSession(id: string, patch: Partial<Pick<SessionView, 'trace' | 'tracePreview'>>): void;
  observe: SessionLifecycles['observe'];
  admit(id: string, current: () => boolean): Promise<false | OperationAdmission>;
  coldScope: ColdReads['scope'];
  readContent: SessionReads['readContent'];
}

export interface LoadTraceDetailOptions {
  readonly force?: boolean;
}

interface InternalLoadDetailOptions extends LoadTraceDetailOptions {
  readonly preserveRecoveryCount?: boolean;
}

/** Trace reads of attached and opening Sessions: the live Trace domain
 * window and its coalesced refresh, older pages, exact Tool occurrence
 * location, on-demand durable record details, the cold read-only Trace preview,
 * and projection inspection. All root detail/field/page/content reads share
 * one durable read contract (`session/traceHistoryDetail`, `session/tracePage`,
 * `session/traceValueRead`, `session/traceContentRead`,
 * `session/workflowTraceNode`). */
export class TraceReads {
  readonly contentCache = new TraceImmutableCache();
  constructor(private readonly port: TraceReadPort) {}
  private previewLoads = new Map<string, { current: () => boolean; work: Promise<void> }>();
  private readonly durableFieldGenerations = new WeakMap<TraceFieldReader, number>();
  private readonly rootFieldScopes = new WeakMap<TraceFieldReader, { generation: number; target: AttachmentTarget; node: string | null }>();
  private readonly cutRecoveries = new Map<string, { cutKey: string; promise: Promise<TraceFieldRecovery | undefined> }>();
  private readonly consecutiveRecoveries = new Map<string, number>();

  private recoveryKey(id: string, preview: boolean, record: string) {
    return `${id}:${preview ? 'preview' : 'live'}:${record}`;
  }

  private resetRecoveryCount(id: string, record?: string) {
    if (record) {
      this.consecutiveRecoveries.delete(this.recoveryKey(id, false, record));
      this.consecutiveRecoveries.delete(this.recoveryKey(id, true, record));
      return;
    }
    const prefix = `${id}:`;
    for (const key of [...this.consecutiveRecoveries.keys()]) {
      if (key.startsWith(prefix)) this.consecutiveRecoveries.delete(key);
    }
  }

  private evictRecordContentCache(conversation: string, record: string) {
    const token = JSON.stringify(record);
    const convToken = JSON.stringify(conversation);
    this.contentCache.deleteMatching(key => key.includes(convToken) && key.includes(token));
  }

  async readLive(id: string, request: string | null, tool: RuntimeClientToolOccurrence | null, after: string | null, owns: () => boolean) {
    const observation = this.port.observe(id);
    if (!observation?.current() || !owns()) return;
    const current = () => owns() && observation.current();
    const { observation: live } = await this.port.request({ method: 'session/traceLive', params: {
      target: observation.target, request_id: request, tool, after,
    } }, 'trace_live', undefined, current);
    return current() && live.revision !== '0' ? live : undefined;
  }

  async search(id: string, query: string, before: string | null, owns: () => boolean) {
    const view = this.port.state().views[id];
    const observation = this.port.observe(id);
    const cold = this.port.coldScope(id, owns);
    const conversation = observation?.target.conversation_id ?? cold?.conversation;
    const node = view?.nodeId ?? null;
    const current = () => owns() && (observation?.current() ?? cold?.current() ?? false);
    if (!conversation || !current()) return;
    const result = await this.port.request({ method: 'session/traceSearch', params: {
      session_id: id, node_id: node, query, before, limit: TRACE_PAGE_SIZE,
    } }, 'session_trace_history', undefined, current);
    if (!current()) return;
    if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
    standaloneTraceCut(result.page, conversation);
    return result.page;
  }

  /** Read-only trace is independent of slow runtime/resource initialization. */
  readPreview(id: string, admitted: () => boolean, older = false): Promise<void> {
    const view = this.port.state().views[id], previous = older ? view?.tracePreview : undefined;
    if (older && (!previous || previous.cache.loading || previous.cache.page.next_cursor == null)) return Promise.resolve();
    const scope = this.port.coldScope(id, admitted); if (!scope) return Promise.resolve();
    const { node, conversation, current } = scope;
    if (previous && previous.conversationId !== conversation) return Promise.resolve();
    const cache = previous?.cache ?? { ...replaceTrace({ records: [], next_cursor: null }), contentCache: this.contentCache };
    const limit = TRACE_PAGE_SIZE;
    if (!current()) return Promise.resolve();
    const durable = this.port.coldScope(id)?.current ?? current;
    if (previous) this.port.setSession(id, { tracePreview: { ...previous, cache: { ...cache, loading: true, error: undefined, errorKind: undefined } } });
    const load = { current, work: Promise.resolve() };
    load.work = (async () => {
      try {
        const admission = older ? await this.port.admit(id, current) : current;
        if (!admission) return;
        const result = await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before: older ? cache.page.next_cursor : null, limit } }, 'session_trace_history', undefined, admission);
        if (!current()) return;
        if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
        standaloneTraceCut(result.page, conversation);
        if (older && result.page.next_cursor != null && result.page.next_cursor === cache.page.next_cursor) throw new Error('Historical Trace history did not advance.');
        const live = this.port.state().views[id]?.tracePreview;
        if (older && (!live || live.conversationId !== conversation || live.cache.epoch !== cache.epoch)) return;
        const nextCache: TraceCache = {
          ...(older ? prependTrace(live!.cache, result.page) : replaceTrace(result.page, live?.cache)),
          fields: this.durableFields(id, node, conversation, durable, { preview: true }),
          contentCache: this.contentCache,
        };
        this.port.setSession(id, { tracePreview: { conversationId: result.conversation_id, cache: nextCache } });
        if (!older) this.resumeOfflineDetails(id);
      } catch (error) {
        if (current() && !isReplacedScopeError(error)) {
          this.port.setSession(id, {
            tracePreview: {
              conversationId: previous?.conversationId ?? '',
              cache: {
                ...(this.port.state().views[id]?.tracePreview?.cache ?? cache),
                loading: false,
                error: rawTraceErrorDetail(error),
                errorKind: classifyTraceError(error),
              },
            },
          });
        }
      } finally {
        if (!older && this.previewLoads.get(id) === load) this.previewLoads.delete(id);
        if (older && current()) {
          const latest = this.port.state().views[id]?.tracePreview;
          if (latest && latest.conversationId === conversation && latest.cache.epoch === cache.epoch && latest.cache.loading) {
            this.port.setSession(id, { tracePreview: { ...latest, cache: { ...latest.cache, loading: false } } });
          }
        }
      }
    })();
    if (!older) this.previewLoads.set(id, load);
    return load.work;
  }

  private async readInitialPreview(id: string): Promise<void> {
    const inflight = this.previewLoads.get(id);
    if (inflight?.current()) {
      await inflight.work;
    }
    const existing = this.previewLoads.get(id);
    if (existing?.current()) return existing.work;
    const scope = this.port.coldScope(id);
    if (!scope?.current()) return;
    const { node, conversation, current } = scope;
    const initial = this.port.state().views[id]?.tracePreview;
    if (initial?.conversationId === conversation) {
      if (initial.cache.loading || initial.cache.error) return;
      if (initial.cache.page.next_cursor == null || traceWindowReady(initial.cache.page.records)) {
        if (!initial.cache.fields || this.durableFieldGenerations.get(initial.cache.fields) !== this.port.state().generation) {
          this.port.setSession(id, {
            tracePreview: {
              ...initial,
              cache: {
                ...initial.cache,
                fields: this.durableFields(id, node, conversation, current, { preview: true }),
                contentCache: this.contentCache,
              },
            },
          });
        }
        this.resumeOfflineDetails(id);
        return;
      }
    }
    let admission: false | OperationAdmission = false;
    const allowed = () => !!admission && admission.current() && current();
    const publish = (cache: TraceCache) => {
      if (allowed()) this.port.setSession(id, { tracePreview: { conversationId: conversation, cache: { ...cache, contentCache: this.contentCache } } });
    };
    const load = { current, work: Promise.resolve() };
    load.work = (async () => {
      try {
        admission = await this.port.admit(id, current);
        if (!admission || !allowed()) return;
        const fields = this.durableFields(id, node, conversation, current, { preview: true });
        const latestPreview = this.port.state().views[id]?.tracePreview;
        let cache: TraceCache | undefined = latestPreview?.conversationId === conversation ? latestPreview.cache : undefined;
        if (!cache) {
          const result = await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before: null, limit: TRACE_PAGE_SIZE } }, 'session_trace_history', undefined, admission);
          if (!allowed()) return;
          if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
          standaloneTraceCut(result.page, conversation);
          cache = { ...replaceTrace(result.page), fields, contentCache: this.contentCache, loading: result.page.next_cursor != null && !traceWindowReady(result.page.records) };
          publish(cache);
        } else {
          if (cache.loading || cache.error) return;
          if (cache.page.next_cursor == null || traceWindowReady(cache.page.records)) {
            if (!cache.fields || this.durableFieldGenerations.get(cache.fields) !== this.port.state().generation) publish({ ...cache, fields });
            this.resumeOfflineDetails(id);
            return;
          }
          cache = { ...cache, fields, loading: true, error: undefined, errorKind: undefined };
          publish(cache);
        }
        const visited = new Set<string>();
        while (allowed() && cache.page.next_cursor != null && !traceWindowReady(cache.page.records)) {
          const before: string = cache.page.next_cursor;
          if (visited.has(before)) throw new Error('Historical Trace history did not advance.');
          visited.add(before);
          const result = await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before, limit: TRACE_PAGE_SIZE } }, 'session_trace_history', undefined, admission);
          if (!allowed()) return;
          if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
          standaloneTraceCut(result.page, conversation);
          if (result.page.next_cursor != null && result.page.next_cursor === before) throw new Error('Historical Trace history did not advance.');
          const live = this.port.state().views[id]?.tracePreview;
          if (!live || live.conversationId !== conversation || live.cache.epoch !== cache.epoch) return;
          const merged = prependTrace(live.cache, result.page);
          cache = { ...merged, fields, loading: merged.page.next_cursor != null && !traceWindowReady(merged.page.records) };
          publish(cache);
        }
        if (allowed()) {
          const live = this.port.state().views[id]?.tracePreview;
          if (live && live.conversationId === conversation && live.cache.epoch === cache.epoch && live.cache.loading) {
            publish({ ...live.cache, fields, loading: false });
          }
          this.resumeOfflineDetails(id);
        }
      } catch (error) {
        if (!current() || isReplacedScopeError(error)) return;
        const latest = this.port.state().views[id]?.tracePreview;
        const base = latest?.conversationId === conversation ? latest.cache : { ...replaceTrace({ records: [], next_cursor: null }), contentCache: this.contentCache };
        this.port.setSession(id, {
          tracePreview: {
            conversationId: conversation,
            cache: { ...base, loading: false, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) },
          },
        });
      } finally {
        if (this.previewLoads.get(id) === load) this.previewLoads.delete(id);
        const latest = this.port.state().views[id]?.tracePreview;
        if (current() && latest?.conversationId === conversation && latest.cache.loading) {
          this.port.setSession(id, { tracePreview: { ...latest, cache: { ...latest.cache, loading: false } } });
        }
      }
    })();
    this.previewLoads.set(id, load);
    return load.work;
  }

  durableFields(
    id: string,
    node: string | null | undefined,
    conversation: string,
    current: () => boolean,
    options?: { preview?: boolean; recordId?: string },
  ): TraceFieldReader {
    const preview = options?.preview ?? false;
    const recordId = options?.recordId;
    const valid = (cut: CheckpointReadCut, owns: () => boolean) => {
      if (!current() || !owns() || cut.conversation_id !== conversation || cut.activation_id != null) {
        throw new TraceScopeReplacedError('Trace field source was replaced.');
      }
    };
    const markSuccess = () => {
      if (recordId) this.resetRecoveryCount(id, recordId);
    };
    const reader: TraceFieldReader = {
      scope: JSON.stringify([this.port.state().authorityId, this.port.state().generation, id, node ?? null, conversation]),
      value: async (cut, field, offset, owns) => {
        valid(cut, owns);
        const result = await this.port.request(
          { method: 'session/traceValueRead', params: { session_id: id, node_id: node ?? null, cut, domain: field.domain, item_offset: field.item_offset, path: field.path, offset, max_bytes: 65536 } },
          'checkpoint_value_chunk',
          undefined,
          () => current() && owns(),
        );
        valid(cut, owns);
        markSuccess();
        return result.chunk;
      },
      content: async (cut, reference, offset, owns) => {
        valid(cut, owns);
        if (reference.conversation_id !== conversation && reference.conversation_id !== cut.source_cut?.read?.conversation_id) {
          throw new Error('Trace content source changed.');
        }
        const result = await this.port.request(
          { method: 'session/traceContentRead', params: { session_id: id, node_id: node ?? null, cut, content_ref: reference, offset, max_bytes: 65536 } },
          'content_chunk',
          undefined,
          () => current() && owns(),
        );
        valid(cut, owns);
        markSuccess();
        return result.chunk;
      },
      page: async (cut, domain, offset, owns, limit = 32) => {
        valid(cut, owns);
        const result = await this.port.request(
          { method: 'session/tracePage', params: { session_id: id, node_id: node ?? null, cut, domain, offset, limit } },
          'checkpoint_page',
          undefined,
          () => current() && owns(),
        );
        valid(cut, owns);
        markSuccess();
        return result.page;
      },
      workflowNode: async (cut, instance, owns) => {
        valid(cut, owns);
        const result = await this.port.request(
          { method: 'session/workflowTraceNode', params: { session_id: id, node_id: node ?? null, cut, instance } },
          'workflow_trace_node',
          undefined,
          () => current() && owns(),
        );
        valid(cut, owns);
        markSuccess();
        return result.node ?? null;
      },
      recoverRecord: (targetRecord, expiredCut, owns) =>
        this.recoverRecordCut(id, targetRecord, expiredCut, () => current() && owns(), preview),
    };
    this.durableFieldGenerations.set(reader, this.port.state().generation);
    return reader;
  }

  rootFields(target: AttachmentTarget): TraceFieldReader {
    const view = this.port.state().views[target.session_id];
    const node = view?.nodeId ?? null;
    const existing = view?.trace?.fields;
    const scope = existing && this.rootFieldScopes.get(existing);
    if (existing && scope?.generation === this.port.state().generation && scope.node === node && sameTarget(scope.target, target)) {
      return existing;
    }
    const generation = this.port.state().generation;
    const current = () => generation === this.port.state().generation && sameTarget(this.port.observe(target.session_id)?.target, target);
    const reader = this.durableFields(target.session_id, node, target.conversation_id, current, { preview: false });
    this.rootFieldScopes.set(reader, { generation, target, node });
    return reader;
  }

  private traceAuthorities = new Map<string, number>();
  supersede(id: string, trace: TraceCache): TraceCache {
    this.traceAuthorities.set(id, (this.traceAuthorities.get(id) ?? 0) + 1);
    this.lineageLoads.delete(id);
    this.resetRecoveryCount(id);
    // Old paging/detail requests may no longer complete. Release their loading
    // markers and reader-owned evidence with the new authority so explicit reads remain available.
    return {
      ...trace,
      contentCache: this.contentCache,
      loading: false,
      details: Object.fromEntries(
        Object.entries(trace.details).filter(([, entry]) => !entry.loading && !entry.page && !entry.content?.length),
      ),
    };
  }

  private traceReads = new Map<string, { dirty: boolean; work: Promise<void> }>();
  /** Attachment+epoch scopes whose empty live head already recovered once. */
  private readonly traceHeadRecoveries = new Map<string, string>();
  repairDomain(id: string) {
    const observation = this.port.observe(id);
    if (!observation) return;
    const authority = this.traceAuthorities.get(id);
    void this.refreshDomain(id).catch(cause => {
      const trace = this.port.state().views[id]?.trace;
      if (observation.current() && this.traceAuthorities.get(id) === authority && trace && !isReplacedScopeError(cause)) {
        this.port.setSession(id, { trace: { ...trace, error: rawTraceErrorDetail(cause), errorKind: classifyTraceError(cause), loading: false } });
      }
    });
  }

  refreshDomain(id: string): Promise<void> {
    const existing = this.traceReads.get(id);
    if (existing) { existing.dirty = true; return existing.work; }
    const observation = this.port.observe(id);
    if (!observation) return Promise.resolve();
    const { target, current } = observation;
    const read = { dirty: true, work: Promise.resolve() };
    read.work = (async () => {
      try {
        while (read.dirty && current()) {
          // Consume only the obligation admitting this iteration. A call made
          // while it awaits owns a separate, coalesced follow-up obligation.
          read.dirty = false;
          const authority = this.traceAuthorities.get(id);
          const observed = this.port.state().views[id]?.snapshot;
          const interests = traceInterestBatches(this.port.state().views[id]?.trace).flat();
          let offset = 0, index = 0;
          do {
            if (!current() || this.traceAuthorities.get(id) !== authority) break;
            const records = interests.slice(offset, offset + TRACE_REFRESH_SIZE);
            let result;
            try {
              result = await this.port.request({ method: 'session/trace', params: { target, before: null, limit: index ? 1 : TRACE_PAGE_SIZE, records } }, 'trace', undefined, current);
            } catch (error) { if (!read.dirty || !current()) throw error; break; }
            standaloneTraceCut(result.page, target.conversation_id);
            if (!Number.isInteger(result.refreshed) || result.refreshed < 0 || result.refreshed > records.length || (records.length > 0 && result.refreshed === 0)) throw new Error('Trace repair returned invalid progress.');
            if (current() && this.traceAuthorities.get(id) === authority) {
              const latest = this.port.state().views[id]?.snapshot;
              if (latest?.trace !== observed?.trace || latest?.trace_updates !== observed?.trace_updates) {
                // A newer native head already landed. Keep its rows and the
                // resident detail, then coalesce one read for the new head.
                read.dirty = true; break;
              }
              const previous = this.port.state().views[id]?.trace;
              this.port.setSession(id, {
                trace: {
                  ...refreshTrace(previous && index === 0 ? { ...previous, error: undefined, errorKind: undefined } : previous, result.page, result.page.updates ?? [], undefined, index > 0),
                  fields: this.rootFields(target),
                  contentCache: this.contentCache,
                },
              });
            }
            offset += result.refreshed; index++;
          } while (offset < interests.length);
        }
      } finally {
        // Retire in the same continuation that decides to exit, so a new call
        // cannot coalesce onto a stopped worker before promise cleanup runs.
        if (this.traceReads.get(id) === read) this.traceReads.delete(id);
      }
    })();
    this.traceReads.set(id, read);
    return read.work;
  }

  /** One Turn-aligned reading window, assembled from bounded native pages. */
  loadInitialTrace(id: string) {
    if (isDurableColdRead(this.port.state().views[id])) return this.readInitialPreview(id);
    const trace = this.port.state().views[id]?.trace;
    if (!trace || trace.located || trace.loading || trace.error) return Promise.resolve();
    if (trace.page.next_cursor == null) {
      // A complete but empty live head can precede the first published Trace
      // records while the Conversation already owns canonical messages. Recover
      // the authoritative head once per attachment/trace scope; genuine empty
      // Conversations simply confirm empty and never loop.
      if (trace.page.records.length === 0) return this.recoverTraceHead(id, trace);
      return Promise.resolve();
    }
    if (traceWindowReady(trace.page.records)) return Promise.resolve();
    return this.loadEarlierTrace(id, true);
  }

  /** Re-read the live Trace head once for the current attachment and cache
   * epoch. Fenced exactly like older-page reads; it publishes only the native
   * `session/trace` reply and surfaces failures on the cache. */
  private recoverTraceHead(id: string, trace: TraceCache): Promise<void> {
    const observation = this.port.observe(id);
    if (!observation) return Promise.resolve();
    const { target } = observation;
    const scope = `${target.attachment_id}:${trace.epoch}`;
    if (this.traceHeadRecoveries.get(id) === scope) return Promise.resolve();
    this.traceHeadRecoveries.set(id, scope);
    const authority = this.traceAuthorities.get(id);
    const current = () => observation.current()
      && this.traceAuthorities.get(id) === authority
      && this.port.state().views[id]?.trace?.epoch === trace.epoch;
    this.port.setSession(id, { trace: { ...trace, loading: true, error: undefined, errorKind: undefined } });
    return this.refreshDomain(id).catch(error => {
      if (current() && !isReplacedScopeError(error)) {
        this.port.setSession(id, { trace: { ...this.port.state().views[id]!.trace!, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) } });
      }
    }).finally(() => {
      if (current()) this.port.setSession(id, { trace: { ...this.port.state().views[id]!.trace!, loading: false } });
    });
  }

  async loadEarlierTrace(id: string, initial = false, gapBefore?: string) {
    if (isDurableColdRead(this.port.state().views[id])) return this.readPreview(id, () => true, true);
    const lineage = this.port.state().views[id]?.trace;
    if (!gapBefore && lineage && lineage.page.next_cursor == null && typeof lineage.lineageCursor === 'string') {
      return this.loadLineageTrace(id);
    }
    const observation = this.port.observe(id);
    if (!observation) return;
    const { target } = observation;
    const cache = this.port.state().views[id].trace;
    const gap = cache?.gaps?.find(gap => gap.before === gapBefore);
    const authority = this.traceAuthorities.get(id);
    if (!cache || cache.loading || (gapBefore ? !gap : cache.page.next_cursor == null)) return;
    const current = () => observation.current()
      && this.traceAuthorities.get(id) === authority
      && this.port.state().views[id]?.trace?.epoch === cache.epoch;
    this.port.setSession(id, { trace: { ...cache, loading: true, error: undefined, errorKind: undefined } });
    try {
      if (gap) {
        const result = await this.port.request({ method: 'session/trace', params: { target, before: gap.cursor, limit: TRACE_PAGE_SIZE } }, 'trace', undefined, current);
        if (!current()) return;
        standaloneTraceCut(result.page, target.conversation_id);
        if (result.page.next_cursor === gap.cursor) throw new Error('Native Trace history did not advance.');
        const live = this.port.state().views[id].trace!;
        this.port.setSession(id, { trace: { ...fillTraceGap(live, gap, result.page), loading: false } });
        await this.refreshDomain(id);
        return;
      }
      let next = cache;
      const visited = new Set<string>();
      const added: TraceRecord[] = [];
      do {
        const before = next.page.next_cursor!;
        if (visited.has(before)) throw new Error('Native Trace history did not advance.');
        visited.add(before);
        const result = await this.port.request({ method: 'session/trace', params: { target, before, limit: TRACE_PAGE_SIZE } }, 'trace', undefined, current);
        if (!current()) return;
        standaloneTraceCut(result.page, target.conversation_id);
        if (result.page.next_cursor != null && result.page.next_cursor === before) throw new Error('Native Trace history did not advance.');
        added.push(...result.page.records);
        next = prependTrace(next, result.page);
      } while (next.page.next_cursor != null && !traceWindowReady(initial ? next.page.records : added));
      if (current()) {
        const live = this.port.state().views[id].trace!;
        this.port.setSession(id, { trace: { ...prependTrace(live, next.page), loading: false } });
        // Include newly loaded identities in a repair even if their terminal
        // notification raced this pending historical read.
        await this.refreshDomain(id);
      }
    } catch (error) {
      if (current() && !isReplacedScopeError(error)) {
        this.port.setSession(id, { trace: { ...this.port.state().views[id].trace!, loading: false, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) } });
      }
      throw error;
    }
  }

  /** Locate the canonical Tool occurrence across the native Journal, never the loaded browser window. */
  async locateToolTrace(id: string, locator: TraceToolLocator): Promise<boolean> {
    const observation = this.port.observe(id);
    if (!observation) return false;
    const previous = this.port.state().views[id]?.trace;
    this.port.setSession(id, { trace: this.supersede(id, previous ?? replaceTrace({ records: [], next_cursor: null })) });
    const authority = this.traceAuthorities.get(id);
    const current = () => observation.current() && this.traceAuthorities.get(id) === authority;
    const result = await this.port.request({ method: 'session/traceLocateTool', params: { target: observation.target, locator } }, 'trace_tool_location', undefined, current);
    if (!current()) return false;
    if (!result.location) throw new Error('This tool occurrence has no native execution record.');
    standaloneTraceCut(result.location.page, observation.target.conversation_id);
    const cache = { ...replaceTrace(result.location.page, this.port.state().views[id]?.trace), fields: this.rootFields(observation.target), contentCache: this.contentCache };
    this.port.setSession(id, { trace: selectTrace({ ...cache, located: true }, result.location.record_id) });
    return true;
  }

  async returnToLatestTrace(id: string) {
    const trace = this.port.state().views[id]?.trace, observation = this.port.observe(id);
    if (!trace || !observation) return;
    this.port.setSession(id, { trace: this.supersede(id, replaceTrace({ records: [], next_cursor: null }, trace)) });
    const authority = this.traceAuthorities.get(id);
    try { await this.refreshDomain(id); }
    catch (cause) {
      if (observation.current() && this.traceAuthorities.get(id) === authority && !isReplacedScopeError(cause)) {
        this.port.setSession(id, { trace: { ...this.port.state().views[id].trace!, error: rawTraceErrorDetail(cause), errorKind: classifyTraceError(cause), loading: false } });
      }
    }
  }

  selectTrace(id: string, record?: string) {
    if (record) this.resetRecoveryCount(id, record);
    const view = this.port.state().views[id], preview = view?.tracePreview;
    if (isDurableColdRead(view) && preview) { this.port.setSession(id, { tracePreview: { ...preview, cache: selectTrace(preview.cache, record) } }); return; }
    const trace = view?.trace;
    if (trace) this.port.setSession(id, { trace: selectTrace(trace, record) });
  }

  resumeOfflineDetails(id: string) {
    if (this.port.state().connection !== 'connected') return;
    const view = this.port.state().views[id];
    const cache = isDurableColdRead(view) ? view?.tracePreview?.cache : view?.trace;
    if (!cache) return;
    for (const [record, entry] of Object.entries(cache.details)) {
      if (entry.errorKind === 'offline') {
        void this.loadTraceDetail(id, record, { force: true });
      }
    }
  }

  async loadTraceDetail(id: string, record: string, options?: LoadTraceDetailOptions): Promise<void> {
    const view = this.port.state().views[id];
    const previewMode = isDurableColdRead(view) || (!view?.trace && !!view?.tracePreview);
    if (previewMode) return this.loadDurableDetail(id, record, true, options);
    return this.loadDurableDetail(id, record, false, options);
  }

  private async loadDurableDetail(id: string, record: string, preview: boolean, options?: InternalLoadDetailOptions): Promise<void> {
    const force = options?.force === true;
    const state = this.port.state();
    const view = state.views[id];
    const cache = preview ? view?.tracePreview?.cache : view?.trace;
    if (!cache) return;
    const existing = cache.details[record];
    const connected = state.connection === 'connected';

    const publishCache = (next: TraceCache) => {
      if (preview) {
        const latest = this.port.state().views[id]?.tracePreview;
        if (latest) this.port.setSession(id, { tracePreview: { ...latest, cache: next } });
      } else {
        this.port.setSession(id, { trace: next });
      }
    };

    if (!force && (existing?.loading || (existing && !existing.stale && !existing.error && (existing.detail || existing.page)))) {
      return;
    }

    const observation = preview ? undefined : this.port.observe(id);
    const scope = preview ? this.port.coldScope(id) : undefined;
    const conversation = preview
      ? (scope?.conversation ?? view?.tracePreview?.conversationId)
      : observation?.target.conversation_id;

    if (!connected || (preview ? (!scope?.current() || view?.tracePreview?.conversationId !== scope.conversation) : !observation?.current()) || !conversation) {
      if (!force && existing?.detail && !existing.content?.length && !existing.page) return;
      publishCache(markTraceDetailOffline(cache, record));
      return;
    }

    if (force && !options?.preserveRecoveryCount) {
      this.resetRecoveryCount(id, record);
      this.evictRecordContentCache(conversation, record);
    }

    const node = preview ? scope!.node : (view?.nodeId ?? null);
    const epoch = cache.epoch;
    const authority = preview ? undefined : this.traceAuthorities.get(id);
    const pending = beginTraceDetail(cache, record);
    const readToken = pending.details[record].read;

    const ownerAlive = () => {
      if (preview) {
        const live = this.port.state().views[id]?.tracePreview;
        return !!scope?.current() && live?.conversationId === conversation && live.cache.epoch === epoch;
      }
      return !!observation?.current()
        && this.traceAuthorities.get(id) === authority
        && this.port.state().views[id]?.trace?.epoch === epoch;
    };

    const current = () => {
      if (!ownerAlive()) return false;
      const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
      return liveCache?.details[record]?.read === readToken;
    };

    publishCache(pending);

    const needsAdmission = preview || isComposedTraceId(record);

    try {
      for (let attempt = 0; ; attempt++) {
        const dispatchCurrent = needsAdmission ? await this.port.admit(id, current) : current;
        if (!dispatchCurrent || !current()) return;
        let result: Extract<MethodResult, { type: 'session_trace_history_detail' }>;
        try {
          result = await this.port.request(
            { method: 'session/traceHistoryDetail', params: { session_id: id, node_id: node, record_id: record } },
            'session_trace_history_detail',
            undefined,
            dispatchCurrent,
          );
        } catch (error) {
          if (!current() || isReplacedScopeError(error)) return;
          if (isReadCutExpiredError(error) && attempt < MAX_CUT_RECOVERY_ATTEMPTS) {
            if (!preview && isComposedTraceId(record)) {
              const reloaded = await this.reloadLineageTrace(id);
              if (!reloaded || !current()) throw error;
            }
            continue;
          }
          throw error;
        }
        if (!current()) return;
        if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
        const detail = inlineTraceDetail(result.page, record);
        const page = retainedTraceDetailPage(result.page, record);
        if (page && (page.read_cut.conversation_id !== conversation || page.read_cut.activation_id != null)) {
          throw new Error(preview ? 'Historical Trace detail source changed.' : 'Trace detail source changed.');
        }
        if (!current()) return;
        const fields = this.durableFields(
          id,
          node,
          conversation,
          () => preview ? !!scope?.current() : (!!observation?.current() && this.traceAuthorities.get(id) === authority),
          { preview, recordId: record },
        );
        const pageOwned = () => {
          if (!ownerAlive()) return false;
          const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
          return liveCache?.details[record]?.page === page;
        };
        const reader = page
          ? bindTraceDetailReader(fields, page, pageOwned, (expiredCut, owns) =>
            this.recoverDetail(id, record, expiredCut, () => owns() && ownerAlive(), preview))
          : undefined;
        const readContent = async (ref: Parameters<TraceFieldReader['content']>[1], offset: number, ownsView: () => boolean) => {
          const valid = () => {
            if (!ownsView() || !ownerAlive()) return false;
            const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
            return detail ? liveCache?.details[record]?.detail === detail : liveCache?.details[record]?.page === page;
          };
          if (!valid()) throw new TraceScopeReplacedError('Trace content view was replaced.');
          if (ref.conversation_id !== conversation && ref.conversation_id !== result.page.read_cut.source_cut?.read?.conversation_id) {
            throw new Error('Trace content source changed.');
          }
          return (await this.port.request(
            { method: 'session/traceContentRead', params: { session_id: id, node_id: node, cut: result.page.read_cut, content_ref: ref, offset, max_bytes: 65536 } },
            'content_chunk',
            undefined,
            valid,
          )).chunk;
        };
        const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
        if (!liveCache) return;
        const completed = completeTraceDetail(
          liveCache,
          record,
          epoch,
          detail,
          undefined,
          result.page.items.flatMap(item => item.content),
          readContent,
          page,
          reader,
        );
        const withCut: TraceCache = result.page.read_cut
          ? { ...completed, readCuts: { ...completed.readCuts, [record]: result.page.read_cut } }
          : completed;
        publishCache(withCut);
        return;
      }
    } catch (error) {
      if (!current() || isReplacedScopeError(error)) return;
      const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
      if (liveCache) {
        publishCache(completeTraceDetail(
          liveCache,
          record,
          epoch,
          undefined,
          rawTraceErrorDetail(error),
          undefined,
          undefined,
          undefined,
          undefined,
          classifyTraceError(error),
        ));
      }
    } finally {
      const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
      if (current() && liveCache?.details[record]?.loading) {
        const details = { ...liveCache.details };
        delete details[record];
        publishCache({ ...liveCache, details });
      }
    }
  }

  private recoverDetail(
    id: string,
    record: string,
    expiredCut: CheckpointReadCut,
    current: () => boolean,
    preview: boolean,
  ): Promise<TraceFieldRecovery | undefined> {
    if (!current()) return Promise.resolve(undefined);
    const key = this.recoveryKey(id, preview, record);
    const cutKey = checkpointReadCutKey(expiredCut);
    const inflight = this.cutRecoveries.get(key);
    if (inflight && inflight.cutKey === cutKey) return inflight.promise;

    const readCache = () => preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
    const existing = readCache()?.details[record];
    if (existing?.page && existing.reader && checkpointReadCutKey(existing.page.read_cut) !== cutKey) {
      return Promise.resolve({ cut: existing.page.read_cut, page: existing.page, reader: existing.reader });
    }

    const attempts = this.consecutiveRecoveries.get(key) ?? 0;
    if (attempts >= MAX_CUT_RECOVERY_ATTEMPTS) return Promise.resolve(undefined);
    this.consecutiveRecoveries.set(key, attempts + 1);

    const entry = { cutKey, promise: Promise.resolve<TraceFieldRecovery | undefined>(undefined) };
    entry.promise = (async (): Promise<TraceFieldRecovery | undefined> => {
      try {
        if (!preview && isComposedTraceId(record)) {
          const reloaded = await this.reloadLineageTrace(id);
          if (!reloaded || !current()) return undefined;
        }
        const beforeReload = readCache();
        const currentEntry = beforeReload?.details[record];
        if (currentEntry?.page && currentEntry.reader && checkpointReadCutKey(currentEntry.page.read_cut) !== cutKey) {
          return { cut: currentEntry.page.read_cut, page: currentEntry.page, reader: currentEntry.reader };
        }
        await this.loadDurableDetail(id, record, preview, { force: true, preserveRecoveryCount: true });
        if (!current()) return undefined;
        const afterReload = readCache();
        const fresh = afterReload?.details[record];
        if (fresh?.page && fresh.reader) {
          return { cut: fresh.page.read_cut, page: fresh.page, reader: fresh.reader };
        }
        const freshCut = afterReload?.readCuts?.[record];
        if (freshCut && afterReload?.fields) {
          return { cut: freshCut, reader: afterReload.fields };
        }
        return undefined;
      } finally {
        if (this.cutRecoveries.get(key) === entry) this.cutRecoveries.delete(key);
      }
    })();
    this.cutRecoveries.set(key, entry);
    return entry.promise;
  }

  private async recoverRecordCut(
    id: string,
    record: string,
    expiredCut: CheckpointReadCut,
    current: () => boolean,
    preview: boolean,
  ): Promise<TraceFieldRecovery | undefined> {
    if (!current()) return undefined;
    const readCache = () => preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
    const cutKey = checkpointReadCutKey(expiredCut);
    const existingCut = readCache()?.readCuts?.[record];
    const existingFields = readCache()?.fields;
    if (existingCut && existingFields && checkpointReadCutKey(existingCut) !== cutKey) {
      return { cut: existingCut, reader: existingFields };
    }
    const recovered = await this.recoverDetail(id, record, expiredCut, current, preview);
    if (!recovered || !current()) return undefined;
    const latest = readCache();
    return {
      cut: recovered.cut,
      page: recovered.page,
      reader: latest?.fields ?? recovered.reader,
    };
  }

  /** Source-owned prefix records of this node's committed lineage, fetched
   * through the composed durable read and merged ahead of the live suffix. */
  private readonly lineageLoads = new Map<string, { epoch: number; current: () => boolean; work: Promise<boolean> }>();
  async loadLineageTrace(id: string): Promise<void> {
    const trace = this.port.state().views[id]?.trace;
    if (!trace || trace.loading || trace.page.next_cursor != null || trace.lineageCursor === null) return;
    const existing = this.lineageLoads.get(id);
    if (existing?.epoch === trace.epoch && existing.current()) { await existing.work; return; }
    const observation = this.port.observe(id);
    if (!observation) return;
    const authority = this.traceAuthorities.get(id);
    const current = () => observation.current()
      && this.traceAuthorities.get(id) === authority
      && this.port.state().views[id]?.trace?.epoch === trace.epoch;
    const entry = { epoch: trace.epoch, current, work: this.fetchLineagePage(id, trace, observation.target, current) };
    this.lineageLoads.set(id, entry);
    try { await entry.work; }
    finally { if (this.lineageLoads.get(id) === entry) this.lineageLoads.delete(id); }
  }

  private async fetchLineagePage(id: string, trace: TraceCache, target: AttachmentTarget, current: () => boolean, refresh = false): Promise<boolean> {
    const node = this.port.state().views[id]?.nodeId ?? null;
    if (!current()) return false;
    if (!refresh) this.port.setSession(id, { trace: { ...trace, loading: true, lineageError: undefined, lineageErrorKind: undefined } });
    let before: string | null = (refresh ? undefined : trace.lineageCursor) ?? trace.page.records[0]?.position ?? null;
    const visited = new Set<string>();
    try {
      while (current()) {
        if (before != null) {
          if (visited.has(before)) throw new Error('Historical Trace history did not advance.');
          visited.add(before);
        }
        const result: Extract<MethodResult, { type: 'session_trace_history' }> = await this.port.request(
          { method: 'session/traceHistory', params: { session_id: id, node_id: node, before, limit: TRACE_PAGE_SIZE } },
          'session_trace_history', undefined, current);
        if (!current()) return false;
        if (result.conversation_id !== target.conversation_id) throw new Error('Trace conversation changed.');
        standaloneTraceCut(result.page, target.conversation_id);
        const live = this.port.state().views[id]!.trace!;
        const inherited = result.page.records.filter(record => isComposedTraceId(record.id));
        const known = new Set(live.lineageRecords?.map(record => record.id));
        const added = inherited.filter(record => !known.has(record.id));
        const nextCursor = result.page.next_cursor ?? null;
        if (nextCursor != null && nextCursor === before) throw new Error('Historical Trace history did not advance.');
        const inheritedCuts = Object.fromEntries(
          Object.entries(pageTraceCuts(result.page)).filter(([recordId]) => isComposedTraceId(recordId)),
        );
        // When the local live head was empty (`before == null`), the first
        // composed page can contain only node-local records. Step past that
        // suffix so the inherited ancestor prefix still loads immediately.
        if ((refresh ? inherited : added).length === 0 && nextCursor != null) {
          before = nextCursor;
          continue;
        }
        if (refresh) {
          const renewed = new Map(inherited.map(record => [record.id, record]));
          this.port.setSession(id, {
            trace: {
              ...live,
              lineageError: undefined,
              lineageErrorKind: undefined,
              readCuts: { ...live.readCuts, ...inheritedCuts },
              lineageRecords: [...(live.lineageRecords ?? []).map(record => renewed.get(record.id) ?? record), ...added],
              lineageCursor: live.lineageCursor === undefined ? nextCursor : live.lineageCursor,
            },
          });
        } else {
          this.port.setSession(id, {
            trace: {
              ...live,
              loading: false,
              readCuts: { ...live.readCuts, ...inheritedCuts },
              lineageRecords: [...added, ...(live.lineageRecords ?? [])],
              lineageCursor: nextCursor,
            },
          });
        }
        return true;
      }
    } catch (error) {
      if (current() && !isReplacedScopeError(error)) {
        const live = this.port.state().views[id]!.trace!;
        this.port.setSession(id, {
          trace: {
            ...live,
            loading: refresh ? live.loading : false,
            lineageError: rawTraceErrorDetail(error),
            lineageErrorKind: classifyTraceError(error),
          },
        });
      }
    }
    return false;
  }

  /** Expired prefix cuts are rebuilt once from the source-owned pages before
   * the detail read is repeated. */
  private async reloadLineageTrace(id: string): Promise<boolean> {
    const observation = this.port.observe(id);
    const trace = this.port.state().views[id]?.trace;
    if (!observation || !trace) return false;
    const epoch = trace.epoch, authority = this.traceAuthorities.get(id);
    const current = () => observation.current()
      && this.traceAuthorities.get(id) === authority
      && this.port.state().views[id]?.trace?.epoch === epoch;
    const pending = this.lineageLoads.get(id);
    if (pending?.current()) await pending.work;
    if (!current()) return false;
    const live = this.port.state().views[id]?.trace;
    if (!live) return false;
    return await this.fetchLineagePage(id, live, observation.target, current, true) && current();
  }

  async projections(id: string, after = '0') {
    const observation = this.port.observe(id);
    if (!observation) throw new Error('Session is not attached.');
    const records: ProjectionPage['records'] = [];
    let cursor = after;
    for (;;) {
      const limit = 16 - records.length;
      const { page } = await this.port.request({ method: 'session/projections', params: { target: observation.target, after: cursor, limit } }, 'projections', undefined, () => observation.current());
      const next = page.next_activation;
      if (!observation.current() || page.records.length > limit || (next != null && (next !== page.records.at(-1)?.activation_id || BigInt(next) <= BigInt(cursor)))) {
        throw Error('Projection history page did not advance.');
      }
      records.push(...page.records);
      if (next == null || records.length === 16) return { records, next_activation: next };
      cursor = next;
    }
  }

  /** Retired observation work keeps no Trace read or authority. */
  retire(id: string) {
    this.traceReads.delete(id);
    this.traceAuthorities.delete(id);
    this.previewLoads.delete(id);
    this.traceHeadRecoveries.delete(id);
    this.lineageLoads.delete(id);
    this.resetRecoveryCount(id);
    const prefix = `${id}:`;
    for (const key of [...this.cutRecoveries.keys()]) {
      if (key.startsWith(prefix)) this.cutRecoveries.delete(key);
    }
  }

  disconnect() {
    this.traceReads.clear();
    this.traceAuthorities.clear();
    this.previewLoads.clear();
    this.traceHeadRecoveries.clear();
    this.lineageLoads.clear();
    this.cutRecoveries.clear();
    this.consecutiveRecoveries.clear();
  }

  retireAuthority() {
    this.disconnect();
    this.contentCache.clear();
  }
}
