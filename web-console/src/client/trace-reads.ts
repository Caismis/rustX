import { sameTarget } from '../../../protocol/app-server/attachment-identity';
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
  readTraceWindow,
  prependLineage,
  TRACE_WINDOW_PAGES,
  refreshTrace,
  replaceTrace,
  restoreTraceSelection,
  selectTrace,
  traceInterestBatches,
  type TraceCache,
  type TraceFieldReader,
} from './trace';
import { committedFields } from './trace-fields';
import {
  classifyTraceError,
  rawTraceErrorDetail,
} from './trace-errors';
import type { AttachmentTarget, MethodResult, ProjectionPage, RuntimeClientToolOccurrence, TraceToolLocator } from '../../../protocol/app-server/v108';
import { traceWindowReady } from './history-policy';
import type { SessionLifecycles } from './session-lifecycle/system';
import type { ClientView, ConnectionRequest, OperationAdmission, SessionView } from './contracts';
import { isDurableColdRead, type ColdReads } from './cold-reads';

/** What Trace reads read from and write to their client. */
export interface TraceReadPort {
  request: ConnectionRequest;
  state(): Readonly<ClientView>;
  setSession(id: string, patch: Partial<Pick<SessionView, 'trace' | 'tracePreview'>>): void;
  observe: SessionLifecycles['observe'];
  admit(id: string, current: () => boolean): Promise<false | OperationAdmission>;
  coldScope: ColdReads['scope'];
}

export interface LoadTraceDetailOptions {
  readonly force?: boolean;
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

