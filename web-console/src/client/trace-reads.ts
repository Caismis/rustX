import { sameTarget } from '../../../protocol/app-server/attachment-identity';
import { standaloneTraceCut, inlineTraceDetail, retainedTraceDetailPage, bindTraceDetailReader, isComposedTraceId, TRACE_PAGE_SIZE, TRACE_REFRESH_SIZE, beginTraceDetail, completeTraceDetail, fillTraceGap, prependTrace, refreshTrace, replaceTrace, selectTrace, traceInterestBatches, type TraceCache, type TraceFieldReader } from './trace';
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

/** Trace reads of attached and opening Sessions: the live Trace domain
 * window and its coalesced refresh, older pages, exact Tool occurrence
 * location, on-demand record details, the cold read-only Trace preview, and
 * projection inspection. Trace authority is a per-Session generation of its
 * own, independent of Runtime Client cursors and cache interval epochs. */
export class TraceReads {
  constructor(private readonly port: TraceReadPort) {}
  private previewLoads = new Map<string, { current: () => boolean; work: Promise<void> }>();
  private readonly coldFieldGenerations = new WeakMap<TraceFieldReader, number>();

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
    const cache = previous?.cache ?? replaceTrace({ records: [], next_cursor: null });
    const limit = TRACE_PAGE_SIZE;
    if (!current()) return Promise.resolve();
    const durable = this.port.coldScope(id)?.current ?? current;
    if (previous) this.port.setSession(id, { tracePreview: { ...previous, cache: { ...cache, loading: true, error: undefined } } });
    const load = { current, work: Promise.resolve() };
    load.work = (async () => {
      try {
        const admission = older ? await this.port.admit(id, current) : current;
        if (!admission) return;
        const result = await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before: older ? cache.page.next_cursor : null, limit } }, 'session_trace_history', undefined, admission);
        if (!current()) return;
        if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
        standaloneTraceCut(result.page,conversation);
        if (older && result.page.next_cursor != null && result.page.next_cursor === cache.page.next_cursor) throw new Error('Historical Trace history did not advance.');
        const live = this.port.state().views[id]?.tracePreview;
        if (older && (!live || live.conversationId !== conversation || live.cache.epoch !== cache.epoch)) return;
        this.port.setSession(id, { tracePreview: { conversationId: result.conversation_id, cache:{...(older ? prependTrace(live!.cache, result.page) : replaceTrace(result.page)),fields:this.coldFields(id,node,conversation,durable)} } });
      } catch (error) {
        if (current()) this.port.setSession(id, { tracePreview: { conversationId: previous?.conversationId ?? '', cache: { ...(this.port.state().views[id]?.tracePreview?.cache ?? cache), loading: false, error: String(error) } } });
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
        if (!initial.cache.fields || this.coldFieldGenerations.get(initial.cache.fields) !== this.port.state().generation) {
          this.port.setSession(id, { tracePreview: { ...initial, cache: { ...initial.cache, fields: this.coldFields(id, node, conversation, current) } } });
        }
        return;
      }
    }
    let admission: false | OperationAdmission = false;
    const allowed = () => !!admission && admission.current() && current();
    const publish = (cache: TraceCache) => {
      if (allowed()) this.port.setSession(id, { tracePreview: { conversationId: conversation, cache } });
    };
    const load = { current, work: Promise.resolve() };
    load.work = (async () => {
      try {
        admission = await this.port.admit(id, current);
        if (!admission || !allowed()) return;
        const fields = this.coldFields(id, node, conversation, current);
        const latestPreview = this.port.state().views[id]?.tracePreview;
        let cache: TraceCache | undefined = latestPreview?.conversationId === conversation ? latestPreview.cache : undefined;
        if (!cache) {
          const result = await this.port.request({ method: 'session/traceHistory', params: { session_id: id, node_id: node, before: null, limit: TRACE_PAGE_SIZE } }, 'session_trace_history', undefined, admission);
          if (!allowed()) return;
          if (result.conversation_id !== conversation) throw new Error('Trace conversation changed.');
          standaloneTraceCut(result.page, conversation);
          cache = { ...replaceTrace(result.page), fields, loading: result.page.next_cursor != null && !traceWindowReady(result.page.records) };
          publish(cache);
        } else {
          if (cache.loading || cache.error) return;
          if (cache.page.next_cursor == null || traceWindowReady(cache.page.records)) {
            if (!cache.fields || this.coldFieldGenerations.get(cache.fields) !== this.port.state().generation) publish({ ...cache, fields });
            return;
          }
          cache = { ...cache, fields, loading: true, error: undefined };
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
        }
      } catch (error) {
        if (!current()) return;
        const latest = this.port.state().views[id]?.tracePreview;
        const base = latest?.conversationId === conversation ? latest.cache : replaceTrace({ records: [], next_cursor: null });
        this.port.setSession(id, { tracePreview: { conversationId: conversation, cache: { ...base, loading: false, error: String(error) } } });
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
  private async readPreviewDetail(id: string, record: string) {
    const preview = this.port.state().views[id]?.tracePreview;
    const existing = preview?.cache.details[record];
    if (!preview || existing?.loading || existing && !existing.stale && !existing.error && (existing.detail || existing.page)) return;
    const scope = this.port.coldScope(id); if (!scope?.current() || preview.conversationId !== scope.conversation) return;
    const node = scope.node;
    const pending = beginTraceDetail(preview.cache, record);
    const current = () => scope.current() && this.port.state().views[id]?.tracePreview?.conversationId === scope.conversation
      && this.port.state().views[id]?.tracePreview?.cache.epoch === pending.epoch
      && this.port.state().views[id]?.tracePreview?.cache.details[record]?.read === pending.details[record].read;
    this.port.setSession(id, { tracePreview: { ...preview, cache: pending } });
    try {
      const admission = await this.port.admit(id, current);
      if (!admission) return;
      const result = await this.port.request({ method: 'session/traceHistoryDetail', params: { session_id: id, node_id: node, record_id: record } }, 'session_trace_history_detail', undefined, admission);
      if (!current()) return;
      if (result.conversation_id !== preview.conversationId) throw new Error('Trace conversation changed.');
      const detail=inlineTraceDetail(result.page,record),page=retainedTraceDetailPage(result.page,record);
      if(page&&(page.read_cut.conversation_id!==scope.conversation||page.read_cut.activation_id!=null))throw new Error('Historical Trace detail source changed.');
      if(!current())return;
      const fields = this.coldFields(id, node, scope.conversation, scope.current);
      const reader=page?bindTraceDetailReader(fields,page,()=>scope.current()&&this.port.state().views[id]?.tracePreview?.cache.epoch===pending.epoch&&this.port.state().views[id]?.tracePreview?.cache.details[record]?.page===page):undefined;
      const live = this.port.state().views[id]?.tracePreview;
      if (!live) return;
      this.port.setSession(id, { tracePreview: { ...live, cache: completeTraceDetail(live.cache,record,pending.epoch,detail,undefined,result.page.items.flatMap(item=>item.content),async(ref,offset,ownsView)=>{
        const valid=()=>ownsView()&&scope.current()&&this.port.state().views[id]?.tracePreview?.cache.epoch===pending.epoch;
        if(!valid())throw new Error('Trace content view was replaced.');
        return (await this.port.request({method:'session/traceContentRead',params:{session_id:id,node_id:node,cut:result.page.read_cut,content_ref:ref,offset,max_bytes:65536}},'content_chunk',undefined,valid)).chunk;
      },page,reader) } });
    } catch (error) {
      const live = this.port.state().views[id]?.tracePreview;
      if (current() && live) this.port.setSession(id, { tracePreview: { ...live, cache: completeTraceDetail(live.cache, record, pending.epoch, undefined, String(error)) } });
    } finally {
      const live = this.port.state().views[id]?.tracePreview;
      if (current() && live?.cache.details[record]?.loading) {
        const details = { ...live.cache.details };
        delete details[record];
        this.port.setSession(id, { tracePreview: { ...live, cache: { ...live.cache, details } } });
      }
    }
  }
  // Trace authority is independent of Runtime Client cursors and cache interval
  // epochs (an overlapping snapshot can preserve the latter).
  private readonly traceFieldScopes=new WeakMap<TraceFieldReader,{generation:number;target:AttachmentTarget}>();
  liveFields(target:AttachmentTarget):TraceFieldReader {
    const existing=this.port.state().views[target.session_id]?.trace?.fields,scope=existing&&this.traceFieldScopes.get(existing);
    if(existing&&scope?.generation===this.port.state().generation&&sameTarget(scope.target,target))return existing;
    const generation=this.port.state().generation;
    const current=()=>generation===this.port.state().generation&&sameTarget(this.port.observe(target.session_id)?.target,target);
    const valid=(cut:CheckpointReadCut,owns:()=>boolean)=>{
      if(!current()||!owns()||cut.conversation_id!==target.conversation_id||cut.activation_id!=null)throw new Error('Trace field source was replaced.');
    };
    const reader:TraceFieldReader={
      scope:JSON.stringify([this.port.state().authorityId,this.port.state().generation,target]),
      value:async(cut,field,offset,owns)=>{valid(cut,owns);const result=await this.port.request({method:'conversation/checkpointValueRead',params:{target,agent_id:null,cut,domain:field.domain,item_offset:field.item_offset,path:field.path,offset,max_bytes:65536}},'checkpoint_value_chunk',undefined,()=>current()&&owns());valid(cut,owns);return result.chunk;},
      content:async(cut,reference,offset,owns)=>{valid(cut,owns);if(reference.conversation_id!==cut.conversation_id)throw new Error('Trace content source changed.');return this.port.readContent(target,undefined,reference,offset,()=>current()&&owns());},
      page:async(cut,domain,offset,owns,limit=32)=>{valid(cut,owns);const result=await this.port.request({method:'conversation/checkpointPage',params:{target,agent_id:null,cut,domain,offset,limit}},'checkpoint_page',undefined,()=>current()&&owns());valid(cut,owns);return result.page;},
      workflowNode:async(cut,instance,owns)=>{valid(cut,owns);const result=await this.port.request({method:'conversation/workflowTraceNode',params:{target,agent_id:null,cut,instance}},'workflow_trace_node',undefined,()=>current()&&owns());valid(cut,owns);return result.node??null;},
    };
    this.traceFieldScopes.set(reader,{generation:this.port.state().generation,target});
    return reader;
  }
  private coldFields(id:string,node:string|null|undefined,conversation:string,current:()=>boolean):TraceFieldReader {
    const valid=(cut:CheckpointReadCut,owns:()=>boolean)=>{
      if(!current()||!owns()||cut.conversation_id!==conversation||cut.activation_id!=null)throw new Error('Historical Trace field source was replaced.');
    };
    const reader:TraceFieldReader = {
      scope:JSON.stringify([this.port.state().authorityId,this.port.state().generation,id,node,conversation]),
      value:async(cut,field,offset,owns)=>{valid(cut,owns);const result=await this.port.request({method:'session/traceValueRead',params:{session_id:id,node_id:node,cut,domain:field.domain,item_offset:field.item_offset,path:field.path,offset,max_bytes:65536}},'checkpoint_value_chunk',undefined,()=>current()&&owns());valid(cut,owns);return result.chunk;},
      content:async(cut,reference,offset,owns)=>{valid(cut,owns);if(reference.conversation_id!==conversation&&reference.conversation_id!==cut.source_cut?.read?.conversation_id)throw new Error('Historical Trace content source changed.');return (await this.port.request({method:'session/traceContentRead',params:{session_id:id,node_id:node,cut,content_ref:reference,offset,max_bytes:65536}},'content_chunk',undefined,()=>current()&&owns())).chunk;},
      page:async(cut,domain,offset,owns,limit=32)=>{valid(cut,owns);return (await this.port.request({method:'session/tracePage',params:{session_id:id,node_id:node,cut,domain,offset,limit}},'checkpoint_page',undefined,()=>current()&&owns())).page;},
      workflowNode:async(cut,instance,owns)=>{valid(cut,owns);const result=await this.port.request({method:'session/workflowTraceNode',params:{session_id:id,node_id:node,cut,instance}},'workflow_trace_node',undefined,()=>current()&&owns());valid(cut,owns);return result.node??null;},
    };
    this.coldFieldGenerations.set(reader, this.port.state().generation);
    return reader;
  }
  private traceAuthorities = new Map<string, number>();
  supersede(id: string, trace: TraceCache): TraceCache {
    this.traceAuthorities.set(id, (this.traceAuthorities.get(id) ?? 0) + 1);
    this.lineageLoads.delete(id);
    // Old paging/detail requests may no longer complete. Release their loading
    // markers and reader-owned evidence with the new authority so explicit reads remain available.
    return { ...trace, loading: false, details: Object.fromEntries(
      Object.entries(trace.details).filter(([, entry]) => !entry.loading&&!entry.page&&!entry.content?.length),
    ) };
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
      if (observation.current() && this.traceAuthorities.get(id) === authority && trace)
        this.port.setSession(id, {trace: {...trace, error: String(cause), loading: false}});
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
          const interests=traceInterestBatches(this.port.state().views[id]?.trace).flat();
          let offset=0,index=0;
          do {
            if(!current()||this.traceAuthorities.get(id)!==authority)break;
            const records=interests.slice(offset,offset+TRACE_REFRESH_SIZE);
            let result;
            try {
              result=await this.port.request({method:'session/trace',params:{target,before:null,limit:index?1:TRACE_PAGE_SIZE,records}},'trace',undefined,current);
            }catch(error){if(!read.dirty||!current())throw error;break;}
            standaloneTraceCut(result.page,target.conversation_id);
            if(!Number.isInteger(result.refreshed)||result.refreshed<0||result.refreshed>records.length||(records.length>0&&result.refreshed===0))throw new Error('Trace repair returned invalid progress.');
            if(current()&&this.traceAuthorities.get(id)===authority) {
              const latest = this.port.state().views[id]?.snapshot;
              if (latest?.trace !== observed?.trace || latest?.trace_updates !== observed?.trace_updates) {
                // A newer native head already landed. Keep its rows and the
                // resident detail, then coalesce one read for the new head.
                read.dirty = true; break;
              }
              const previous=this.port.state().views[id]?.trace;
              this.port.setSession(id,{trace:{...refreshTrace(previous&&index===0?{...previous,error:undefined}:previous,result.page,result.page.updates??[],undefined,index>0),fields:this.liveFields(target)}});
            }
            offset+=result.refreshed;index++;
          } while(offset<interests.length);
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
  /** Older reads are fenced by attachment, connection and navigation epoch. */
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
    this.port.setSession(id, { trace: { ...trace, loading: true, error: undefined } });
    return this.refreshDomain(id).catch(error => {
      if (current()) this.port.setSession(id, { trace: { ...this.port.state().views[id]!.trace!, error: String(error) } });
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
    this.port.setSession(id, { trace: { ...cache, loading: true, error: undefined } });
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
        standaloneTraceCut(result.page,target.conversation_id);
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
      if (current()) this.port.setSession(id, { trace: { ...this.port.state().views[id].trace!, loading: false, error: String(error) } });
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
    standaloneTraceCut(result.location.page,observation.target.conversation_id);
    const cache = {...replaceTrace(result.location.page, this.port.state().views[id]?.trace),fields:this.liveFields(observation.target)};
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
      if (observation.current() && this.traceAuthorities.get(id) === authority) this.port.setSession(id, { trace: { ...this.port.state().views[id].trace!, error: String(cause), loading: false } });
    }
  }
  selectTrace(id: string, record?: string) {
    const view = this.port.state().views[id], preview = view?.tracePreview;
    if (isDurableColdRead(view) && preview) { this.port.setSession(id, { tracePreview: { ...preview, cache: selectTrace(preview.cache, record) } }); return; }
    const trace = view?.trace;
    if (trace) this.port.setSession(id, { trace: selectTrace(trace, record) });
  }
  /**
   * Fetches the heavy detail of one record on demand.
   *
   * Every relevant identity fences the reply: the connection generation, the
   * exact attachment target, Trace authority generation and cache interval.
   * A reply that survives those fences still belongs to the record it was asked
   * for; anything else is dropped rather than attached to a newer window.
   */
  async loadTraceDetail(id: string, record: string) {
    if (isDurableColdRead(this.port.state().views[id])) return this.readPreviewDetail(id, record);
    if (isComposedTraceId(record)) return this.loadLineageDetail(id, record);
    const observation = this.port.observe(id);
    if (!observation) return;
    const { target } = observation;
    const cache = this.port.state().views[id]?.trace;
    if (!cache) return;
    const epoch = cache.epoch;
    const authority = this.traceAuthorities.get(id);
    const existing = cache.details[record];
    if (existing?.loading || existing && !existing.stale && !existing.error && (existing.detail || existing.page)) return;
    const pending = beginTraceDetail(cache, record);
    const current = () => observation.current()
      && this.traceAuthorities.get(id) === authority
      && this.port.state().views[id]?.trace?.epoch === epoch
      && this.port.state().views[id]?.trace?.details[record]?.read === pending.details[record].read;
    this.port.setSession(id, { trace: pending });
    try {
      const result = await this.port.request({ method: 'session/traceDetail', params: { target, record_id: record } }, 'domain_page', undefined, current);
      if (!current()) return;
      const detail=inlineTraceDetail(result.page,record),page=retainedTraceDetailPage(result.page,record);
      if(page&&(page.read_cut.conversation_id!==target.conversation_id||page.read_cut.activation_id!=null))throw new Error('Trace detail source changed.');
      if(!current())return;
      const reader=page?bindTraceDetailReader(this.liveFields(target),page,()=>observation.current()&&this.traceAuthorities.get(id)===authority&&this.port.state().views[id]?.trace?.epoch===epoch&&this.port.state().views[id]?.trace?.details[record]?.page===page):undefined;
      this.port.setSession(id, { trace: completeTraceDetail(this.port.state().views[id].trace!,record,epoch,detail,undefined,result.page.items.flatMap(item=>item.content),(ref,offset,ownsView)=>this.port.readContent(target,undefined,ref,offset,()=>ownsView()&&observation.current()&&this.traceAuthorities.get(id)===authority&&this.port.state().views[id]?.trace?.epoch===epoch),page,reader) });
    } catch (error) {
      if (current()) this.port.setSession(id, { trace: completeTraceDetail(this.port.state().views[id].trace!, record, epoch, undefined, String(error)) });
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
  private async fetchLineagePage(id: string, trace: TraceCache, target: AttachmentTarget, current: () => boolean, refresh = false): Promise<boolean> {
    const node = this.port.state().views[id]?.nodeId ?? null;
    if (!current()) return false;
    if (!refresh) this.port.setSession(id, { trace: { ...trace, loading: true, lineageError: undefined } });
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
        // When the local live head was empty (`before == null`), the first
        // composed page can contain only node-local records. Step past that
        // suffix so the inherited ancestor prefix still loads immediately.
        if ((refresh ? inherited : added).length === 0 && nextCursor != null) {
          before = nextCursor;
          continue;
        }
        if (refresh) {
          const renewed = new Map(inherited.map(record => [record.id, record]));
          this.port.setSession(id, { trace: {
            ...live, lineageError: undefined,
            lineageRecords: [...(live.lineageRecords ?? []).map(record => renewed.get(record.id) ?? record), ...added],
            lineageCursor: live.lineageCursor === undefined ? nextCursor : live.lineageCursor,
          } });
        } else {
          this.port.setSession(id, { trace: { ...live, loading: false, lineageRecords: [...added, ...(live.lineageRecords ?? [])], lineageCursor: nextCursor } });
        }
        return true;
      }
    } catch (error) {
      if (current()) {
        const live = this.port.state().views[id]!.trace!;
        this.port.setSession(id, { trace: { ...live, loading: refresh ? live.loading : false, lineageError: String(error) } });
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
  /** Heavy detail of one source-owned prefix record through its owning
   * node's immutable cut; never attaches or switches to that node. */
  private async loadLineageDetail(id: string, record: string, retried = false): Promise<void> {
    const observation = this.port.observe(id);
    const view = this.port.state().views[id];
    const cache = view?.trace;
    if (!observation || !cache) return;
    const { target } = observation;
    const epoch = cache.epoch;
    const authority = this.traceAuthorities.get(id);
    const existing = cache.details[record];
    if (existing?.loading || existing && !existing.stale && !existing.error && (existing.detail || existing.page)) return;
    const pending = beginTraceDetail(cache, record);
    const node = view.nodeId ?? null;
    const current = () => observation.current()
      && this.traceAuthorities.get(id) === authority
      && this.port.state().views[id]?.trace?.epoch === epoch
      && this.port.state().views[id]?.trace?.details[record]?.read === pending.details[record].read;
    this.port.setSession(id, { trace: pending });
    try {
      const admission = await this.port.admit(id, current);
      if (!admission) return;
      const result = await this.port.request({ method: 'session/traceHistoryDetail', params: { session_id: id, node_id: node, record_id: record } }, 'session_trace_history_detail', undefined, admission);
      if (!current()) return;
      if (result.conversation_id !== target.conversation_id) throw new Error('Trace conversation changed.');
      const detail = inlineTraceDetail(result.page, record), page = retainedTraceDetailPage(result.page, record);
      if (page && (page.read_cut.conversation_id !== target.conversation_id || page.read_cut.activation_id != null)) throw new Error('Trace detail source changed.');
      if (!current()) return;
      const fields = this.coldFields(id, node, target.conversation_id, () => observation.current() && this.traceAuthorities.get(id) === authority);
      const reader = page ? bindTraceDetailReader(fields, page, () => observation.current() && this.traceAuthorities.get(id) === authority && this.port.state().views[id]?.trace?.epoch === epoch && this.port.state().views[id]?.trace?.details[record]?.page === page) : undefined;
      this.port.setSession(id, { trace: completeTraceDetail(this.port.state().views[id].trace!, record, epoch, detail, undefined, result.page.items.flatMap(item => item.content), async (ref, offset, ownsView) => {
        const valid = () => ownsView() && observation.current() && this.traceAuthorities.get(id) === authority
          && this.port.state().views[id]?.trace?.epoch === epoch
          && this.port.state().views[id]?.trace?.details[record]?.detail === detail;
        if (!valid()) throw new Error('Trace content view was replaced.');
        if (ref.conversation_id !== target.conversation_id && ref.conversation_id !== result.page.read_cut.source_cut?.read?.conversation_id) throw new Error('Historical Trace content source changed.');
        return (await this.port.request({ method: 'session/traceContentRead', params: { session_id: id, node_id: node, cut: result.page.read_cut, content_ref: ref, offset, max_bytes: 65536 } }, 'content_chunk', undefined, valid)).chunk;
      }, page, reader) });
    } catch (error) {
      if (!retried && current() && /read_cut_expired|read cut expired/i.test(String(error))) {
        if (await this.reloadLineageTrace(id) && current()) {
          const live = this.port.state().views[id].trace!;
          const details = { ...live.details };
          delete details[record];
          this.port.setSession(id, { trace: { ...live, details } });
          return await this.loadLineageDetail(id, record, true);
        }
      }
      if (current()) this.port.setSession(id, { trace: completeTraceDetail(this.port.state().views[id].trace!, record, epoch, undefined, String(error)) });
    } finally {
      const live = this.port.state().views[id]?.trace;
      if (current() && live?.details[record]?.loading) {
        const details = { ...live.details };
        delete details[record];
        this.port.setSession(id, { trace: { ...live, details } });
      }
    }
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
  retire(id: string) { this.traceReads.delete(id); this.traceAuthorities.delete(id); this.previewLoads.delete(id); this.traceHeadRecoveries.delete(id); this.lineageLoads.delete(id); }
  /** A lost connection ends every Trace read and authority. */
  disconnect() { this.traceReads.clear(); this.traceAuthorities.clear(); this.previewLoads.clear(); this.traceHeadRecoveries.clear(); this.lineageLoads.clear(); }
}