  private async readEarlierPreview(id: string): Promise<void> {
    const previous = this.port.state().views[id]?.tracePreview;
    if (!previous || previous.cache.loading || previous.cache.page.next_cursor == null) return;
    const scope = this.port.coldScope(id);
    if (!scope?.current() || previous.conversationId !== scope.conversation) return;
    const { node, conversation } = scope;
    const { cache } = previous;
    const current = () => scope.current() && this.port.state().views[id]?.tracePreview?.cache.epoch === cache.epoch;
    const limit = TRACE_PAGE_SIZE;
    this.port.setSession(id, { tracePreview: { ...previous, cache: { ...cache, loading: true, error: undefined, errorKind: undefined } } });
    try {
      const admission = await this.port.admit(id, current);
      if (!admission) return;
      const result = await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before: cache.page.next_cursor, limit } }, 'session_trace_history', undefined, admission);
      if (!admission.current() || !current()) return;
      if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
      standaloneTraceCut(result.page, conversation);
      if (result.page.next_cursor != null && result.page.next_cursor === cache.page.next_cursor) throw new Error('Historical Trace history did not advance.');
      const live = this.port.state().views[id]?.tracePreview;
      if (!live || live.conversationId !== conversation || live.cache.epoch !== cache.epoch) return;
      const nextCache: TraceCache = {
        ...prependTrace(live.cache, result.page, 'oldest'),
        fields: this.durableFields(id, node, conversation, scope.current),
        contentCache: this.contentCache,
      };
      this.port.setSession(id, { tracePreview: { conversationId: result.conversation_id, cache: nextCache } });
    } catch (error) {
      if (current()) {
        this.port.setSession(id, {
          tracePreview: {
            conversationId: conversation,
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
      if (current()) {
        const latest = this.port.state().views[id]?.tracePreview;
        if (latest && latest.conversationId === conversation && latest.cache.epoch === cache.epoch && latest.cache.loading) {
          this.port.setSession(id, { tracePreview: { ...latest, cache: { ...latest.cache, loading: false } } });
        }
      }
    }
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
    const { node, conversation } = scope;
    const initial = this.port.state().views[id]?.tracePreview;
    if (initial?.conversationId === conversation) {
      if (initial.cache.loading || initial.cache.error) return;
      if (initial.cache.located || initial.cache.page.next_cursor == null || traceWindowReady(initial.cache.page.records)) {
        if (!initial.cache.fields || this.durableFieldGenerations.get(initial.cache.fields) !== this.port.state().generation) {
          this.port.setSession(id, {
            tracePreview: {
              ...initial,
              cache: {
                ...initial.cache,
                fields: this.durableFields(id, node, conversation, scope.current),
                contentCache: this.contentCache,
              },
            },
          });
        }
        this.resumeOfflineDetails(id);
        return;
      }
    }
    const load = { current: scope.current, work: Promise.resolve() };
    const current = () => load.current() && this.previewLoads.get(id) === load;
    let admission: false | OperationAdmission = false;
    const allowed = () => !!admission && admission.current() && current();
    const publish = (cache: TraceCache) => {
      if (allowed()) this.port.setSession(id, { tracePreview: { conversationId: conversation, cache: { ...cache, contentCache: this.contentCache } } });
    };
    this.previewLoads.set(id, load);
    load.work = (async () => {
      try {
        admission = await this.port.admit(id, current);
        if (!admission || !allowed()) return;
        const fields = this.durableFields(id, node, conversation, scope.current);
        const latestPreview = this.port.state().views[id]?.tracePreview;
        let cache: TraceCache | undefined = latestPreview?.conversationId === conversation ? latestPreview.cache : undefined;
        if (!cache) {
          const result = await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before: null, limit: TRACE_PAGE_SIZE } }, 'session_trace_history', undefined, admission);
          if (!allowed()) return;
          if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
          standaloneTraceCut(result.page, conversation);
          cache = { ...replaceTrace(result.page), fields, contentCache: this.contentCache, loading: result.page.next_cursor != null && !traceWindowReady(result.page.records) };
          const bookmark = this.port.state().views[id]?.readingBookmark;
          if (bookmark?.conversationId === conversation && bookmark.trace) cache = restoreTraceSelection(cache, bookmark.trace);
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
        while (allowed() && visited.size < TRACE_WINDOW_PAGES && cache.page.next_cursor != null && !traceWindowReady(cache.page.records)) {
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
          const merged = prependTrace(live.cache, result.page, 'oldest');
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
        if (!current()) return;
        const latest = this.port.state().views[id]?.tracePreview;
        const base = latest?.conversationId === conversation ? latest.cache : { ...replaceTrace({ records: [], next_cursor: null }), contentCache: this.contentCache };
        this.port.setSession(id, {
          tracePreview: {
            conversationId: conversation,
            cache: { ...base, loading: false, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) },
          },
        });
      } finally {
        const latest = this.port.state().views[id]?.tracePreview;
        if (current() && latest?.conversationId === conversation && latest.cache.loading) {
          this.port.setSession(id, { tracePreview: { ...latest, cache: { ...latest.cache, loading: false } } });
        }
        if (this.previewLoads.get(id) === load) this.previewLoads.delete(id);
      }
    })();
    return load.work;
  }

  durableFields(
    id: string,
    node: string | null | undefined,
    conversation: string,
    current: () => boolean,
  ): TraceFieldReader {
    const reader = committedFields(this.port.request, { session_id: id, node_id: node ?? null }, conversation, current,
      JSON.stringify([this.port.state().authorityId, this.port.state().generation, id, node ?? null, conversation]));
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
    const reader = this.durableFields(target.session_id, node, target.conversation_id, current);
    this.rootFieldScopes.set(reader, { generation, target, node });
    return reader;
  }

  private traceAuthorities = new Map<string, number>();
  private nextAuthority(id: string) {
    const authority = (this.traceAuthorities.get(id) ?? 0) + 1;
    this.traceAuthorities.set(id, authority);
    return authority;
  }
  supersede(id: string, trace: TraceCache): TraceCache {
    this.nextAuthority(id);
    this.lineageLoads.delete(id);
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
    // An unopened empty head always reads the latest cut on first demand.
    const cache = this.port.state().views[id]?.trace;
    if (!this.traceHeadRecoveries.has(id) && !cache?.page.records.length && !cache?.selection) return;
    const observation = this.port.observe(id);
    if (!observation) return;
    const authority = this.traceAuthorities.get(id);
    void this.refreshDomain(id).catch(cause => {
      const trace = this.port.state().views[id]?.trace;
      if (observation.current() && this.traceAuthorities.get(id) === authority && trace) {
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
          read.dirty = false;
          const authority = this.traceAuthorities.get(id);
          const observed = this.port.state().views[id]?.checkpoint;
          const head = observed?.snapshot.trace.read_cut?.through ?? observed?.read_cut.through;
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
              const latest = this.port.state().views[id]?.checkpoint;
              if (head !== (latest?.snapshot.trace.read_cut?.through ?? latest?.read_cut.through)) {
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
      if (current()) {
        this.port.setSession(id, { trace: { ...this.port.state().views[id]!.trace!, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) } });
      }
    }).finally(() => {
      if (current()) this.port.setSession(id, { trace: { ...this.port.state().views[id]!.trace!, loading: false } });
    });
  }

  async loadEarlierTrace(id: string, initial = false, gapBefore?: string) {
    if (isDurableColdRead(this.port.state().views[id])) return this.readEarlierPreview(id);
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
      const install = await readTraceWindow(cache, initial, async before => {
        const result = await this.port.request({ method: 'session/trace', params: { target, before, limit: TRACE_PAGE_SIZE } }, 'trace', undefined, current);
        if (!current()) return;
        standaloneTraceCut(result.page, target.conversation_id);
        return result.page;
      });
      if (current()) {
        const live = this.port.state().views[id].trace!;
        this.port.setSession(id, { trace: install(live) });
        await this.refreshDomain(id);
      }
    } catch (error) {
      if (current()) {
        this.port.setSession(id, { trace: { ...this.port.state().views[id].trace!, loading: false, error: rawTraceErrorDetail(error), errorKind: classifyTraceError(error) } });
      }
      throw error;
    }
  }

  private async navigatePreview(id: string, locator?: TraceToolLocator): Promise<boolean> {
    const scope = this.port.coldScope(id);
    if (!scope?.current()) return false;
    const { node, conversation } = scope;
    const authority = this.nextAuthority(id);
    const current = () => scope.current() && this.traceAuthorities.get(id) === authority;
    const admission = await this.port.admit(id, current);
    if (!admission || !current()) return false;
    const result = locator
      ? await this.port.request({ method: 'session/traceHistoryLocateTool', params: { session_id: id, node_id: node, locator } }, 'trace_tool_location', undefined, admission)
      : await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before: null, limit: TRACE_PAGE_SIZE } }, 'session_trace_history', undefined, admission);
    if (!admission.current() || !current()) return false;
    const location = result.type === 'trace_tool_location' ? result.location : undefined;
    const page = result.type === 'session_trace_history' ? result.page : location?.page;
    if (!page) throw new Error('This tool occurrence has no native execution record.');
    if (result.type === 'session_trace_history' && result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
    standaloneTraceCut(page, conversation);
    const previous = this.port.state().views[id]?.tracePreview?.cache;
    let cache: TraceCache = {
      ...replaceTrace(page, previous),
      fields: this.durableFields(id, node, conversation, scope.current),
      contentCache: this.contentCache,
    };
    if (location) {
      cache = selectTrace({ ...cache, located: true }, location.record_id);
      const owner = page.record_cuts?.[location.record_id];
      if (!cache.selection?.tool || isComposedTraceId(location.record_id) && (!owner || owner.conversation_id !== conversation || owner.activation_id != null)) {
        throw new Error('Missing original Tool record.');
      }
    }
    this.previewLoads.delete(id);
    this.port.setSession(id, { tracePreview: { conversationId: conversation, cache } });
    return true;
  }

  /** Locate the canonical Tool occurrence across the native Journal, never the loaded browser window. */
  async locateToolTrace(id: string, locator: TraceToolLocator): Promise<boolean> {
    if (isDurableColdRead(this.port.state().views[id])) return this.navigatePreview(id, locator);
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
    if (isDurableColdRead(this.port.state().views[id])) {
      const preview = this.port.state().views[id]?.tracePreview;
      try { await this.navigatePreview(id); }
      catch (cause) {
        if (preview && this.port.state().views[id]?.tracePreview === preview) {
          this.port.setSession(id, { tracePreview: { ...preview, cache: { ...preview.cache, error: rawTraceErrorDetail(cause), errorKind: classifyTraceError(cause) } } });
        }
      }
      return;
    }
    const trace = this.port.state().views[id]?.trace, observation = this.port.observe(id);
    if (!trace || !observation) return;
    this.port.setSession(id, { trace: this.supersede(id, replaceTrace({ records: [], next_cursor: null }, trace)) });
    const authority = this.traceAuthorities.get(id);
    try { await this.refreshDomain(id); }
    catch (cause) {
      if (observation.current() && this.traceAuthorities.get(id) === authority) {
        this.port.setSession(id, { trace: { ...this.port.state().views[id].trace!, error: rawTraceErrorDetail(cause), errorKind: classifyTraceError(cause), loading: false } });
      }
    }
  }

  selectTrace(id: string, record?: string) {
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

  private async loadDurableDetail(id: string, record: string, preview: boolean, options?: LoadTraceDetailOptions): Promise<void> {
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

    if (force) {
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
      const dispatchCurrent = needsAdmission ? await this.port.admit(id, current) : current;
      if (!dispatchCurrent || !current()) return;
      const result = await this.port.request(
        { method: 'session/traceHistoryDetail', params: { session_id: id, node_id: node, record_id: record } },
        'session_trace_history_detail',
        undefined,
        dispatchCurrent,
      );
      if (!current() || typeof dispatchCurrent === 'object' && !dispatchCurrent.current()) return;
      const cut = result.page.read_cut;
      if (result.conversation_id !== conversation || cut.conversation_id !== conversation || cut.activation_id != null) {
        throw new Error(preview ? 'Historical Trace detail source changed.' : 'Trace detail source changed.');
      }
      const detail = inlineTraceDetail(result.page, record);
      const page = retainedTraceDetailPage(result.page, record);
      const fields = this.durableFields(
        id,
        node,
        conversation,
        () => preview ? !!scope?.current() : (!!observation?.current() && this.traceAuthorities.get(id) === authority),
      );
      const pageOwned = () => {
        if (!ownerAlive()) return false;
        const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
        return liveCache?.details[record]?.page === page;
      };
      const reader = page
        ? bindTraceDetailReader(fields, page, pageOwned)
        : undefined;
      const readContent = async (ref: Parameters<TraceFieldReader['content']>[1], offset: number, ownsView: () => boolean) => {
        const valid = () => {
          if (!ownsView() || !ownerAlive()) return false;
          const liveCache = preview ? this.port.state().views[id]?.tracePreview?.cache : this.port.state().views[id]?.trace;
          return detail ? liveCache?.details[record]?.detail === detail : liveCache?.details[record]?.page === page;
        };
        return fields.content(result.page.read_cut, ref, offset, valid);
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
      if (current()) publishCache({ ...completed, readCuts: { ...completed.readCuts, [record]: cut } });
    } catch (error) {
      if (!current()) return;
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

  private async fetchLineagePage(id: string, trace: TraceCache, target: AttachmentTarget, current: () => boolean): Promise<boolean> {
    const node = this.port.state().views[id]?.nodeId ?? null;
    if (!current()) return false;
    this.port.setSession(id, { trace: { ...trace, loading: true, lineageError: undefined, lineageErrorKind: undefined } });
    let before: string | null = trace.lineageCursor ?? trace.page.records[0]?.position ?? null;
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
        if (added.length === 0 && nextCursor != null && visited.size < TRACE_WINDOW_PAGES) {
          before = nextCursor;
          continue;
        }
        this.port.setSession(id, { trace: prependLineage(live, added, inheritedCuts, nextCursor) });
        return true;
      }
    } catch (error) {
      if (current()) {
        const live = this.port.state().views[id]!.trace!;
        this.port.setSession(id, {
          trace: {
            ...live,
            loading: false,
            lineageError: rawTraceErrorDetail(error),
            lineageErrorKind: classifyTraceError(error),
          },
        });
      }
    }
    return false;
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
  }

  disconnect() {
    this.traceReads.clear();
    this.traceAuthorities.clear();
    this.previewLoads.clear();
    this.traceHeadRecoveries.clear();
    this.lineageLoads.clear();
  }

  retireAuthority() {
    this.disconnect();
    this.contentCache.clear();
  }
}
